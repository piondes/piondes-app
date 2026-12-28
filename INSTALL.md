# Installing PiOndes

French version: [INSTALL_FR.md](INSTALL_FR.md).

Setting up a Raspberry Pi: flash the **prebuilt PiOndes image**
(Raspberry Pi OS Lite with everything already installed) with
[Raspberry Pi Imager](https://www.raspberrypi.com/software/) — no
Ansible, no compilation on the Pi. The **Ansible** playbook is the
alternative for a Raspberry Pi that is **already running as a server**
(no reflash needed) and for **other ARM boards** (Banana Pi, Orange
Pi…) starting from a **Debian 13 Trixie** image: it installs
PipeWire, Snapcast, welle-cli, Soloist, mpv and the piondes server. The manual path (compilation,
cross-compilation, install.sh) is described at the end of this
document in **Method 3 (development)** ([§4](#4-method-3-development)).
For the general architecture, see the [README](README.md).

## 1. Prerequisites

| Item | Role | Required |
|---|---|---|
| Raspberry Pi 2 to 5 (prebuilt image) — other ARM boards: Debian 13 Trixie 32/64-bit OS | host | yes |
| RTL-SDR RTL2832U dongle (e.g. RTL2832U + R820T2) | DAB+ and FM radio (shared, one at a time) | for DAB+/FM |
| I2S DAC HAT (HiFiBerry, IQaudio, Allo…) | quality audio output | recommended |
| Spotify Premium account | Spotify Connect | for Spotify |
| An existing Snapcast server | multiroom | for multiroom |
| Ansible on your PC (`pip install ansible` or distro package) | provisioning of other ARM boards | no (Raspberry Pi: prebuilt image) |

The Pi needs network access (Ethernet or Wi-Fi): the web interface is
served on port 8080.

## 2. Installation

Three paths, in recommended order:

- **Method 1 (recommended)** — flash the prebuilt image with
  Raspberry Pi Imager: nothing to install by hand ([§2.1](#21-method-1-recommended--flash-the-piondes-image));
- **Method 2 (advanced)** — Ansible playbook, for a Raspberry Pi
  already running as a server and for other ARM boards
  ([§2.2](#22-method-2-advanced--other-arm-boards-provision-with-ansible));
- **Method 3 (development)** — manual build, for contributing
  ([§4](#4-method-3-development)).

### 2.1 Method 1 (recommended) — flash the PiOndes image

The prebuilt image ships everything: Raspberry Pi OS Lite (Debian 13
Trixie) plus PipeWire, Snapcast, welle-cli, shairport-sync and the
piondes server — everything except **Soloist** (Spotify
Connect): Spotify's terms forbid redistributing its binaries, and
builds expire 90 days after their build date; the Spotify page of
the interface downloads it in one click on first use. Same for
**camillaDSP** (advanced DSP engine): the DSP view of the interface
installs it in one click when needed (no root, `~/.local/bin`).
Step by step:

1. **Install** [Raspberry Pi Imager](https://www.raspberrypi.com/software/)
   on your computer.
2. **Launch it** with the PiOndes image list:

```sh
rpi-imager --repo https://github.com/piondes/piondes-app/releases/download/images-latest/os_list.json
```

3. **Choose the device** — your Raspberry Pi model — then the
   **PiOndes** OS: **64-bit** for a Pi 3/4/5, **32-bit** for a Pi 2.
   The Pi 1 and Zero are armv6: Raspberry Pi OS Trixie 32-bit does
   not support them.
4. **Customise the OS** (gear icon / *EDIT SETTINGS*) before writing:

   - **General**: the **hostname** (e.g. `piondes-livingroom`), the
     **username and its password** — this user becomes the piondes
     service user —, locale and time zone;
   - **Services**: **SSH enabled**, preferably with your **public SSH
     key** (paste the contents of `~/.ssh/id_ed25519.pub` or
     `~/.ssh/id_rsa.pub`);
   - **Options**: the **Wi-Fi** if the Pi is not on Ethernet — SSID,
     password and **country** (e.g. FR) — otherwise the Pi will be
     unreachable on first boot.

5. **Choose the storage** (the micro-SD card) and **write** the image;
   wait for the write to finish, then insert the card into the Pi.
6. **Power the Pi on**. On first boot, a dedicated service binds the
   image to the user created at flash time (SSH keys, per-user
   configuration) and starts the piondes service — allow **one to two
   minutes**, after which the interface is up — and stays up across
   reboots.
7. **Find the IP address** of the Pi on the router page (or
   `ping <hostname>.local`).
8. **Open the interface**: `http://<pi-ip>:8080/` from any device on
   the network; pick the language top right (FR/EN).
9. **First checks** ([§2.3](#23-verification)): Settings page — every
   tool must show "Installed"; the global volume slider proves
   PipeWire is operational.

The image is rebuilt and published for every release
(`image-v<version>` release, plus the stable `images-latest` tag the
`--repo` URL points at); contents and build details:
[`install/image/README.md`](install/image/README.md).

### 2.2 Method 2 (advanced) — other ARM boards, provision with Ansible

The prebuilt image targets Raspberry Pi hardware. This method also
suits a Raspberry Pi **already in place** — a box running as a
server that you do not want to reflash: the playbook provisions
PiOndes on the existing system. For another ARM board (Banana Pi,
Orange Pi…), start from a **Debian 13 Trixie** image for your board
(vendor or distro image) and let a playbook install the rest.

Two playbooks (`ansible.builtin` collection only):

- `install/ansible/piondes-aarch64.yml` — 64-bit Trixie (aarch64
  boards);
- `install/ansible/piondes-armhf.yml` — 32-bit Trixie (armhf boards):
  same tasks, **armhf** Snapcast `.deb` packages, **arm32** Soloist
  tarball and the welle-cli compilation patch for armhf.

**Brand-new board — SSH host key**: Ansible fails with
`Host key verification failed` until the Pi's key is in
`~/.ssh/known_hosts` (no interactive prompt, and `ssh-askpass` is not
installed). Two options:

```sh
# either: accept the key once by hand…
ssh <ssh-user>@<pi-ip> true        # answer "yes", the connection closes
# …or, if the IP was already used (another Pi, another image):
ssh-keygen -R <pi-ip>

# or: disable the check for this run (trusted LAN)
ANSIBLE_HOST_KEY_CHECKING=False ansible-playbook -i <pi-ip>, …
```

Then, from the repository root:

```sh
# 64-bit board:
ansible-playbook -i <pi-ip>, install/ansible/piondes-aarch64.yml \
  -u <ssh-user> -K

# 32-bit board:
ansible-playbook -i <pi-ip>, install/ansible/piondes-armhf.yml -u <ssh-user> -K
```

**Login and sudo password**: the login is the SSH user
(`-u <ssh-user>`, it also becomes the piondes service user), the sudo
password is requested by `-K` at launch. On Raspberry Pi OS, the user
created by Raspberry Pi Imager is sudo NOPASSWD by default
(`010_pi-nopasswd`): `-K` is then unnecessary. To avoid typing
passwords, everything can live in an inventory — see
`install/ansible/inventory.example.ini` (`ansible_user`,
`ansible_become_pass`, optionally encrypted with `ansible-vault`).
Without an SSH key, add `-k` (SSH password) or `ansible_ssh_pass`.

**Variables**: `piondes_release` (GitHub release of the server,
default `v0.7.16` — updated in the playbook on each new release, or
overridden per run with `-e piondes_release=v0.7.10`), `piondes_binary` (server binary already
compiled on the Ansible machine, takes priority over the release —
handy to test a cross-compiled binary), `piondes_user` (default: SSH
user), `piondes_reboot` (final Pi reboot, default `false`).

The playbook performs, in order:

- **system packages**: upgrades, PipeWire + WirePlumber, BlueZ and
  A2DP codecs (`libspa-0.2-bluetooth`), `mpv`, USB tools, rfkill,
  `rtl-sdr` (rtl_fm + rtl_power, FM radio);
- **udev rule** for rootless access to the RTL-SDR dongle;
- **Snapcast** (GitHub v0.35.0 `.deb` with PipeWire, arm64 or armhf);
- **Soloist** (official Spotify CDN tarball, arm64 or arm32);
- **welle-cli**: clones welle.io v2.7, applies the armhf compilation
  patch and flags (required on armhf — see §4.2), builds;
- **libsndfile1**: runtime library of the `redsea` binary (FM
  RDS) — redsea itself is **not installed here**: it is downloaded
  from the FM page of the interface (button, prebuilt binary of
  the redsea-v* release of the piondes repo, `~/.local/bin`, no
  root needed);
- **piondes server**: GitHub release by default, or `piondes_binary`,
  or compiled on the Pi (`-e piondes_release=`);
- **install.sh**: initial configuration
  (`~/.config/piondes/config.toml`), root helpers
  `piondes-boot-config`/`piondes-power`/`piondes-update` + sudoers
  entry `/etc/sudoers.d/piondes`, **user** systemd service
  `piondes.service` (same session as PipeWire),
  `loginctl enable-linger`, persistent journal, port 80 for UNDOK.

### 2.3 Verification

1. Open `http://<pi-ip>:8080/`.
   The REST API is documented and interactive on
   `http://<pi-ip>:8080/swagger-ui/` (OpenAPI spec generated from the
   code, served on `/api-docs/openapi.json`).
2. Settings page: every installed tool must show "Installed".
3. Working global volume (slider, top right): PipeWire is operational.
4. DAB+ page: run the scan, add favourites.
5. FM page: tune a local station (87.5–108 MHz, 100 kHz steps) —
   the RTL-SDR dongle is shared with DAB+ (one at a time). RDS
   station names come from `redsea`, **not preinstalled**: if the
   view reports "RDS unavailable", click the install button — it
   downloads the prebuilt binary (redsea-v* release) to
   `~/.local/bin` without root. A band scan (`rtl_power`) finds
   the receivable stations.
6. Multiroom page: start the local server, enable sharing — the Pi's
   audio is pushed to the other rooms.
7. Cast page (experimental receiver): install vibecast with the view's
   button, import a device-certificate bundle (`certs.json` —
   user-provided, see `plans/CAST_CERTS.md` in the repository), then
   cast YouTube or a podcast/radio app (Podcast Addict and Radio
   France, validated — with queue navigation) from a phone or desktop
   browser. **Sender note**: stock Google-certified Android phones
   currently reject this device identity at the Cast auth challenge
   and do not list the Pi — an open gap, not a hard limit (the
   reference lab receiver does work with stock phones through a
   fresh AirReceiver identity; see `plans/CAST_PLAN.md` §17). Until
   it is closed, stock phones stream over Bluetooth A2DP. Validated
   senders today: desktop Chrome and de-Googled/patched-GMS phones
   (ReVanced, microG).

### 2.4 Control: UNDOK and AI agents (MCP)

Two ways to drive piondes outside the browser, both **enabled from
the Settings page and persisted across sessions**:

- **UNDOK app (Android)** — the Pi is discovered as a SmartRadio on
  the network (SSDP, port 80 without privilege, set up by
  `install.sh`). Install UNDOK, force-stop it once to clear its
  cache, then connect: volume, modes, standby and the Browse button
  (favourites and DAB+ or internet radio stations). Each Pi has a
  unique identity — several Pis coexist as as many distinct
  SmartRadios.
- **AI agent (MCP server)** — enabled from Settings ("MCP server (AI
  assistant)"), the endpoint is `POST /mcp` (MCP, streamable HTTP
  transport): the agent reads the current track, sets the volume,
  switches sources, plays a radio, drives Snapcast. Also fill in the
  **room of the Pi in the house** (e.g. "Kitchen"): with one MCP
  server configured per Pi in the harness, the agent targets the
  right room — "turn up the volume in the kitchen". The `/piondes`
  skill in the repository (`skills/piondes/`) automates this
  selection.

### 2.5 I2S DAC, board and audio

DAC configuration happens **from the web interface** (Settings page,
"DAC, board and Pi audio" section): pick your board from the list
(HiFiBerry, IQaudio, Allo, JustBoom, PiFi, Audiophonics…), then
reboot the Pi. Like moOde, PiOndes **edits keys already present in
place** (`dtparam=audio`, the `nohdmi` parameter of the `vc4-kms-v3d`
line, a hand-added `disable-bt`…) and only **appends a block at the
end of the file for missing keys** — the rest of the file is
preserved, a `config.txt.piondes-bak` backup is created on each
change.

The same section drives the rest of the board:

- **HDMI output**: disabled via `dtoverlay=vc4-kms-v3d,nohdmi`;
- **on-board Bluetooth**: disabled via `dtoverlay=disable-bt` — useful
  when a USB dongle replaces it;
- **on-board Wi-Fi**: disabled via `dtoverlay=disable-wifi` — beware
  when on SSH over Wi-Fi;
- **board LEDs** (ACT and PWR): turned off via dedicated `dtparam`s.

By hand, this amounts to adding to `/boot/firmware/config.txt`:

```
dtparam=audio=off        # frees the on-board audio in favour of the DAC
dtoverlay=hifiberry-dacplus
```

Common overlay examples: `hifiberry-dac`, `hifiberry-dacplus`,
`hifiberry-dacplusadc`, `hifiberry-digi`, `iqaudio-dacplus`,
`allo-boss-dac`, `adafruit-max98357a`.

### 2.6 Updating

From the interface: **Settings → Update** — the server compares its
version with the latest GitHub release, downloads the binary and
installs it through the `piondes-update` helper (dedicated sudoers
entry), then restarts; the page reloads automatically. This is the
recommended path.

Otherwise, re-run the Ansible playbook with the desired release
(`-e piondes_release=v0.7.16`), or see Method 3 (development) for a
manual binary update.

## 3. Troubleshooting

| Symptom | Lead |
|---|---|
| "Offline" in the interface | `systemctl --user status piondes`, port 8080 already taken? |
| No logs with `journalctl -u piondes` | piondes is a **user** unit: use `journalctl --user -u piondes -f` (as the installing user). Logs lost on reboot? persistent journal: `sudo mkdir -p /var/log/journal && sudo systemctl restart systemd-journald` (install.sh does it) |
| A source stays "Unavailable" | Settings page: is the tool path correct? "Missing" badge? |
| DAB+ receives nothing | Antenna connected? `journalctl --user -u piondes`; does the dongle show up in `lsusb`? |
| FM fails to start or stays silent | Same dongle as DAB+: is DAB+ not already playing? Antenna connected (FM broadcast needs a decent one)? `rtl_fm` present (`apt install rtl-sdr`)? Is `rtl_fm` visible in Settings → tools? |
| No sound although playback progresses | DAC active? `pactl info` and `pactl list short sinks`; is the config.txt setting applied (reboot)? |
| Cannot write config.txt from the UI | Does `/etc/sudoers.d/piondes` exist? re-run `install/install.sh` |
| Snapcast connects then drops | Latency too low on Wi-Fi: raise it on the Multiroom page |
| Bluetooth: "Not Powered" (503) | The adapter is off: piondes powers it back on at startup and on each setting change; check `bluetoothctl show` (Powered: yes) and `rfkill list` (no block); re-run `install/install.sh` (AutoEnable=true in `/etc/bluetooth/main.conf`) |
| Bluetooth: the phone disconnects right after pairing | WirePlumber did not register the A2DP endpoints: on a headless Pi, its BlueZ monitor only starts if a seat session is "active" (console/graphical), never over SSH. Check `bluetoothctl show`: `Class` must contain the Rendering bit (`0x00400428` or `0x006c0428`, not `0x00000428`). Fix applied by `install/install.sh`: `~/.config/wireplumber/wireplumber.conf.d/50-bluez.conf` (disables `monitor.bluez.seat-monitoring`), then `systemctl --user restart wireplumber` |
| Soloist "another session is running" | An orphan soloist survives a brutal stop; it is killed at piondes restart, otherwise `pkill -x soloist` |
| Port 80 already taken / UNDOK does not see the server | piondes serves FSAPI on port 80 (required by UNDOK) thanks to the sysctl `net.ipv4.ip_unprivileged_port_start = 79` set by `install/install.sh` (`/etc/sysctl.d/99-piondes-fsapi.conf`); check `sysctl net.ipv4.ip_unprivileged_port_start` and that nothing occupies port 80 (`ss -ltn`) |

## 4. Method 3 (development)

The prebuilt image (or the Ansible playbook) is enough to install;
this section gathers the manual path (OS preparation tool by tool, compiling on the Pi,
cross-compiling from a PC) and build details.

### 4.1 Manual OS preparation (without Ansible)

Manual equivalent of what the playbook does, for a freshly flashed
board. On first boot:

```sh
sudo apt update && sudo apt full-upgrade -y
sudo apt install --no-install-recommends pipewire pipewire-alsa pipewire-pulse wireplumber
sudo apt install libspa-0.2-bluetooth
sudo apt install -y rfkill
# RTL-SDR tools (FM radio: rtl_fm, rtl_power)
sudo apt install -y rtl-sdr

# Snapcast (GitHub .deb with PipeWire)
# 32-bit: replace arm64 with armhf below
wget https://github.com/snapcast/snapcast/releases/download/v0.35.0/snapserver_0.35.0-1_arm64_trixie_with-pipewire.deb
wget https://github.com/snapcast/snapcast/releases/download/v0.35.0/snapclient_0.35.0-1_arm64_trixie_with-pipewire.deb
sudo dpkg -i snapserver_0.35.0-1_arm64_trixie_with-pipewire.deb
sudo dpkg -i snapclient_0.35.0-1_arm64_trixie_with-pipewire.deb
sudo apt-get -f install
sudo systemctl disable --now snapserver
sudo systemctl disable --now snapclient

# Soloist (official Spotify CDN tarball)
# 32-bit: soloist_release_arm32.tar.gz
wget https://soloist-builds.spotifycdn.com/soloist_release_arm64.tar.gz
tar -xzf soloist_release_arm64.tar.gz
sudo install -m 0755 soloist /usr/local/bin/soloist

# mpv
sudo apt-get install -y mpv
```

Soloist is not redistributable: the playbook, these commands — or
simply the interface, which downloads it in one click from the
Spotify page into `~/.local/bin` without root — fetch it from
Spotify's official CDN. All its parameters (device name, API key,
cache…) are configured in the interface; Soloist starts
automatically with the server as soon as it is configured. Builds
expire 90 days after their build date: the interface detects the
expiry (exit code 10) and re-downloads.

### 4.2 welle-cli (DAB+ radio) by hand

No recent official Raspberry Pi OS package: compile from the sources
([welle.io](https://github.com/AlbrechtL/welle.io)).

```sh
sudo apt install -y git build-essential cmake plocate libfaad-dev \
  libmpg123-dev libfftw3-dev librtlsdr-dev libusb-1.0-0-dev \
  mesa-common-dev libglu1-mesa-dev libpulse-dev libsoapysdr-dev \
  libairspy-dev libmp3lame-dev xxd libasound2-dev
git clone https://github.com/AlbrechtL/welle.io.git
cd welle.io
git checkout tags/v2.7
# On a 32-bit Pi (armhf, Pi 2), two adjustments are required:
# 1. libmpg123 (Trixie) only exports the _64 variant of
#    mpg123_framebyframe_decode; welle.io forces the plain name via
#    MPG123_NO_LARGENAME — remove that macro;
# 2. the renaming to _64 by mpg123.h requires _FILE_OFFSET_BITS=64.
# On 64-bit both are unnecessary but harmless.
sed -i 's|^#define MPG123_NO_LARGENAME.*|// patch: libmpg123 _64 symbols on armhf|' \
  src/backend/dab_decoder.h
cmake -B build -DBUILD_WELLE_IO=OFF \
  -DCMAKE_C_FLAGS="-D_FILE_OFFSET_BITS=64" \
  -DCMAKE_CXX_FLAGS="-D_FILE_OFFSET_BITS=64"
cmake --build build -j"$(nproc)"
sudo install -m 0755 build/welle-cli /usr/local/bin/welle-cli
```

Plug the RTL-SDR dongle, then check in the interface (DAB+ page) that
the source shows as "available" — the Settings page also shows each
tool's availability.

#### redsea (FM RDS) by hand

Optional: without it, FM works without station names. The
recommended path is the install button of the FM view (prebuilt
binary, no root). For a manual build (development), a small meson
build, dependencies all in Trixie:

```sh
sudo apt install -y meson ninja-build libliquid-dev libsndfile1-dev nlohmann-json3-dev
git clone https://github.com/windytan/redsea.git
cd redsea && git checkout v1.3.1
meson setup build && ninja -C build
sudo install -m 0755 build/redsea /usr/local/bin/redsea
```

### 4.3 Installing PiOndes without cross-compilation

Install Rust (rustup) and Node.js on the Pi, then run the
installation script (it compiles the backend; the `web/dist` front
must be built first: `cd web && npm install && npm run build`):

```sh
sudo apt install -y git curl build-essential
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
sudo apt install -y nodejs npm
git clone https://github.com/piondes/piondes-app.git
cd piondes-app
install/install.sh
```

The script performs:

- **system packages**: PipeWire + WirePlumber (audio stack), BlueZ
  and A2DP Bluetooth codecs (`libspa-0.2-bluetooth`), `snapclient`,
  USB tools;
- **udev rule** for rootless access to the RTL-SDR dongle;
- **initial configuration** in `~/.config/piondes/config.toml`;
- **compilation** of the Rust backend and installation in
  `/usr/local/bin/piondes`;
- **root helpers** `piondes-boot-config` (writing `config.txt`),
  `piondes-power` (clean shutdown) and `piondes-update` (binary update
  from the interface) + sudoers entry `/etc/sudoers.d/piondes`: this
  is what lets the interface act on the machine without a password
  (right limited to these binaries only);
- **user systemd service** `piondes.service` (same session as
  PipeWire) and `loginctl enable-linger` for a start without an open
  session.

Start:

```sh
systemctl --user daemon-reload && systemctl --user enable --now piondes
journalctl --user -u piondes -f      # follow the logs
```

The interface is available on `http://<pi-ip>:8080/`.

### 4.4 Cross-compiling from a PC

Compiling on the Pi is slow: an x86_64 PC produces the binary in a
few minutes. The project only has pure Rust dependencies (rustls,
zbus — no openssl, no C lib), cross-compilation only needs the
linker.

On the PC (once):

```sh
# 64-bit (Pi 3/4/5):
rustup target add aarch64-unknown-linux-gnu
sudo apt install -y gcc-aarch64-linux-gnu
# 32-bit (Pi 2, cf. piondes-armhf.yml playbook):
rustup target add armv7-unknown-linux-gnueabihf
sudo apt install -y gcc-arm-linux-gnueabihf libc6-dev-armhf-cross
```

The repository provides `server/.cargo/config.toml` which wires the
right linker. Then, front first (embedded in the binary by
rust-embed), then backend:

```sh
cd web && npm install && npm run build && cd ..
cd server && cargo build --release --target aarch64-unknown-linux-gnu
# or, for 32-bit:
cargo build --release --target armv7-unknown-linux-gnueabihf
```

The binaries are in `server/target/<target>/release/piondes`.
Deployment on the Pi:

```sh
scp server/target/aarch64-unknown-linux-gnu/release/piondes <user>@<ip>:/tmp
# then on the Pi:
sudo install -m 0755 /tmp/piondes /usr/local/bin/piondes
systemctl --user restart piondes
# or via the playbook: -e "piondes_binary=server/target/<target>/release/piondes"
```

**glibc caveat**: the binary is linked against the PC's libs; if the
PC has a newer glibc than the Pi's Trixie, it will refuse to start
("`GLIBC_2.xx' version not found"). The reliable alternative is
[cross](https://github.com/rust-embedded/cross) (build in Docker,
controlled environment):

```sh
cargo install cross
cd server && cross build --release --target aarch64-unknown-linux-gnu
```

### 4.5 GitHub Actions CI

A push on the `release` branch triggers
`.github/workflows/release.yml`: the front is built, then the server
cross-compiled for aarch64 and armv7; the binaries are published as a
**GitHub Release** (`v<version>` tag read from `server/Cargo.toml`,
files `piondes-<version>-aarch64`, `piondes-<version>-armv7` and
`SHA256SUMS`) — and also as artifacts on the **Actions** page. The
Ansible playbook and the interface's update button consume these
releases directly. Before each release, bump the version in
`server/Cargo.toml`: an existing release would be updated.
