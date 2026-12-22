#!/bin/sh
# piondes-update — installe une mise à jour du serveur PiOndes. Appelé
# par le serveur via sudo (entrée NOPASSWD dédiée posée par
# install/install.sh), avec le chemin du binaire téléchargé.
#
# Utilisation :
#   piondes-update --check      vérifie que l'installation est possible
#   piondes-update --rollback   restaure la version précédente conservée
#   sudo piondes-update SRC     installe SRC vers /usr/local/bin/piondes
#
# Fiabilité (plans/next.md, UPDATE-02) :
#   - la version en place est conservée en piondes.previous avant
#     remplacement : retour arrière possible en un appel ;
#   - le binaire fourni doit être un fichier régulier (jamais un lien
#     symbolique) et un ELF valide.
set -eu

TARGET=/usr/local/bin/piondes
NEW="${TARGET}.piondes-new"
PREVIOUS="${TARGET}.previous"

if [ "${1:-}" = "--check" ]; then
    command -v install >/dev/null 2>&1 || exit 1
    exit 0
fi

if [ "${1:-}" = "--rollback" ]; then
    if [ ! -f "$PREVIOUS" ] || [ -L "$PREVIOUS" ]; then
        echo "piondes-update: aucune version précédente conservée : $PREVIOUS" >&2
        exit 67
    fi
    install -m 0755 "$PREVIOUS" "$NEW"
    mv -f "$NEW" "$TARGET"
    echo "piondes-update: version précédente restaurée" >&2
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

# Fichier régulier uniquement : un lien symbolique ferait écrire le
# helper root ailleurs que prévu.
if [ -L "$SOURCE" ]; then
    echo "piondes-update: lien symbolique refusé : $SOURCE" >&2
    exit 68
fi

# Signature ELF : refuse un téléchargement tronqué ou un fichier HTML
# d'erreur — installer ça tuerait le service sans retour possible.
MAGIC="$(head -c 4 "$SOURCE" | od -An -tx1 | tr -d ' \n')"
if [ "$MAGIC" != "7f454c46" ]; then
    echo "piondes-update: pas un exécutable ELF : $SOURCE" >&2
    exit 65
fi

# Conservation de la version fonctionnelle (UPDATE-02) : la version en
# place survit au remplacement — retour arrière en un appel.
if [ -f "$TARGET" ] && [ ! -L "$TARGET" ]; then
    cp -f "$TARGET" "$PREVIOUS"
fi

# Installation en deux temps : le remplacement du serveur en place est
# atomique, une coupure de courant ne peut pas laisser un fichier à moitié
# écrit dans /usr/local/bin.
install -m 0755 "$SOURCE" "$NEW"
mv -f "$NEW" "$TARGET"
