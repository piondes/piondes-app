#!/usr/bin/env python3
"""Génère os_list.json — liste d'OS au format Raspberry Pi Imager.

Le fichier produit suit le schéma rpi-imager (doc/json-schema/
os-list-schema.json du dépôt raspberrypi/rpi-imager) et désigne les
images SD publiées dans une release GitHub du dépôt.

Usage (CI, job publish de release-image.yml) :

    make-oslist.py --version 0.7.8 \
        --aarch64 piondes-0.7.8-aarch64.img.xz \
        --armhf piondes-0.7.8-armhf.img.xz \
        --tag image-v0.7.8 \
        --out os_list.json

Les hashs et tailles (compressés et décompressés) sont calculés ici :
rpi-imager vérifie extract_sha256 à l'écriture et utilise
image_download_sha256 pour son cache.

Champ init_format : « cloudinit-rpi », comme les entrées officielles
Raspberry Pi OS Trixie — nos images gardent le mécanisme de
personnalisation au premier démarrage de l'image de base, sur lequel
le service piondes-firstboot s'appuie (utilisateur créé par
rpi-imager).

Identifiants devices (sélecteur « CHOOSE DEVICE » de rpi-imager) :
  - aarch64 : pi3/4/5-64bit (Zero 2 W expose les tags pi3).
  - armhf   : pi2/3/4/5-32bit. Pas de pi1-32bit : le binaire piondes
    est compilé pour armv7 (Pi 2 minimum).
"""

import argparse
import hashlib
import json
import lzma
import os
import sys
from datetime import date

# Tags du sélecteur « CHOOSE DEVICE » de rpi-imager (v4).
DEVICES = {
    "aarch64": ["pi5-64bit", "pi4-64bit", "pi3-64bit"],
    "armhf": ["pi5-32bit", "pi4-32bit", "pi3-32bit", "pi2-32bit"],
}
ARCHITECTURE = {"aarch64": "armv8", "armhf": "armhf"}
LABEL = {"aarch64": "64-bit", "armhf": "32-bit"}
MODELS = {
    "aarch64": "Pi 3, 4, 5, Zero 2 W",
    "armhf": "Pi 2, 3, 4, 5",
}

DEFAULT_ICON = (
    "https://raw.githubusercontent.com/piondes/piondes-app/main/"
    "web/public/icons/pwa-512x512.png"
)
DEFAULT_WEBSITE = "https://github.com/piondes/piondes-app"

DESCRIPTION = (
    "Open-source multiroom audio: DAB+, Spotify, AirPlay, Bluetooth, "
    "internet radio and podcasts, preinstalled"
)


def file_sha256(path):
    """SHA-256 d'un fichier, lecture par morceaux."""
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 22), b""):
            h.update(chunk)
    return h.hexdigest()


def extracted_stats(path):
    """SHA-256 et taille de l'image décompressée, en flux (pas de copie disque)."""
    h = hashlib.sha256()
    size = 0
    with lzma.open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 22), b""):
            h.update(chunk)
            size += len(chunk)
    return h.hexdigest(), size


def build_entry(arch, version, path, download_base, release_date, icon, website):
    extract_sha, extract_size = extracted_stats(path)
    entry = {
        "name": f"PiOndes {version} ({LABEL[arch]})",
        "description": f"{DESCRIPTION} — {MODELS[arch]}",
        "icon": icon,
        "website": website,
        "release_date": release_date,
        "url": f"{download_base}/{os.path.basename(path)}",
        "extract_size": extract_size,
        "extract_sha256": extract_sha,
        "image_download_size": os.path.getsize(path),
        "image_download_sha256": file_sha256(path),
        "init_format": "cloudinit-rpi",
        "devices": DEVICES[arch],
        "architecture": ARCHITECTURE[arch],
    }
    return entry


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--version", required=True, help="version piondes (ex. 0.7.8)")
    parser.add_argument("--aarch64", required=True, help="chemin du .img.xz aarch64")
    parser.add_argument("--armhf", required=True, help="chemin du .img.xz armhf")
    parser.add_argument("--repo", default="piondes/piondes-app", help="dépôt GitHub")
    parser.add_argument("--tag", required=True, help="tag de la release (ex. image-v0.7.8)")
    parser.add_argument("--icon", default=DEFAULT_ICON)
    parser.add_argument("--website", default=DEFAULT_WEBSITE)
    parser.add_argument("--release-date", default=date.today().isoformat())
    parser.add_argument("--out", default="os_list.json")
    args = parser.parse_args()

    download_base = f"https://github.com/{args.repo}/releases/download/{args.tag}"
    os_list = {
        "os_list": [
            {
                "name": "PiOndes",
                "description": DESCRIPTION,
                "icon": args.icon,
                "website": args.website,
                "subitems": [
                    build_entry("aarch64", args.version, args.aarch64,
                                download_base, args.release_date, args.icon, args.website),
                    build_entry("armhf", args.version, args.armhf,
                                download_base, args.release_date, args.icon, args.website),
                ],
            }
        ]
    }

    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(os_list, f, indent=2, ensure_ascii=False)
        f.write("\n")
    print(f"--> {args.out} généré (version {args.version}, release {args.tag})")


if __name__ == "__main__":
    sys.exit(main())
