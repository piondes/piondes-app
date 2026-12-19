#!/bin/sh
# piondes-boot-config — écrit /boot/firmware/config.txt depuis l'entrée
# standard. Appelé par le serveur PiOndes via sudo (entrée NOPASSWD dédiée
# posée par install/install.sh). Le helper sauvegarde l'ancien fichier en
# config.txt.piondes-bak avant d'écrire.
#
# Utilisation :
#   piondes-boot-config --check   vérifie que le fichier cible est accessible
#   cat nouveau.txt | sudo piondes-boot-config
set -eu

TARGET="${PIONDES_BOOT_CONFIG:-/boot/firmware/config.txt}"

if [ "${1:-}" = "--check" ]; then
    [ -f "$TARGET" ] && [ -w "$TARGET" ] || exit 1
    exit 0
fi

if [ -t 0 ]; then
    echo "erreur : le nouveau contenu doit arriver sur l'entrée standard" >&2
    exit 1
fi

[ -f "$TARGET" ] || { echo "erreur : $TARGET introuvable" >&2; exit 1; }

cp "$TARGET" "$TARGET.piondes-bak"
cat > "${TARGET}.piondes-new"
chmod 0644 "${TARGET}.piondes-new"
mv "${TARGET}.piondes-new" "$TARGET"
