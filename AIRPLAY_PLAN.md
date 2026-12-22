# AirPlay (shairport-sync) — plan

> Branche : `feat/airplay-upnp`. Mode plan : rien n'est implémenté.
> **Périmètre : AirPlay uniquement** — l'UPnP (gmediarender) est
> écarté pour le moment, le plan précédent qui le couvrait est remplacé
> par celui-ci. Décision d'aller / ne pas aller après la phase 0.

## Verdict court

**Faisable avec le cadre existant** : [shairport-sync](https://github.com/mikebrady/shairport-sync)
en sous-processus piloté par piondes (comme `welle-cli`, Soloist et
BlueZ), audio en **backend PipeWire natif** (synchronisation complète :
interpolation, resample — le projet le documente explicitement pour
PipeWire et PulseAudio). Reçoit **AirPlay 1 et AirPlay 2 audio** ;
l'iPhone/iTunes/Mac streame vers le Pi qui devient une enceinte
AirPlay.

- **AirPlay 2** exige le compagnon [NQPTP](https://github.com/mikebrady/nqptp)
  (PTP) — **pas dans les dépôts Debian** (à compiler) → optionnel,
  off par défaut ; AirPlay 1 suffit aux usages audio.
- **Découverte** : mDNS (`_raop._tcp` + `_airplay._tcp`) via
  **avahi-daemon** — livré par défaut sur Raspberry Pi OS Lite ;
  phase 0 vérifie sa présence effective.

## Architecture

1. **Manager** `sources/airplay.rs` : lancement/arrêt du sous-processus
   avec les arguments issus de la config, redémarrage au changement de
   paramètre (nom), état exposé, nettoyage à l'arrêt. Pattern déjà
   éprouvé — le daemon `stale` ramasse déjà les orphelins au boot.
2. **Neutralisation de l'unité du paquet** : `apt install shairport-sync`
   pose une unité systemd système qui lancerait son propre service →
   l'install la désactive (`systemctl disable --now shairport-sync`)
   et piondes pilote le binaire lui-même avec ses flags.
3. **Audio** : sink-input PipeWire sur le sink par défaut — traverse
   gratuitement le sink DSP quand actif, le monitor de partage
   multiroom et le volume global PipeWire. Aucun routage à écrire.
   Backend à confirmer en phase 0 : `pw` natif si le binaire du paquet
   est compilé avec, sinon backend `pa` (pipeWire-Pulse —
   fonctionnel, la synchro complète reste supportée).
4. **Exclusivité des sources** : un flux AirPlay entrant coupe les
   autres (même logique que le Bluetooth entrant) ; lancer une radio
   coupe AirPlay (et tue le processus shairport pendant la lecture
   radio ? non — shairport reste en écoute mais inactif, comme
   l'enceinte Bluetooth ; à trancher en phase 1 : coupure douce
   (couper le flux, garder le daemon) vs arrêt du processus).
5. **État de stream** : surveillance du sink-input du processus
   (pattern Bluetooth : watcher existant) — « streaming: nom du
   client » via les métadonnées shairport (D-Bus ou script
   d'événement `on_play_begin/on_play_end` → touche un fichier/HTTP
   local du serveur ; phase 0 choisit le canal le plus sobre).

## Paramètres configurables (persistés, section Réglages)

| Paramètre | Champ config | Défaut |
|---|---|---|
| Activé/désactivé | `airplay_enabled` | désactivé |
| Nom de l'appareil | `airplay_device_name` | hostname du Pi (cohérent avec UNDOK/Soloist) |
| Chemin du binaire | `airplay_binary` | `/usr/bin/shairport-sync` (réglages, état « trouvé » affiché) |
| AirPlay 2 (NQPTP) | `airplay_nqptp_enabled` | off (option documentée, NQPTP hors dépôts) |

API : `GET/PUT /api/airplay` (état + paramètres), événement WS
`AirPlayChanged`, utoipa/Swagger. Front : vue « AirPlay » sur le
modèle de BluetoothView (interrupteur, nom éditable, état en direct,
client en cours de stream). i18n FR/EN. MCP : outil optionnel
d'activation/désactivation (phase 3).

## Phases

- **Phase 0 — spike sur Pi réel (gate go/no-go)** :
  - `apt install shairport-sync` sur aarch64 **et** armhf (Pi 1/2) ;
    vérifier les backends compilés (`shairport-sync -h`) ;
  - désactiver l'unité du paquet, lancer le binaire avec `-a <nom>` et
    le backend PipeWire ; streamer depuis un iPhone/iTunes ;
  - vérifier : sink-input visible (nom du flux), avahi-daemon actif,
    annonce `_raop._tcp` visible (`avahi-browse`),
    cohabitation avec notre annonce SSDP/UNDOK (ports distincts :
    mDNS 5353 vs SSDP 1900 — aucun conflit attendu) ;
  - mesurer la latence ressentie et le CPU au stream sur Pi 2 ;
  - choisir le canal d'état (sink-input vs scripts d'événement) ;
  - **No-go si** : le paquet Debian trixie n'expose pas de backend
    PipeWire/Pulse utilisable → compilation à charge (arbitrage).
- **Phase 1 — AirPlay complet** : manager + config + `GET/PUT
  /api/airplay` + vue front + exclusivité + persistance + événement WS.
  Validation : stream iPhone, bascule radio→AirPlay→radio, DSP actif,
  partage multiroom avec AirPlay en source, redémarrage du Pi (état
  restauré), renommage à chaud.
- **Phase 2 — robustesse** : crash/restart du sous-processus (backoff),
  AirPlay pendant lecture Spotify (exclusivité inverse), état «
  disponible » dans `/api/tools` (chemin du binaire), retour d'état
  client (nom du périphérique iPhone) à l'IHM.
- **Phase 3 — finitions** : install.sh + playbooks Ansible (paquet,
  désactivation de l'unité, avahi), README/site web (ligne AirPlay du
  tableau comparatif passe à « oui »), MCP tool optionnel, doc
  NQPTP/AirPlay 2 en option.

## Risques / inconnues

- **Backends du paquet Debian** : le binaire du dépôt doit inclure
  PipeWire ou Pulse ; sinon compilation (coût de maintenance).
- **NQPTP** : hors dépôts — AirPlay 2 reste une option documentée,
  pas une promesse.
- **Unité systemd du paquet** : à désactiver explicitement dans
  l'install, sinon deux shairport se disputent le mDNS.
- **Nom d'appareil** : hostname par défaut, nom distinct configurable
  (le nom AirPlay n'a pas de contrainte de format).
- **UNDOK/FSAPI** : les modes UNDOK n'exposent pas AirPlay (protocole
  Frontier) — pas de mapping Browse, hors périmètre.
- **32 bits (Pi 1/2)** : le décodage AirPlay (ALAC) est léger, mais à
  confirmer par mesure en phase 0.
