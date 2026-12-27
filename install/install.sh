#!/usr/bin/env bash
# Installation de PiOndes sur Raspberry Pi OS (Trixie, 64 bits).
#
# À exécuter sur le Pi, dans le dépôt : install/install.sh
#
# Usage :
#   install/install.sh [--no-build] [--binary <chemin>]
#
#     --no-build         ne compile rien : le binaire du serveur est issu
#                        d'une compilation ailleurs (PC, cross-compilation).
#                        Il est recherché, par ordre de préférence, dans
#                        server/target/aarch64-unknown-linux-gnu/release/
#                        puis server/target/release/. Le front est déjà
#                        embarqué dans le binaire (rust-embed) : rien à
#                        builder, et rustup/cargo ne sont pas requis sur
#                        le Pi.
#     --binary <chemin>  avec --no-build : utilise ce binaire au lieu des
#                        emplacements par défaut (ex. scp depuis un PC).
#
# Pré-requis manuels (non automatisables) :
#  - Overlay device-tree du DAC I2S activé dans /boot/firmware/config.txt
#    (ex. dtoverlay=hifiberry-dacplus pour un HiFiBerry DAC+).
#  - Binaire Soloist téléchargé depuis Spotify for Developers
#    (https://developer.spotify.com) : il n'est pas redistribuable et ne peut
#    pas être récupéré par ce script. Le déposer dans /usr/local/bin/ (défaut de la
#    configuration piondes, modifiable dans l'UI).
#  - camillaDSP (moteur DSP avancé, optionnel) : rien à faire —
#    téléchargeable depuis l'interface (vue DSP, bouton « Installer
#    camillaDSP ») dans ~/.local/bin, sans droit root ; l'égaliseur
#    fonctionne sans lui (moteur interne PipeWire).
#  - welle-cli : pas de paquet Raspberry Pi OS officiel, il faut le compiler
#    depuis les sources (https://github.com/AlbrechtL/welle.io) :
#      cmake -B build -DBUILD_WELLE_IO=OFF && cmake --build build
#    puis installer le binaire welle-cli dans /usr/local/bin/.

set -euo pipefail

NO_BUILD=0
BINARY_PATH=""
usage() {
  sed -n '3,20p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//;s/^#//'
}
while [ $# -gt 0 ]; do
  case "$1" in
    --no-build) NO_BUILD=1 ;;
    --binary)
      [ $# -ge 2 ] || { echo "option --binary : chemin manquant" >&2; exit 1; }
      BINARY_PATH="$2"
      shift
      ;;
    -h|--help) usage; exit 0 ;;
    *) echo "option inconnue : $1" >&2; usage >&2; exit 1 ;;
  esac
  shift
done

INSTALL_USER="${SUDO_USER:-$(id -un)}"
INSTALL_GROUP="$(id -gn "${INSTALL_USER}")"
REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

echo "=== Installation de PiOndes pour l'utilisateur ${INSTALL_USER} ==="

# 1. Paquets système : pile audio, Bluetooth, outils RTL-SDR (rtl_fm,
#    rtl_power : radio FM).
sudo apt-get update
sudo apt-get install -y \
  pipewire pipewire-audio wireplumber pulseaudio-utils \
  libspa-0.2-bluetooth \
  bluez rfkill \
  libusb-1.0-0 usbutils \
  rtl-sdr

# 2. Règle udev pour l'accès au dongle RTL-SDR sans root.
echo "SUBSYSTEM==\"usb\", ATTRS{idVendor}==\"0bda\", ATTRS{idProduct}==\"2838\", MODE=\"0660\", GROUP=\"plugdev\"" \
  | sudo tee /etc/udev/rules.d/60-rtlsdr.rules >/dev/null
sudo udevadm control --reload-rules
sudo udevadm trigger

# 3. BlueZ : allumage automatique de l'adaptateur au démarrage du service.
#    Sans AutoEnable=true, un Pi headless démarre avec l'adaptateur éteint
#    et BlueZ refuse Discoverable (« org.bluez.Error.Failed: Not Powered »).
MAIN_CONF=/etc/bluetooth/main.conf
if [ -f "${MAIN_CONF}" ]; then
  if grep -qE "^#?[[:space:]]*AutoEnable[[:space:]]*=" "${MAIN_CONF}"; then
    sudo sed -i -E "s/^#?[[:space:]]*AutoEnable[[:space:]]*=.*/AutoEnable=true/" "${MAIN_CONF}"
  else
    sudo sed -i "/^\[Policy\]/a AutoEnable=true" "${MAIN_CONF}"
  fi
  # Classe d'appareil « enceinte audio » (Audio + Rendering, majeure
  # Audio/Video, mineure HiFi) : sans elle, les téléphones affichent un
  # profil « téléphone » au lieu de l'enceinte.
  if grep -qE "^#?[[:space:]]*Class[[:space:]]*=" "${MAIN_CONF}"; then
    sudo sed -i -E "s/^#?[[:space:]]*Class[[:space:]]*=.*/Class = 0x240428/" "${MAIN_CONF}"
  else
    sudo sed -i "/^\[General\]/a Class = 0x240428" "${MAIN_CONF}"
  fi
  # Visibilité permanente : par défaut BlueZ coupe la découverte au bout
  # de 3 minutes (DiscoverableTimeout = 180).
  if grep -qE "^#?[[:space:]]*DiscoverableTimeout[[:space:]]*=" "${MAIN_CONF}"; then
    sudo sed -i -E "s/^#?[[:space:]]*DiscoverableTimeout[[:space:]]*=.*/DiscoverableTimeout = 0/" "${MAIN_CONF}"
  else
    sudo sed -i "/^\[General\]/a DiscoverableTimeout = 0" "${MAIN_CONF}"
  fi
  # Plugin sap : bluetoothd enregistre par défaut un service « SIM Access »
  # (0x112D) — un service de TÉLÉPHONE. Les téléphones classent alors le Pi
  # comme un téléphone après appairage (icône), au lieu d'une enceinte.
  # Une enceinte A2DP n'a que faire de SAP : override systemd --noplugin=sap.
  BLUETOOTHD="$(systemctl cat bluetooth 2>/dev/null | sed -n 's/^ExecStart=//p' | head -1)"
  [ -n "${BLUETOOTHD}" ] || BLUETOOTHD=/usr/libexec/bluetooth/bluetoothd
  sudo mkdir -p /etc/systemd/system/bluetooth.service.d
  printf '[Service]\nExecStart=\nExecStart=%s --noplugin=sap\n' "${BLUETOOTHD}" \
    | sudo tee /etc/systemd/system/bluetooth.service.d/piondes-nosap.conf >/dev/null
  sudo systemctl daemon-reload
  sudo systemctl restart bluetooth
  echo "BlueZ : AutoEnable=true, Class=0x240428 (enceinte audio)"
fi

# 3bis. rfkill : un blocage soft persisté (état sauvegardé par systemd-rfkill,
#    hérité d'un blocage antérieur) rend l'adaptateur muet pour BlueZ
#    (« off-blocked », power on impossible). Débloque pour l'usage enceinte.
if command -v rfkill >/dev/null 2>&1; then
  if rfkill list bluetooth 2>/dev/null | grep -q "Soft blocked: yes\|Hard blocked: yes"; then
    sudo rfkill unblock bluetooth
    echo "rfkill : Bluetooth débloqué"
  fi
fi

# 3ter. WirePlumber : par défaut le monitor BlueZ ne démarre que si le seat
#    logind est « active » (session graphique/console ouverte). Sur un Pi
#    headless en SSH l'état reste « online » : aucun endpoint A2DP n'est
#    enregistré, le bit Rendering du CoD disparaît et les téléphones sont
#    rejetés immédiatement après l'appairage. On désactive la feature
#    seat-monitoring pour que le monitor démarre toujours, et on retire
#    les profils casque HFP/HSP (enceinte sans micro).
WP_CONF_DIR="/home/${INSTALL_USER}/.config/wireplumber/wireplumber.conf.d"
mkdir -p "${WP_CONF_DIR}"
cat > "${WP_CONF_DIR}/50-bluez.conf" <<'EOF'
wireplumber.profiles = {
  main = {
    monitor.bluez.seat-monitoring = disabled
  }
}

monitor.bluez.properties = {
  bluez5.enable-hfphsp = false
}
EOF
chown -R "${INSTALL_USER}:${INSTALL_GROUP}" "${WP_CONF_DIR}"
WP_UID="$(id -u "${INSTALL_USER}")"
if sudo -u "${INSTALL_USER}" XDG_RUNTIME_DIR="/run/user/${WP_UID}" \
    systemctl --user is-active --quiet wireplumber 2>/dev/null; then
  sudo -u "${INSTALL_USER}" XDG_RUNTIME_DIR="/run/user/${WP_UID}" \
    systemctl --user restart wireplumber
fi
echo "WirePlumber : monitor BlueZ actif sans session seat (headless)"

# 3quater. Port 80 pour le service utilisateur (compatibilité UNDOK) :
#    l'app Android UNDOK ne permet de configurer que l'IP, pas le port —
#    le serveur FSAPI doit écouter sur 80. piondes tourne en service
#    utilisateur (même session que PipeWire, sans root) : on abaisse le
#    premier port privilégié à 79 pour que piondes (et le stub du spike)
#    puissent binder le port 80 sans privilège. Sur un Pi appliance
#    mono-utilisateur, l'impact est négligeable ; alternative plus fine
#    mais fragile : setcap cap_net_bind_service sur le binaire (perdu à
#    chaque mise à jour par cp).
UNPRIV_PORT_CONF=/etc/sysctl.d/99-piondes-fsapi.conf
if [ "$(cat "${UNPRIV_PORT_CONF}" 2>/dev/null)" != "net.ipv4.ip_unprivileged_port_start = 79" ]; then
  echo 'net.ipv4.ip_unprivileged_port_start = 79' \
    | sudo tee "${UNPRIV_PORT_CONF}" >/dev/null
  sudo sysctl --system >/dev/null
  echo "sysctl : ports >= 80 liables sans privilège (${UNPRIV_PORT_CONF})"
fi

# 4. Configuration persistée de l'application.
CONFIG_DIR="/home/${INSTALL_USER}/.config/piondes"
mkdir -p "${CONFIG_DIR}"
if [ ! -f "${CONFIG_DIR}/config.toml" ]; then
  cp "${REPO_DIR}/install/config.example.toml" "${CONFIG_DIR}/config.toml"
  echo "Configuration créée : ${CONFIG_DIR}/config.toml"
fi
# Le répertoire (pas seulement le fichier) doit appartenir à l'utilisateur :
# le service tourne en session utilisateur et écrit des fichiers temporaires
# et .bak dedans à chaque sauvegarde — un répertoire root rendrait toute
# persistance impossible (EACCES).
chown -R "${INSTALL_USER}:${INSTALL_GROUP}" "${CONFIG_DIR}"

# 5. Backend Rust : compilation locale, ou binaire issu d'ailleurs
#    (--no-build : le front est déjà embarqué dans le binaire).
if [ "${NO_BUILD}" -eq 1 ]; then
  if [ -n "${BINARY_PATH}" ]; then
    BINARY="${BINARY_PATH}"
  else
    BINARY=""
    for candidate in \
      "${REPO_DIR}/server/target/aarch64-unknown-linux-gnu/release/piondes" \
      "${REPO_DIR}/server/target/release/piondes"
    do
      if [ -f "${candidate}" ]; then BINARY="${candidate}"; break; fi
    done
  fi
  if [ -z "${BINARY}" ] || [ ! -f "${BINARY}" ]; then
    echo "ERROR (--no-build) : binaire du serveur introuvable." >&2
    echo "Déposez le binaire compilé ailleurs (cross-compilation) via :" >&2
    echo "  scp piondes pi@<ip>:piondes-app/server/target/aarch64-unknown-linux-gnu/release/" >&2
    echo "ou indiquez son chemin : install/install.sh --no-build --binary /chemin/piondes" >&2
    exit 1
  fi
  echo "=== Binaire fourni (pas de compilation) : ${BINARY} ==="
  sudo install -m 0755 "${BINARY}" /usr/local/bin/piondes
else
  echo "=== Compilation du backend (rustup/cargo requis) ==="
  # Le front doit être buildé AVANT : rust-embed embarque web/dist
  # au moment de la compilation du backend.
  echo "NOTE : pour un binaire complet, builder le front d'abord : (cd web && npm install && npm run build)"
  cargo build --release --manifest-path "${REPO_DIR}/server/Cargo.toml"
  sudo install -m 0755 \
    "${REPO_DIR}/server/target/release/piondes" \
    /usr/local/bin/piondes
fi

# 6. Helpers root : écriture de /boot/firmware/config.txt (l'UI règle
#    l'overlay du DAC I2S, ex. dtoverlay=hifiberry-dacplus), arrêt
#    propre du Pi et mise à jour du binaire depuis l'interface — sans
#    être root, via une entrée sudoers NOPASSWD limitée à ces seuls
#    binaires.
sudo install -m 0755 \
  "${REPO_DIR}/install/piondes-boot-config.sh" \
  /usr/local/bin/piondes-boot-config
sudo install -m 0755 \
  "${REPO_DIR}/install/piondes-power.sh" \
  /usr/local/bin/piondes-power
sudo install -m 0755 \
  "${REPO_DIR}/install/piondes-update.sh" \
  /usr/local/bin/piondes-update
echo "${INSTALL_USER} ALL=(root) NOPASSWD: /usr/local/bin/piondes-boot-config, /usr/local/bin/piondes-power, /usr/local/bin/piondes-update" \
  | sudo tee /etc/sudoers.d/piondes >/dev/null
sudo chmod 0440 /etc/sudoers.d/piondes
sudo visudo -cf /etc/sudoers.d/piondes

# 7. Service systemd utilisateur : même session que PipeWire.
mkdir -p "/home/${INSTALL_USER}/.config/systemd/user"
sed "s|@CONFIG@|${CONFIG_DIR}/config.toml|" \
  "${REPO_DIR}/install/piondes.service.in" \
  > "/home/${INSTALL_USER}/.config/systemd/user/piondes.service"
chown -R "${INSTALL_USER}:${INSTALL_GROUP}" "/home/${INSTALL_USER}/.config/systemd/user"

# 8. Démarrage automatique sans session ouverte.
sudo loginctl enable-linger "${INSTALL_USER}"

# 9. Journal persistant : sur Pi OS Lite, journald est volatile par
#    défaut (logs perdus à chaque redémarrage, /var/log/journal absent).
#    Créer le répertoire suffit (Storage=auto) pour conserver les logs,
#    notamment ceux des unités utilisateur comme piondes.
if [ ! -d /var/log/journal ]; then
  sudo mkdir -p /var/log/journal
  sudo systemd-tmpfiles --create --prefix /var/log/journal
  sudo systemctl restart systemd-journald
  echo "Journal persistant activé (/var/log/journal)"
fi

echo "=== Installation terminée ==="
echo "Logs :         journalctl --user -u piondes -f   (unité UTILISATEUR : --user obligatoire)"
echo "Démarrage :   systemctl --user daemon-reload && systemctl --user enable --now piondes"
echo "Interface :   http://<ip-du-pi>:8080/"
