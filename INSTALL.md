# Installation de PiOndes — Raspberry Pi OS Trixie (Debian 13)

Guide complet d'installation sur un Raspberry Pi (Pi 3, 4 ou 5 en OS
Trixie 64 bits ; Pi 1 et 2 en OS Trixie 32 bits — voir le playbook
Ansible `piondes-armhf.yml`, §2ter).
Pour l'architecture générale, voir le [README](README.md) ; ce document
détaille la mise en service sur le Pi.

## 1. Prérequis

| Élément | Rôle | Obligatoire |
|---|---|---|
| Raspberry Pi 1 à 5 — Pi 1/2 : OS Trixie 32 bits ; Pi 3/4/5 : OS Trixie 64 bits | hôte | oui |
| Dongle RTL-SDR RTL2832U (ex. RTL2832U + R820T2) | radio DAB+ | pour le DAB+ |
| DAC I2S type HAT (HiFiBerry, IQaudio, Allo…) | sortie audio de qualité | recommandé |
| Compte Spotify Premium + binaire Soloist | Spotify Connect | pour Spotify |
| Un serveur Snapcast existant | multiroom | pour le multiroom |

Le Pi doit avoir un accès réseau (Ethernet ou Wi-Fi) : l'interface web
est servie sur le port 8080.

## 2. Préparation de l'OS

1. Flashez Raspberry Pi OS **Trixie (Debian 13) Lite 64 bits** avec
   [Raspberry Pi Imager](https://www.raspberrypi.com/software/) :
   configurez au passage le SSH, le nom d'hôte et l'utilisateur.
   Cette section décrit le chemin 64 bits (Pi 3, 4, 5) ; pour un
   Pi 1 ou 2, flashez l'image **Lite 32 bits** et suivez le playbook
   Ansible `install/ansible/piondes-armhf.yml` (§2ter).
2. Au premier démarrage, mettez à jour :

```sh
   sudo apt update && sudo apt full-upgrade -y
   sudo apt install --no-install-recommends pipewire pipewire-alsa pipewire-pulse wireplumber
   sudo apt install libspa-0.2-bluetooth
   sudo apt install -y rfkill

   
# Snapcast
#   sudo apt install snapclient snapserver
   # for 32bit https://github.com/snapcast/snapcast/releases/download/v0.35.0/snapserver_0.35.0-1_armhf_trixie_with-pipewire.deb
   wget https://github.com/snapcast/snapcast/releases/download/v0.35.0/snapserver_0.35.0-1_arm64_trixie_with-pipewire.deb
   # for 32bit https://github.com/snapcast/snapcast/releases/download/v0.35.0/snapclient_0.35.0-1_armhf_trixie_with-pipewire.deb
   wget https://github.com/snapcast/snapcast/releases/download/v0.35.0/snapclient_0.35.0-1_arm64_trixie_with-pipewire.deb
   sudo dpkg -i snapserver_0.35.0-1_arm64_trixie_with-pipewire.deb
   sudo dpkg -i snapclient_0.35.0-1_arm64_trixie_with-pipewire.deb
   sudo apt-get -f install
   sudo systemctl disable --now snapserver
   sudo systemctl disable --now snapclient
   systemctl is-enabled snapserver
   systemctl is-enabled snapclient
# Soloist
   # for ARM 32 bits https://soloist-builds.spotifycdn.com/soloist_release_arm32.tar.gz pour 32 bit rpi 1 et 2
   wget https://soloist-builds.spotifycdn.com/soloist_release_arm64.tar.gz
   tar -xzf soloist_release_arm64.tar.gz
#   sudo mv soloist /usr/local/bin/
   sudo install -m 0755 soloist /usr/local/bin/soloist

# welle.io
   sudo apt install -y git cmake build-essential libusb-1.0-0-dev libfftw3-dev librtlsdr-dev
   sudo apt-get install -y libasound2-dev
   sudo apt-get install -y git build-essential cmake plocate libfaad-dev libmpg123-dev libfftw3-dev librtlsdr-dev libusb-1.0-0-dev mesa-common-dev libglu1-mesa-dev libpulse-dev libsoapysdr-dev libairspy-dev libmp3lame-dev xxd
   git clone https://github.com/AlbrechtL/welle.io.git
   cd welle.io
   git checkout tags/v2.7
   # Sur Pi 32 bits (armhf, Pi 1/2), deux ajustements sont requis :
   # 1. libmpg123 (Trixie) n'exporte que la variante _64 de
   #    mpg123_framebyframe_decode ; welle.io force le nom plein via
   #    MPG123_NO_LARGENAME — on retire cette macro ;
   # 2. le renommage vers _64 par mpg123.h exige _FILE_OFFSET_BITS=64.
   # Sur 64 bits, les deux sont sans effet mais inoffensifs.
   sed -i 's|^#define MPG123_NO_LARGENAME.*|// patch : symboles _64 de libmpg123 sur armhf|' \
     src/backend/dab_decoder.h
   cmake -B build -DBUILD_WELLE_IO=OFF \
     -DCMAKE_C_FLAGS="-D_FILE_OFFSET_BITS=64" \
     -DCMAKE_CXX_FLAGS="-D_FILE_OFFSET_BITS=64"
   cmake --build build -j"$(nproc)"
   sudo install -m 0755 build/welle-cli /usr/local/bin/welle-cli
   sudo reboot
# mpv
sudo apt-get install -y mpv
```

## 2bis. Outils hors périmètre du script installé ci dessus

### 2.1 Soloist (Spotify Connect)

Soloist n'est pas redistribuable : téléchargez-le depuis
[Spotify for Developers](https://developer.spotify.com/documentation/soloist)
(compte Spotify requis) et déposez le binaire dans
`/usr/local/bin/soloist`.

Tous les autres paramètres (nom d'appareil, clé d'API, cache…) se règlent
dans l'interface, page Spotify. Soloist démarre automatiquement avec le
serveur dès qu'il est configuré.

### 2.2 welle-cli (radio DAB+)

Pas de paquet Raspberry Pi OS officiel récent: compiler depuis les sources
([welle.io](https://github.com/AlbrechtL/welle.io)).


Branchez le dongle RTL-SDR, puis vérifiez dans l'interface (page DAB+)
que la source apparaît « disponible » — la page Réglages affiche aussi
la disponibilité de chaque outil.



## 2.3 DAC I2S, carte et audio

Depuis la version courante, le réglage du DAC se fait **depuis
l'interface web** (page Réglages, section « DAC, carte et audio du Pi ») :
choisissez votre carte dans la liste (HiFiBerry, IQaudio, Allo, JustBoom,
PiFi, Audiophonics…), puis redémarrez le Pi. Comme moOde, PiOndes **édite
les clés déjà présentes en place** (`dtparam=audio`, paramètre `nohdmi`
de la ligne `vc4-kms-v3d`, `disable-bt` posé à la main…) et n'ajoute un
bloc en fin de fichier **que pour les clés absentes** — le reste du
fichier est préservé, une sauvegarde `config.txt.piondes-bak` est créée à
chaque modification.

La même section pilote le reste de la carte :

- **sortie HDMI** : coupée via `dtoverlay=vc4-kms-v3d,nohdmi` ;
- **Bluetooth intégré** : coupé via `dtoverlay=disable-bt` — utile quand un
  dongle USB le remplace ;
- **WiFi intégré** : coupé via `dtoverlay=disable-wifi` — attention en SSH
  over WiFi ;
- **LEDs de la carte** (ACT et PWR) : éteintes via les `dtparam` dédiés.

À la main, cela revient à ajouter dans `/boot/firmware/config.txt` :

```
dtparam=audio=off        # libère l'audio intégré au profit du DAC
dtoverlay=hifiberry-dacplus
```

Exemples d'overlays courants : `hifiberry-dac`, `hifiberry-dacplus`,
`hifiberry-dacplusadc`, `hifiberry-digi`, `iqaudio-dacplus`,
`allo-boss-dac`, `adafruit-max98357a`.

## 2ter. Provisionnement Ansible

Les étapes des sections 2 à 4 sont automatisées par deux playbooks
(-collection `ansible.builtin` uniquement) :

- `install/ansible/piondes-aarch64.yml` — Trixie 64 bits (RPi 3/4/5) ;
- `install/ansible/piondes-armhf.yml` — Trixie 32 bits (RPi 1/2) :
  mêmes tâches, paquets Snapcast `.deb` **armhf** et tarball Soloist
  **arm32**.

**Pi flambant neuf — clé d'hôte SSH** : Ansible échoue avec
`Host key verification failed` tant que la clé du Pi n'est pas dans
`~/.ssh/known_hosts` (pas de prompt interactif, et `ssh-askpass` n'est
pas installé). Deux options :

```sh
# soit : accepter la clé une fois à la main…
ssh <user-ssh>@<ip-du-pi> true        # répondre « yes », la connexion se ferme
# … ou, si l'IP a déjà servi (autre Pi, autre image) :
ssh-keygen -R <ip-du-pi>

# soit : désactiver la vérification pour ce run (réseau local de confiance)
ANSIBLE_HOST_KEY_CHECKING=False ansible-playbook -i <ip-du-pi>, …
```

```sh
# 64 bits, binaire de la release GitHub (défaut) :
ansible-playbook -i <ip-du-pi>, install/ansible/piondes-aarch64.yml \
  -u <user-ssh> -K

# 32 bits, binaire de la release GitHub (défaut) :
ansible-playbook -i <ip-du-pi>, install/ansible/piondes-armhf.yml -u <user-ssh> -K
```

Par défaut, le serveur est téléchargé depuis la **release GitHub**
(`piondes_release`, défaut `v0.2.0` — mettez la variable à jour à
chaque nouvelle release, ou `-e piondes_release=v0.3.0`). Avec un
binaire cross-compilé sur votre PC, la variable `piondes_binary`
reste prioritaire ; pour compiler sur le Pi, passez
`-e piondes_release=` (vide).

**Login et mot de passe sudo** : le login est l'utilisateur SSH
(`-u <user-ssh>`, il devient aussi l'utilisateur du service piondes),
le mot de passe sudo est demandé par `-K` au lancement. Sur Raspberry
Pi OS, l'utilisateur créé par Raspberry Pi Imager est sudo NOPASSWD
par défaut (`010_pi-nopasswd`) : `-K` est alors inutile. Pour éviter
la saisie, tout peut vivre dans un inventaire — voir
`install/ansible/inventory.example.ini` (`ansible_user`,
`ansible_become_pass`, éventuellement chiffré avec `ansible-vault`).
Sans clé SSH, ajoutez `-k` (mot de passe SSH) ou `ansible_ssh_pass`.

Variables : `piondes_user` (utilisateur du service, défaut : user SSH),
`piondes_binary` (binaire serveur déjà compilé, présent sur la machine
Ansible), `piondes_reboot` (redémarrage final, défaut `false`). Pour la
cross-compilation 32 bits : cible Rust `armv7-unknown-linux-gnueabihf`,
linker `gcc-arm-linux-gnueabihf` — passez toujours le binaire via
`piondes_binary` (`--binary`), install.sh ne cherchant pas ce triplet
par défaut.

## 3. Installation de PiOndes avec crosscompile

### A. Cross-compilation depuis un PC (optionnel, plus rapide)

Compiler sur le Pi est lent : un PC x86_64 peut produire le binaire
aarch64 en quelques minutes. Le projet n'a que des dépendances Rust
pures (rustls, zbus — pas d'openssl ni de lib C), la
cross-compilation ne demande que le linker.

Sur le PC (une seule fois) :

```sh
# 64 bits (Pi 3/4/5) :
rustup target add aarch64-unknown-linux-gnu
sudo apt install -y gcc-aarch64-linux-gnu
# 32 bits (Pi 2, cf. playbook piondes-armhf.yml) :
rustup target add armv7-unknown-linux-gnueabihf
sudo apt install -y gcc-arm-linux-gnueabihf
```

Le dépôt fournit `server/.cargo/config.toml` qui câble le bon
linker. Ensuite, front d'abord (embarqué dans le binaire par
rust-embed), puis backend :

```sh
cd web && npm install && npm run build && cd ..
cd server && cargo build --release --target aarch64-unknown-linux-gnu
# ou, pour le 32 bits :
cargo build --release --target armv7-unknown-linux-gnueabihf
```

Les binaires sont dans
`server/target/<cible>/release/piondes`. Déploiement
sur le Pi — le plus simple est de déposer le binaire dans l'arbre du
dépôt, le script d'installation le trouve automatiquement :

```sh
scp server/target/aarch64-unknown-linux-gnu/release/piondes pi@<ip>:/tmp
```

#### CI GitHub Actions

Un push sur la branche `release` déclenche
`.github/workflows/release.yml` : le front est construit puis le
serveur cross-compilé pour aarch64 et armv7 ; les binaires sont publiés
en **GitHub Release** (tag `v<version>` lu dans `server/Cargo.toml`,
fichiers `piondes-<version>-aarch64`, `piondes-<version>-armv7` et
`SHA256SUMS`) — et aussi en artefacts sur la page **Actions**.
Déposez le binaire sur le Pi comme ci-dessus (option `--binary`
d'`install.sh` ou variable `piondes_binary` du playbook Ansible).
Avant chaque release, incrémentez la version dans
`server/Cargo.toml` : une release existante serait mise à jour.


### B. Si Mise à jour seule du binaire (le reste est déjà installé) :

```sh
sudo install -m 0755 /tmp/piondes /usr/local/bin/piondes
systemctl --user restart piondes
```

**Attention glibc** : le binaire est lié aux libs aarch64 du PC ; si
le PC a une glibc plus récente que le Trixie du Pi, il refusera de
démarrer (« version `GLIBC_2.xx' not found »). L'alternative fiable
est [cross](https://github.com/rust-embedded/cross) (build dans
Docker, environnement contrôlé) :

```sh
cargo install cross
cd server && cross build --release --target aarch64-unknown-linux-gnu
```

### C. Fin de l'installation sur le pi

```sh
git clone https://github.com/piondes/piondes-app.git
cd piondes-app
install/install.sh --no-build --binary /tmp/piondes
```

Sans `--binary`, le script cherche le binaire dans
`server/target/aarch64-unknown-linux-gnu/release/` puis
`server/target/release/`. Le front est déjà embarqué dans le binaire :
rien d'autre à installer.

Le script effectue :

- **paquets système** : PipeWire + WirePlumber (pile audio), BlueZ et
  les codecs Bluetooth A2DP (`libspa-0.2-bluetooth`), `snapclient`,
  outils USB ;
- **règle udev** pour l'accès au dongle RTL-SDR sans root ;
- **configuration initiale** dans `~/.config/piondes/config.toml` ;
- **compilation** du backend Rust (le front `web/dist` doit être
  construit avant : `cd web && npm install && npm run build`, le script
  le rappelle) et installation dans `/usr/local/bin/piondes` ;
- **helpers root** `piondes-boot-config` (écriture de `config.txt`),
  `piondes-power` (arrêt propre) et `piondes-update` (mise à jour du
  binaire depuis l'interface) + entrée sudoers
  `/etc/sudoers.d/piondes` : c'est ce qui permet à l'interface d'agir
  sur la machine sans mot de passe (droit limité à ces seuls
  binaires) ;
- **service systemd utilisateur** `piondes.service` (même session que
  PipeWire) et `loginctl enable-linger` pour un démarrage sans session
  ouverte.

Démarrage :

```sh
systemctl --user daemon-reload && systemctl --user enable --now piondes
journalctl --user -u piondes -f      # suivi des logs
```

L'interface est disponible sur `http://<ip-du-pi>:8080/`.


## 3bis. Installation de PiOndes sans crosscompile

### Installation des outils de compilation

Installez Rust (rustup) et Node.js (nécessaires pour compiler) :

```sh
sudo apt install -y git curl build-essential
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
sudo apt install -y nodejs npm
```

Puis 

```sh
git clone https://github.com/piondes/piondes-app.git
cd piondes-app
install/install.sh
```


Le script effectue :

- **paquets système** : PipeWire + WirePlumber (pile audio), BlueZ et
  les codecs Bluetooth A2DP (`libspa-0.2-bluetooth`), `snapclient`,
  outils USB ;
- **règle udev** pour l'accès au dongle RTL-SDR sans root ;
- **configuration initiale** dans `~/.config/piondes/config.toml` ;
- **compilation** du backend Rust (le front `web/dist` doit être
  construit avant : `cd web && npm install && npm run build`, le script
  le rappelle) et installation dans `/usr/local/bin/piondes` ;
- **helpers root** `piondes-boot-config` (écriture de `config.txt`),
  `piondes-power` (arrêt propre) et `piondes-update` (mise à jour du
  binaire depuis l'interface) + entrée sudoers
  `/etc/sudoers.d/piondes` : c'est ce qui permet à l'interface d'agir
  sur la machine sans mot de passe (droit limité à ces seuls
  binaires) ;
- **service systemd utilisateur** `piondes.service` (même session que
  PipeWire) et `loginctl enable-linger` pour un démarrage sans session
  ouverte.

Démarrage :

```sh
systemctl --user daemon-reload && systemctl --user enable --now piondes
journalctl --user -u piondes -f      # suivi des logs
```

L'interface est disponible sur `http://<ip-du-pi>:8080/`.



## 4. Vérification

1. Ouvrez `http://<ip-du-pi>:8080/`.
   L'API REST est documentée et interactive sur
   `http://<ip-du-pi>:8080/swagger-ui/` (spec OpenAPI générée depuis le
   code, servie sur `/api-docs/openapi.json`).
2. Page Réglages : tous les outils installés doivent afficher
   « Installé ».
3. Volume global fonctionnel (curseur en haut à droite) : PipeWire est
   opérationnel.
4. Page DAB+ : lancez un scan de la bande III, ajoutez des favoris.
5. Page Multiroom : démarrez le serveur local, activez le partage —
   l'audio du Pi est poussé vers les autres pièces.

## 4bis. Pilotage : UNDOK et agents IA (MCP)

Deux moyens de piloter piondes hors navigateur, tous deux **activables
depuis la page Réglages et persistés entre deux sessions** :

- **App UNDOK (Android)** — le Pi se découvre comme une SmartRadio
  sur le réseau (SSDP, port 80 sans privilège posé par `install.sh`).
  Installez UNDOK, forcez son arrêt une première fois pour vider son
  cache, puis connectez-vous : volume, modes, veille et bouton
  Parcourir (favoris et stations DAB+ ou radio internet). Chaque Pi a
  une identité unique — plusieurs Pi cohabitent comme autant de
  SmartRadios distinctes.
- **Agent IA (serveur MCP)** — activé depuis Réglages (« Serveur MCP
  (assistant IA) »), le point d'accès est `POST /mcp` (MCP, transport
  streamable HTTP) : l'agent lit le morceau en cours, règle le volume,
  change de source, joue une radio, pilote Snapcast. Renseignez aussi
  l'**emplacement du Pi dans la maison** (ex. « Cuisine ») : avec un
  serveur MCP configuré par Pi dans le harnais, l'agent cible la
  bonne pièce — « augmente le volume dans la cuisine ». Le skill
  `/piondes` du dépôt (`skills/piondes/`) automatise cette sélection.

## 5. Mise à jour

```sh
cd piondes-app
git pull
cd web && npm install && npm run build && cd ..
cd server && cargo build --release
sudo install -m 0755 target/release/piondes /usr/local/bin/piondes
systemctl --user restart piondes
```

## 6. Dépannage

| Symptôme | Piste |
|---|---|
| « Hors ligne » dans l'interface | `systemctl --user status piondes`, port 8080 déjà pris ? |
| Pas de logs avec `journalctl -u piondes` | piondes est une unité **utilisateur** : il faut `journalctl --user -u piondes -f` (depuis l'utilisateur d'installation). Logs perdus au redémarrage ? journal persistant : `sudo mkdir -p /var/log/journal && sudo systemctl restart systemd-journald` (install.sh le fait) |
| Une source reste « Indisponible » | Page Réglages : le chemin de l'outil est-il correct ? badge « Introuvable » ? |
| Le DAB+ ne capte rien | Antenne branchée ? `journalctl --user -u piondes` ; le dongle apparaît avec `lsusb` ? |
| Pas de son alors que la lecture avance | DAC actif ? `pactl info` et `pactl list short sinks` ; le réglage config.txt est-il appliqué (redémarrage) ? |
| Impossible d'écrire config.txt depuis l'UI | `/etc/sudoers.d/piondes` existe ? relancez `install/install.sh` |
| Snapcast se connecte puis coupe | Latence trop basse en Wi-Fi : augmentez-la dans la page Multiroom |
| Bluetooth : « Not Powered » (503) | L'adaptateur est éteint : piondes le rallume automatiquement au démarrage et à chaque réglage ; vérifiez `bluetoothctl show` (Powered: yes) et `rfkill list` (pas de blocage) ; relancez `install/install.sh` (AutoEnable=true dans `/etc/bluetooth/main.conf`) |
| Bluetooth : le téléphone se déconnecte juste après l'appairage | WirePlumber n'a pas enregistré les endpoints A2DP : sur un Pi headless, son monitor BlueZ ne démarre que si une session seat est « active » (console/graphique), jamais en SSH. Vérifiez `bluetoothctl show` : la `Class` doit contenir le bit Rendering (`0x00400428` ou `0x006c0428`, pas `0x00000428`). Correctif posé par `install/install.sh` : `~/.config/wireplumber/wireplumber.conf.d/50-bluez.conf` (désactive `monitor.bluez.seat-monitoring`), puis `systemctl --user restart wireplumber` |
| Soloist « another session is running » | Un soloist orphelin survit à un arrêt brutal ; il est tué au redémarrage de piondes, sinon `pkill -x soloist` |
| Port 80 déjà pris / UNDOK ne voit pas le serveur | piondes écoute le FSAPI sur le port 80 (exigé par UNDOK) grâce au sysctl `net.ipv4.ip_unprivileged_port_start = 79` posé par `install/install.sh` (`/etc/sysctl.d/99-piondes-fsapi.conf`) ; vérifiez `sysctl net.ipv4.ip_unprivileged_port_start` et que rien n'occupe le 80 (`ss -ltn`) |
