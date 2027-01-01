# Spike UPnP — stub MediaRenderer (sprint U0, JAMAIS fusionné dans main)

Objectif du plan `plans/UPNP_PLAN.md` (sprint U0) : observer ce que font
**vraiment** les control points, ne pas deviner le protocole.

## Lancer le stub

```sh
python3 spike/upnp/stub.py --name "PiOndes Salon (spike)"
# log complet : /tmp/upnp-spike.log (M-SEARCH, en-têtes + corps SOAP,
# SUBSCRIBE, tout y est horodaté)
```

Le stub annonce un `MediaRenderer:1` « PiOndes Salon (spike) » par SSDP
(port 1900 en multicast, IP LAN détectée automatiquement) et sert son
HTTP sur **8030**. Il ne joue **aucun son** : machine d'états simulée,
position qui avance en temps réel pendant PLAYING.

## Auto-test (control point scripté)

```sh
python3 spike/upnp/control_point.py
# log : /tmp/upnp-cp.log
```

Séquence : M-SEARCH → desc.xml → SCPD → GetProtocolInfo →
SetAVTransportURI → Play → GetPositionInfo ×3 → Pause →
GetTransportInfo → Seek REL_TIME → Play → SetVolume/GetVolume →
action inconnue (401) → SUBSCRIBE (+ événement initial) → Stop.

## Tests manuels à faire (mainteneur)

Depuis un appareil du LAN, piloter le renderer découvert
« PiOndes Salon (spike) » — noter pour chaque client (dans
`plans/UPNP_SPIKE.md`) : actions appelées, ordre, cadence de polling,
DIDL-Lite envoyé, MIME/ProtocolInfo exigés, réaction aux erreurs,
`SetNextAVTransportURI` ?, volume sur RenderingControl ou curseur du
client.

- **BubbleUPnP** (Android) : « Lire une URL de flux » avec
  `http://192.168.1.9:8030/test.wav` (fichier 30 s) puis
  `http://192.168.1.9:8030/radio.wav` (flux infini — cas radio).
- **Windows** « Caster sur un appareil » : caster un fichier audio
  local — le spike révélera l'URI que Windows envoie réellement.
- **gupnp-av-cp** (paquet `gupnp-tools`, bureau Linux) : envoyer une
  URI vers le renderer.
- Idéalement un 4ᵉ client (Audirvana, foobar2000 + composant UPnP).

Après chaque session, le compte-rendu se lit dans
`/tmp/upnp-spike.log` (section `ACTION #n de <ip>` : compteurs par
action) — un `grep ACTION /tmp/upnp-spike.log` résume tout.

## Repère terrain

M-SEARCH du CP scripté : un autre MediaRenderer DLNA vit sur le LAN —
`Majority Robinson 2IR` (192.168.1.23:8080, Intel MicroStack) —
probablement une radio du foyer : références comparables utiles.
