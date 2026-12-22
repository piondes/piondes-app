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
- **Phase 1 — AirPlay complet : IMPLÉMENTÉE (validée sur Pi 2 armhf
  et Pi 4 aarch64, 22/12)** : manager `sources/airplay.rs`
  (subprocess `-o pipewire`, watcher 2 s : maintien avec backoff 5 s,
  détection de session par sink-input `media.name = "shairport-sync"`,
  hook d'exclusivité), config (`airplay_enabled` off par défaut,
  `airplay_device_name` vide = hostname, `airplay_binary` nu = PATH),
  `GET/PUT /api/airplay` + `/api/sources` (codes i18n `airplay_*`),
  vue front `AirPlayView.vue` (interrupteur, nom, état en direct),
  route `/airplay`, i18n FR/EN, Swagger. Playbooks Ansible : paquets
  (build-deps + avahi-daemon), build 5.9 avec les flags de la phase 0
  (**`--without-ffmpeg` obligatoire** — le défaut 5.x exige
  libavutil), install `/usr/local/bin` (prioritaire sur le binaire
  du paquet apt, qui n'a pas le backend PipeWire), désactivation de
  l'unité du paquet. Validations réelles : activation API → processus
  piloté par piondes, annonce `_raop._tcp` (pyatv découvre), stream
  pyatv → `streaming: true` + code `airplay_streaming` ; exclusivité
  dans les deux sens (radio lancée coupe la session — processus
  relancé ; session AirPlay coupe la radio) ; arrêt propre. 140
  tests serveur, clippy 0, front type-check/lint/build OK. Note :
  un Pi bi-interface (eth+wifi) annonce ses deux IP sous le même nom
  — sans effet fonctionnel pour l'instant, à surveiller.
- **Phase 2 — robustesse : FAITE (23/12)** :
  - **Relance sur crash réparée** : le watcher testait la présence
    du handle dans le slot, pas la vie du processus — un `kill -9`
    externe laissait un zombie et aucune relance. `child_alive()`
    fait maintenant un `try_wait()` (qui récolte aussi le zombie) et
    vide le slot à la mort. Validé en réel : kill -9 → processus
    relancé (PID neuf, état propre), `running` honnête.
  - **`/api/tools`** : shairport-sync listé avec les autres outils
    (chemin configuré, disponibilité) — 6 outils.
  - **Front périmé corrigé** : les libellés `home.labels.airplay` de
    la phase 1 n'étaient pas dans le front embarqué des binaires de
    test (build antérieur) — rebuildez (front puis serveur) si une
    clé i18n s'affiche brute ; la PWA peut aussi servir l'ancien
    shell en cache (rafraîchir une à deux fois).
  - **Validation client réel** : faite par l'utilisateur avec un
    appareil Apple — le pipeline complet est confirmé en conditions
    réelles.
  - Restent au fil de l'eau : exclusivité AirPlay↔Spotify en lecture
    (mécanisme partagé avec Bluetooth via `pause_if_playing`, à
    valider à l'usage) ; nom de l'appareil streamant à l'IHM
    (exigerait le support metadata → FFmpeg au build, écarté pour
    l'instant).
- **Phase 3 — finitions : FAITE (23/12)** :
  - **UNDOK** : AirPlay est un mode à part entière (clé 4, id
    « AirPlay », modetype 1) dans `validModes` — l'app liste cinq
    sources et le sélectionner bascule `active_source` (round-trip
    SET/GET validé sur moodesalon). La veille coupe aussi une
    session AirPlay. Le mode MP reste le port du Bluetooth.
  - **Doc** : bullet AirPlay dans les Features (README EN/FR), ligne
    du tableau comparatif (« oui (shairport-sync) / — »), carte
    AirPlay + tableau sur le site web.
  - **Playbooks** : validés par l'utilisateur sur un Pi réel.
  - Reste : release **0.5.0** (après merge de la PR), MCP tool
    optionnel et doc NQPTP/AirPlay 2 en suspens.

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
