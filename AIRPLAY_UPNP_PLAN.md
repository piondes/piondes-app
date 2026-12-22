# AirPlay / UPnP — plan

> Branche : `feat/airplay-upnp`. Mode plan : rien n'est implémenté.
> Décisions d'aller / ne pas aller après la phase 0.

## Verdict court

**Faisable, en réutilisant le pattern établi** (sous-processus piloté
par le serveur, audio routé par PipeWire — comme `welle-cli`,
Soloist et BlueZ) :

- **AirPlay** : [shairport-sync](https://github.com/mikebrady/shairport-sync)
  reçoit **AirPlay 1 et AirPlay 2 audio**, avec un **backend PipeWire
  natif** (synchronisation complète : interpolation, resample).
  AirPlay 2 exige le compagnon NQPTP (hors dépôts Debian — à compiler,
  donc **optionnel en première intention**, AirPlay 1 suffit aux
  usages audio iPhone/Mac/iTunes).
- **UPnP** : [gmrender-resurrect](https://github.com/hzahn/gmrender-resurrect)
  (gmediarender) — renderer AVTransport/DLNA léger : le point de
  contrôle (BubbleUPnP, etc.) pousse une URL, gmediarender la décode
  via GStreamer et joue. S'annonce lui-même par SSDP/UPnP (GSSDP).
- Alternative écartée : upmpdcli (bâti sur MPD — conflit d'architecture
  avec PipeWire, notre pile n'a pas de MPD).

## Architecture — « nouveau cadre » : un manager de récepteur externe

Le cadre commun (déjà celui de Bluetooth et de Soloist) :

1. **Manager par source** : `sources/airplay.rs` et `sources/upnp.rs`
   — lancement/arrêt du sous-processus avec les arguments issus de la
   config, redémarrage au changement de paramètre, état exposé à
   l'API, nettoyage à l'arrêt (le daemon `stale` ramasse déjà les
   orphelins au boot).
2. **Audio** : flux qui arrive comme *sink-input* PipeWire sur le sink
   par défaut — donc **il traverse gratuitement** le sink DSP quand il
   est actif, le monitor de partage multiroom, et le volume global
   PipeWire. Aucun routage spécifique à écrire.
3. **Découverte réseau** : shairport-sync s'annonce par mDNS
   (`_raop._tcp` / `_airplay._tcp`) — **exige avahi-daemon** (présent
   par défaut sur Raspberry Pi OS Lite ; à vérifier/poser dans
   l'install). gmediarender s'annonce par SSDP — cohabite avec notre
   annonce UNDOK (port 1900 partagé : l'API SSDP de gmediarender et
   notre socket ssdp.rs sont deux sockets SO_REUSEADDR, à valider en
   phase 0).
4. **Exclusivité des sources** : un flux AirPlay/UPnP entrant coupe
   les autres sources (même logique que le Bluetooth entrant) ;
   lancer une radio coupe AirPlay/UPnP.
5. **Détection de stream actif** : surveillance du sink-input du
   processus (comme Bluetooth) + événements du sous-processus
   (shairport-sync : D-Bus/MQTT/scripts d'événement ; gmediarender :
   options `--logfile`).

## Paramètres configurables (persistés, section Réglages)

| Paramètre | Champ config | Note |
|---|---|---|
| Activé/désactivé | `airplay_enabled`, `upnp_enabled` | désactivé par défaut |
| Nom de l'appareil | `airplay_device_name`, `upnp_device_name` | défaut : hostname du Pi, cohérent avec UNDOK/Soloist |
| Chemin du binaire | `airplay_binary`, `upnp_binary` | comme welle/mpv (réglages, état « trouvé » affiché) |
| AirPlay 2 | `airplay_nqptp` | optionnel, off par défaut (NQPTP à installer hors dépôts) |
| Shairport avancé | (plus tard si besoin) | interpolation/soxr, latence — hors premier jet |

API : `GET/PUT /api/airplay`, `GET/PUT /api/upnp` (état + paramètres),
événements WS `AirPlayChanged`/`UpnpChanged`, utoipa/Swagger.
Front : nouvelle vue « AirPlay / UPnP » sur le modèle de BluetoothView
(interrupteur, nom éditable, état en direct, client en cours de
stream). i18n FR/EN. MCP : outil optionnel d'activation/désactivation
(phase 3).

## Phases

- **Phase 0 — spike sur un Pi réel (gate go/no-go)** :
  - `apt install shairport-sync` (aarch64 **et** armhf — Pi 1/2) ;
    streamer depuis un iPhone/iTunes vers le backend PipeWire ; tester
    la cohabitation du service systemd du paquet avec notre pilotage
    (désactiver son unité, lancer le binaire nous-mêmes) ;
  - cohabitation SSDP : gmediarender + notre `ssdp.rs` sur le port 1900
    (SO_REUSEADDR) ;
  - dispo/performances gmediarender sur Pi 2 (GStreamer décode en
    direct — CPU à mesurer ; no-go UPnP sur Pi 1/2 si lourd) ;
  - avahi-daemon présent ?
  - **No-go partiels** : paquet absent sur armhf → fonctionnalité
    limitée aarch64 ; UPnP trop lourd sur 32 bits → UPnP optionnel.
- **Phase 1 — AirPlay** : manager + config + API + vue front +
  exclusivité + persistance. Validation : stream depuis un iPhone,
  bascule radio→AirPlay→radio, DSP actif, partage multiroom.
- **Phase 2 — UPnP** : idem avec gmediarender (nom, enabled, chemin).
- **Phase 3 — finitions** : MCP tools, README/site web (le tableau
  comparatif affiche enfin « oui » sur la ligne AirPlay/UPnP),
  install.sh + playbooks Ansible (paquets + unités), éventuellement
  NQPTP/AirPlay 2 en option documentée.

## Risques / inconnues

- **NQPTP** (AirPlay 2) : pas dans Debian — compilation et maintenance
  à charge ; c'est pour ça qu'il reste optionnel.
- **GStreamer sur Pi 1/2** : décodage direct d'un flux UPnP peut être
  coûteux en 32 bits — à mesurer avant de promettre le support complet.
- **shairport-sync en service système** : le paquet installe son
  propre unité systemd ; piondes doit la désactiver et piloter le
  processus (pattern déjà éprouvé avec les autres outils, mais l'étape
  d'install doit être explicite).
- **Nom d'appareil** : réutiliser le hostname comme défaut (cohérent
  avec UNDOK et Soloist), nom distinct configurable par service.
- **UNDOK/FSAPI** : les modes UNDOK n'exposent pas AirPlay/UPnP
  (protocole Frontier) — pas de mapping Browse, hors périmètre.
