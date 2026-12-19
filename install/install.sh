#!/usr/bin/env bash
# Installation de PiOndes sur Raspberry Pi OS (Trixie, 64 bits).
#
# À exécuter sur le Pi, dans le dépôt : install/install.sh
#
# Pré-requis manuels (non automatisables) :
#  - Overlay device-tree du DAC I2S activé dans /boot/firmware/config.txt
#    (ex. dtoverlay=hifiberry-dacplus pour un HiFiBerry DAC+).
#  - Binaire Soloist téléchargé depuis Spotify for Developers
#    (https://developer.spotify.com) : il n'est pas redistribuable et ne peut
#    pas être récupéré par ce script. Le déposer dans /usr/local/bin/ (défaut de la
#    configuration piondes, modifiable dans l'UI).
#  - welle-cli : pas de paquet Raspberry Pi OS officiel, il faut le compiler
#    depuis les sources (https://github.com/AlbrechtL/welle.io) :
#      cmake -B build -DBUILD_WELLE_IO=OFF && cmake --build build
#    puis installer le binaire welle-cli dans /usr/local/bin/.

set -euo pipefail

INSTALL_USER="${SUDO_USER:-$(id -un)}"
INSTALL_GROUP="$(id -gn "${INSTALL_USER}")"
REPO_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

echo "=== Installation de PiOndes pour l'utilisateur ${INSTALL_USER} ==="

# 1. Paquets système : pile audio, Bluetooth, snapclient.
sudo apt-get update
sudo apt-get install -y \
  pipewire pipewire-audio wireplumber pulseaudio-utils \
  libspa-0.2-bluetooth \
  bluez \
  snapclient \
  libusb-1.0-0 usbutils

# 2. Règle udev pour l'accès au dongle RTL-SDR sans root.
echo "SUBSYSTEM==\"usb\", ATTRS{idVendor}==\"0bda\", ATTRS{idProduct}==\"2838\", MODE=\"0660\", GROUP=\"plugdev\"" \
  | sudo tee /etc/udev/rules.d/60-rtlsdr.rules >/dev/null
sudo udevadm control --reload-rules
sudo udevadm trigger

# 3. Configuration persistée de l'application.
CONFIG_DIR="/home/${INSTALL_USER}/.config/piondes"
mkdir -p "${CONFIG_DIR}"
if [ ! -f "${CONFIG_DIR}/config.toml" ]; then
  cp "${REPO_DIR}/install/config.example.toml" "${CONFIG_DIR}/config.toml"
  chown "${INSTALL_USER}:${INSTALL_GROUP}" "${CONFIG_DIR}/config.toml"
  echo "Configuration créée : ${CONFIG_DIR}/config.toml"
fi

# 4. Backend Rust : build natif (aarch64) puis installation.
echo "=== Compilation du backend (rustup/cargo requis) ==="
cargo build --release --manifest-path "${REPO_DIR}/server/Cargo.toml"
sudo install -m 0755 \
  "${REPO_DIR}/server/target/release/piondes" \
  /usr/local/bin/piondes

# 5. Front : build Vite embarqué dans le binaire au moment du build Rust.
#    (rust-embed embarque web/dist ; le front doit donc être buildé AVANT
#    l'étape 4 dans une installation complète.)
echo "NOTE : pour un binaire complet, builder le front d'abord : (cd web && npm install && npm run build)"

# 6. Helper root d'écriture de /boot/firmware/config.txt : l'UI règle
#    l'overlay du DAC I2S (ex. dtoverlay=hifiberry-dacplus) sans être root,
#    via une entrée sudoers NOPASSWD limitée à ce seul binaire.
sudo install -m 0755 \
  "${REPO_DIR}/install/piondes-boot-config.sh" \
  /usr/local/bin/piondes-boot-config
echo "${INSTALL_USER} ALL=(root) NOPASSWD: /usr/local/bin/piondes-boot-config" \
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

echo "=== Installation terminée ==="
echo "Démarrage :   systemctl --user daemon-reload && systemctl --user enable --now piondes"
echo "Interface :   http://<ip-du-pi>:8080/"
