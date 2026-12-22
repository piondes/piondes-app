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

- **Phase 0 — spike sur Pi réel : GO (validé le 22/12 sur moodesalon)** :
  - **Backend** : le paquet Debian 4.3.7 n'inclut pas le backend
    PipeWire (choix du mainteneur dans `debian/rules`). **Compilation
    5.9 depuis git** retenue : `./configure --with-pipewire
    --with-avahi --with-ssl=openssl --with-hammerton
    --without-configfiles` (le nom du backend est `pipewire`, pas
    `pw` ; Hammerton = décodeur ALAC classique, 373 Ko, FFmpeg par
    défaut évité — il est devenu requis par défaut en 5.x mais
    `--without-ffmpeg --with-hammerton` suffit). Dépendances :
    libpipewire-0.3-dev, libpopt-dev, libdaemon-dev,
    libavahi-client-dev, libconfig-dev, libsndfile-dev,
    autoconf/automake/libtool. Build quelques minutes sur Pi 4.
  - **Client de test sans iPhone** : le muxer raop de ffmpeg n'existe
    plus (retiré du projet). **pyatv** (`atvremote`, protocole RAOP)
    fonctionne : scan → `PiOndesSalon` (_raop._tcp, port 5000, sans
    appairage) ; syntaxe `stream_file=<chemin>` (pas d'espace) et
    `--id` obligatoire ; shim asyncio requis sur Python 3.14.
  - **Chemin audio validé de bout en bout** (mesures Goertzel au
    monitor du sink DSP, canal désentrelacé) : ton 440 Hz envoyé par
    pyatv → RTSP/PCM détecté par shairport (« uncompressed PCM
    stream detected ») → RTP reçu (ancres NTP, 44100 fps) → sink-input
    44,1 kHz créé sur le sink par défaut `piondes_dsp` → **la chaîne
    DSP est traversée gratuitement** (épinglage du défaut fonctionne
    pour le flux shairport) → DAC. Amplitude 44,1 à 440 Hz, ~0 aux
    autres fréquences. Piège de mesure : analyser le flux stéréo
    entrelacé comme un canal unique divise la fréquence apparente
    par deux.
  - **Chaîne de volume comprise** : shairport applique le volume de
    session AirPlay (pyatv impose −20,1 dB initial + son propre
    volume logiciel → niveau mesuré faible, attendu) ; le sink-input
    shairport porte son volume (~81 %). Un vrai client envoie son
    volume. **Décision de conception phase 1** : garder le volume
    AirPlay actif par défaut (le slider iPhone fonctionne), mais
    exposer `airplay_ignore_volume` pour que le volume piondes reste
    la seule référence.
  - **CPU** : négligeable (0,2 % moyen du processus en stream sur
    Pi 4). **mDNS/avahi** : annonce `_raop._tcp` vérifiée depuis le
    réseau. Ports sans conflit avec notre SSDP/UNDOK (5353 vs 1900).
  - Reste en suspens : validation avec un vrai appareil Apple (aucun
    iPhone disponible — un appareil Android avec app AirPlay peut
    jouer ce rôle plus tard) ; build armhf (Pi 2) à faire à
    l'intégration avec les mêmes flags.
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
