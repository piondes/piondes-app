#!/usr/bin/env python3
"""Control point scripté — auto-test du stub UPnP (spike, sprint U0).

Découvre le renderer par M-SEARCH, lit la description, exécute une
séquence SOAP complète (ConnectionManager, AVTransport, RenderingControl)
et s'abonne à l'eventing. Affiche et journalise tout dans
/tmp/upnp-cp.log. Usage :

    python3 spike/upnp/control_point.py [--host 192.168.1.x]
"""

import argparse
import http.client
import random
import re
import socket
import threading
import time
import urllib.request

LOG_PATH = "/tmp/upnp-cp.log"


def log(*args):
    line = " ".join(str(a) for a in args)
    print(line, flush=True)
    with open(LOG_PATH, "a", encoding="utf-8") as handle:
        handle.write(line + "\n")


def discover(timeout=3.0):
    """M-SEARCH → LOCATION du stub (SERVER PiOndes-UPnP-Spike), parmi
    tous les renderers du LAN (il peut y en avoir d'autres, p. ex. une
    radio Majority — repère terrain intéressant, journalisé)."""
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    sock.settimeout(timeout)
    message = (
        "M-SEARCH * HTTP/1.1\r\n"
        "HOST: 239.255.255.250:1900\r\n"
        'MAN: "ssdp:discover"\r\n'
        "MX: 1\r\n"
        "ST: urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n"
    )
    sock.sendto(message.encode(), ("239.255.255.250", 1900))
    seen = set()
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            data, _ = sock.recvfrom(4096)
        except socket.timeout:
            break
        text = data.decode("utf-8", "replace")
        location = re.search(r"LOCATION:\s*(\S+)", text, re.I)
        server = re.search(r"SERVER:\s*(.*)", text, re.I)
        st = re.search(r"ST:\s*(\S+)", text, re.I)
        if location:
            seen.add((st.group(1) if st else "?", location.group(1)))
            log(f"M-SEARCH réponse : ST={st.group(1) if st else '?'}"
                f" LOCATION={location.group(1)} SERVER={server.group(1).strip() if server else '?'}")
    if not seen:
        raise SystemExit("aucun MediaRenderer découvert (le stub tourne ?)")
    stub = [loc for st, loc in sorted(seen) if ":8030/" in loc]
    if not stub:
        raise SystemExit(f"stub introuvable parmi : {sorted(seen)}")
    return stub


def fetch(location):
    with urllib.request.urlopen(location, timeout=3) as response:
        return response.read().decode("utf-8")


def soap(host, port, path, service_urn, action, arguments):
    body = (
        '<?xml version="1.0" encoding="utf-8"?>'
        '<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"'
        ' s:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/">'
        f"<s:Body><u:{action} xmlns:u=\"{service_urn}\">"
        + "".join(f"<{k}>{v}</{k}>" for k, v in arguments.items())
        + f"</u:{action}></s:Body></s:Envelope>"
    )
    connection = http.client.HTTPConnection(host, port, timeout=5)
    connection.request(
        "POST", path, body=body,
        headers={
            "Content-Type": 'text/xml; charset="utf-8"',
            "SOAPACTION": f'"{service_urn}#{action}"',
        },
    )
    response = connection.getresponse()
    payload = response.read().decode("utf-8", "replace")
    connection.close()
    log(f"SOAP {action} -> HTTP {response.status}")
    return payload


DIDL = (
    '<DIDL-Lite xmlns="urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/"'
    ' xmlns:dc="http://purl.org/dc/elements/1.1/"'
    ' xmlns:upnp="urn:schemas-upnp-org:metadata-1-0/upnp/">'
    '<item id="42" parentID="-1" restricted="1">'
    "<dc:title>Auto-test spike</dc:title><upnp:artist>CP scripté</upnp:artist>"
    '<res duration="0:30:00" protocolInfo="http-get:*:audio/wav:*">'
    "http://REPLACE/test.wav</res>"
    '<upnp:class>object.item.audioItem.musicTrack</upnp:class>'
    "</item></DIDL-Lite>"
)


def escape(text):
    return text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;")


def subscribe(host, port, service_path, local_port):
    """SUBSCRIBE brut (méthode non standard)."""
    sock = socket.create_connection((host, port), timeout=5)
    request = (
        f"SUBSCRIBE {service_path} HTTP/1.1\r\n"
        f"HOST: {host}:{port}\r\n"
        f"CALLBACK: <http://192.168.1.9:{local_port}/event>\r\n"
        "NT: upnp:event\r\n"
        "TIMEOUT: Second-1800\r\n\r\n"
    )
    sock.sendall(request.encode())
    # Un SEUL lecteur bufferisé : le serveur garde la connexion ouverte
    # en HTTP/1.1 — lire l'en-tête puis les en-têtes, pas jusqu'à EOF.
    reader = sock.makefile("rb")
    chunks = []
    while True:
        line = reader.readline()
        if not line:
            break
        chunks.append(line.decode("utf-8", "replace"))
        if line in (b"\r\n", b"\n"):
            break
    response = "".join(chunks)
    reader.close()
    sock.close()
    log(f"SUBSCRIBE {service_path} -> {response.splitlines()[0] if response else '(vide)'}")
    sid = re.search(r"SID:\s*(uuid:\S+)", response)
    return sid.group(1) if sid else None


def listen_events(port, stop):
    """Reçoit les NOTIFY GENA entrants."""
    server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind(("0.0.0.0", port))
    server.listen(4)
    server.settimeout(1)
    while not stop.is_set():
        try:
            client, _ = server.accept()
        except socket.timeout:
            continue
        data = client.recv(65536).decode("utf-8", "replace")
        log("NOTIFY reçu :\n" + data[:2000])
        client.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
        client.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--host", default=None)
    parser.add_argument("--skip-subscribe", action="store_true")
    args = parser.parse_args()
    open(LOG_PATH, "w").close()

    log("=== 1. Découverte SSDP ===")
    locations = discover()
    location = locations[0]
    log(f"Renderer retenu : {location}")

    host = args.host or re.match(r"http://([^:/]+):(\d+)", location).group(1)
    port = int(re.match(r"http://([^:/]+):(\d+)", location).group(2))

    log("=== 2. Description d'appareil ===")
    description = fetch(location)
    log(f"desc.xml : {len(description)} octets — "
        f"friendlyName={re.search(r'<friendlyName>(.*?)<', description).group(1)!r} "
        f"UDN={re.search(r'<UDN>(.*?)<', description).group(1)!r}")

    urns = {
        "avt": "urn:schemas-upnp-org:service:AVTransport:1",
        "rc": "urn:schemas-upnp-org:service:RenderingControl:1",
        "cm": "urn:schemas-upnp-org:service:ConnectionManager:1",
    }

    log("=== 3. SCPD ===")
    for key in urns:
        scpd = fetch(f"http://{host}:{port}/scpd/{key}.xml")
        log(f"scpd/{key}.xml : {len(scpd)} octets")

    log("=== 4. ConnectionManager ===")
    info = soap(host, port, "/control/cm", urns["cm"], "GetProtocolInfo", {})
    sink = re.search(r"<Sink>(.*?)</Sink>", info)
    log(f"Sink : {sink.group(1) if sink else '?'}")

    log("=== 5. AVTransport — séquence complète ===")
    uri = f"http://{host}:{port}/test.wav"
    metadata = escape(DIDL.replace("REPLACE", f"{host}:{port}"))
    log(soap(host, port, "/control/avt", urns["avt"], "SetAVTransportURI",
             {"InstanceID": "0", "CurrentURI": uri, "CurrentURIMetaData": metadata})[:400])
    log(soap(host, port, "/control/avt", urns["avt"], "Play", {"InstanceID": "0", "Speed": "1"})[:300])
    for i in range(3):
        time.sleep(2)
        position = soap(host, port, "/control/avt", urns["avt"], "GetPositionInfo",
                        {"InstanceID": "0"})
        rel = re.search(r"<RelTime>(.*?)</RelTime>", position)
        log(f"GetPositionInfo n°{i + 1} : RelTime={rel.group(1) if rel else '?'}")
    log(soap(host, port, "/control/avt", urns["avt"], "Pause", {"InstanceID": "0"})[:300])
    state = soap(host, port, "/control/avt", urns["avt"], "GetTransportInfo", {"InstanceID": "0"})
    log(f"État après pause : {re.search(r'<CurrentTransportState>(.*?)<', state).group(1)}")
    log(soap(host, port, "/control/avt", urns["avt"], "Seek",
             {"InstanceID": "0", "Unit": "REL_TIME", "Target": "0:00:10"})[:300])
    log(soap(host, port, "/control/avt", urns["avt"], "Play", {"InstanceID": "0", "Speed": "1"})[:300])

    log("=== 6. RenderingControl ===")
    log(soap(host, port, "/control/rc", urns["rc"], "SetVolume",
             {"InstanceID": "0", "Channel": "Master", "DesiredVolume": "37"})[:300])
    volume = soap(host, port, "/control/rc", urns["rc"], "GetVolume",
                  {"InstanceID": "0", "Channel": "Master"})
    log(f"GetVolume : {re.search(r'<CurrentVolume>(.*?)<', volume).group(1)}")

    log("=== 7. Erreurs ===")
    fault = soap(host, port, "/control/avt", urns["avt"], "ActionInconnue", {"InstanceID": "0"})
    code = re.search(r"<errorCode>(\d+)</errorCode>", fault)
    log(f"Action inconnue -> errorCode={code.group(1) if code else '?'}")

    if not args.skip_subscribe:
        log("=== 8. Eventing GENA ===")
        local_port = random.randint(9100, 9900)
        stop = threading.Event()
        threading.Thread(target=listen_events, args=(local_port, stop), daemon=True).start()
        sid = subscribe(host, port, "/event/avt", local_port)
        if sid:
            log(f"SID={sid} — événement initial attendu…")
            time.sleep(3)
        else:
            log("SUBSCRIBE sans SID — le stub répond-il ?")

    log("=== 9. Arrêt ===")
    log(soap(host, port, "/control/avt", urns["avt"], "Stop", {"InstanceID": "0"})[:300])
    log("Auto-test terminé.")


if __name__ == "__main__":
    main()
