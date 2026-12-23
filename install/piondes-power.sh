#!/bin/sh
# piondes-power — arrête ou redémarre la machine proprement. Appelé par
# le serveur PiOndes via sudo (entrée NOPASSWD dédiée posée par
# install/install.sh).
#
# Utilisation :
#   piondes-power --check   vérifie que l'action est possible
#   sudo piondes-power      arrête la machine (systemctl poweroff)
#   sudo piondes-power reboot   redémarre la machine (systemctl reboot)
set -eu

if [ "${1:-}" = "--check" ]; then
    command -v systemctl >/dev/null 2>&1 || exit 1
    exit 0
fi

if [ "${1:-}" = "reboot" ]; then
    exec systemctl reboot
fi

exec systemctl poweroff
