# PiOndes

Version anglaise : [README.md](README.md).

## Présentation

Application web qui transforme un Raspberry Pi en plateforme radio et streaming multi-sources : radio DAB+, Spotify Connect, enceinte Bluetooth, radio internet et podcasts, pilotées depuis un navigateur, l'app UNDOK ou un agent IA. L'interface est bilingue (français/anglais), le choix de langue est mémorisé dans le navigateur.

Dépôt : <https://github.com/piondes/piondes-app>

### Comparatif avec d'autres projets

PiOndes ne poursuit pas le même but que les lecteurs « audiophiles » : il vise les **sources en direct** (DAB+, radio internet, Spotify, Bluetooth entrant, multiroom) et le pilotage par app ou agent IA, pas la lecture d'une grosse bibliothèque musicale locale. Tableau factuel, établi d'après la documentation officielle de chaque projet (déc. 2026) :

| | **PiOndes** | [moOde](https://moodeaudio.org) | [Volumio](https://volumio.com) | [IoTSound](https://github.com/iotsound/iotsound) (ex-balenaSound) |
|---|---|---|---|---|
| Bibliothèque musicale locale / NAS | — | oui (MPD) | oui (MPD) | — |
| Radio internet | oui (playlists VLC/M3U) | oui (annuaires intégrés) | oui (annuaires intégrés) | oui |
| **Radio DAB+** (dongle RTL-SDR) | **oui** | — | — | — |
| **Radio FM** (dongle RTL-SDR, RDS) | **oui** | — | — | — |
| Spotify Connect | oui (Soloist) | oui (Soloist) | oui (plugin) | oui (librespot) |
| Enceinte Bluetooth (réception A2DP) | **oui** | oui (rendu Bluetooth) | — | oui |
| AirPlay / UPnP | **oui** (shairport-sync) / — | oui / oui | oui / oui | oui / oui |
| **Récepteur Chromecast Audio** (YouTube, Podcast Addict, apps Cast) | **expérimental** (vibecast + certificat de device fourni par l'utilisateur) | — | — | — |
| Multiroom | Snapcast | synchronisation intégrée | Premium (6 pièces) | Snapcast |
| App mobile | PWA installable + **UNDOK** | API REST (clients tiers) | app Volumio dédiée | — |
| **Pilotage par agent IA (MCP)** | **oui** | — (REST + MQTT domotique) | — (REST) | — |
| Serveur audio | PipeWire (+ WirePlumber) | ALSA direct (CamillaDSP en option) | ALSA direct | PulseAudio |
| Hi-res / DSD / DSP | EQ paramétrique + IR (flux compressés) | oui (DSD, CamillaDSP) | oui (bit-perfect, DSD) | — |
| Forme | binaire Rust autonome + front embarqué | image OS dédiée | image OS dédiée | conteneurs Docker (balenaOS) |
| Statut | actif | actif | actif (fonctions Premium payantes) | **plus en développement actif** (légué à la communauté, recherche de mainteneurs) |

En bref : pour une bibliothèque locale audiophile (FLAC/DSD, tri, UPnP, AirPlay), moOde ou Volumio restent la référence ; PiOndes se concentre sur la radio au sens large (DAB+ matériel, flux, Bluetooth entrant), le multiroom libre et le pilotage « moderne » (PWA, UNDOK, agent IA) — les deux sont complémentaires.

## Fonctionnalités

- **Radio DAB+** — réception via un dongle RTL-SDR (RTL2832U) et `welle-cli`. Scan de toute la bande III (canaux 5A–13F) avec progression, stations mémorisées après redémarrage, favoris persistés. Le canal DAB+ n'est jamais exposé dans l'interface : la commutation entre stations est transparente.
- **Radio FM** — même dongle RTL-SDR, 87,5–108 MHz : accordage au pas de 100 kHz, seek station suivante/précédente, scan de bande (`rtl_power`), presets persistants. Le décodage est fait par le serveur lui-même (stéréo par PLL pilote et démodulation DSB-SC maison, en Rust pur) ; les noms de stations RDS et le RadioText viennent de `redsea`, **non préinstallé** : la vue FM propose une installation en un clic (binaire préconstruit de la release `redsea-v*` du dépôt piondes, `~/.local/bin`, sans root ; sans lui, la FM marche sans métadonnées). Le dongle est partagé avec le DAB+ — l'un après l'autre, géré par le coordinateur de sources.
- **Spotify Connect** — via **Soloist**, le client headless officiel de Spotify. Non embarqué dans l'image (les termes de Spotify interdisent sa redistribution et les builds expirent après 90 jours) : la page Spotify de l'interface le télécharge en un clic, sans root, et le re-télécharge automatiquement à l'expiration. Tous les paramètres (chemin du binaire, nom d'appareil, clé d'API, cache...) sont configurables dans l'interface et persistés.
- **Enceinte Bluetooth** — le Pi se comporte comme une enceinte A2DP : les téléphones s'y connectent sans confirmation (appairage automatique). Nom visible, visibilité et appairage se règlent depuis l'interface ; codecs haute qualité (SBC, AAC, aptX, LDAC selon le matériel) négociés par PipeWire/WirePlumber.
- **AirPlay** — le Pi apparaît comme une enceinte AirPlay pour iPhone/iPad/Mac via shairport-sync, compilé avec son backend PipeWire natif et piloté par le serveur : activable depuis l'interface, nom annoncé configurable, exclusivité des sources dans les deux sens (un flux AirPlay entrant coupe les radios, lancer une radio termine la session AirPlay). Également sélectionnable comme source dans l'app UNDOK.
- **Cast (expérimental)** — le Pi apparaît comme un récepteur Chromecast Audio via vibecast, installé depuis la vue Cast (sans root), piondes étant son joueur audio : session complète (titre, jaquette, seek, volume), exclusivité des sources dans les deux sens. Fonctionne avec YouTube, YouTube Music et les apps tierces à bouton Cast — validé avec Podcast Addict et l'app Radio France — ainsi que les senders parlant le namespace media Cast standard (Home Assistant `play_media`, navigateurs de fichiers…) : les apps qui castent une file ont suivant/précédent et l'enchaînement automatique des épisodes. Le partage d'écran système n'est pas pris en charge (le Bluetooth A2DP couvre l'audio de tout le téléphone). Note côté sender : les téléphones Android « stock » refusent pour l'instant l'identité de device au challenge d'auth Cast et ne listent pas le Pi — un écart ouvert, pas une limite absolue (le receiver de référence du lab fonctionne avec les téléphones stock via une identité AirReceiver fraîche ; cf. `plans/CAST_PLAN.md` §17) ; en attendant sa résolution, ils streament en Bluetooth A2DP. Senders validés à ce jour : Chrome desktop et les téléphones dé-Googlés/GMS patchés. L'authentification Cast exige un bundle de certificats fourni par l'utilisateur — jamais embarqué dans l'image ; cf. `plans/CAST_CERTS.md` pour l'obtenir (identité partagée et révocable : expérimental par nature).
- **Radio internet** — import de playlists VLC (XSPF) ou M3U depuis une URL ou par téléversement de fichier. Stations et favoris persistés, lecture des flux par mpv.
- **Podcasts** — abonnement à n'importe quel flux RSS/Atom (Radio France, extensions iTunes gérées) : épisodes importés sans doublons, file de lecture persistante réorganisable par glisser-déposer, reprise de lecture à la position sauvegardée même après redémarrage, vitesse et sauts configurables, téléchargement optionnel pour l'écoute hors ligne (un téléchargement interrompu n'est jamais considéré comme disponible), découverte automatique des nouveaux épisodes et mise en file / téléchargement automatiques par abonnement. Les épisodes se lisent par mpv comme une source audio à part entière, avec la même exclusivité des sources que les radios.
- **Exclusivité des sources** — une seule source joue à la fois, appliqué par le backend dans les deux sens : lancer Spotify coupe les radios, lancer une radio met Spotify en pause et déconnecte le Bluetooth, un streaming Bluetooth (déclenché depuis l'app Spotify ou le téléphone) coupe les autres sources.
- **Multiroom Snapcast** — trois modes indépendants : *client* (le Pi rejoint un snapserver et joue le multiroom sur son DAC), *partage* (les sources locales du Pi sont routées vers un sink virtuel et poussées en PCM au snapserver, pour diffusion dans toutes les pièces) et *serveur local* (piondes lance le snapserver du Pi, les autres pièces s'y raccordent). Adresse du snapserver et latence se règlent dans l'interface, ainsi qu'un démarrage automatique au boot (serveur configuré ou découverte mDNS d'un snapserver sur le réseau) ; quand un flux arrive du snapserver, les autres sources sont coupées.
- **Contrôle UNDOK (FSAPI)** — le Pi apparaît comme une SmartRadio dans l'app Android UNDOK (protocole Frontier Silicon) : découverte automatique sur le réseau, volume, changement de mode, veille et bouton Parcourir (favoris et stations en DAB+ comme en radio internet). Identité unique par installation : plusieurs Pi cohabitent comme autant d'appareils distincts.
- **Pilotage par agent IA (MCP)** — piondes embarque un serveur MCP (Model Context Protocol) sur `POST /mcp` : un assistant IA peut lire le morceau en cours, régler le volume, changer de source, jouer une radio (DAB+ ou internet), passer à la chanson suivante et piloter Snapcast. Désactivé par défaut, activé depuis Réglages (persisté) ; le lieu du Pi dans la maison (`device_location`, ex. « Cuisine ») permet à l'agent de cibler la bonne pièce, et le skill `/piondes` (`skills/`) gère la sélection parmi plusieurs Pi. Guide d'intégration pour Claude Code, pi, Vibe et Hermes : [MCP_INTEGRATION.md](MCP_INTEGRATION.md).
- **Réveils et minuterie d'endormissement** — réveil sur une station favorite (DAB+ ou radio internet uniquement, choisie parmi les favoris) : programmation en heure locale, répétition sur les jours choisis ou ponctuel, montée douce du volume (60 s) vers la cible, report de 9 minutes, volume d'avant-réveil restauré à l'arrêt ; une minuterie d'endormissement coupe la lecture après un délai. Vue dédiée dans l'interface, et outils MCP (`set_alarm`, `list_alarms`, `cancel_alarm`, `set_sleep_timer`) pour qu'un agent gère « réveille-moi à 7h avec FIP dans la cuisine ».
- **Égaliseur paramétrique et impulse (DSP)** — un sink virtuel `piondes_dsp` bâti sur le `module-filter-chain` natif de PipeWire (biquads `bq_*` et `convolver` intégrés, aucun plugin externe) : préampli, bandes cloche/rampes/passe-bas/passe-haut avec courbe de réponse en direct, presets nommés (9 intégrés par type d'écoute : Neutre, Parole & débats, Musique classique, Variété & pop, Nuit, Bas débit, Petits haut-parleurs, Boost basses, Archives & vieux flux), import APO/AutoEQ et convolution d'impulse optionnelle (WAV). Désactivé par défaut ; l'activation redémarre PipeWire (~3 s de coupure), puis le partage multiroom et Spotify (Soloist) sont relancés automatiquement. Un **moteur camillaDSP** optionnel (avancé, installable en un clic depuis l'interface web, sans root) applique les changements d'égaliseur à chaud, sans coupure audio. Glissez les poignées des bandes sur la courbe, cherchez un profil AutoEq pour votre casque, suivez les VU-mètres/l'écrêtage/la charge en direct ou l'analyseur de spectre 64 bandes, et prenez la main sur le YAML complet au besoin. Notes de conception : [DSP_PLAN.md](plans/DSP_PLAN.md).

L'état est **persisté côté serveur** (et non dans le navigateur) : favoris, stations, réglages et volume survivent aux redémarrages du Pi.

## Matériel compatible

Obligatoire :

- Un **Raspberry Pi 2, 3, 4 ou 5** — Pi 2 : Raspberry Pi OS Lite Trixie 32 bits (armhf) ; Pi 3/4/5 : Lite Trixie 64 bits (aarch64), Debian 13. Le Pi 1 et le Zero sont en armv6 : **non supportés** par la Trixie 32 bits.
- Une carte micro-SD (16 Go minimum).
- Un accès réseau (Ethernet ou Wi-Fi).

Les autres cartes ARM (Banana Pi, Orange Pi…) passent par l'[installation avancée](#installation-avancée-autres-cartes-arm). L'audio sort par la sortie du Pi ou par un DAC I2S — voir les sections suivantes.

## Installation rapide

Une seule étape sur Raspberry Pi : flasher **l'image PiOndes préconstruite**
avec [Raspberry Pi Imager](https://www.raspberrypi.com/software/) — l'image
embarque l'OS et tous les composants déjà installés.

```bash
rpi-imager --repo https://github.com/piondes/piondes-app/releases/download/images-latest/os_list.json
```

Choisissez l'image correspondant à votre Pi (**64 bits** pour un Pi 3/4/5,
**32 bits** pour un Pi 2), mettez en place l'**utilisateur et son mot de
passe**, le **SSH** et le **Wi-Fi** dans la personnalisation de l'OS de
l'Imager, puis écrivez la carte. Au premier démarrage, un service dédié lie
l'image à l'utilisateur créé au flashage et démarre l'interface.

Un **guide pas à pas pour débutant avec captures d'écran** (DAC, Spotify,
multiroom) est sur le site du projet :
<https://piondes.github.io/guide.html>. Le guide complet — méthodes,
vérification, DAC, mise à jour, dépannage — est dans
[INSTALL_FR.md](INSTALL_FR.md) (version anglaise : [INSTALL.md](INSTALL.md)).

## Premier démarrage et interface web

Au bout d'une à deux minutes, l'interface est disponible sur
`http://<ip-du-pi>:8080/` (IP sur le routeur, ou
`ping <hostname>.local`) :

- la **langue** (français/anglais) se choisit en haut à droite et est
  mémorisée par le navigateur ;
- la page **Réglages** affiche l'état de chaque composant (« Installé »,
  « Introuvable ») ;
- l'API REST est documentée et interactive sur
  `http://<ip-du-pi>:8080/swagger-ui/` (spec OpenAPI générée depuis le
  code, servie sur `/api-docs/openapi.json`).

Tous les réglages se font depuis l'interface web et sont persistés dans
`~/.config/piondes/config.toml` (ou `$PIONDES_CONFIG_PATH` si définie) ;
le fichier est sauvegardé avec une copie de secours `config.toml.bak` à
chaque écriture. Contient notamment : le canal DAB+ par défaut, les
favoris et le dernier scan DAB+, les stations de radio internet, le mode
de diffusion multiroom, le volume global, le nom Bluetooth, les réglages
Soloist complets (la clé d'API est un secret : stockée localement,
jamais renvoyée par l'API).

## Sources audio et équipements

| Source | Équipement |
|---|---|
| Radio DAB+ et FM | dongle RTL-SDR (RTL2832U, ex. avec R820T2) + antenne |
| Spotify Connect | compte Spotify Premium + clé d'API Soloist (gratuite, depuis Spotify for Developers) |
| Enceinte Bluetooth | le Bluetooth intégré du Pi, ou un dongle USB |
| AirPlay | rien de plus |
| Cast (récepteur) | un bundle de certificats de device `certs.json`, fourni par l'utilisateur (cf. `plans/CAST_CERTS.md`) — vibecast s'installe depuis la vue Cast |
| Radio internet | rien de plus |
| Podcasts | rien de plus |
| Sortie audio | la sortie du Pi, ou un DAC I2S type HAT (HiFiBerry, IQaudio, Allo, JustBoom, PiFi, Audiophonics…) — au choix dans la page Réglages |
| Multiroom | un Pi par pièce, ou n'importe quel snapserver existant |

## Documentation complémentaire

- [INSTALL_FR.md](INSTALL_FR.md) / [INSTALL.md](INSTALL.md) — guide d'installation complet (méthode recommandée par l'image, méthode avancée Ansible, chemin manuel/développeur, DAC, mise à jour, dépannage).
- Site du projet — [guide](https://piondes.github.io/guide.html) pour débutant avec captures d'écran et [vidéos](https://piondes.github.io/videos.html) de l'interface, en français et en anglais.
- [MCP_INTEGRATION.md](MCP_INTEGRATION.md) — pilotage de PiOndes par un agent IA (Claude Code, pi, Vibe, Hermes) et par l'app UNDOK.
- [Development.md](Development.md) — compilation, tests, cross-compilation, processus de release (en anglais).
- [`install/image/README.md`](install/image/README.md) — les images SD préconstruites : contenu, construction, publication.

## Installation avancée (autres cartes ARM)

L'image préconstruite cible le matériel Raspberry Pi. Pour une autre
carte ARM (Banana Pi, Orange Pi…), partez d'une image **Debian 13
Trixie** pour votre carte et provisionnez avec les playbooks Ansible :

```bash
# Carte 64 bits :
ansible-playbook -i <ip-du-pi>, install/ansible/piondes-aarch64.yml -u <user-ssh>

# Carte 32 bits :
ansible-playbook -i <ip-du-pi>, install/ansible/piondes-armhf.yml -u <user-ssh>
```

Le playbook installe tout : paquets système (PipeWire, WirePlumber,
BlueZ, mpv), Snapcast, Soloist, welle-cli (compilé, avec le patch
armhf sur 32 bits) et le serveur piondes — par défaut le binaire de
la **release GitHub** (`-e piondes_release=v0.7.16` pour changer,
`-e piondes_binary=…` pour tester un binaire compilé soi-même). Il
pose aussi le service systemd utilisateur, les helpers sudo
(`config.txt`, arrêt propre, mise à jour depuis l'interface) et
l'entrée sudoers dédiée. Détails complets — variables, inventaire,
clé d'hôte SSH — dans [INSTALL_FR.md](INSTALL_FR.md).

## Développement et contribution

Un seul binaire **Rust** (framework [axum](https://github.com/tokio-rs/axum))
sert l'API REST + WebSocket, orchestre les sources audio et délivre le
front embarqué (rust-embed). Le client **Vue 3 + TypeScript + Tailwind
CSS** (Vite) communique avec l'API typée.

```
Navigateur ──── HTTP/WS ────> piondes (Rust)
                               ├── DAB+     : subprocess welle-cli + mpv (flux MP3)
                               ├── Spotify   : subprocess Soloist + WebSocket vers son API
                               ├── Bluetooth : D-Bus (BlueZ) — l'audio par PipeWire
                               ├── Radio IP  : mpv sur les flux http(s)
                               └── Audio     : PipeWire (volume global, routage)
```

- `server/` — backend Rust : `src/sources/` (un module par source), `src/api/` (routes REST + WebSocket, serveur UNDOK/FSAPI, serveur MCP), `src/fsapi/` (protocole UNDOK + découverte SSDP), `src/config/` (configuration persistée TOML), `src/audio/` (PipeWire), `src/stale.rs` (nettoyage des orphelins au démarrage).
- `web/` — front Vue 3 : vues par source, stores Pinia, client HTTP typé, PWA installable.
- `skills/` — skill `/piondes` : pilotage par un agent IA via les serveurs MCP (un par Pi de la maison).
- `install/` — script d'installation, unité systemd utilisateur, configuration d'exemple.

```bash
cd server && cargo test          # tests unitaires (sources mockées)
cd server && cargo clippy       # doit être sans warning
cd web && npm run lint          # oxlint + eslint
cd web && npm run build         # build Vite (consommé par le backend)
cd web && npm run dev           # serveur de dev avec proxy vers le backend
```

Les conventions de développement détaillées (style, exclusivité des
sources, gestion des processus enfants, pièges connus) sont dans
[`CLAUDE.md`](CLAUDE.md) ; le flux de contribution et de release est dans
[Development.md](Development.md) (en anglais).

## Liens utiles

- Dépôt : <https://github.com/piondes/piondes-app>
- Site web : <https://piondes.github.io/> (guide pour débutant, vidéos)
- Releases : <https://github.com/piondes/piondes-app/releases> — binaires du serveur (`v*`) et images SD (`image-v*`, liste d'images stable sous `images-latest`)
- Liste d'images Raspberry Pi Imager : <https://github.com/piondes/piondes-app/releases/download/images-latest/os_list.json>
- Licence : [MIT](LICENSE)
