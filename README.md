# PiOndes

Application web qui transforme un Raspberry Pi en plateforme audio multi-sources : radio DAB+, Spotify Connect, enceinte Bluetooth et radio internet, pilotées depuis un navigateur. L'interface est bilingue (français/anglais), le choix de langue est mémorisé dans le navigateur.

Dépôt : <https://github.com/piondes/piondes-app>

## Fonctionnalités

- **Radio DAB+** — réception via un dongle RTL-SDR (RTL2832U) et `welle-cli`. Scan de toute la bande III (canaux 5A–13F) avec progression, stations mémorisées après redémarrage, favoris persistés. Le canal DAB+ n'est jamais exposé dans l'interface : la commutation entre stations est transparente.
- **Spotify Connect** — via **Soloist**, le client headless officiel de Spotify. Démarre automatiquement au boot du serveur, tous les paramètres (chemin du binaire, nom d'appareil, clé d'API, cache...) sont configurables dans l'interface et persistés.
- **Enceinte Bluetooth** — le Pi se comporte comme une enceinte A2DP : les téléphones s'y connectent sans confirmation (appairage automatique). Nom visible, visibilité et appairage se règlent depuis l'interface ; codecs haute qualité (SBC, AAC, aptX, LDAC selon le matériel) négociés par PipeWire/WirePlumber.
- **Radio internet** — import de playlists VLC (XSPF) ou M3U depuis une URL ou par téléversement de fichier. Stations et favoris persistés, lecture des flux par mpv.
- **Exclusivité des sources** — une seule source joue à la fois, appliqué par le backend dans les deux sens : lancer Spotify coupe les radios, lancer une radio met Spotify en pause et déconnecte le Bluetooth, un streaming Bluetooth (déclenché depuis l'app Spotify ou le téléphone) coupe les autres sources.
- **Multiroom Snapcast** — trois modes indépendants : *client* (le Pi rejoint un snapserver et joue le multiroom sur son DAC), *partage* (les sources locales du Pi sont routées vers un sink virtuel et poussées en PCM au snapserver, pour diffusion dans toutes les pièces) et *serveur local* (piondes lance le snapserver du Pi, les autres pièces s'y raccordent). Adresse du snapserver et latence se règlent dans l'interface, ainsi qu'un démarrage automatique au boot (serveur configuré ou découverte mDNS d'un snapserver sur le réseau) ; quand un flux arrive du snapserver, les autres sources sont coupées.

L'état est **persisté côté serveur** (et non dans le navigateur) : favoris, stations, réglages et volume survivent aux redémarrages du Pi.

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

- `server/` — backend Rust : `src/sources/` (un module par source), `src/api/` (routes REST + WebSocket), `src/config/` (configuration persistée TOML), `src/audio/` (PipeWire), `src/stale.rs` (nettoyage des orphelins au démarrage).
- `web/` — front Vue 3 : vues par source, stores Pinia, client HTTP typé.
- `install/` — script d'installation, unité systemd utilisateur, configuration d'exemple.

## Matériel et pré-requis

- Raspberry Pi 4 ou 5 (aarch64), Raspberry Pi OS Trixie (Debian 13).
- Dongle RTL-SDR RTL2832U pour la radio DAB+.
- DAC I2S ou sortie audio du Pi (PipeWire).
- Pour Spotify : compte Spotify Premium et binaire **Soloist** téléchargé depuis [Spotify for Developers](https://developer.spotify.com) (non redistribuable, à déposer dans `/usr/local/bin/`).
- `welle-cli` (welle.io) compilé depuis les sources — pas de paquet officiel Raspberry Pi OS.

## Installation

Le guide complet d'installation (préparation de l'OS, DAC I2S, Soloist, welle-cli, Snapcast, vérification, mise à jour, dépannage) se trouve dans [INSTALL.md](INSTALL.md).

En résumé, sur le Pi, dans le dépôt :

```bash
install/install.sh
```

Le script installe les paquets système (PipeWire, WirePlumber, BlueZ, snapclient, codecs Bluetooth), la règle udev pour le dongle RTL-SDR, la configuration initiale, compile et installe le backend, pose le helper d'écriture de `config.txt` (réglage du DAC depuis l'interface), l'unité systemd utilisateur et active le démarrage automatique sans session ouverte (linger).

Démarrage :

```bash
systemctl --user daemon-reload && systemctl --user enable --now piondes
```

L'interface est ensuite disponible sur `http://<ip-du-pi>:8080/`.

Pour un binaire complet, builder le front avant le backend (le front est embarqué) :

```bash
(cd web && npm install && npm run build)
(cd server && cargo build --release)
```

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
