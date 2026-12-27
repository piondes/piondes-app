#!/usr/bin/env bash
# build-image.sh — image PiOndes prête à flasher avec Raspberry Pi Imager.
#
# Choix A (plan validé) : personnalisation de l'image Raspberry Pi OS
# Lite Trixie OFFICIELLE, pinnée par somme de contrôle. Aucun build
# depuis zéro : on télécharge, on monte, on injecte, on compresse.
#
# Contenu de l'image (l'équivalent du playbook Ansible, cf.
# install/ansible/piondes-{aarch64,armhf}.yml — non modifiés) :
#   - pile audio PipeWire + mpv + BlueZ + Avahi ;
#   - snapclient/snapserver : .deb with-pipewire v0.35.0 (release
#     GitHub snapcast), services système désactivés (piondes pilote) ;
#   - soloist (Spotify Connect) : PAS embarqué — terms Spotify :
#     pas de redistribution des binaires + builds expirant à 90 j ;
#     il se télécharge depuis la page Spotify de l'interface ;
#   - camillaDSP v4.1.3 (backend PipeWire, aarch64 seulement) :
#     moteur DSP avancé optionnel (changements à chaud) — le moteur
#     interne (module-filter-chain) reste le défaut ;
#   - welle-cli v2.7 : compilé dans le chroot (flags armhf : retrait
#     de MPG123_NO_LARGENAME + -D_FILE_OFFSET_BITS=64) ;
#   - redesa v1.3.1 (RDS FM) : compilé dans le chroot (meson) —
#     optionnel au runtime : sans lui, la FM marche sans métadonnées ;
#   - rtl_fm + rtl_power (radio FM) : paquet rtl-sdr ;
#   - shairport-sync 5.9 : compilé --with-pipewire (le paquet Debian
#     n'a pas le backend PipeWire) ;
#   - binaire piondes (release GitHub) ;
#   - helpers root (piondes-boot-config, piondes-power, piondes-update) ;
#   - service utilisateur GLOBAL /etc/systemd/user/piondes.service
#     (pas de @CONFIG@ : le serveur résout ~/.config/piondes/config.toml
#     par défaut) et service first-boot qui lie l'image à l'utilisateur
#     créé au flashage par rpi-imager (sudoers NOPASSWD, linger,
#     démarrage du service utilisateur) ;
#   - clés SSH et machine-id retirées : régénérées au premier boot
#     (chaque Pi flashé est unique).
#
# Taille : la partition rootfs de l'image Lite de base est trop
# petite pour les paquets et la compilation — elle est agrandie de
# GROW_GIB avant le chroot, puis réduite au minimum après le build
# (l'image flashée s'étend de toute façon à toute la carte SD au
# premier boot, comportement standard de Raspberry Pi OS).
#
# Usage :
#   sudo ./build-image.sh --arch aarch64|armhf [--piondes-version 0.7.7]
#                        [--workdir /tmp/piondes-image] [--keep]
#
# Sortie : piondes-<version>-<arch>.img.xz + .sha256 dans le workdir.
#
# Prérequis hôte (cross-arch : qemu-user-static requis) :
#   losetup, sfdisk, truncate, mount, rsync, xz, e2fsck, resize2fs,
#   dumpe2fs, curl, qemu-user-static (binfmt configuré).

set -euo pipefail

# ---------------------------------------------------------------- variables

# Images de base officielles, pinnées (Trixie, déc. 2026). Mettre à
# jour la paire URL + SHA256 ensemble à chaque nouvelle image RPi OS.
BASE_AARCH64_URL="https://downloads.raspberrypi.com/raspios_lite_arm64/images/raspios_lite_arm64-2026-12-22/2026-12-22-raspios-trixie-arm64-lite.img.xz"
BASE_AARCH64_SHA256="3b8aa46f9bbac4bbcf38aeda827e2856c610b293deb283e71a9ed07bcaf592dc"
BASE_ARMHF_URL="https://downloads.raspberrypi.com/raspios_lite_armhf/images/raspios_lite_armhf-2026-12-22/2026-12-22-raspios-trixie-armhf-lite.img.xz"
BASE_ARMHF_SHA256="d9ead21a4e8d4109a37811b0a84594fc3c0dc095805943cc6a958d0da79a6dee"

# Marge ajoutée à la partition rootfs pour le build (paquets +
# compilation de welle-cli, redesa et shairport-sync), rendue après.
GROW_GIB=4

# Binaires préconstruits — mêmes sources que les playbooks.
SNAPCAST_BASE="https://github.com/snapcast/snapcast/releases/download/v0.35.0"
WELLE_REPO="https://github.com/AlbrechtL/welle.io.git"
# camillaDSP (moteur DSP avancé, backend PipeWire) : NON embarqué —
# téléchargeable depuis l'IHM (vue DSP, bouton « Installer
# camillaDSP », release camilladsp-v* du dépôt piondes : aarch64,
# armv7 et x86_64), sans droit root.
WELLE_VERSION="v2.7"
REDSEA_REPO="https://github.com/windytan/redsea.git"
REDSEA_VERSION="v1.3.1"
SHAIRPORT_REPO="https://github.com/mikebrady/shairport-sync.git"
SHAIRPORT_VERSION="5.9"

# Liste des releases (et non /releases/latest) : les tags image-v*
# (releases d'images SD) ne sont pas des releases logicielles et ne
# doivent jamais être retenus.
PIONDES_REPO_API="https://api.github.com/repos/piondes/piondes-app/releases?per_page=30"
PIONDES_DL="https://github.com/piondes/piondes-app/releases/download"

ARCH=""
PIONDES_VERSION="latest"
WORKDIR="$(pwd)/image-build"
KEEP=0

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# Racine du dépôt : install/image/../..
REPO_DIR="$(cd "${SCRIPT_DIR}/../.." && pwd)"

usage() {
  sed -n '2,36p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
  exit 1
}

while [ $# -gt 0 ]; do
  case "$1" in
    --arch) ARCH="${2:?}"; shift 2 ;;
    --piondes-version) PIONDES_VERSION="${2:?}"; shift 2 ;;
    --workdir) WORKDIR="${2:?}"; shift 2 ;;
    --keep) KEEP=1; shift ;;
    -h|--help) usage ;;
    *) echo "option inconnue : $1" >&2; usage ;;
  esac
done

case "$ARCH" in
  aarch64|armhf) ;;
  *) echo "erreur : --arch aarch64|armhf requis" >&2; usage ;;
esac

[ "$(id -u)" -eq 0 ] || { echo "erreur : root requis (mount en loop)" >&2; exit 1; }

for tool in losetup sfdisk truncate rsync xz e2fsck resize2fs dumpe2fs curl; do
  command -v "$tool" >/dev/null || { echo "erreur : $tool absent sur l'hôte" >&2; exit 1; }
done

# ---------------------------------------------------------------- profils

case "$ARCH" in
  aarch64)
    BASE_URL="$BASE_AARCH64_URL"; BASE_SHA256="$BASE_AARCH64_SHA256"
    PIONDES_SUFFIX="aarch64"
    SNAPCLIENT_DEB="${SNAPCAST_BASE}/snapclient_0.35.0-1_arm64_trixie_with-pipewire.deb"
    SNAPSERVER_DEB="${SNAPCAST_BASE}/snapserver_0.35.0-1_arm64_trixie_with-pipewire.deb"
    EMULATED_BIN="/usr/bin/qemu-aarch64-static"
    ;;
  armhf)
    BASE_URL="$BASE_ARMHF_URL"; BASE_SHA256="$BASE_ARMHF_SHA256"
    PIONDES_SUFFIX="armv7"
    SNAPCLIENT_DEB="${SNAPCAST_BASE}/snapclient_0.35.0-1_armhf_trixie_with-pipewire.deb"
    SNAPSERVER_DEB="${SNAPCAST_BASE}/snapserver_0.35.0-1_armhf_trixie_with-pipewire.deb"
    EMULATED_BIN="/usr/bin/qemu-arm-static"
    ;;
esac

# qemu nécessaire sauf si l'hôte est de la même architecture.
QEMU_BIN=""
if [ "$(uname -m)" != "$ARCH" ]; then
  QEMU_BIN="$EMULATED_BIN"
  [ -x "$QEMU_BIN" ] || { echo "erreur : $QEMU_BIN absent — installer qemu-user-static" >&2; exit 1; }
fi

# Version de piondes : explicite ou dernière release vX.Y.Z.
if [ "$PIONDES_VERSION" = "latest" ]; then
  PIONDES_VERSION="$(curl -fsSL "$PIONDES_REPO_API" \
    | grep -o '"tag_name": "v[0-9][0-9]*\.[0-9][0-9]*\.[0-9][0-9]*"' | head -1 \
    | sed 's/.*"tag_name": "//;s/"$//')"
  PIONDES_VERSION="${PIONDES_VERSION#v}"
  [ -n "$PIONDES_VERSION" ] || { echo "erreur : version piondes introuvable (API GitHub)" >&2; exit 1; }
fi
PIONDES_URL="${PIONDES_DL}/v${PIONDES_VERSION}/piondes-${PIONDES_VERSION}-${PIONDES_SUFFIX}"

mkdir -p "$WORKDIR"
cd "$WORKDIR"

LOOP_DEV=""
ROOT_MNT="${WORKDIR}/root"
RESOLV_BAK="${WORKDIR}/resolv.conf.bak"

cleanup() {
  set +e
  if [ -n "$LOOP_DEV" ]; then
    for m in "$ROOT_MNT/dev/pts" "$ROOT_MNT/dev" "$ROOT_MNT/sys" \
             "$ROOT_MNT/proc" "$ROOT_MNT"; do
      mountpoint -q "$m" && umount "$m"
    done
    losetup -d "$LOOP_DEV"
  fi
  [ "$KEEP" = "1" ] || rm -rf "$ROOT_MNT"
}
trap cleanup EXIT

echo "==> [1/8] Image de base ${ARCH} (vérification SHA256)"
BASE_XZ="${WORKDIR}/base.img.xz"
curl -fsSL --retry 3 -o "$BASE_XZ" "$BASE_URL"
echo "$BASE_SHA256  $(basename "$BASE_XZ")" | sha256sum -c -
xz -d -k -f "$BASE_XZ"
BASE_IMG="${WORKDIR}/base.img"

echo "==> [2/8] Agrandissement de la partition rootfs (+${GROW_GIB} Gio pour le build)"
# La partition 2 de l'image Lite a ~1,5 Gio libre : insuffisant pour
# les paquets et la compilation. On étend le fichier, la partition 2,
# puis le système de fichiers ; la place est rendue à l'étape 5.
truncate -s "+${GROW_GIB}G" "$BASE_IMG"
echo ", +" | sfdisk --no-reread -N 2 "$BASE_IMG"
LOOP_DEV="$(losetup -fP --show "$BASE_IMG")"
resize2fs -f "${LOOP_DEV}p2" >/dev/null 2>&1

echo "==> [3/8] Montage du système de fichiers"
mkdir -p "$ROOT_MNT"
mount "${LOOP_DEV}p2" "$ROOT_MNT"

echo "==> [4/8] Injection PiOndes (overlay, helpers, binaire)"
mkdir -p "$ROOT_MNT/usr/local/share/piondes"
rsync -aK "${SCRIPT_DIR}/rootfs/" "$ROOT_MNT/"
install -m 0755 "${REPO_DIR}/install/piondes-boot-config.sh" \
  "$ROOT_MNT/usr/local/bin/piondes-boot-config"
install -m 0755 "${REPO_DIR}/install/piondes-power.sh" \
  "$ROOT_MNT/usr/local/bin/piondes-power"
install -m 0755 "${REPO_DIR}/install/piondes-update.sh" \
  "$ROOT_MNT/usr/local/bin/piondes-update"
install -m 0644 "${REPO_DIR}/install/config.example.toml" \
  "$ROOT_MNT/usr/local/share/piondes/config.example.toml"
# Binaire piondes : téléchargé côté hôte (pas de retry réseau sous
# qemu), déposé directement en place.
curl -fsSL --retry 3 -o "$ROOT_MNT/usr/local/bin/piondes" "$PIONDES_URL"
chmod 0755 "$ROOT_MNT/usr/local/bin/piondes"
# Empreinte de la version embarquée (diagnostic, support).
printf 'piondes %s (%s)\nbase %s\n' \
  "$PIONDES_VERSION" "$ARCH" "$(basename "$BASE_URL")" \
  > "$ROOT_MNT/usr/local/share/piondes/image-release"

echo "==> [5/8] Installation dans le chroot (paquets, compilation)"
mount --bind /proc "$ROOT_MNT/proc"
mount --bind /sys  "$ROOT_MNT/sys"
mount --bind /dev  "$ROOT_MNT/dev"
mount --bind /dev/pts "$ROOT_MNT/dev/pts"
# DNS du temps du chroot ; l'original est restauré ensuite.
if [ -e "$ROOT_MNT/etc/resolv.conf" ]; then
  mv "$ROOT_MNT/etc/resolv.conf" "$RESOLV_BAK" 2>/dev/null || true
fi
cp -f /etc/resolv.conf "$ROOT_MNT/etc/resolv.conf"
if [ -n "$QEMU_BIN" ]; then
  cp -f "$QEMU_BIN" "$ROOT_MNT/usr/bin/qemu-emulator-static"
fi

# Le script d'installation tourne DANS le chroot : apt et les
# compilations voient la cible, jamais l'hôte.
cat > "$ROOT_MNT/tmp/piondes-image-install.sh" <<EOF
#!/bin/bash
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive

echo "--> chroot : paquets (pile audio + dépendances de compilation)"
apt-get update
# Pile audio et runtime (liste du playbook, INSTALL_FR.md §4.1) —
# rtl-sdr apporte rtl_fm et rtl_power (radio FM).
apt-get install -y --no-install-recommends \\
  pipewire pipewire-alsa pipewire-pulse wireplumber libspa-0.2-bluetooth \\
  rfkill mpv bluez avahi-daemon curl git ca-certificates xxd plocate \\
  rtl-sdr
# Dépendances de compilation de welle-cli, redesa et shairport-sync
# (purge ensuite : l'image reste légère).
apt-get install -y --no-install-recommends \\
  build-essential cmake pkg-config autoconf automake libtool \\
  libasound2-dev libfaad-dev libmpg123-dev libfftw3-dev librtlsdr-dev \\
  libusb-1.0-0-dev mesa-common-dev libglu1-mesa-dev libpulse-dev \\
  libsoapysdr-dev libairspy-dev libmp3lame-dev \\
  libssl-dev libpopt-dev libdaemon-dev libavahi-client-dev libconfig-dev \\
  libsndfile-dev libpipewire-0.3-dev \\
  meson ninja-build libliquid-dev nlohmann-json3-dev

echo "--> chroot : snapclient + snapserver (.deb with-pipewire)"
curl -fsSL --retry 3 -o /tmp/snapclient.deb "${SNAPCLIENT_DEB}"
curl -fsSL --retry 3 -o /tmp/snapserver.deb "${SNAPSERVER_DEB}"
apt-get install -y /tmp/snapclient.deb /tmp/snapserver.deb
# piondes pilote les processus : pas de services système autonomes.
systemctl disable snapclient.service 2>/dev/null || true
systemctl disable snapserver.service 2>/dev/null || true

echo "--> chroot : welle-cli ${WELLE_VERSION} (compilation)"
git clone --depth 1 --branch "${WELLE_VERSION}" "${WELLE_REPO}" /usr/local/src/welle.io
EOF

# Spécifique armhf : les correctifs de compilation du playbook
# (libmpg123 Trixie n'exporte plus les symboles off_t en nom plein).
if [ "$ARCH" = "armhf" ]; then
  cat >> "$ROOT_MNT/tmp/piondes-image-install.sh" <<'EOF'
sed -i '/^#define MPG123_NO_LARGENAME/d' /usr/local/src/welle.io/src/backend/dab_decoder.h
cmake -B /usr/local/src/welle.io/build -DBUILD_WELLE_IO=OFF \
  -DCMAKE_C_FLAGS="-D_FILE_OFFSET_BITS=64" \
  -S /usr/local/src/welle.io
EOF
else
  cat >> "$ROOT_MNT/tmp/piondes-image-install.sh" <<'EOF'
cmake -B /usr/local/src/welle.io/build -DBUILD_WELLE_IO=OFF \
  -S /usr/local/src/welle.io
EOF
fi

cat >> "$ROOT_MNT/tmp/piondes-image-install.sh" <<EOF
cmake --build /usr/local/src/welle.io/build -j\$(nproc)
install -m 0755 /usr/local/src/welle.io/build/welle-cli /usr/local/bin/welle-cli

echo "--> chroot : redesa ${REDSEA_VERSION} (RDS FM, meson)"
git clone --depth 1 --branch "${REDSEA_VERSION}" "${REDSEA_REPO}" /usr/local/src/redsea
meson setup /usr/local/src/redsea-build /usr/local/src/redsea
ninja -C /usr/local/src/redsea-build
install -m 0755 /usr/local/src/redsea-build/redesa /usr/local/bin/redesa

echo "--> chroot : shairport-sync ${SHAIRPORT_VERSION} (backend PipeWire)"
git clone --depth 1 --branch "${SHAIRPORT_VERSION}" "${SHAIRPORT_REPO}" /usr/local/src/shairport-sync
cd /usr/local/src/shairport-sync
autoreconf -fi
# Le paquet Debian n'a pas le backend PipeWire (choix du mainteneur) :
# même version 5.x compilée --with-pipewire. Décodeur Hammerton (léger,
# adapté aux Pi 1/2) ; FFmpeg explicitement écarté. Mêmes options que
# le playbook (--without-ffmpeg exige un décodeur : Hammerton).
./configure --without-ffmpeg --with-pipewire --with-avahi --with-ssl=openssl \\
  --with-hammerton --without-configfiles
make -j\$(nproc)
make install

echo "--> chroot : nettoyage"
rm -rf /usr/local/src/welle.io /usr/local/src/shairport-sync /usr/local/src/redsea /usr/local/src/redsea-build
rm -f /tmp/snapclient.deb /tmp/snapserver.deb
apt-get purge -y \\
  build-essential cmake pkg-config autoconf automake libtool git \\
  libasound2-dev libfaad-dev libmpg123-dev libfftw3-dev librtlsdr-dev \\
  libusb-1.0-0-dev mesa-common-dev libglu1-mesa-dev libpulse-dev \\
  libsoapysdr-dev libairspy-dev libmp3lame-dev \\
  libssl-dev libpopt-dev libdaemon-dev libavahi-client-dev libconfig-dev \\
  libsndfile-dev libpipewire-0.3-dev \\
  meson ninja-build libliquid-dev nlohmann-json3-dev
apt-get autoremove -y
apt-get clean
rm -rf /var/lib/apt/lists/*

echo "--> chroot : réglages système (identiques à install/install.sh)"
# Règle udev RTL-SDR : le dongle DAB+ accessible sans root.
cat > /etc/udev/rules.d/60-rtlsdr.rules <<'RULE'
SUBSYSTEM=="usb", ATTRS{idVendor}=="0bda", ATTRS{idProduct}=="2838", MODE="0660", GROUP="plugdev"
RULE
# BlueZ : allumage auto de l'adaptateur au boot (sinon un Pi headless
# démarre éteint et refuse Discoverable), classe « enceinte audio »,
# visibilité permanente.
sed -i -E 's/^#?[[:space:]]*AutoEnable[[:space:]]*=.*/AutoEnable=true/' /etc/bluetooth/main.conf
grep -q '^AutoEnable' /etc/bluetooth/main.conf || printf 'AutoEnable=true\n' >> /etc/bluetooth/main.conf
sed -i -E 's/^#?[[:space:]]*Class[[:space:]]*=.*/Class = 0x240428/' /etc/bluetooth/main.conf
grep -q '^Class =' /etc/bluetooth/main.conf || sed -i '/^\[General\]/a Class = 0x240428' /etc/bluetooth/main.conf
sed -i -E 's/^#?[[:space:]]*DiscoverableTimeout[[:space:]]*=.*/DiscoverableTimeout = 0/' /etc/bluetooth/main.conf
grep -q '^DiscoverableTimeout' /etc/bluetooth/main.conf || sed -i '/^\[General\]/a DiscoverableTimeout = 0' /etc/bluetooth/main.conf
# Sans le plugin sap, bluetoothd enregistre un service « SIM Access »
# et les téléphones classent le Pi comme un téléphone, pas une enceinte.
mkdir -p /etc/systemd/system/bluetooth.service.d
printf '[Service]\nExecStart=\nExecStart=/usr/libexec/bluetooth/bluetoothd --noplugin=sap\n' \
  > /etc/systemd/system/bluetooth.service.d/piondes-nosap.conf
# Port 80 liables sans privilège : UNDOK ne configure que l'IP, le
# listener FSAPI écoute donc sur 80 — sinon il se désactive (erreur
# loggée) et la découverte n'apparaît pas.
printf 'net.ipv4.ip_unprivileged_port_start = 79\n' > /etc/sysctl.d/99-piondes-fsapi.conf
# Les images officielles Trixie embarquent des états rfkill persistés
# (systemd-rfkill, datés du build de la Foundation) dont le
# Bluetooth soft-blocké pour l'UART PL011 — restauré à chaque boot
# sur Pi 3/4, l'adaptateur reste éteint malgré AutoEnable (constaté
# au flash réel). On purge l'état empoisonné : fresh flash = rien
# restauré, adaptateur libre.
rm -f /var/lib/systemd/rfkill/*:bluetooth

echo "--> chroot : unicité de chaque Pi flashé"
# Clés SSH régénérées au premier boot par piondes-ssh-keys.service
# (sshd refuse de démarrer sans clés d'hôte).
rm -f /etc/ssh/ssh_host_*
# machine-id vide : systemd en génère un nouveau au boot.
truncate -s 0 /etc/machine-id
rm -f /var/lib/dbus/machine-id

echo "--> chroot : journal persistant (logs conservés après reboot)"
mkdir -p /var/log/journal

echo "--> chroot : services"
# Régénération des clés SSH (le build les retire pour l'unicité,
# sshd refuse de démarrer sans elles).
systemctl enable piondes-ssh-keys.service
# First-boot : lie l'image à l'utilisateur créé au flashage.
systemctl enable piondes-firstboot.service
EOF

chmod +x "$ROOT_MNT/tmp/piondes-image-install.sh"
if [ -n "$QEMU_BIN" ]; then
  chroot "$ROOT_MNT" /usr/bin/qemu-emulator-static /bin/bash /tmp/piondes-image-install.sh
else
  chroot "$ROOT_MNT" /bin/bash /tmp/piondes-image-install.sh
fi
rm -f "$ROOT_MNT/tmp/piondes-image-install.sh"
[ -n "$QEMU_BIN" ] && rm -f "$ROOT_MNT/usr/bin/qemu-emulator-static"

echo "==> [6/8] Démontage, vérification et réduction du système de fichiers"
umount "$ROOT_MNT/dev/pts" "$ROOT_MNT/dev" "$ROOT_MNT/sys" "$ROOT_MNT/proc"
# DNS d'origine restauré.
rm -f "$ROOT_MNT/etc/resolv.conf"
[ -f "$RESOLV_BAK" ] && mv "$RESOLV_BAK" "$ROOT_MNT/etc/resolv.conf"
umount "$ROOT_MNT"

e2fsck -fp "${LOOP_DEV}p2" >/dev/null 2>&1
# Réduction : le système de fichiers revient au plus juste, la
# partition 2 et le fichier image sont rognés en conséquence — flash
# plus rapide, archive plus petite. La carte SD s'étend au premier
# boot de toute façon (comportement Raspberry Pi OS).
resize2fs -M "${LOOP_DEV}p2" >/dev/null 2>&1
FS_BLOCKS="$(dumpe2fs -h "${LOOP_DEV}p2" 2>/dev/null | awk '/^Block count:/{print $3}')"
FS_BLOCKSIZE="$(dumpe2fs -h "${LOOP_DEV}p2" 2>/dev/null | awk '/^Block size:/{print $3}')"
[ -n "$FS_BLOCKS" ] && [ -n "$FS_BLOCKSIZE" ] \
  || { echo "erreur : taille du système de fichiers illisible" >&2; exit 1; }
# Secteurs nécessaires + marge alignée au Mio (le boot doit rester
# avant, la partition 2 est la dernière).
FS_SECTORS=$(( FS_BLOCKS * FS_BLOCKSIZE / 512 ))
NEW_SECTORS=$(( (FS_SECTORS / 2048 + 2) * 2048 ))
losetup -d "$LOOP_DEV"
LOOP_DEV=""
# Partition 2 : même départ, nouvelle taille.
START_SECTOR="$(sfdisk --dump "$BASE_IMG" \
  | awk -F'[ ,:]+' '/^[^#]*2 *:/ {for (i=1; i<=NF; i++) if ($i ~ /^start/) print $(i+1)}')"
[ -n "$START_SECTOR" ] || { echo "erreur : secteur de départ de la partition 2 illisible" >&2; exit 1; }
echo "${START_SECTOR}, ${NEW_SECTORS}, 83" | sfdisk --no-reread --force -N 2 "$BASE_IMG"
truncate -s "$(( (START_SECTOR + NEW_SECTORS) * 512 ))" "$BASE_IMG"

echo "==> [7/8] Compression"
OUT_IMG="piondes-${PIONDES_VERSION}-${ARCH}.img"
mv "$BASE_IMG" "$OUT_IMG"
rm -f "$BASE_XZ"
xz -T0 -6 "$OUT_IMG"

echo "==> [8/8] Somme de contrôle"
sha256sum "${OUT_IMG}.xz" > "${OUT_IMG}.xz.sha256"

echo ""
echo "Image prête : ${WORKDIR}/${OUT_IMG}.xz"
echo "Flash avec rpi-imager → image personnalisée → configurer utilisateur, SSH, WiFi."
