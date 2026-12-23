# PiOndes

Version anglaise : [README.md](README.md).

Application web qui transforme un Raspberry Pi en plateforme radio et streaming multi-sources : radio DAB+, Spotify Connect, enceinte Bluetooth, radio internet et podcasts, pilotées depuis un navigateur, l'app UNDOK ou un agent IA. L'interface est bilingue (français/anglais), le choix de langue est mémorisé dans le navigateur.

Dépôt : <https://github.com/piondes/piondes-app>

## Fonctionnalités

- **Radio DAB+** — réception via un dongle RTL-SDR (RTL2832U) et `welle-cli`. Scan de toute la bande III (canaux 5A–13F) avec progression, stations mémorisées après redémarrage, favoris persistés. Le canal DAB+ n'est jamais exposé dans l'interface : la commutation entre stations est transparente.
- **Spotify Connect** — via **Soloist**, le client headless officiel de Spotify. Démarre automatiquement au boot du serveur, tous les paramètres (chemin du binaire, nom d'appareil, clé d'API, cache...) sont configurables dans l'interface et persistés.
- **Enceinte Bluetooth** — le Pi se comporte comme une enceinte A2DP : les téléphones s'y connectent sans confirmation (appairage automatique). Nom visible, visibilité et appairage se règlent depuis l'interface ; codecs haute qualité (SBC, AAC, aptX, LDAC selon le matériel) négociés par PipeWire/WirePlumber.
- **AirPlay** — le Pi apparaît comme une enceinte AirPlay pour iPhone/iPad/Mac via shairport-sync, compilé avec son backend PipeWire natif et piloté par le serveur : activable depuis l'interface, nom annoncé configurable, exclusivité des sources dans les deux sens (un flux AirPlay entrant coupe les radios, lancer une radio termine la session AirPlay). Également sélectionnable comme source dans l'app UNDOK.
- **Radio internet** — import de playlists VLC (XSPF) ou M3U depuis une URL ou par téléversement de fichier. Stations et favoris persistés, lecture des flux par mpv.
- **Podcasts** — abonnement à n'importe quel flux RSS/Atom (Radio France, extensions iTunes gérées) : épisodes importés sans doublons, file de lecture persistante réorganisable par glisser-déposer, reprise de lecture à la position sauvegardée même après redémarrage, vitesse et sauts configurables, téléchargement optionnel pour l'écoute hors ligne (un téléchargement interrompu n'est jamais considéré comme disponible), découverte automatique des nouveaux épisodes et mise en file / téléchargement automatiques par abonnement. Les épisodes se lisent par mpv comme une source audio à part entière, avec la même exclusivité des sources que les radios.
- **Exclusivité des sources** — une seule source joue à la fois, appliqué par le backend dans les deux sens : lancer Spotify coupe les radios, lancer une radio met Spotify en pause et déconnecte le Bluetooth, un streaming Bluetooth (déclenché depuis l'app Spotify ou le téléphone) coupe les autres sources.
- **Multiroom Snapcast** — trois modes indépendants : *client* (le Pi rejoint un snapserver et joue le multiroom sur son DAC), *partage* (les sources locales du Pi sont routées vers un sink virtuel et poussées en PCM au snapserver, pour diffusion dans toutes les pièces) et *serveur local* (piondes lance le snapserver du Pi, les autres pièces s'y raccordent). Adresse du snapserver et latence se règlent dans l'interface, ainsi qu'un démarrage automatique au boot (serveur configuré ou découverte mDNS d'un snapserver sur le réseau) ; quand un flux arrive du snapserver, les autres sources sont coupées.
- **Contrôle UNDOK (FSAPI)** — le Pi apparaît comme une SmartRadio dans l'app Android UNDOK (protocole Frontier Silicon) : découverte automatique sur le réseau, volume, changement de mode, veille et bouton Parcourir (favoris et stations en DAB+ comme en radio internet). Identité unique par installation : plusieurs Pi cohabitent comme autant d'appareils distincts.
- **Pilotage par agent IA (MCP)** — piondes embarque un serveur MCP (Model Context Protocol) sur `POST /mcp` : un assistant IA peut lire le morceau en cours, régler le volume, changer de source, jouer une radio (DAB+ ou internet), passer à la chanson suivante et piloter Snapcast. Désactivé par défaut, activé depuis Réglages (persisté) ; le lieu du Pi dans la maison (`device_location`, ex. « Cuisine ») permet à l'agent de cibler la bonne pièce, et le skill `/piondes` (`skills/`) gère la sélection parmi plusieurs Pi. Guide d'intégration pour Claude Code, pi, Vibe et Hermes : [MCP_INTEGRATION.md](MCP_INTEGRATION.md).
- **Réveils et minuterie d'endormissement** — réveil sur une station favorite (DAB+ ou radio internet uniquement, choisie parmi les favoris) : programmation en heure locale, répétition sur les jours choisis ou ponctuel, montée douce du volume (60 s) vers la cible, report de 9 minutes, volume d'avant-réveil restauré à l'arrêt ; une minuterie d'endormissement coupe la lecture après un délai. Vue dédiée dans l'interface, et outils MCP (`set_alarm`, `list_alarms`, `cancel_alarm`, `set_sleep_timer`) pour qu'un agent gère « réveille-moi à 7h avec FIP dans la cuisine ».

- **Égaliseur paramétrique et impulse (DSP)** — un sink virtuel `piondes_dsp` bâti sur le `module-filter-chain` natif de PipeWire (biquads `bq_*` et `convolver` intégrés, aucun plugin externe) : préampli, bandes cloche/rampes/passe-bas/passe-haut avec courbe de réponse en direct, presets nommés (9 intégrés par type d'écoute : Neutre, Parole & débats, Musique classique, Variété & pop, Nuit, Bas débit, Petits haut-parleurs, Boost basses, Archives & vieux flux), import APO/AutoEQ et convolution d'impulse optionnelle (WAV). Désactivé par défaut ; l'activation redémarre PipeWire (~3 s de coupure), puis le partage multiroom et Spotify (Soloist) sont relancés automatiquement. Notes de conception : [DSP_PLAN.md](plans/DSP_PLAN.md).

L'état est **persisté côté serveur** (et non dans le navigateur) : favoris, stations, réglages et volume survivent aux redémarrages du Pi.

## Comparatif avec d'autres projets open source

PiOndes ne poursuit pas le même but que les lecteurs « audiophiles » : il vise les **sources en direct** (DAB+, radio internet, Spotify, Bluetooth entrant, multiroom) et le pilotage par app ou agent IA, pas la lecture d'une grosse bibliothèque musicale locale. Tableau factuel, établi d'après la documentation officielle de chaque projet (déc. 2026) :

| | **PiOndes** | [moOde](https://moodeaudio.org) | [Volumio](https://volumio.com) | [IoTSound](https://github.com/iotsound/iotsound) (ex-balenaSound) |
|---|---|---|---|---|
| Bibliothèque musicale locale / NAS | — | oui (MPD) | oui (MPD) | — |
| Radio internet | oui (playlists VLC/M3U) | oui (annuaires intégrés) | oui (annuaires intégrés) | oui |
| **Radio DAB+** (dongle RTL-SDR) | **oui** | — | — | — |
| Spotify Connect | oui (Soloist) | oui (Soloist) | oui (plugin) | oui (librespot) |
| Enceinte Bluetooth (réception A2DP) | **oui** | oui (rendu Bluetooth) | — | oui |
| AirPlay / UPnP | **oui** (shairport-sync) / — | oui / oui | oui / oui | oui / oui |
| Multiroom | Snapcast | synchronisation intégrée | Premium (6 pièces) | Snapcast |
| App mobile | PWA installable + **UNDOK** | API REST (clients tiers) | app Volumio dédiée | — |
| **Pilotage par agent IA (MCP)** | **oui** | — (REST + MQTT domotique) | — (REST) | — |
| Serveur audio | PipeWire (+ WirePlumber) | ALSA direct (CamillaDSP en option) | ALSA direct | PulseAudio |
| Hi-res / DSD / DSP | EQ paramétrique + IR (flux compressés) | oui (DSD, CamillaDSP) | oui (bit-perfect, DSD) | — |
| Forme | binaire Rust autonome + front embarqué | image OS dédiée | image OS dédiée | conteneurs Docker (balenaOS) |
| Statut | actif | actif | actif (fonctions Premium payantes) | **plus en développement actif** (légué à la communauté, recherche de mainteneurs) |

En bref : pour une bibliothèque locale audiophile (FLAC/DSD, tri, UPnP, AirPlay), moOde ou Volumio restent la référence ; PiOndes se concentre sur la radio au sens large (DAB+ matériel, flux, Bluetooth entrant), le multiroom libre et le pilotage « moderne » (PWA, UNDOK, agent IA) — le tout dans un unique binaire Rust qu'on pose sur un Raspberry Pi OS standard.

## Architecture

Un seul binaire **Rust** (framework [axum](https://github.com/tokio-rs/axum)) sert l'API REST + WebSocket, orchestre les sources audio et délivre le front embarqué (rust-embed). Le client **Vue 3 + TypeScript + Tailwind CSS** (Vite) communique avec l'API typée.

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

## Matériel et pré-requis

- Tous les Raspberry Pi, du Pi 2 au Pi 5 — Pi 2 : Raspberry Pi OS Lite Trixie 32 bits ; Pi 3/4/5 : Raspberry Pi OS Lite Trixie 64 bits (aarch64), Debian 13. (Pi 1 / Zero sont en armv6 : non supportés par la Trixie 32 bits.)
- Dongle RTL-SDR RTL2832U pour la radio DAB+.
- DAC I2S ou sortie audio du Pi (PipeWire).
- Pour Spotify : compte Spotify Premium et binaire **Soloist** téléchargé depuis [Spotify for Developers](https://developer.spotify.com) (non redistribuable, à déposer dans `/usr/local/bin/`).
- `welle-cli` (welle.io) compilé depuis les sources — pas de paquet officiel Raspberry Pi OS.

## Installation

Une seule étape sur Raspberry Pi : flasher **l'image PiOndes
préconstruite** avec [Raspberry Pi Imager](https://www.raspberrypi.com/software/).
Le guide complet (vérification, DAC, pilotage UNDOK/MCP, mise à jour,
dépannage) se trouve dans [INSTALL_FR.md](INSTALL_FR.md) (version
anglaise : [INSTALL.md](INSTALL.md)). Pour contribuer — compilation,
tests, cross-compilation, accès à l'OpenAPI/Swagger UI, processus de
release — voir [Development.md](Development.md) (en anglais).

1. Lancez Raspberry Pi Imager avec la liste d'images PiOndes et
   choisissez l'image correspondant à votre Pi — **64 bits** pour un
   Pi 3/4/5, **32 bits** pour un Pi 2 :

```bash
rpi-imager --repo https://github.com/piondes/piondes-app/releases/download/images-latest/os_list.json
```

   Dans la personnalisation de l'OS de l'Imager, mettez en place
   l'**utilisateur et son mot de passe**, le **SSH avec votre clé
   publique** et le **Wi-Fi** (détails dans
   [INSTALL_FR.md](INSTALL_FR.md)). L'image embarque déjà tout —
   Raspberry Pi OS Lite, PipeWire, Snapcast, Soloist, welle-cli,
   shairport-sync et le serveur piondes. Au premier démarrage, un
   service dédié lie l'image à l'utilisateur créé au flashage et
   démarre l'interface, disponible au bout de quelques minutes sur
   `http://<ip-du-pi>:8080/`.

2. **Autres cartes ARM** (Banana Pi, Orange Pi…) : l'image
   préconstruite cible le matériel Raspberry Pi. Partez d'un Debian
   13 Trixie pour votre carte, puis provisionnez avec
   les playbooks Ansible
   (détails complets dans [INSTALL_FR.md](INSTALL_FR.md)) :

```bash
# Carte 64 bits :
ansible-playbook -i <ip-du-pi>, install/ansible/piondes-aarch64.yml -u <user-ssh>

# Carte 32 bits :
ansible-playbook -i <ip-du-pi>, install/ansible/piondes-armhf.yml -u <user-ssh>
```

Le playbook installe tout : paquets système (PipeWire, WirePlumber,
BlueZ, mpv), Snapcast, Soloist, welle-cli (compilé, avec le patch
armhf sur 32 bits) et le serveur piondes — par défaut le binaire de
la **release GitHub** (`-e piondes_release=v0.7.11` pour changer,
`-e piondes_binary=…` pour tester un binaire compilé soi-même). Il
pose aussi le service systemd utilisateur, les helpers sudo
(`config.txt`, arrêt propre, mise à jour depuis l'interface) et
l'entrée sudoers dédiée.

La compilation manuelle (install.sh, cross-compilation, CI) est
décrite dans la section Développement de
[INSTALL_FR.md](INSTALL_FR.md).

## Configuration

Persistée dans `~/.config/piondes/config.toml` (ou `$PIONDES_CONFIG_PATH` si définie). Tous les réglages sont modifiables depuis l'interface web ; le fichier est sauvegardé avec une copie de secours `config.toml.bak` à chaque écriture.

Contient notamment : le canal DAB+ par défaut, les favoris et le dernier scan DAB+, les stations de radio internet, le mode de diffusion multiroom, le volume global, le nom Bluetooth, les réglages Soloist complets (la clé d'API est un secret : stockée localement, jamais renvoyée par l'API).

## Développement

```bash
cd server && cargo test          # tests unitaires (sources mockées)
cd server && cargo clippy       # doit être sans warning
cd web && npm run lint          # oxlint + eslint
cd web && npm run build         # build Vite (consommé par le backend)
cd web && npm run dev           # serveur de dev avec proxy vers le backend
```

Les conventions de développement détaillées (style, exclusivité des sources, gestion des processus enfants, pièges connus) sont dans [`CLAUDE.md`](CLAUDE.md).
