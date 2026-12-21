#!/bin/sh
# piondes-update — installe une mise à jour du serveur PiOndes. Appelé
# par le serveur via sudo (entrée NOPASSWD dédiée posée par
# install/install.sh), avec le chemin du binaire téléchargé.
#
# Utilisation :
#   piondes-update --check    vérifie que l'installation est possible
#   sudo piondes-update SRC   installe SRC vers /usr/local/bin/piondes
set -eu

TARGET=/usr/local/bin/piondes
NEW="${TARGET}.piondes-new"

if [ "${1:-}" = "--check" ]; then
    command -v install >/dev/null 2>&1 || exit 1
    exit 0
fi

if [ "$#" -ne 1 ]; then
    echo "usage: piondes-update <binaire>" >&2
    exit 64
fi

SOURCE="$1"
if [ ! -s "$SOURCE" ]; then
    echo "piondes-update: binaire introuvable ou vide : $SOURCE" >&2
    exit 66
fi

# Signature ELF : refuse un téléchargement tronqué ou un fichier HTML
# d'erreur — installer ça tuerait le service sans retour possible.
MAGIC="$(head -c 4 "$SOURCE" | od -An -tx1 | tr -d ' \n')"
if [ "$MAGIC" != "7f454c46" ]; then
    echo "piondes-update: pas un exécutable ELF : $SOURCE" >&2
    exit 65
fi

# Installation en deux temps : le remplacement du serveur en place est
# atomique, une coupure de courant ne peut pas laisser un fichier à moitié
# écrit dans /usr/local/bin.
install -m 0755 "$SOURCE" "$NEW"
mv -f "$NEW" "$TARGET"
