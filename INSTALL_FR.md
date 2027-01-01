# Installation de PiOndes

Version anglaise : [INSTALL.md](INSTALL.md).

Mise en service d'un Raspberry Pi : on flashe **l'image PiOndes
préconstruite** (Raspberry Pi OS Lite avec tout déjà installé) avec
[Raspberry Pi Imager](https://www.raspberrypi.com/software/) — pas
d'Ansible, pas de compilation sur le Pi. Le playbook **Ansible** est
l'alternative pour un Raspberry Pi **déjà en place en serveur** (pas
besoin de reflasher) et pour **d'autres cartes ARM** (Banana Pi,
Orange Pi…) à partir d'une image **Debian 13 Trixie** : il installe
PipeWire, Snapcast, welle-cli, Soloist, mpv et le serveur piondes. Le chemin
manuel (compilation, cross-compilation, install.sh) est décrit en
fin de document dans la **Méthode 3 (développement)** ([§4](#4-méthode-3-développement)).
Pour l'architecture générale, voir le [README](README_FR.md).

## 1. Prérequis

| Élément | Rôle | Obligatoire |
|---|---|---|
| Raspberry Pi 2 à 5 (image préconstruite) — autres cartes ARM : Debian 13 Trixie 32/64 bits | hôte | oui |
| Dongle RTL-SDR RTL2832U (ex. RTL2832U + R820T2) | radio DAB+ et FM (partagé, l'une après l'autre) | pour le DAB+/FM |
| DAC I2S type HAT (HiFiBerry, IQaudio, Allo…) | sortie audio de qualité | recommandé |
| Compte Spotify Premium | Spotify Connect | pour Spotify |
| Un serveur Snapcast existant | multiroom | pour le multiroom |
| Ansible sur votre PC (`pip install ansible` ou paquet distro) | provisioning des autres cartes ARM | non (Raspberry Pi : image préconstruite) |

Le Pi doit avoir un accès réseau (Ethernet ou Wi-Fi) : l'interface web
est servie sur le port 8080.

## 2. Installation

Trois chemins, dans l'ordre recommandé :

- **Méthode 1 (recommandée)** — flasher l'image préconstruite avec
  Raspberry Pi Imager, rien à installer à la main ([§2.1](#21-méthode-1-recommandée--flasher-limage-piondes)) ;
- **Méthode 2 (avancée)** — playbook Ansible, pour un Raspberry Pi
déjà en place en serveur et pour les autres cartes ARM
  ([§2.2](#22-méthode-2-avancée--autres-cartes-arm-provisionner-avec-ansible)) ;
- **Méthode 3 (développement)** — construction manuelle, pour
  contribuer ([§4](#4-méthode-3-développement)).

### 2.1 Méthode 1 (recommandée) — flasher l'image PiOndes

L'image préconstruite embarque tout : Raspberry Pi OS Lite (Debian 13
Trixie) plus PipeWire, Snapcast, welle-cli, shairport-sync et le
serveur piondes —
tout **sauf Soloist** (Spotify Connect) : les
termes de Spotify interdisent la redistribution de ses binaires et
les builds expirent 90 jours après leur construction ; la page
Spotify de l'interface le télécharge en un clic au premier usage.
Comme **camillaDSP** (moteur DSP avancé) : la vue DSP de
l'interface l'installe en un clic au besoin (sans root,
`~/.local/bin`). Pas à pas :

1. **Installez** [Raspberry Pi Imager](https://www.raspberrypi.com/software/)
   sur votre ordinateur.
2. **Lancez-le** avec la liste d'images PiOndes :

```sh
rpi-imager --repo https://github.com/piondes/piondes-app/releases/download/images-latest/os_list.json
```

3. **Choisissez l'appareil** — votre modèle de Raspberry Pi — puis
   l'OS **PiOndes** : **64 bits** pour un Pi 3/4/5, **32 bits** pour un
   Pi 2. Le Pi 1 et le Zero sont en armv6 : la Trixie 32 bits de
   Raspberry Pi OS ne les supporte pas.
4. **Personnalisez l'OS** (roue dentée / *EDIT SETTINGS*) avant
   d'écrire :

   - **Général** : le **nom d'hôte** (ex. `piondes-salon`), le **nom
     d'utilisateur et son mot de passe** — cet utilisateur devient
     celui du service piondes —, la locale et le fuseau horaire ;
   - **Services** : **SSH activé**, avec de préférence votre **clé SSH
     publique** (collez le contenu de `~/.ssh/id_ed25519.pub` ou
     `~/.ssh/id_rsa.pub`) ;
   - **Options** : le **Wi-Fi** si le Pi n'est pas en Ethernet — SSID,
     mot de passe et **pays** (ex. FR) —, sans quoi le Pi sera
     injoignable au premier démarrage.

5. **Choisissez le stockage** (la carte micro-SD) et **écrivez**
   l'image ; attendez la fin de l'écriture, puis insérez la carte
   dans le Pi.
6. **Allumez le Pi**. Au premier démarrage, un service dédié lie
   l'image à l'utilisateur créé au flashage (clés SSH, configuration
   par utilisateur) et démarre le service piondes — comptez **une à
   deux minutes**, après quoi l'interface est disponible — et le
   reste après chaque redémarrage.
7. **Trouvez l'adresse IP** du Pi sur la page de la box (ou
   `ping <hostname>.local`).
8. **Ouvrez l'interface** : `http://<ip-du-pi>:8080/` depuis n'importe
   quel appareil du réseau ; choisissez la langue en haut à droite
   (FR/EN).
9. **Premières vérifications** ([§2.3](#23-vérification)) : page
   Réglages — tous les outils doivent afficher « Installé » ; le
   curseur de volume global prouve que PipeWire est opérationnel.

L'image est reconstruite et publiée à chaque release (release
`image-v<version>`, plus le tag stable `images-latest` visé par
l'URL `--repo`) ; contenu et détails de construction :
[`install/image/README.md`](install/image/README.md).

### 2.2 Méthode 2 (avancée) — autres cartes ARM, provisionner avec Ansible

L'image préconstruite cible le matériel Raspberry Pi. Cette
méthode convient aussi à un Raspberry Pi **déjà en place** — une
machine qui tourne en serveur et que vous ne voulez pas reflasher :
le playbook provisionne PiOndes sur le système existant. Pour une
autre carte ARM (Banana Pi, Orange Pi…), partez d'une image
**Debian 13 Trixie** pour votre carte (image du fabricant ou de la
distribution) et laissez un playbook installer le reste.

Deux playbooks (collection `ansible.builtin` uniquement) :

- `install/ansible/piondes-aarch64.yml` — Trixie 64 bits (cartes aarch64) ;
- `install/ansible/piondes-armhf.yml` — Trixie 32 bits (cartes armhf) :
  mêmes tâches, paquets Snapcast `.deb` **armhf**, tarball Soloist
  **arm32** et patch de compilation welle-cli pour armhf.

**Carte flambant neuve — clé d'hôte SSH** : Ansible échoue avec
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

Puis, depuis la racine du dépôt :

```sh
# Carte 64 bits :
ansible-playbook -i <ip-du-pi>, install/ansible/piondes-aarch64.yml \
  -u <user-ssh> -K

# Carte 32 bits :
ansible-playbook -i <ip-du-pi>, install/ansible/piondes-armhf.yml -u <user-ssh> -K
```

**Login et mot de passe sudo** : le login est l'utilisateur SSH
(`-u <user-ssh>`, il devient aussi l'utilisateur du service piondes),
le mot de passe sudo est demandé par `-K` au lancement. Sur Raspberry
Pi OS, l'utilisateur créé par Raspberry Pi Imager est sudo NOPASSWD
par défaut (`010_pi-nopasswd`) : `-K` est alors inutile. Pour éviter
la saisie, tout peut vivre dans un inventaire — voir
`install/ansible/inventory.example.ini` (`ansible_user`,
`ansible_become_pass`, éventuellement chiffré avec `ansible-vault`).
Sans clé SSH, ajoutez `-k` (mot de passe SSH) ou `ansible_ssh_pass`.

**Variables** : `piondes_release` (release GitHub du serveur, défaut
`v0.7.20` — mise à jour dans le playbook à chaque nouvelle release, ou
`-e piondes_release=v0.7.10`), `piondes_binary` (binaire serveur déjà
compilé sur la machine Ansible, prioritaire sur la release — utile
pour tester un binaire cross-compilé), `piondes_user` (défaut :
utilisateur SSH), `piondes_reboot` (redémarrage final du Pi, défaut
`false`).

Le playbook effectue, dans l'ordre :

- **paquets système** : mises à jour, PipeWire + WirePlumber, BlueZ et
  les codecs A2DP (`libspa-0.2-bluetooth`), `mpv`, outils USB, rfkill,
  `rtl-sdr` (rtl_fm + rtl_power, radio FM) ;
- **règle udev** pour l'accès au dongle RTL-SDR sans root ;
- **Snapcast** (`.deb` GitHub v0.35.0 avec PipeWire, arm64 ou armhf) ;
- **Soloist** (tarball officiel Spotify CDN, arm64 ou arm32) ;
- **welle-cli** : clonage de welle.io v2.7, patch et flags de
  compilation (indispensables sur armhf — voir §4.2), build ;
- **libsndfile1** : bibliothèque runtime du binaire `redsea`
  (RDS FM) — redsea lui-même **n'est pas installé ici** : il se
  télécharge depuis la page FM de l'interface (bouton, binaire
  préconstruit de la release redsea-v* du dépôt piondes,
  `~/.local/bin`, sans root) ;
- **serveur piondes** : release GitHub par défaut, ou `piondes_binary`,
  ou compilation sur le Pi (`-e piondes_release=`) ;
- **install.sh** : configuration initiale
  (`~/.config/piondes/config.toml`), helpers root
  `piondes-boot-config`/`piondes-power`/`piondes-update` + entrée
  sudoers `/etc/sudoers.d/piondes`, service systemd **utilisateur**
  `piondes.service` (même session que PipeWire),
  `loginctl enable-linger`, journal persistant, port 80 pour UNDOK.

### 2.3 Vérification

1. Ouvrez `http://<ip-du-pi>:8080/`.
   L'API REST est documentée et interactive sur
   `http://<ip-du-pi>:8080/swagger-ui/` (spec OpenAPI générée depuis le
   code, servie sur `/api-docs/openapi.json`).
2. Page Réglages : tous les outils installés doivent afficher
   « Installé ».
3. Volume global fonctionnel (curseur en haut à droite) : PipeWire est
   opérationnel.
4. Page DAB+ : lancez le scan, ajoutez des favoris.
5. Page FM : accordez une station locale (87,5–108 MHz, pas de
   100 kHz) — le dongle RTL-SDR est partagé avec le DAB+ (l'un ou
   l'autre). Les noms de stations RDS viennent de `redsea`,
   **non préinstallé** : si la vue indique « RDS indisponible »,
   cliquez sur le bouton d'installation — il télécharge le binaire
   préconstruit (release redsea-v*) vers `~/.local/bin` sans root.
   Un scan de bande (`rtl_power`) trouve les stations reçues.
6. Page Multiroom : démarrez le serveur local, activez le partage —
   l'audio du Pi est poussé vers les autres pièces.
7. Page Cast (récepteur expérimental) : installez vibecast avec le
   bouton de la vue, importez un bundle de certificats de device
   (`certs.json` — fourni par l'utilisateur, cf. `plans/CAST_CERTS.md`
   dans le dépôt), puis castez YouTube ou une app podcast/radio
   (Podcast Addict et Radio France, validées — navigation de file
   incluse) depuis un téléphone ou un navigateur. **Limite côté
   sender** : les téléphones Android certifiés Google « stock »
   vérifient cryptographiquement le challenge d'authentification Cast
   et refusent les récepteurs tiers (pas de clé privée de device
   Google — cf. `plans/CAST_PLAN.md` §17) : ils ne listeront jamais le
   Pi — pour eux, streamez en Bluetooth A2DP. Senders validés :
   Chrome desktop et les téléphones dé-Googlés/GMS patchés
   (ReVanced, microG).

8. Page UPnP / DLNA (rendu audio réseau, rien à installer) : activez la
   source, puis envoyez une URL audio depuis une application DLNA —
   BubbleUPnP ou Hi-Fi Cast sur Android, « Caster sur un appareil »
   sur Windows, gupnp-av-cp sur Linux. Volume, pause et arrêt se
   pilotent depuis l'application ; le titre du flux radio s'affiche
   sur la vue. Le rendu écoute sur le port TCP 8030 (configurable) et
   se découvre par SSDP (UDP 1900 en multicast, partagé avec la
   découverte UNDOK — un seul service, aucun réglage réseau).

### 2.4 Pilotage : UNDOK et agents IA (MCP)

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

### 2.5 DAC I2S, carte et audio

Le réglage du DAC se fait **depuis l'interface web** (page Réglages,
section « DAC, carte et audio du Pi ») : choisissez votre carte dans
la liste (HiFiBerry, IQaudio, Allo, JustBoom, PiFi, Audiophonics…),
puis redémarrez le Pi. Comme moOde, PiOndes **édite les clés déjà
présentes en place** (`dtparam=audio`, paramètre `nohdmi` de la ligne
`vc4-kms-v3d`, `disable-bt` posé à la main…) et n'ajoute un bloc en
fin de fichier **que pour les clés absentes** — le reste du fichier
est préservé, une sauvegarde `config.txt.piondes-bak` est créée à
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

### 2.6 Mise à jour

Depuis l'interface : page **Réglages → Mise à jour** — le serveur
compare sa version à la dernière release GitHub, télécharge le
binaire et l'installe via le helper `piondes-update` (entrée sudoers
dédiée), puis redémarre ; la page se recharge automatiquement. C'est
le chemin recommandé.

Sinon, relancez le playbook Ansible avec la release voulue
(`-e piondes_release=v0.7.20`), ou voyez la Méthode 3 (développement)
pour une mise à jour manuelle du binaire.

## 3. Dépannage

| Symptôme | Piste |
|---|---|
| « Hors ligne » dans l'interface | `systemctl --user status piondes`, port 8080 déjà pris ? |
| Pas de logs avec `journalctl -u piondes` | piondes est une unité **utilisateur** : il faut `journalctl --user -u piondes -f` (depuis l'utilisateur d'installation). Logs perdus au redémarrage ? journal persistant : `sudo mkdir -p /var/log/journal && sudo systemctl restart systemd-journald` (install.sh le fait) |
| Une source reste « Indisponible » | Page Réglages : le chemin de l'outil est-il correct ? badge « Introuvable » ? |
| Le DAB+ ne capte rien | Antenne branchée ? `journalctl --user -u piondes` ; le dongle apparaît avec `lsusb` ? |
| La FM ne démarre pas ou reste muette | Même dongle que le DAB+ : le DAB+ n'est-il pas déjà en lecture ? Antenne branchée (en FM broadcast, elle compte) ? `rtl_fm` présent (`apt install rtl-sdr`) ? `rtl_fm` visible dans Réglages → outils ? |
| Pas de son alors que la lecture avance | DAC actif ? `pactl info` et `pactl list short sinks` ; le réglage config.txt est-il appliqué (redémarrage) ? |
| Impossible d'écrire config.txt depuis l'UI | `/etc/sudoers.d/piondes` existe ? relancez `install/install.sh` |
| Snapcast se connecte puis coupe | Latence trop basse en Wi-Fi : augmentez-la dans la page Multiroom |
| Bluetooth : « Not Powered » (503) | L'adaptateur est éteint : piondes le rallume automatiquement au démarrage et à chaque réglage ; vérifiez `bluetoothctl show` (Powered: yes) et `rfkill list` (pas de blocage) ; relancez `install/install.sh` (AutoEnable=true dans `/etc/bluetooth/main.conf`) |
| Bluetooth : le téléphone se déconnecte juste après l'appairage | WirePlumber n'a pas enregistré les endpoints A2DP : sur un Pi headless, son monitor BlueZ ne démarre que si une session seat est « active » (console/graphique), jamais en SSH. Vérifiez `bluetoothctl show` : la `Class` doit contenir le bit Rendering (`0x00400428` ou `0x006c0428`, pas `0x00000428`). Correctif posé par `install/install.sh` : `~/.config/wireplumber/wireplumber.conf.d/50-bluez.conf` (désactive `monitor.bluez.seat-monitoring`), puis `systemctl --user restart wireplumber` |
| Soloist « another session is running » | Un soloist orphelin survit à un arrêt brutal ; il est tué au redémarrage de piondes, sinon `pkill -x soloist` |
| Port 80 déjà pris / UNDOK ne voit pas le serveur | piondes écoute le FSAPI sur le port 80 (exigé par UNDOK) grâce au sysctl `net.ipv4.ip_unprivileged_port_start = 79` posé par `install/install.sh` (`/etc/sysctl.d/99-piondes-fsapi.conf`) ; vérifiez `sysctl net.ipv4.ip_unprivileged_port_start` et que rien n'occupe le 80 (`ss -ltn`) |

## 4. Méthode 3 (développement)

L'image préconstruite (ou le playbook Ansible) suffit pour installer ;
cette section regroupe le chemin manuel (préparation de l'OS outil par outil, compilation sur le
Pi, cross-compilation depuis un PC) et les détails de build.

### 4.1 Préparation manuelle de l'OS (sans Ansible)

Équivalent manuel de ce que fait le playbook, pour une carte
fraîchement flashée. Au premier démarrage :

```sh
sudo apt update && sudo apt full-upgrade -y
sudo apt install --no-install-recommends pipewire pipewire-alsa pipewire-pulse wireplumber
sudo apt install libspa-0.2-bluetooth
sudo apt install -y rfkill
# Outils RTL-SDR (radio FM : rtl_fm, rtl_power)
sudo apt install -y rtl-sdr

# Snapcast (.deb GitHub avec PipeWire)
# 32 bits : remplacer arm64 par armhf ci-dessous
wget https://github.com/snapcast/snapcast/releases/download/v0.35.0/snapserver_0.35.0-1_arm64_trixie_with-pipewire.deb
wget https://github.com/snapcast/snapcast/releases/download/v0.35.0/snapclient_0.35.0-1_arm64_trixie_with-pipewire.deb
sudo dpkg -i snapserver_0.35.0-1_arm64_trixie_with-pipewire.deb
sudo dpkg -i snapclient_0.35.0-1_arm64_trixie_with-pipewire.deb
sudo apt-get -f install
sudo systemctl disable --now snapserver
sudo systemctl disable --now snapclient

# Soloist (tarball officiel Spotify CDN)
# 32 bits : soloist_release_arm32.tar.gz
wget https://soloist-builds.spotifycdn.com/soloist_release_arm64.tar.gz
tar -xzf soloist_release_arm64.tar.gz
sudo install -m 0755 soloist /usr/local/bin/soloist

# mpv
sudo apt-get install -y mpv
```

Soloist n'est pas redistribuable : le playbook, ces commandes — ou
simplement l'interface, qui le télécharge en un clic depuis la page
Spotify dans `~/.local/bin` sans root — le récupèrent depuis le CDN
officiel de Spotify. Tous ses paramètres (nom d'appareil, clé d'API,
cache…) se règlent dans l'interface ; Soloist démarre automatiquement
avec le serveur dès qu'il est configuré. Les builds expirent 90 jours
après leur construction : l'interface détecte l'expiration (code de
sortie 10) et re-télécharge.

### 4.2 welle-cli (radio DAB+) à la main

Pas de paquet Raspberry Pi OS officiel récent : compiler depuis les
sources ([welle.io](https://github.com/AlbrechtL/welle.io)).

```sh
sudo apt install -y git build-essential cmake plocate libfaad-dev \
  libmpg123-dev libfftw3-dev librtlsdr-dev libusb-1.0-0-dev \
  mesa-common-dev libglu1-mesa-dev libpulse-dev libsoapysdr-dev \
  libairspy-dev libmp3lame-dev xxd libasound2-dev
git clone https://github.com/AlbrechtL/welle.io.git
cd welle.io
git checkout tags/v2.7
# Sur Pi 32 bits (armhf, Pi 2), deux ajustements sont requis :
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
```

Branchez le dongle RTL-SDR, puis vérifiez dans l'interface (page DAB+)
que la source apparaît « disponible » — la page Réglages affiche aussi
la disponibilité de chaque outil.

#### redsea (RDS FM) à la main

Optionnel : sans lui, la FM fonctionne sans noms de stations.
Le chemin recommandé est le bouton d'installation de la vue
FM (binaire préconstruit, sans root). Pour un build manuel
(développement), petit build meson, dépendances toutes dans
Trixie :

```sh
sudo apt install -y meson ninja-build libliquid-dev libsndfile1-dev nlohmann-json3-dev
git clone https://github.com/windytan/redsea.git
cd redsea && git checkout v1.3.1
meson setup build && ninja -C build
sudo install -m 0755 build/redsea /usr/local/bin/redsea
```

### 4.3 Installation de PiOndes sans cross-compilation

Installez Rust (rustup) et Node.js sur le Pi, puis lancez le script
d'installation (il compile le backend ; le front `web/dist` doit être
construit avant : `cd web && npm install && npm run build`) :

```sh
sudo apt install -y git curl build-essential
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
sudo apt install -y nodejs npm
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
- **compilation** du backend Rust et installation dans
  `/usr/local/bin/piondes` ;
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

### 4.4 Cross-compilation depuis un PC

Compiler sur le Pi est lent : un PC x86_64 produit le binaire en
quelques minutes. Le projet n'a que des dépendances Rust pures
(rustls, zbus — pas d'openssl ni de lib C), la cross-compilation ne
demande que le linker.

Sur le PC (une seule fois) :

```sh
# 64 bits (Pi 3/4/5) :
rustup target add aarch64-unknown-linux-gnu
sudo apt install -y gcc-aarch64-linux-gnu
# 32 bits (Pi 2, cf. playbook piondes-armhf.yml) :
rustup target add armv7-unknown-linux-gnueabihf
sudo apt install -y gcc-arm-linux-gnueabihf libc6-dev-armhf-cross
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

Les binaires sont dans `server/target/<cible>/release/piondes`.
Déploiement sur le Pi :

```sh
scp server/target/aarch64-unknown-linux-gnu/release/piondes <user>@<ip>:/tmp
# puis sur le Pi :
sudo install -m 0755 /tmp/piondes /usr/local/bin/piondes
systemctl --user restart piondes
# ou via le playbook : -e "piondes_binary=server/target/<cible>/release/piondes"
```

**Attention glibc** : le binaire est lié aux libs du PC ; si le PC a
une glibc plus récente que le Trixie du Pi, il refusera de démarrer
(« version `GLIBC_2.xx' not found »). L'alternative fiable est
[cross](https://github.com/rust-embedded/cross) (build dans Docker,
environnement contrôlé) :

```sh
cargo install cross
cd server && cross build --release --target aarch64-unknown-linux-gnu
```

### 4.5 CI GitHub Actions

Un push sur la branche `release` déclenche
`.github/workflows/release.yml` : le front est construit puis le
serveur cross-compilé pour aarch64 et armv7 ; les binaires sont
publiés en **GitHub Release** (tag `v<version>` lu dans
`server/Cargo.toml`, fichiers `piondes-<version>-aarch64`,
`piondes-<version>-armv7` et `SHA256SUMS`) — et aussi en artefacts
sur la page **Actions**. Le playbook Ansible et le bouton de mise à
jour de l'interface consomment directement ces releases. Avant chaque
release, incrémentez la version dans `server/Cargo.toml` : une
release existante serait mise à jour.
