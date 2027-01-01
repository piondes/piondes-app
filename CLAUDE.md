# CLAUDE.md — PiOndes

Dépôt : https://github.com/piondes/piondes-app — guide d'installation : `INSTALL_FR.md`

## Vue d'ensemble

Application web à installer sur un Raspberry Pi sous Raspberry Pi OS Lite Trixie (Pi 2 : 32 bits ; Pi 3/4/5 : 64 bits) qui transforme le Pi en plateforme radio et streaming multi-sources :

- **Radio DAB+** via un dongle RTL-SDR (RTL2832U) et `welle-cli` (welle.io) ;
- **Radio FM** (87,5–108 MHz) avec le même dongle RTL-SDR : `rtl_fm` capture le multiplex brut, le serveur décode l'audio (stéréo maison en Rust pur) et `redsea` (optionnel, **installable depuis la vue FM** — release `redsea-v*` du dépôt) décode le RDS ;
- **Radio internet** : import de playlists VLC (XSPF) ou M3U depuis une URL, favoris persistés, lecture des flux par mpv ;
- **Spotify Connect** via **Soloist**, le client headless officiel de Spotify ;
- **Point d'accès Bluetooth** : le Pi se comporte comme une enceinte A2DP (téléphones qui s'y connectent et streament leur audio) ;
- **Multiroom Snapcast** : le Pi rejoint un snapserver existant (snapclient, avec démarrage automatique au boot optionnel : hôte configuré ou découverte mDNS), peut partager ses propres sources (DAB+, Spotify, Bluetooth, radio internet) dans le multiroom et peut aussi lancer son propre snapserver local (les autres pièces s'y raccordent) ; un flux reçu du snapserver coupe les autres sources.

Serveur : une seule application **Rust** (axum) qui sert l'API, orchestre les sources audio et délivre le front.
Client : application web **Vue 3 + TypeScript + Tailwind CSS** (Vite).

## Matériel et OS cibles

- Tous les Raspberry Pi du Pi 2 au Pi 5 — Pi 2 : Raspberry Pi OS Lite Trixie 32 bits (armhf) ; Pi 3/4/5 : Raspberry Pi OS Lite Trixie 64 bits (aarch64), Debian 13. Pi 1 / Zero (armv6) non supportés.
- Dongle RTL-SDR RTL2832U pour le DAB+.
- DAC I2S de type HAT (HiFiBerry DAC+/DAC2, IQaudio, etc.), activé via overlay device-tree.
- Pile audio : **PipeWire + WirePlumber** (défaut sur Trixie). Tous les flux audio passent par PipeWire ; l'ALSA du DAC est exposé via `pipewire-alsa`.
- Nécessite `welle-cli`, `soloist`, `snapclient`, `snapserver`, `bluez`, `mpv` (installés par le script d'installation, voir plus bas).

## Architecture

```
+------------------------------- Backend Rust (axum) -------------------------------+
|  API REST + WebSocket (événements temps réel : now-playing, état des sources)     |
|  Orchestration :                                                                 |
|   - DAB+       : subprocess welle-cli (scan via son API HTTP /mux.json,           |
|                  lecture ALSA ou flux FLAC/MP3 de son serveur HTTP embarqué)      |
|   - Spotify    : proxy WebSocket vers l'API locale de Soloist                     |
|   - Bluetooth   : contrôle BlueZ (pairing, visibilité) via D-Bus ; l'audio         |
|                  A2DP est capté par PipeWire directement                          |
|   - Snapcast    : gestion de snapclient (config + restart) ; en mode « partage », |
|                  le monitor d'un sink virtuel PipeWire est poussé vers la source   |
|                  TCP du snapserver distant ; snapserver local lancé par piondes    |
|                  (config générée à côté de celle de piondes)                      |
|  Volume : par source et global, via PipeWire (pw-cli/pactl)                        |
+-------------------------------------|----------------------------------------------+
                                      | sert les assets statiques du front
+-------------------------------------v----------------------------------------------+
|  Front Vue 3 + TS + Tailwind (build Vite, embarqué dans le binaire ou servi        |
|  depuis un dossier statique)                                                       |
+------------------------------------------------------------------------------------+

                         ┌──────────── PipeWire ────────────┐
   Soloist ─────────────>│                                    │
   Bluetooth A2DP ──────>│   DAC I2S (sortie matérielle)      │
   welle-cli ─ ALSA ────>│   sink virtuel « multiroom »       │── monitor ──> snapserver (TCP)
   snapclient ─────────>│                                    │
                         └────────────────────────────────────┘
```

### Modes de diffusion (configurables dans l'UI)

1. **Local** : toutes les sources jouent sur le DAC du Pi. Le snapclient peut tourner en parallèle pour écouter le multiroom existant.
2. **Multiroom — client** : le Pi joint un snapserver distant ; l'audio du multiroom sort sur le DAC.
3. **Multiroom — partage** : les sources du Pi sont routées vers le sink virtuel « multiroom » dont le monitor est poussé (PCM sur TCP) vers la source TCP du snapserver (distant ou local), pour diffusion dans toutes les pièces.
4. **Multiroom — serveur local** : piondes lance le snapserver du Pi (`/api/multiroom/server`) avec une configuration générée (source TCP du partage + flux sur le port snapserver) ; les snapclients des autres pièces s'y raccordent. Sans adresse configurée, le partage se branche automatiquement au serveur local.

Une seule source « logique » active à la fois dans l'UI (DAB+, radio internet, Spotify ou Bluetooth), même si techniquement PipeWire autorise le mixage. **C'est appliqué par le backend** (`api::stop_other_sources`, appelé par les handlers de démarrage/lecture de chaque source) : un ordre de lecture Spotify arrête les lecteurs radio (DAB+ et internet) ; une lecture radio met Spotify **en pause** (reprisable) et arrête l'autre radio. **Côté Spotify, le déclencheur principal n'est pas notre API** : c'est Spotify Connect (lance une lecture depuis l'app Spotify). Le listener WebSocket de Soloist détecte la transition vers « playing » (`SpotifyManager::set_playback_started_hook`, câblé dans `main.rs` avant l'autostart) et coupe les radios de la même façon. L'état des sources doit refléter ce qui est réellement joué, obtenu en interrogeant les processus et API sous-jacents, jamais seulement l'état interne de l'application.

**UX DAB+** : le canal DAB+ est un détail d'implémentation, jamais exposé dans l'UI. L'utilisateur choisit une station (favoris + résultats du dernier scan, une seule liste) ; l'accord du canal et sa commutation lors d'un changement de station sont transparents, gérés par le backend (`POST /api/dab/play` avec le canal cible).

**Compatibilité UNDOK (FSAPI)** : le serveur expose un second listener HTTP (`src/fsapi/`, port `fsapi_port`, 80 par défaut car l'app Android UNDOK ne permet de configurer que l'IP) qui imite le protocole FSAPI des radios Frontier Silicon : UNDOK découvre le Pi par SSDP (urn `...undok:fsapi:1`, header `SPEAKER-NAME` = **nom d'hôte de la machine**, `fsapi::hostname()`) et le pilote comme une SmartRadio. Protocole (validé par le spike `spike/undok-stub`, branche `spike/undok-fsapi` — cahier des charges dans son README) : réponses XML au root `<fsapiResponse>`, valeurs typées (`u8`/`u32`/`c8_array`), items de liste à champs nommés + **`<listend/>` obligatoire**, auth par `?pin=` sur chaque requête (403 si faux), `GET_NOTIFIES` en long-polling (25 s puis `FS_TIMEOUT`, notifications `<notify node=…>` alimentées par la pompe d'événements). Mapping : modes = sources (IR=radio internet, Spotify, DAB, MP=Bluetooth), volume = volume global (0-100), presets = favoris de la source active (DAB+/radio internet), `play.info.*` = métadonnées de la source active, `SET sys.power=0` coupe toutes les sources. `/dd.xml` répond 404 (une réponse UPnP valide détourne l'app). Config : `fsapi_enabled`, `fsapi_port`, `fsapi_pin` (masqué dans l'API HTTP comme la clé Soloist). Port 80 en service utilisateur : sysctl `ip_unprivileged_port_start=79` posé par install.sh ; si le bind échoue, le serveur continue sans FSAPI (erreur loggée).

## Stack technique

### Backend (Rust)

- Édition 2021, Rust stable. Framework : **axum** + **tokio**.
- Sérialisation `serde` / `serde_json`, erreurs `thiserror`, logs `tracing` (+ `tracing-subscriber`).
- Interactions subprocess : `tokio::process`. Ne jamais bloquer l'async runtime (utiliser `spawn_blocking` pour les appels bloquants).
- D-Bus (BlueZ) : `zbus`. WebSockets sortants (Soloist) : `tokio-tungstenite`.
- Le front buildé est servi par le backend ; utiliser `rust-embed` (embarqué) ou un dossier statique selon le profil de build.

### Frontend (Vue 3 + TypeScript + Tailwind CSS)

- Vite, `<script setup>`, API Composition uniquement.
- État : **Pinia**. Routage : **vue-router**.
- Tailwind CSS (pas de classes utilitaires maison qui dupliquent Tailwind).
- Communication temps réel : un seul client WebSocket vers le backend (now-playing, changements d'état), reconnecté automatiquement avec backoff.
- **Internationalisation** (vue-i18n) : l'interface est bilingue **français/anglais**. Catalogues : `web/src/i18n/fr.ts` et `en.ts` — **toute nouvelle chaîne doit être ajoutée aux deux catalogues** (`en.ts` est vérifié par `satisfies typeof fr` : une clé manquante casse le type-check de `npm run build`). Le choix de langue est persisté dans le navigateur (`localStorage`, clé `piondes.locale`) ; à défaut, la langue du navigateur décide (fr* → fr, sinon en). Sélecteur FR/EN dans l'en-tête (`App.vue`). Les **détails d'état des sources** (page d'accueil) ne transportent pas de texte français du backend : `SourceStatus` expose un `code` stable + `params` (`SourceStatus::coded`), le front traduit via la section `source.` du catalogue (repli sur `detail` brut si le code manque). Toute nouvelle branche d'état d'une source doit donc définir son code i18n **dans les deux catalogues**. Les autres chaînes du backend (erreurs API, détails des vues dédiées) restent en français côté serveur.

## Structure du dépôt (cible)

```
.
├── CLAUDE.md
├── server/            # Backend Rust
│   ├── Cargo.toml     # binaire unique + modules par domaine (audio, dab, spotify, bt, snapcast, api)
│   └── src/
│       ├── main.rs
│       ├── api/       # routes REST + WebSocket
│       ├── sources/   # un module par source : dab/, radio/, spotify/, bluetooth/, snapcast/
│       ├── audio/     # PipeWire : volume, sinks, routage
│       └── config/     # configuration persistante (TOML/JSON dans /etc ou ~/.config)
├── web/               # Front Vue 3 + TS + Tailwind
│   ├── package.json
│   ├── src/
│   │   ├── views/
│   │   ├── components/
│   │   ├── stores/    # Pinia
│   │   ├── composables/
│   │   └── api/       # clients HTTP + WebSocket typés
└── install/           # script d'installation sur le Pi, unités systemd, overlays DT
```

## Intégrations externes et contraintes

- **welle-cli** (welle.io) : décode le DAB+ depuis un RTL-SDR. Implémentation retenue (voir `server/src/sources/dab/`) : un processus `welle-cli -c <canal> -w <port>` persistant possède le dongle, décode la FIC (liste des services) en continu et ne décode un programme qu'à la demande via son flux `/mp3/<SID>`. La lecture consomme ce flux par un lecteur externe (mpv par défaut, configurable via `media_player_path`, partagé avec la radio internet) qui sort vers PipeWire. Métadonnées : `/mux.json` (services, DLS, SNR, synchronisation), changement de canal par `POST /channel`. Le backend fournit aussi : le scan de toute la bande III (5A–13F) en tâche de fond avec progression (`/api/dab/scan`) et les radios favorites persistées en configuration (`/api/dab/favorites`, protégées contre l'écrasement par `PUT /api/config`). Le serveur s'arrête proprement sur SIGTERM/SIGINT en tuant ses processus enfants (sinon welle-cli garde le dongle en orphelin). Un arrêt **brutal** (SIGKILL) ne peut pas être intercepté : au démarrage suivant, `stale::kill_stale_processes` scanne `/proc` et tue les orphelins d'une exécution précédente — binaire Soloist configuré (verrou du data dir), binaire welle-cli (dongle RTL-SDR), binaires snapcast (client et serveur, reconnus par chemin exact ou nom nu), lecteur avec les arguments exacts de piondes (`--no-video --really-quiet`, jamais un mpv d'une autre utilisation), **mpv de la source Cast** (sans `--really-quiet` : reconnu par `--ytdl=no` + socket IPC `cast-*`) et **daemon vibecast** (reconnu par `--data-dir <config>/cast` — un orphelin garde sinon les ports fixes 8009/8008/8443) ; SIGTERM puis SIGKILL. Documentation : https://github.com/AlbrechtL/welle.io (docs/user-guide/welle-cli.md).
- **rtl_fm + DSP FM maison + redsea** (radio FM, cf. `server/src/sources/fm/` et `plans/FM_RADIO_PLAN.md`) : un processus `rtl_fm -f <freq>M -s 171k -` persistant possède le dongle (le même que le DAB+ : **exclusivité via le coordinateur**, jamais de spawn hors `SourceOp`) et sort le **multiplex brut** en s16 LE à 171 kHz — **pas de `-M wbfm`** (mono, détruit pilote stéréo et RDS). Un thread « pump » (std, bloquant : ~171 000 éch./s de FIR n'ont rien à faire dans le runtime async) duplique le MPX vers `redsea` (RDS JSON Lines, `--input mpx -r 171k`, **optionnel** — sans lui la FM marche sans métadonnées, badge IHM ; redsea n'est **plus embarqué/compilé** dans l'image ni les playbooks : le workflow `.github/workflows/redsea.yml` le cross-compile (aarch64/armv7/x86_64, liquid-dsp/fec/fftw liés statiquement, seule libsndfile1 requise au runtime) et le publie en release `redsea-v*` ; le module `server/src/sources/fm/install.rs` + le bouton de la vue FM (`POST /api/fm/redsea/install`) le téléchargent vers `~/.local/bin` sans root et posent `fm_redsea_path`) et vers `dsp::FmDecoder` (FIR 15 kHz, PLL pilote 19 kHz, démod DSB-SC 2·sin(2φ), matrice L/R avec fondu mono/stéréo hystérésis, rééchantillonnage 48 kHz, désaccentuation 50/75 µs par canal) dont la sortie s16 alimente `pw-play` sur stdin. Pièges : le drapeau `alive` du pump est le seul signal de mort (statut recousu à la lecture, leçon PROC-02) ; rtl_fm est **tué** par le manager et le pump tue ce qui reste (lecteur mort en premier = dongle libéré) ; le contrôle post-lancement ~400 ms distingue dongle absent/occupé (503 honnête `RtlFmExited`) ; rtl_power (scan/seek) prend le dongle → la réception s'arrête pendant le balayage, cherché comme **jumeau de rtl_fm** (même répertoire) ; RDS dans un Arc<Mutex std> partagé avec le thread de lecture. Le fondu `blend` publie `stereo` (badge IHM), `fm_force_mono` (config, diagnostic) force le mono.

- **vibecast + joueur audio** (source Cast, cf. `server/src/sources/cast/` et `plans/CAST_PLAN.md`) : vibecast (MIT, Rust pur) est un daemon externe qui tient tout le protocole Google Cast (CastV2 TLS, auth de device, apps YouTube/Prime…, mDNS `_googlecast._tcp`) ; piondes n'implémente **aucun** protocole Cast, il est le **joueur** du pont WebSocket de vibecast (`ws://127.0.0.1:<cast_player_port>/player`, enregistrement **audio-only** : `audioCodecs` sans vidéo ni DRM). Architecture : une seule boucle `watch()` (main.rs) maintient le daemon (ProcessSupervisor, relance sur crash, arrêt si `cast_enabled=false`) puis connecte le pont (reconnexion auto) ; le `load` d'un sender → `mpv` (`--no-video` + durcissement, en-têtes du flux via `--http-header-fields`) : IPC **persistant** par lecture (`observe_property` time-pos/duration/pause/eof-reached), chaque commande bornée à 1,5 s (un mpv bloqué ne fige jamais le pont — P8) ; le volume Cast pilote le **volume global PiOndes** (décision S2.5 de `plans/CAST_HARDENING_PLAN.md` : `config.volume` + sink comme FSAPI/MCP, rafales regroupées 100 ms ; le pont ne permet pas de remonter le volume au sender — limite dans CAST_PLAN §21) vers le sink par défaut (donc DSP + multiroom), hook `streaming_started` → `coordinateur.notify_active(Cast)` (exclusivité bidirectionnelle : `stop_others` coupe le cast par `stop_playback` = mpv tué + rapport IDLE différé au tick suivant, le daemon reste castable). Rapports d'état (`PLAYING/PAUSED/IDLE` + position réelle observée, sans I/O) chaque seconde — le sender (Chrome/Android) affiche la progression ; arrêts externes = `pending_idle` (le rapport part au tick suivant). **Certificats de device** : l'auth Cast exige une identité signée par Google que vibecast ne contient pas — bundle `certs.json` multi-fenêtres (identité AirReceiver, cf. `plans/CAST_CERTS.md`), **entrée utilisateur** importée par `POST /api/cast/certs` (validée : clés `cpu/ica/certs[]`, écrite 0600 dans `<config_dir>/cast/`, x509-parser lit la fin de couverture pour l'IHM), jamais embarquée ni commitée. vibecast s'installe depuis l'IHM (`POST /api/cast/install`, module `cast/install.rs`, release `vibecast-v*` du workflow `vibecast.yml`, aarch64/armv7/x86_64 — les releases officielles n'ont pas armv7) ; **intégrité épinglée** : les empreintes SHA-256 des trois tarballs de `VIBECAST_VERSION` vivent dans `cast/install.rs` (`VIBECAST_SHA256`) et l'installation refuse tout tarball divergent — quand `VIBECAST_VERSION` change, publier la release puis reporter version **et** empreintes dans le même commit (test `workflow_default_version_matches_constant` garde le défaut du workflow synchronisé). Pièges : le pont est **localhost uniquement** (le port Cast, lui, doit rester joignable du LAN) ; un `load` sans flux → rapport `error` LOAD_FAILED ; vibecast **refuse de démarrer** sans certs.json (le statut l'expose : absent/expiré/couvert jusqu'au) — la boucle `watch()` ne le lance donc pas tant que le bundle est absent/expiré. **Réglages du récepteur (patch dmr11, exposés par `PUT /api/cast` et l'IHM Cast)** : `cast_sender_grace_secs` (défaut 10) et `cast_media_grace_secs` (défaut 120, apps média/podcast — le téléphone qui coupe son Wi-Fi n'arrête plus la lecture) sont passés au daemon via `--sender-grace-secs/--media-grace-secs` ; `cast_dmr_app_ids` (ids de 8 hex majuscules, validés API + démarrage) via `--dmr-app-ids` ; `cast_alias_enabled` (défaut true) pilote `--no-alias` (l'alias « {nom} speaker » est l'entrée « profil complet » qui rend le Pi visible des apps filtrant les enceintes — Radio France ; les deux entrées pointent la même lecture). Ports Cast fixes 8009/8008/8443 : **à ouvrir sur le LAN** (le pont joueur reste localhost). Une modification relance le daemon (`apply()`), et les crashs répétés suivent un backoff exponentiel 5 s → 60 s (remis à zéro par `apply()` ou 30 s de vie) ; mpv tourne durci (`--ytdl=no --no-config --audio-display=no --network-timeout=15`, args construits par `mpv_args()`, socket IPC dans `$XDG_RUNTIME_DIR/piondes/` 0700) ; les tests du module cast s'isolent par répertoire unique (`isolated_dir`) : ne jamais faire écrire `certs.json` dans un `cast/` partagé entre tests parallèles ; FSAPI/UNDOK : Cast est porté par le mode MP comme AirPlay.
- **Soloist** (https://github.com/spotify/soloist) : client Spotify Connect officiel headless. **Le binaire n'est pas redistribuable** (terms Spotify : « Do not redistribute Spotify Soloist archives or binaries directly » ; de plus chaque build expire 90 jours après sa construction, exit code 10) : il n'est PAS embarqué dans l'image SD — l'interface le télécharge en un clic depuis la page Spotify (POST /api/spotify/soloist/install, bannière quand le binaire est absent : codes source `soloist_not_installed` / `soloist_expired`) vers `~/.local/bin/soloist` sans root et met à jour `soloist_path`, install.sh/playbook l'installant pour leur part en root dans /usr/local/bin. Au démarrage, un build expiré (exit code 10) est re-téléchargé et relancé **une seule fois** (sinon `SpotifyError::Expired`, statut `soloist_expired` dans `GET /api/sources`). Compte Spotify for Developers + compte Premium requis pour la clé d'API (propre à chaque compte). Implémentation (voir `server/src/sources/spotify/`) : le backend lance `soloist -n <nom> --ws 127.0.0.1:<port> --api-key <clé> [-i volume initial] [-D/-C/--cache-size/--audio-device]`, maintient une connexion WebSocket persistante à son API (événements `auth_state`, `playback_state`, granulaires) et envoie les commandes de transport via des connexions ponctuelles. **Soloist démarre automatiquement au boot du serveur si son binaire existe** (tâche détachée : le serveur HTTP écoute immédiatement ; échec non bloquant, loggué en WARN). Tous les paramètres sont configurables dans l'UI (`soloist_*` dans la configuration) ; la clé d'API est un secret : jamais committée, **masquée par l'API REST** (`***masqué***` soumis = inchangée, chaîne vide = effacée). Ne jamais committer le credential ni le binaire dans le dépôt.
- **Snapcast** (https://github.com/badaix/snapcast) — **mode « client » implémenté** (voir `server/src/sources/snapcast/`) : le backend lance `snapclient tcp://<hôte>:<port> [--latency <ms>]` (chemin `snapclient_path`, hôte `snapserver_host`, port `snapserver_port` — persistés). Sans TTY, snapclient ne loggue rien : **toujours passer `--logsink stderr`**, le watcher lit ses lignes pour maintenir l'état réel (« Connected to » / « Failed to connect »). POST `/api/multiroom` = (re)joindre avec les réglages courants (redémarre le client), DELETE = quitter. **Démarrage automatique configurable** (`multiroom_autostart`, persisté, défaut « off ») : « host » rejoint `snapserver_host` au lancement de piondes, « mdns » cherche un snapserver sur le réseau via mDNS (`_snapcast._tcp`, crate `mdns-sd`, IPv4 de préférence, réessai toutes les 30 s tant que rien n'est trouvé ; un lancement ou un arrêt manuel annule la recherche). snapclient reste couvert par le nettoyage des orphelins (`stale.rs`). **Réception d'un flux** : connecté mais inactif, snapclient émet `No chunks available` chaque seconde sur stderr ; quand le serveur diffuse, ces lignes cessent — un silence > 2,6 s = flux reçu (`MultiroomStatus.receiving`, front montant : le hook `set_stream_started_hook`, câblé dans `main.rs`, coupe les autres sources ; **supprimé si le partage est actif** — le flux serait notre propre écho poussé au serveur). Réglages dans l'UI : adresse, port, latence. Le **mode « partage » est implémenté** : `POST /api/multiroom/sharing {enabled}` route toutes les sources locales vers un sink virtuel `piondes_multiroom` (`pactl load-module module-null-sink`, qui devient le sink par défaut) dont le monitor est capté par `parec` (48 kHz s16 stéréo) et poussé en PCM vers la source TCP du snapserver (`snapserver_share_port`, défaut 4953) avec reconnexion automatique. **Le snapserver distant doit déclarer une source TCP en mode serveur** : `tcp://0.0.0.0:4953?name=PiOndes&mode=server&sampleformat=48000:16:2&codec=pcm` (fichier de config snapserver, section `[stream]` — l'option CLI `--stream` est ignorée par snapserver 0.34). Robustesse : le sink virtuel résiduel d'un crash est déchargé avant toute activation ; l'arrêt gracieux coupe le partage et restaure le sink matériel (PipeWire re-sélectionne aussi un défaut quand le sink disparaît). État dans `GET /api/multiroom` (champ `sharing`, purement runtime : **aucun autostart au boot**, l'IHM pilote les lancements ; `multiroom_sharing` a été retiré de la configuration). Le snapclient est lancé avec `--player <snapclient_player>` (défaut **pipewire** : lecteur natif PipeWire — le défaut alsa de snapclient pose des soucis de buffers sur certains systèmes et n'intègre pas le volume) et **ciblé sur le DAC matériel** via `PIPEWIRE_PROPS=target.object=<sink>` : le nœud Snapcast ne suit PAS le sink par défaut, sinon l'audio multiroom tomberait dans le sink virtuel du mode partage et rebouclerait vers le snapserver (le client est redémarré à l'activation du partage pour appliquer la cible). Le pilotage JSON-RPC du snapserver (groupes/volumes, port 1705) reste à venir.
- **BlueZ + PipeWire** : le Pi est une *sink* A2DP (le téléphone s'y connecte comme à une enceinte ; l'appairage est accepté sans confirmation — agent `NoInputNoOutput`, `BluetoothManager` dans `server/src/sources/bluetooth/`). Contrôle BlueZ via D-Bus (zbus, bus système) : nom de l'enceinte (`Alias`), visibilité (`Discoverable`), appairage (`Pairable`) — persistés en configuration et réappliqués au démarrage ; appareils connus (connecté, appairé, confiance) avec déconnexion, trust et oubli. **Allumage** : un Pi headless démarre souvent avec l'adaptateur éteint — BlueZ refuse alors `Discoverable` avec `org.bluez.Error.Failed: Not Powered`. `ensure_powered` allume l'adaptateur (s'il est éteint) avant d'appliquer les réglages, au démarrage comme sur `POST /api/bluetooth/settings` ; l'état `powered` est exposé dans le statut. Côté système, `install/install.sh` règle `AutoEnable=true` dans `/etc/bluetooth/main.conf` (allumage au boot du service bluetooth). **Pi headless** : WirePlumber ne démarre son monitor BlueZ que si le seat logind est « active » (session console/graphique) ; en SSH l'état reste « online », aucun endpoint A2DP n'est enregistré et les téléphones sont rejetés à l'appairage — `install/install.sh` pose `~/.config/wireplumber/wireplumber.conf.d/50-bluez.conf` (désactive `monitor.bluez.seat-monitoring` + `bluez5.enable-hfphsp = false`, pas de profil casque). Le bit Rendering du CoD (`bluetoothctl show` → Class `0x…4…428`) est l'indicateur d'endpoints enregistrés. L'ObjectManager de BlueZ est à la racine `/` du bus, l'AgentManager1 à `/org/bluez`. Le watcher D-Bus rafraîchit l'état sur les signaux (Device1, Adapter1, ajouts/retraits) et détecte le démarrage d'un streaming par la transition du transport A2DP (`MediaTransport1.State` → `active`, codec exposé). L'audio et les codecs haute qualité (SBC/AAC/aptX/LDAC selon le matériel) sont négociés par PipeWire/WirePlumber (`libspa-0.2-bluetooth`, installé par le script) sans code spécifique côté backend. Exclusivité : un streaming Bluetooth démarre → les autres sources sont coupées (hook `streaming_started` câblé dans `main.rs`) ; une autre source démarre → les appareils Bluetooth connectés sont déconnectés (`stop_playback`, le téléphone reprend d'un tap).
- **Radio internet** (voir `server/src/sources/radio/`) : import d'une playlist par URL **ou par téléversement d'un fichier local** (le front lit le fichier et poste son contenu dans `content`) — XSPF (« export VLC », parsing via `roxmltree`, locations percent-décodées) ou M3U/M3U8 (`#EXTINF`), seules les URLs http(s) sont retenues. Les stations importées sont fusionnées (dédupliquées par URL) et **persistées en configuration** (`radio_stations`), avec favoris (`favorite`) — tout survit aux redémarrages. La lecture lance mpv (`media_player_path`, `--no-video`) sur l'URL du flux, vers PipeWire. Routes : `GET /api/radio`, `GET/POST/DELETE /api/radio/stations` (liste / import / suppression), `POST /api/radio/favorite`, `POST/DELETE /api/radio/play`. Note : certains portails (ex. fluxradios.com) servent du HTML bot-protégé — utiliser le lien direct du fichier (souvent sur Dropbox, `dl=1` pour forcer le téléchargement).
- **camillaDSP** (https://github.com/HEnquist/camilladsp, GPLv3/MPL2 — redistribuable) : **moteur DSP avancé optionnel** (backend PipeWire natif, stable depuis camillaDSP v4.0). **Non installé par l'image ni les playbooks** : bouton « Installer camillaDSP » de la vue DSP (release `camilladsp-v*` du dépôt piondes, cf. le workflow camilladsp.yml — les 3 arches, dont armv7 : le Pi 2 a maintenant le moteur) → `~/.local/bin`, sans root. Non installé ≠ erreur : le moteur interne reste le défaut (`dsp_engine = "internal"`).
- **camillaDSP — publication et installation sans root** : le workflow `.github/workflows/camilladsp.yml` (workflow_dispatch, version en entrée) compile l'amont `HEnquist/camilladsp` avec `cargo build --release --features pipewire-backend` pour aarch64/armv7/x86_64 — l'amont **ne fournit pas de prébuilt pipewire armv7** (Pi 2) — dans un container `debian:trixie` avec multiarch (`libpipewire-0.3-dev:<arch>` : Debian héberge armhf/arm64 sur son miroir principal, pas besoin de qemu), et publie les tarballs dans la release `camilladsp-v<version>` du dépôt piondes. Installation IHM sans root : `POST /api/dsp/camilla/install` (`dsp/install.rs`, même schéma durci que Soloist : seul le membre `camilladsp` du tar.gz est extrait, tmp+renommage atomique 0755) vers `~/.local/bin/camilladsp`, met à jour `camilladsp_path` — la version est épinglée dans `install::CAMILLADSP_VERSION` (à bump en même temps que le workflow publie une nouvelle release).
- **Égaliseur DSP — deux moteurs** (`dsp_engine`, cf. `server/src/dsp/`) : « internal » (défaut, `dsp/mod.rs`) et « camilladsp » (`dsp/camilla.rs`). Mêmes données (`dsp_bands`, `dsp_preamp`, IR WAV, presets, import APO — voir `server/src/dsp/mod.rs` : `DspBand`, presets intégrés, `parse_apo`). **Moteur interne** : sink virtuel `piondes_dsp` par fragment `pipewire.conf.d` (`module-filter-chain`, biquads `bq_*` + convolver intégrés) ; chaque changement écrit le fragment et redémarre la session PipeWire (~3 s de coupure, remise en route orchestrée : soloist, snapclient, partage). **Moteur camillaDSP** : sink virtuel d'entrée `piondes_camilla_in` chargé **à l'exécution** (`pactl load-module module-null-sink`, aucun restart), processus enfant `camilladsp <config.yml> -a 127.0.0.1 -p <camilladsp_ws_port>` (le fichier de config est un argument POSITIONNEL, `-c` = check-and-exit !), configuré par `config_yaml()` (bandes → Biquad, préampli → Gain, IR → Conv Wav par canal). Routage : lecture `autoconnect_to` = cible par nom (OK côté lecture) ; **la capture ne résout ni nom ni serial** (issue camilladsp #520) : le câblage monitor → `camilladsp-capture` est posé explicitement par `pw-link`, et les liens WirePlumber vers la source par défaut (micro) sont retirés — **tout changement de la chaîne ou du routage doit re-vérifier ce câblage** (`wire_capture`). Changements **à chaud** via l'API WebSocket (`SetConfig`, réponses `{"<cmd>":{"result":"Ok","value":…}}`) : aucun restart, aucune coupure, aucune relance de source. API : `PUT /api/dsp` (champ `engine`), statut étendu (`engine`, `camilla.running/state/version`). Multiroom : la cible devient le sink `piondes_multiroom` en mode partage (SetConfig à chaud). Arrêt : le processus est un enfant de piondes (tué au shutdown, sink déchargé) ; orphelins couverts par `stale.rs` (marqueur : config `<dir>/camilladsp/camilladsp.yml` en argument `-c`... positionnel).
- **DSP avancé — quatre ajouts sur le moteur camillaDSP** (cf. `server/src/dsp/camilla.rs`, `dsp/autoeq.rs`, `dsp/spectrum.rs`, routes dans `api/dsp.rs`) : (1) **mesures** — `GetCaptureSignalRms/Peak`, `GetClippedSamples`, `GetProcessingLoad` scrutés par une tâche de fond (`spawn_meters_task`, 300 ms quand le processus tourne, les 4 commandes sur UNE connexion `ws_batch`), servies dans `camilla.meters` du statut : un GET /api/dsp n'émet aucune requête WebSocket ; reset par `POST /api/dsp/camilla/reset-clipping`. (2) **AutoEq** — proxy `GET /api/dsp/autoeq/search|profile` vers l'API Git du dépôt `jaakkopasanen/AutoEq` : trees **pinnés** (SHAs immuables dans `SOURCES`), cache disque 24 h dans `~/.cache/piondes/autoeq/` (rate limit GitHub 60 req/h non auth) ; les entrées de premier niveau sont des sous-arbres par casque, le profil = blob `ParametricEQ.txt` dedans, réutilise l'import APO (`parse_apo`), zéro nouveau parseur côté front. (3) **YAML avancé** — `dsp_advanced_mode` (config, défaut false) : `PUT /api/dsp/camilla/config` valide par `ValidateConfig` (**pas** `ValidateConfigJson`, qui attend du JSON) puis applique à chaud ; en mode avancé `PUT /api/dsp` avec bands/preamp/ir et l'application de preset sont refusés (400), et au démarrage le fichier `camilladsp.yml` existant est utilisé **tel quel** (`activate_existing`, repli sur la génération si absent) ; `POST /api/dsp/camilla/release` régénère depuis les bandes. Le front (vue DSP) : poignées drag sur la courbe (fréquence/gain, molette = Q, coupures sans gain), onglets APO/AutoEq/YAML, VU-mètres L/R. (4) **analyseur de spectre** (`dsp/spectrum.rs`, activable) — `dsp_spectrum_enabled` (défaut **false**, aucun processus sinon) : tap **`parec`** (chemin PulseAudio : le flux natif pw-record **atténue ~11 dB** sur les monitors des null-sinks, parec est à gain unitaire — validé au sinus étalon) sur le monitor du sink par défaut (= entrée de la chaîne, tous moteurs, fonctionne DSP coupé), FFT 4096 `rustfft` (Rust pur) fenêtre de Hann, 64 bandes log 20 Hz–20 kHz en dBFS (DC exclu), ~170 ms de tampons de câblage jetés au spawn ; `GET /api/dsp/spectrum` sert le dernier frame (le front poll ~10 Hz — **jamais** le bus WS : son coalesceur à fenêtre de calme 150 ms se réinitialise à chaque événement, 10 fps l'y bloqueraient), `PUT` bascule + persiste, relance automatique du tap s'il meurt, canvas de barres dans la vue DSP.
- **PipeWire + WirePlumber** : PipeWire est une session utilisateur. Le backend doit tourner dans la même session utilisateur que PipeWire : unité systemd `--user` avec `loginctl enable-linger` activé, jamais en service système sous root. Volume et routage pilotés via `pw-cli`/`pactl` (ou `pw-dump` en lecture).
- Udev/rules RTL-SDR : l'utilisateur du service doit avoir accès au dongle (règle udev ou groupe approprié) — traité par le script d'installation.

## Configuration

Persistée côté serveur (pas dans le localStorage du navigateur) — le Pi doit retrouver son état après redémarrage. Emplacement : `PIONDES_CONFIG_PATH` si définie, sinon `$XDG_CONFIG_HOME/piondes/config.toml` (typiquement `~/.config/piondes/config.toml`). Le parsing est tolérant : un champ inconnu (autre version du serveur) ne réinitialise pas la configuration, et les champs manquants prennent les valeurs par défaut (`#[serde(default)]` au niveau struct) — toute évolution du schéma (renommage, nouveau champ) doit rester compatible avec les fichiers existants. Contient notamment : canal/ensemble DAB+ par défaut, favoris et dernier scan DAB+, stations de radio internet importées et leurs favoris, adresse du snapserver, mode de diffusion actif, volumes (global et Soloist), réglages Bluetooth (nom, visibilité), réglages Soloist complets (chemin du binaire, nom d'appareil, clé d'API — stockée en clair dans ce fichier local, jamais renvoyée par l'API).

**Protection de la configuration** (`Config::save`) : avant chaque écrasement, l'ancien fichier est recopié en `<chemin>.bak` (une génération de secours), puis l'écriture est atomique (fichier temporaire + rename). Un fichier illisible au démarrage est signalé en ERROR (pas silencieusement remplacé par les défauts). **Piège connu** : une instance résiduelle issue d'un binaire ancien qui sert encore le port 8080 réécrit la config avec l'ancien schéma et peut amputer des champs récents (c'est ainsi que des favoris DAB+ ont été perdus une fois) — après un rebuild, toujours tuer les instances résiduelles (`pgrep -af piondes`) et ne faire tourner qu'une seule instance par fichier de configuration.

Le backend expose l'état réel des services externes (soloist lancé ? dongle présent ? snapclient connecté ?) via l'API pour que l'UI affiche des diagnostics honnêtes.

**Sémantique de `available`** (`SourceStatus`, liste `GET /api/sources` et menu principal) : « Disponible » = la source est **utilisable** (outil installé), pas « en lecture ». DAB+ est disponible dès que welle-cli est trouvé, multiroom dès qu'un binaire snapcast (client ou serveur) l'est ; Spotify reste disponible seulement lorsque Soloist tourne et est connecté. La détection (`sources::binary_available`) accepte un chemin complet ou un nom nu résolu via le PATH. **`GET /api/tools`** expose cette disponibilité pour chaque outil externe (welle-cli, rtl_fm, redsea, soloist, snapclient, snapserver, mpv, shairport-sync, vibecast) avec le chemin configuré — la vue **Réglages** (`/settings`, lien dans l'en-tête) édite les chemins de ces outils (`welle_cli_path`, `fm_rtl_fm_path`, `fm_redsea_path`, `soloist_path`, `snapclient_path`, `snapserver_path`, `media_player_path` via `PUT /api/config`) et affiche les badges « Installé / Introuvable » recalculés après sauvegarde.

**Réglage de `/boot/firmware/config.txt`** (`server/src/boot_config.rs`, routes `GET/PUT /api/boot-config`, section « DAC et audio du Pi » de la vue Réglages) : PiOndes y gère **uniquement un bloc délimité** (`# --- PiOndes …` / `# --- fin PiOndes ---`) contenant `dtparam=audio=…` et les `dtoverlay=…` du DAC I2S — le reste du fichier est préservé, le bloc est réécrit à chaque application (idempotent) et placé **en fin de fichier** pour que ses lignes priment sur d'éventuelles lignes manuelles. Écriture : directe si le processus peut écrire (root), sinon via le helper root `/usr/local/bin/piondes-boot-config` appelé par `sudo -n` avec une entrée NOPASSWD limitée à ce seul binaire (`/etc/sudoers.d/piondes`, posée par `install/install.sh`, validée par `visudo -cf`) ; le helper sauvegarde `config.txt.piondes-bak` et écrit de façon quasi atomique (fichier temporaire + renommage). Les overlays sont validés (jeu de caractères restreint, pas de retour à la ligne). Surcharge pour les tests : `PIONDES_BOOT_CONFIG` (chemin du fichier) et `PIONDES_BOOT_HELPER`. Les changements ne prennent effet qu'après redémarrage — l'UI l'affiche.

## Conventions

- **Rust** : `cargo fmt` et `cargo clippy` sans warning à chaque commit. Erreurs explicites (`thiserror`), pas de `unwrap()`/`expect()` hors tests. Les modules ne se connaissent que via leurs interfaces (`mod.rs` + types exposés), pas d'accès transverses aux entrailles d'un autre module.
- **TypeScript/Vue** : `strict: true`. `npm run lint` et `npm run build` doivent passer. Pas de `any` implicite ; typer les réponses de l'API (types générés ou définis dans `web/src/api/`).
- **Commits** : Conventional Commits (`feat:`, `fix:`, `docs:`, `refactor:`, `chore:`), en anglais ou français, impératif court.
- **Test** : les modules métier (routage, config, orchestration) sont testés unitaires sur la machine hôte avec des sources mockées (pas de matériel requis). Les tests d'intégration matériels (DAB+, DAC, Bluetooth) s'exécutent manuellement sur le Pi et sont documentés dans `install/`.
- Ne jamais committer de secrets, credentials Spotify, noms de devices, ni le binaire Soloist.

## Commandes

Backend :

```sh
cd server && cargo build        # build
cd server && cargo test        # tests (sources mockées)
cd server && cargo clippy      # doit être sans warning
```

Frontend :

```sh
cd web && npm install
cd web && npm run dev          # dev server avec proxy vers le backend
cd web && npm run build        # build de production (consommé par le backend)
cd web && npm run lint
```

Déploiement sur le Pi : `install/` contient le script d'installation (paquets système, build/install du backend, build du front, unités systemd, overlay DT pour le DAC, règle udev RTL-SDR, téléchargement de Soloist interactif). Développement croisé : compiler pour `aarch64-unknown-linux-gnu` ou build natif sur le Pi.

Cross-compilation depuis un PC x86_64 (guide complet : `INSTALL_FR.md` §4.4) — `server/.cargo/config.toml` câble le linker `aarch64-linux-gnu-gcc` (paquet `gcc-aarch64-linux-gnu`, cible rustup `aarch64-unknown-linux-gnu`) :

```sh
cd web && npm install && npm run build && cd ..   # front embarqué AVANT le backend
cd server && cargo build --release --target aarch64-unknown-linux-gnu
# binaire : target/aarch64-unknown-linux-gnu/release/piondes
```

Piège glibc : un binaire cross-compilé peut refuser de démarrer sur le Pi si la glibc du PC est plus récente que celle du Trixie (« version `GLIBC_2.xx' not found ») — repli : l'outil `cross` (Docker).

## Releases

Deux chaînes indépendantes : les **binaires** (branche `release`) et les **images SD** (branche `release-image`).

### Release logicielle `vX.Y.Z`

Les bumps de version vivent sur la branche `release` — `main` garde l'ancienne version, ce n'est pas un oubli.

1. Partir de `main` à jour : `git checkout -b release-0.X.Y origin/main`.
2. Bumper : `version` de `server/Cargo.toml` (+ `server/Cargo.lock`, `cargo update -w` ou build), et `piondes_release` dans les **deux** playbooks (`install/ansible/piondes-aarch64.yml` et `piondes-armhf.yml`).
3. Commit : `chore(release): v0.X.Y — version par défaut des playbooks ansible`.
4. Merger `origin/release` dans la branche (la branche release accumule l'historique des releases précédentes).
5. PR vers la branche `release` → merge. Le workflow `.github/workflows/release.yml` (déclenché par le push sur `release`) construit le front, cross-compile aarch64 + armv7 et publie la GitHub Release `v0.X.Y` (binaires + `SHA256SUMS`) ; le tag est créé sur le commit fusionné. **Incrémenter la version avant chaque release** : une release existante est mise à jour, jamais remplacée.
6. Les Pi déjà installés voient la nouvelle release dans l'IHM (indicateur de mise à jour, helper `piondes-update`).

### Images SD (`release-image`)

Le build d'images embarque **la dernière release `vX.Y.Z` publiée** (résolution via l'API GitHub, les tags `image-v*`/`images-latest` sont ignorés) — faire la release logicielle **avant**.

1. Resynchroniser la branche : `git push origin main:release-image` (fast-forward : `release-image` doit rester un ancêtre de `main`).
2. Le workflow `.github/workflows/release-image.yml` construit les deux images (aarch64 natif, armhf sous qemu ~2 h), puis le job `publish` :
   - crée la release permanente `image-vX.Y.Z` : `.img.xz` + `.sha256` + `os_list.json` (assets remplacés si re-push de la même version) ;
   - met à jour `os_list.json` de la release à tag fixe `images-latest` — URL stable pour la communauté : `rpi-imager --repo https://github.com/piondes/piondes-app/releases/download/images-latest/os_list.json`.
3. Tester sans publier : `workflow_dispatch` depuis une branche de travail (version explicite en input ; le job `publish` ne s'exécute que sur push de `release-image`).
4. Vérifications : `gh release view image-v0.X.Y` (assets ~850/950 Mio), puis flash test via rpi-imager (device + personnalisation utilisateur/WiFi/SSH, le service first-boot s'y lie).

Détails du contenu des images et de leur maintenance : `install/image/README.md`.

## Hors périmètre (pour l'instant)

- Pas de streaming vers des enceintes AirPlay/Chromecast.
- Pas de lecteur audio générique (fichiers locaux) — possible évolution future, garder l'abstraction « source » extensible pour ça.
- Pas de multi-utilisateurs ni d'authentification (usage domestique sur réseau local).
