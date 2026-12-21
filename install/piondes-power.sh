#!/bin/sh
# piondes-power — arrête la machine proprement. Appelé par le serveur
# PiOndes via sudo (entrée NOPASSWD dédiée posée par install/install.sh).
#
# Utilisation :
#   piondes-power --check   vérifie que l'arrêt est possible
#   sudo piondes-power      arrête la machine (systemctl poweroff)
set -eu

if [ "${1:-}" = "--check" ]; then
    command -v systemctl >/dev/null 2>&1 || exit 1
    exit 0
fi

exec systemctl poweroff
