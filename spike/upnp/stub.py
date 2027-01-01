#!/usr/bin/env python3
"""Spike UPnP — stub MediaRenderer journalisant (plan UPNP_PLAN.md, sprint U0).

NE JAMAIS FUSIONNER DANS MAIN (branche spike/). But : observer ce que
font vraiment les control points (BubbleUPnP, Windows « Caster sur un
appareil », gupnp-av-cp, Audirvana…) : actions appelées, ordre,
cadence, champs DIDL-Lite envoyés, MIME exigés, réaction aux erreurs,
SetNextAVTransportURI, volume sur RenderingControl ou curseur propre.

Tout est journalisé dans /tmp/upnp-spike.log (et stdout) :
- chaque M-SEARCH (brut) et chaque réponse envoyée ;
- chaque requête HTTP : méthode, chemin, en-têtes, corps SOAP complet ;
- chaque SUBSCRIBE/UNSUBSCRIBE (CALLBACK, NT, TIMEOUT).

Le stub simule un renderer minimal : machine d'états AVTransport en
mémoire, position qui avance en temps réel pendant PLAYING, volume
stocké. Aucun son n'est joué — c'est un stub de protocole.

Usage : python3 spike/upnp/stub.py [--port 8030] [--name PiOndes Spike]
Fichier de test servi : http://<ip>:<port>/test.mp3 (onde sinusoïdale
générée), et http://<ip>:<port>/test.mp3?infinite=1 débite un flux sans
fin (test radio).
"""

import argparse
import json
import math
import random
import re
import signal
import socket
import struct
import sys
import threading
import time
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

LOG_PATH = "/tmp/upnp-spike.log"
MULTICAST_ADDR = "239.255.255.250"
MULTICAST_PORT = 1900
UUID = "9dc1b060-7546-47cc-b1b4-spik42000001"  # stub, fixe pour le spike

DEVICE_TYPE = "urn:schemas-upnp-org:device:MediaRenderer:1"
SERVICES = {
    "avt": "urn:schemas-upnp-org:service:AVTransport:1",
    "rc": "urn:schemas-upnp-org:service:RenderingControl:1",
    "cm": "urn:schemas-upnp-org:service:ConnectionManager:1",
}
# NT annoncés (NOTIFY alive + réponses M-SEARCH) : device + services.
ADVERTISEMENT_NTS = (
    ["upnp:rootdevice", f"uuid:{UUID}", DEVICE_TYPE]
    + [f"urn:{urn}" for urn in SERVICES.values()]
)

_log_lock = threading.Lock()


def log(*args):
    line = " ".join(str(a) for a in args)
    with _log_lock:
        stamp = time.strftime("%H:%M:%S")
        entry = f"[{stamp}] {line}"
        print(entry, flush=True)
        with open(LOG_PATH, "a", encoding="utf-8") as handle:
            handle.write(entry + "\n")


def lan_ip():
    """IP LAN annoncée : jamais 127.* (Debian mappe le hostname sur
    127.0.1.1) — un socket UDP « connecté » révèle l'interface de
    sortie sans émettre de paquet."""
    probe = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        probe.connect(("192.168.1.1", 9))
        return probe.getsockname()[0]
    except OSError:
        return "127.0.0.1"
    finally:
        probe.close()


# --------------------------------------------------------------------------
# État du renderer simulé (protégé par un verrou global simple).
# --------------------------------------------------------------------------
STATE_LOCK = threading.Lock()
STATE = {
    "transport": "NO_MEDIA_PRESENT",  # NO_MEDIA_PRESENT/STOPPED/TRANSITIONING/PLAYING/PAUSED_PLAYBACK
    "uri": "",
    "metadata": "",
    "duration": 0.0,  # secondes ; 0 = flux sans durée (radio)
    "position": 0.0,
    "playing_since": None,  # time.monotonic() de référence
    "volume": 42,
    "mute": False,
    "next_uri": "",
    "next_metadata": "",
    "actions_seen": [],  # (timestamp, service, action)
    "clients": {},  # addr -> {"actions": [...], "first": t, "last": t}
}
SUBSCRIBERS = {}  # sid -> {"callback": url, "timeout": t, "seq": n, "failures": 0}


def note_action(addr, service, action):
    with STATE_LOCK:
        STATE["actions_seen"].append((time.time(), service, action))
        client = STATE["clients"].setdefault(
            addr, {"actions": [], "first": time.time(), "last": time.time()}
        )
        client["actions"].append(action)
        client["last"] = time.time()
        counts = {}
        for _, svc, act in STATE["actions_seen"]:
            counts[f"{svc}:{act}"] = counts.get(f"{svc}:{act}", 0) + 1
        log(
            f"ACTION #{len(STATE['actions_seen'])} de {addr} : {service}/{action}"
            f"  (compteurs : {json.dumps(counts, ensure_ascii=False)})"
        )


def current_position():
    """Position simulée : avance en temps réel pendant PLAYING."""
    with STATE_LOCK:
        if STATE["transport"] == "PLAYING" and STATE["playing_since"] is not None:
            return STATE["position"] + (time.monotonic() - STATE["playing_since"])
        return STATE["position"]


def hms(seconds):
    seconds = max(0, int(seconds))
    return f"{seconds // 3600:02d}:{(seconds % 3600) // 60:02d}:{seconds % 60:02d}"


def parse_hms(value):
    match = re.match(r"(\d+):(\d{2}):(\d{2})", value or "")
    if not match:
        return 0.0
    hours, minutes, secs = (int(part) for part in match.groups())
    return hours * 3600 + minutes * 60 + secs


def xml_escape(text):
    return (
        str(text)
        .replace("&", "&amp;")
        .replace("<", "&lt;")
        .replace(">", "&gt;")
        .replace('"', "&quot;")
    )


def soap_response(action, service_type, args):
    body = "".join(
        f"<{name}>{xml_escape(value)}</{name}>" for name, value in args.items()
    )
    return (
        '<?xml version="1.0" encoding="utf-8"?>'
        '<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"'
        ' s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">'
        "<s:Body><u:" + action + 'Response xmlns:u="' + service_type + '">'
        + body
        + f"</u:{action}Response></s:Body></s:Envelope>"
    )


def soap_fault(code, description):
    return (
        '<?xml version="1.0" encoding="utf-8"?>'
        '<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"'
        ' s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">'
        "<s:Body><s:Fault>"
        "<faultcode>s:Client</faultcode>"
        "<faultstring>UPnPError</faultstring>"
        "<detail><UPnPError xmlns=\"urn:schemas-upnp-org:control-1-0\">"
        f"<errorCode>{code}</errorCode>"
        f"<errorDescription>{xml_escape(description)}</errorDescription>"
        "</UPnPError></detail></s:Fault></s:Body></s:Envelope>"
    )


def didl_of(uri, title="Piste", artist="Artiste", album="Album", duration=""):
    meta = (
        '<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/"'
        ' xmlns:dc="http://purl.org/dc/elements/1.1/"'
        ' xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/">'
        '<item id="0" parentID="-1" restricted="1">'
        f"<dc:title>{xml_escape(title)}</dc:title>"
        f"<upnp:artist>{xml_escape(artist)}</upnp:artist>"
        f"<upnp:album>{xml_escape(album)}</upnp:album>"
        f'<upnp:albumArtURI>http://{lan_ip()}:{HTTP_PORT}/cover.jpg</upnp:albumArtURI>'
        f'<res duration="{duration}" protocolInfo="audio/mpeg">{xml_escape(uri)}</res>'
        '<upnp:class>object.item.audioItem.musicTrack</upnp:class>'
        "</item></DIDL-Lite>"
    )
    return xml_escape(meta)  # CurrentTrackMetaData est du XML échappé


HTTP_PORT = 8030  # ajusté par main()


def handle_avtransport(action, body, addr):
    if action == "SetAVTransportURI":
        uri = re.search(r"<CurrentURI>(.*?)</CurrentURI>", body, re.S)
        metadata = re.search(r"<CurrentURIMetaData>(.*?)</CurrentURIMetaData>", body, re.S)
        with STATE_LOCK:
            STATE["uri"] = uri.group(1) if uri else ""
            STATE["metadata"] = metadata.group(1) if metadata else ""
            STATE["transport"] = "STOPPED"
            STATE["position"] = 0.0
            STATE["playing_since"] = None
            STATE["next_uri"] = ""
            if STATE["uri"]:
                STATE["duration"] = 0.0
        log(f"  URI := {uri.group(1) if uri else '(vide)'}")
        if metadata and metadata.group(1):
            log(f"  DIDL reçu ({len(metadata.group(1))} octets échappés)")
        return soap_response(action, SERVICES["avt"], {})
    if action == "SetNextAVTransportURI":
        uri = re.search(r"<NextURI>(.*?)</NextURI>", body, re.S)
        metadata = re.search(r"<NextURIMetaData>(.*?)</NextURIMetaData>", body, re.S)
        with STATE_LOCK:
            STATE["next_uri"] = uri.group(1) if uri else ""
            STATE["next_metadata"] = metadata.group(1) if metadata else ""
        log(f"  NEXT URI := {uri.group(1) if uri else '(vide)'}")
        return soap_response(action, SERVICES["avt"], {})
    if action == "Play":
        with STATE_LOCK:
            if not STATE["uri"]:
                return soap_fault(701, "Transition not available")
            STATE["transport"] = "PLAYING"
            STATE["position"] = max(0.0, STATE["position"])
            STATE["playing_since"] = time.monotonic()
        return soap_response(action, SERVICES["avt"], {})
    if action == "Pause":
        with STATE_LOCK:
            if STATE["transport"] == "PLAYING":
                # Attention : current_position() reprend STATE_LOCK —
                # calculer à la main sous verrou (non réentrant).
                elapsed = 0.0
                if STATE["playing_since"] is not None:
                    elapsed = time.monotonic() - STATE["playing_since"]
                STATE["position"] += elapsed
                STATE["playing_since"] = None
                STATE["transport"] = "PAUSED_PLAYBACK"
        return soap_response(action, SERVICES["avt"], {})
    if action == "Stop":
        with STATE_LOCK:
            STATE["transport"] = "STOPPED"
            STATE["position"] = 0.0
            STATE["playing_since"] = None
        return soap_response(action, SERVICES["avt"], {})
    if action == "Seek":
        target = re.search(r"<Target>(.*?)</Target>", body, re.S)
        unit = re.search(r"<Unit>(.*?)</Unit>", body, re.S)
        log(f"  SEEK unit={unit.group(1) if unit else '?'}"
            f" target={target.group(1) if target else '?'}")
        if unit and unit.group(1).startswith("REL_TIME"):
            with STATE_LOCK:
                STATE["position"] = parse_hms(target.group(1) if target else "0:00:00")
                STATE["playing_since"] = (
                    time.monotonic() if STATE["transport"] == "PLAYING" else None
                )
            return soap_response(action, SERVICES["avt"], {})
        return soap_fault(710, "Seek mode not supported")
    if action == "GetTransportInfo":
        return soap_response(
            action, SERVICES["avt"],
            {
                "CurrentTransportState": STATE["transport"],
                "CurrentTransportStatus": "OK",
                "CurrentSpeed": "1",
            },
        )
    if action == "GetPositionInfo":
        position = current_position()
        duration = STATE["duration"]
        return soap_response(
            action, SERVICES["avt"],
            {
                "Track": "1",
                "TrackDuration": hms(duration) if duration else "00:00:00",
                "TrackMetaData": STATE["metadata"],
                "TrackURI": STATE["uri"],
                "RelTime": hms(position),
                "AbsTime": hms(position),
                "RelCount": "2147483647",
                "AbsCount": "2147483647",
            },
        )
    if action == "GetMediaInfo":
        duration = STATE["duration"]
        return soap_response(
            action, SERVICES["avt"],
            {
                "NrTracks": "1",
                "MediaDuration": hms(duration) if duration else "00:00:00",
                "CurrentURI": STATE["uri"],
                "CurrentURIMetaData": STATE["metadata"],
                "NextURI": STATE["next_uri"],
                "NextURIMetaData": STATE["next_metadata"],
                "PlayMedium": "NETWORK",
                "RecordMedium": "NOT_IMPLEMENTED",
                "WriteStatus": "NOT_IMPLEMENTED",
            },
        )
    if action == "GetTransportSettings":
        return soap_response(
            action, SERVICES["avt"],
            {"PlayMode": "NORMAL", "RecQualityMode": "NOT_IMPLEMENTED"},
        )
    if action == "GetCurrentTransportActions":
        return soap_response(action, SERVICES["avt"], {"Actions": "Play,Pause,Stop,Seek"})
    if action in ("Next", "Previous"):
        return soap_fault(711, "Illegal seek target")
    if action == "GetDeviceCapabilities":
        return soap_response(
            action, SERVICES["avt"],
            {"PlayMedia": "NETWORK", "RecMedia": "NOT_IMPLEMENTED",
             "RecQualityModes": "NOT_IMPLEMENTED"},
        )
    return soap_fault(401, "Invalid action")


PROTOCOL_INFO_SINK = (
    "http-get:*:audio/mpeg:*,http-get:*:audio/flac:*,http-get:*:audio/x-flac:*,"
    "http-get:*:audio/wav:*,http-get:*:audio/x-wav:*,"
    "http-get:*:audio/L16;rate=44100;channels=2:*,"
    "http-get:*:audio/mp4:*,http-get:*:audio/aac:*,http-get:*:audio/ogg:*,"
    "http-get:*:application/ogg:*,http-get:*:audio/x-ms-wma:*,"
    "http-get:*:audio/pcm:*,http-get:*:audio/x-aiff:*,http-get:*:audio/dsf:*"
)


def handle_rendering(action, body, addr):
    if action == "GetVolume":
        return soap_response(action, SERVICES["rc"], {"CurrentVolume": str(STATE["volume"])})
    if action == "SetVolume":
        value = re.search(r"<DesiredVolume>(.*?)</DesiredVolume>", body, re.S)
        if value:
            with STATE_LOCK:
                STATE["volume"] = int(value.group(1))
            log(f"  VOLUME := {value.group(1)}")
        return soap_response(action, SERVICES["rc"], {})
    if action == "GetMute":
        return soap_response(action, SERVICES["rc"], {"CurrentMute": "1" if STATE["mute"] else "0"})
    if action == "SetMute":
        value = re.search(r"<DesiredMute>(.*?)</DesiredMute>", body, re.S)
        if value:
            with STATE_LOCK:
                STATE["mute"] = value.group(1) == "1"
            log(f"  MUTE := {value.group(1)}")
        return soap_response(action, SERVICES["rc"], {})
    if action == "ListPresets":
        return soap_response(action, SERVICES["rc"], {"CurrentPresetNameList": "FactoryDefaults"})
    return soap_fault(401, "Invalid action")


def handle_connmgr(action, body, addr):
    if action == "GetProtocolInfo":
        return soap_response(
            action, SERVICES["cm"],
            {"Source": "", "Sink": PROTOCOL_INFO_SINK},
        )
    if action == "GetCurrentConnectionIDs":
        return soap_response(action, SERVICES["cm"], {"ConnectionIDs": "0"})
    if action == "GetCurrentConnectionInfo":
        return soap_response(
            action, SERVICES["cm"],
            {
                "RcsID": "0",
                "AVTransportID": "0",
                "ProtocolInfo": PROTOCOL_INFO_SINK.split(",")[0],
                "PeerConnectionManager": "",
                "PeerConnectionID": "-1",
                "Direction": "Input",
                "Status": "OK",
            },
        )
    return soap_fault(401, "Invalid action")


# --------------------------------------------------------------------------
# SCPD (simplifiées mais plausibles — la plupart des clients ne les lisent pas).
# --------------------------------------------------------------------------
def scpd(action_set):
    actions = []
    for name, args_out in action_set:
        out = "".join(
            f"<argument><name>{arg}</name><direction>out</direction>"
            f"<relatedStateVariable>A_ARG_TYPE_{arg}</relatedStateVariable></argument>"
            for arg in args_out
        )
        actions.append(
            f"<action><name>{name}</name><argumentList>{out}</argumentList></action>"
        )
    return (
        '<?xml version="1.0" encoding="utf-8"?>'
        '<scpd xmlns="urn:schemas-upnp-org:service-1-0">'
        "<specVersion><major>1</major><minor>0</minor></specVersion>"
        f"<actionList>{''.join(actions)}</actionList>"
        "<serviceStateTable/></scpd>"
    )


SCPD_AVT = scpd(
    [
        ("SetAVTransportURI", ["InstanceID", "CurrentURI", "CurrentURIMetaData"]),
        ("Play", []),
        ("Pause", []),
        ("Stop", []),
        ("Seek", []),
        ("GetTransportInfo", ["CurrentTransportState"]),
        ("GetPositionInfo", ["Track", "TrackDuration", "TrackMetaData", "TrackURI", "RelTime"]),
        ("GetMediaInfo", ["NrTracks", "MediaDuration", "CurrentURI"]),
    ]
)
SCPD_RC = scpd(
    [("GetVolume", ["CurrentVolume"]), ("SetVolume", []), ("GetMute", ["CurrentMute"]),
     ("SetMute", []), ("ListPresets", ["CurrentPresetNameList"])]
)
SCPD_CM = scpd(
    [("GetProtocolInfo", ["Source", "Sink"]), ("GetCurrentConnectionIDs", ["ConnectionIDs"])]
)


def device_description(host, port, name):
    services = "".join(
        f"<service>"
        f"<serviceType>{urn}</serviceType>"
        f"<serviceId>urn:upnp-org:serviceId:{key.upper()}</serviceId>"
        f"<SCPDURL>/scpd/{key}.xml</SCPDURL>"
        f"<controlURL>/control/{key}</controlURL>"
        f"<eventSubURL>/event/{key}</eventSubURL>"
        f"</service>"
        for key, urn in SERVICES.items()
    )
    return (
        '<?xml version="1.0" encoding="utf-8"?>'
        "<root xmlns=\"urn:schemas-upnp-org:device-1-0\">"
        "<specVersion><major>1</major><minor>0</minor></specVersion>"
        "<device>"
        "<deviceType>" + DEVICE_TYPE + "</deviceType>"
        f"<friendlyName>{xml_escape(name)}</friendlyName>"
        "<manufacturer>PiOndes</manufacturer>"
        "<manufacturerURL>https://github.com/piondes</manufacturerURL>"
        "<modelName>PiOndes UPnP Spike</modelName>"
        "<modelNumber>0.1</modelNumber>"
        f"<UDN>uuid:{UUID}</UDN>"
        f"<serviceList>{services}</serviceList>"
        "<dlna:X_DLNADOC xmlns:dlna=\"urn:schemas-dlna-org:device-1-0\">DMR-1.50</dlna:X_DLNADOC>"
        "</device></root>"
    )


# --------------------------------------------------------------------------
# Fichiers de test : sinusoïdale MP3 impossible sans encodeur — on sert un
# WAV généré (sine 30 s) et un flux WAV infini pour le cas radio.
# --------------------------------------------------------------------------
_WAV_BLOCK = None


def wav_block(rate=44100, seconds=2.0):
    """Bloc WAV (header + 2 s de sinusoïde), calculé une seule fois."""
    global _WAV_BLOCK
    if _WAV_BLOCK is None:
        frames = int(seconds * rate)
        data = bytearray()
        for i in range(frames):
            value = int(20000 * math.sin(2 * math.pi * 440 * i / rate))
            data += struct.pack("<hh", value, value)
        header = struct.pack(
            "<4sI4s4sIHHIIHH4sI",
            b"RIFF", 36 + len(data), b"WAVE",
            b"fmt ", 16, 1, 2, rate, rate * 4, 4, 16,
            b"data", len(data),
        )
        _WAV_BLOCK = header + bytes(data)
    return _WAV_BLOCK


# --------------------------------------------------------------------------
# HTTP du stub.
# --------------------------------------------------------------------------
def make_handler(host, port, name):
    class StubHandler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"
        server_version = "PiOndes-UPnP-Spike/0.1 UPnP/1.0"

        def log_message(self, fmt, *args):
            pass  # journalisation maison ci-dessous

        def _log_request(self, body=""):
            addr = self.client_address[0]
            log(f"HTTP {self.command} {self.path} de {addr}")
            for key, value in sorted(self.headers.items()):
                log(f"  H {key}: {value}")
            if body:
                log(f"  CORPS ({len(body)} octets) : {body[:4000]}")

        def _send(self, code, content, content_type="text/xml", extra=None):
            payload = content.encode("utf-8")
            self.send_response(code)
            self.send_header("Content-Type", content_type)
            self.send_header("Content-Length", str(len(payload)))
            for key, value in (extra or {}).items():
                self.send_header(key, value)
            self.end_headers()
            self.wfile.write(payload)

        def do_GET(self):
            self._log_request()
            if self.path.startswith("/dd.xml"):
                self._send(200, device_description(host, port, name))
            elif self.path.startswith("/scpd/avt"):
                self._send(200, SCPD_AVT)
            elif self.path.startswith("/scpd/rc"):
                self._send(200, SCPD_RC)
            elif self.path.startswith("/scpd/cm"):
                self._send(200, SCPD_CM)
            elif self.path.startswith("/cover.jpg"):
                self._send(404, "pas de pochette", "text/plain")
            elif self.path.startswith("/test.wav"):
                # Fichier borné de 30 s : header + 15 blocs de 2 s.
                self.send_response(200)
                self.send_header("Content-Type", "audio/wav")
                block = wav_block()
                frames = int.from_bytes(block[24:28], "little")
                header = block[:24] + struct.pack("<I", frames) + block[28:]
                self.send_header("Content-Length", str(len(header) + 15 * len(block)))
                self.end_headers()
                self.wfile.write(header)
                for _ in range(15):
                    self.wfile.write(block)
            elif self.path.startswith("/radio.wav"):
                # Flux infini : blocs de 2 s tant que le client lit.
                self.send_response(200)
                self.send_header("Content-Type", "audio/wav")
                self.send_header("Connection", "close")
                self.end_headers()
                block = wav_block()
                try:
                    while True:
                        self.wfile.write(block)
                        self.wfile.flush()
                        time.sleep(0.25)
                except (BrokenPipeError, ConnectionResetError):
                    log("  (flux radio interrompu par le client)")
            else:
                self._send(404, "introuvable", "text/plain")

        def do_POST(self):
            length = int(self.headers.get("Content-Length", "0") or 0)
            body = self.rfile.read(length).decode("utf-8", "replace") if length else ""
            self._log_request(body)
            soap_action = self.headers.get("SOAPACTION", "")
            if not soap_action:
                self._send(500, soap_fault(401, "Missing SOAPACTION"), extra={})
                return
            match = re.search(r'"(urn:[^"]+)#([A-Za-z]+)"', soap_action)
            if not match:
                self._send(500, soap_fault(401, "Bad SOAPACTION"))
                return
            service_urn, action = match.groups()
            service = {v: k for k, v in SERVICES.items()}.get(service_urn)
            addr = self.client_address[0]
            if service == "avt":
                note_action(addr, "avt", action)
                response = handle_avtransport(action, body, addr)
            elif service == "rc":
                note_action(addr, "rc", action)
                response = handle_rendering(action, body, addr)
            elif service == "cm":
                note_action(addr, "cm", action)
                response = handle_connmgr(action, body, addr)
            else:
                response = soap_fault(401, "Unknown service")
            self._send(200, response)

        def _subscribe(self, subscribe):
            addr = self.client_address[0]
            self._log_request()
            callback = self.headers.get("CALLBACK", "")
            timeout = self.headers.get("TIMEOUT", "Second-1800")
            service = self.path.rstrip("/").split("/")[-1]
            log(f"  GENA {'SUB' if subscribe else 'UNSUB'} service={service}"
                f" callback={callback} timeout={timeout}")
            if not subscribe:
                sid = self.headers.get("SID", "")
                with STATE_LOCK:
                    SUBSCRIBERS.pop(sid, None)
                self._send(200, "", extra={})
                return
            if not callback:
                self._send(412, "Missing CALLBACK", "text/plain")
                return
            sid = f"uuid:{UUID}-sub{random.randint(1, 999999):06d}"
            with STATE_LOCK:
                SUBSCRIBERS[sid] = {
                    "callback": callback.strip("<>"),
                    "timeout": time.time() + 1800,
                    "seq": 0,
                    "failures": 0,
                    "service": service,
                }
            extra = {"SID": sid, "TIMEOUT": "Second-1800"}
            self._send(200, "", extra=extra)
            # Événement initial (beaucoup de clients l'exigent).
            self.send_initial_event(sid)

        def send_initial_event(self, sid):
            with STATE_LOCK:
                subscriber = SUBSCRIBERS.get(sid)
                if not subscriber:
                    return
            last_change = (
                '<e:propertyset xmlns:e="urn:schemas-upnp-org:event-1-0">'
                "<e:property><LASTCHANGE>"
                + xml_escape(
                    '<Event xmlns="urn:schemas-upnp-org:metadata-1-0/AVT/">'
                    '<InstanceID val="0"><TransportState val="STOPPED"/></InstanceID>'
                    "</Event>"
                )
                + "</LASTCHANGE></e:property></e:propertyset>"
            )
            notify(sid, last_change)

        def do_SUBSCRIBE(self):
            self._subscribe(subscribe=True)

        def do_UNSUBSCRIBE(self):
            self._subscribe(subscribe=False)

        def do_NOTIFY(self):
            # Un renderer n'en reçoit normalement pas ; journaliser par curiosité.
            self._log_request()
            self._send(200, "", "text/plain")

    return StubHandler


def notify(sid, body):
    """NOTIFY GENA vers le callback d'un abonné."""
    with STATE_LOCK:
        subscriber = SUBSCRIBERS.get(sid)
        if not subscriber:
            return
        subscriber["seq"] += 1
        seq = subscriber["seq"]
        callback = subscriber["callback"]
    headers = {
        "Content-Type": 'text/xml; charset="utf-8"',
        "NT": "upnp:event",
        "NTS": "upnp:propchange",
        "SID": sid,
        "SEQ": str(seq),
    }
    request = urllib.request.Request(callback, data=body.encode("utf-8"),
                                      headers=headers, method="NOTIFY")
    try:
        with urllib.request.urlopen(request, timeout=3) as response:
            log(f"NOTIFY SEQ={seq} vers {callback} -> HTTP {response.status}")
    except Exception as error:  # noqa: BLE001 — spike
        log(f"NOTIFY SEQ={seq} vers {callback} ECHEC : {error}")
        with STATE_LOCK:
            if sid in SUBSCRIBERS:
                SUBSCRIBERS[sid]["failures"] += 1


# --------------------------------------------------------------------------
# SSDP.
# --------------------------------------------------------------------------
def ssdp_loop(host, port, name, stop_event):
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM, socket.IPPROTO_UDP)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        sock.bind(("", MULTICAST_PORT))
    except OSError as error:
        log(f"FATAL : bind SSDP {MULTICAST_PORT} : {error}")
        return
    membership = socket.inet_aton(MULTICAST_ADDR) + socket.inet_aton(host)
    sock.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, membership)
    sock.settimeout(1.0)
    location = f"http://{host}:{port}/dd.xml"
    usn_of = lambda nt: f"uuid:{UUID}::{nt}" if nt != f"uuid:{UUID}" else f"uuid:{UUID}"

    def ssdp_message(message_type):
        return (
            f"NOTIFY * HTTP/1.1\r\nHOST: {MULTICAST_ADDR}:{MULTICAST_PORT}\r\n"
            f"CACHE-CONTROL: max-age=1800\r\nLOCATION: {location}\r\n"
            f"NT: {message_type}\r\nNTS: ssdp:alive\r\nUSN: {usn_of(message_type)}\r\n"
            f"SERVER: PiOndes-UPnP-Spike/0.1 UPnP/1.0\r\n"
            f"BOOTID: 1\r\nCONFIGID: 1\r\n\r\n"
        )

    def alive():
        for message_type in ADVERTISEMENT_NTS:
            sock.sendto(ssdp_message(message_type).encode(), (MULTICAST_ADDR, MULTICAST_PORT))
        log(f"SSDP alive x{len(ADVERTISEMENT_NTS)} LOCATION={location}")

    def byebye():
        for message_type in ADVERTISEMENT_NTS:
            message = (
                f"NOTIFY * HTTP/1.1\r\nHOST: {MULTICAST_ADDR}:{MULTICAST_PORT}\r\n"
                f"NT: {message_type}\r\nNTS: ssdp:byebye\r\nUSN: {usn_of(message_type)}\r\n"
                f"BOOTID: 1\r\nCONFIGID: 1\r\n\r\n"
            )
            sock.sendto(message.encode(), (MULTICAST_ADDR, MULTICAST_PORT))
        log(f"SSDP byebye x{len(ADVERTISEMENT_NTS)}")

    alive()
    last_alive = time.monotonic()
    while not stop_event.is_set():
        try:
            data, sender = sock.recvfrom(4096)
        except socket.timeout:
            if time.monotonic() - last_alive > 30:
                alive()
                last_alive = time.monotonic()
            continue
        text = data.decode("utf-8", "replace")
        if not text.startswith("M-SEARCH"):
            log(f"SSDP {sender} NON M-SEARCH ignoré : {text.splitlines()[0]}")
            continue
        st = re.search(r"^ST:(.*)$", text, re.M)
        mx = re.search(r"^MX:(.*)$", text, re.M)
        search_target = st.group(1).strip() if st else ""
        log(f"SSDP M-SEARCH de {sender} ST={search_target!r} MX={mx.group(1).strip() if mx else '?'}")
        targets = (
            ADVERTISEMENT_NTS
            if search_target in ("ssdp:all", "")
            else [search_target]
        )
        for target in targets:
            if target not in ADVERTISEMENT_NTS:
                continue
            response = (
                "HTTP/1.1 200 OK\r\n"
                f"CACHE-CONTROL: max-age=1800\r\n"
                f"DATE: {time.strftime('%a, %d %b %Y %H:%M:%S GMT')}\r\n"
                f"EXT:\r\n"
                f"LOCATION: {location}\r\n"
                f"SERVER: PiOndes-UPnP-Spike/0.1 UPnP/1.0\r\n"
                f"ST: {target}\r\n"
                f"USN: {usn_of(target)}\r\n"
                f"BOOTID: 1\r\nCONFIGID: 1\r\n\r\n"
            )
            delay = random.uniform(0, min(float(mx.group(1)) if mx else 1, 1.0))
            time.sleep(delay)
            sock.sendto(response.encode(), sender)
            log(f"  réponse ST={target} vers {sender} (délai {delay:.2f}s)")
    byebye()


def main():
    global HTTP_PORT
    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=8030)
    parser.add_argument("--name", default="PiOndes Salon (spike)")
    args = parser.parse_args()
    HTTP_PORT = args.port
    host = lan_ip()
    with open(LOG_PATH, "w", encoding="utf-8") as handle:
        handle.write(f"=== Spike UPnP — démarrage {time.strftime('%F %T')} ===\n")
    log(f"Stub UPnP : http://{host}:{args.port}/dd.xml  (UUID {UUID})")
    log(f"Log complet : {LOG_PATH}")
    stop_event = threading.Event()

    def stop(*_):
        log("Arrêt demandé")
        stop_event.set()

    signal.signal(signal.SIGTERM, stop)
    signal.signal(signal.SIGINT, stop)

    server = ThreadingHTTPServer((host, args.port), make_handler(host, args.port, args.name))
    threading.Thread(target=server.serve_forever, daemon=True).start()
    ssdp_thread = threading.Thread(
        target=ssdp_loop, args=(host, args.port, args.name, stop_event), daemon=True
    )
    ssdp_thread.start()
    try:
        while not stop_event.is_set():
            time.sleep(0.5)
    finally:
        server.shutdown()
        stop_event.set()
        ssdp_thread.join(timeout=3)
        log("Stub arrêté.")
        with STATE_LOCK:
            for addr, info in STATE["clients"].items():
                log(f"CLIENT {addr} : {len(info['actions'])} actions -> {info['actions']}")


if __name__ == "__main__":
    main()
