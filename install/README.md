# Installation sur le Pi

Ces notes complètent `install.sh` ; voir CLAUDE.md à la racine pour
l'architecture générale.

## Ordre de build complet sur le Pi

Le front buildé (`web/dist/`) est embarqué dans le binaire Rust via rust-embed :

```sh
cd web && npm install && npm run build   # 1. front
cd server && cargo build --release        # 2. backend (embarque web/dist)
sudo install -m 0755 server/target/release/piondes /usr/local/bin/
```

`install.sh` automatise l'ensemble (paquets, udev, config, service).

Options :

- `--no-build` : ne compile rien — le binaire du serveur vient d'ailleurs
  (cross-compilation, voir `INSTALL_FR.md` §4.4). Il est cherché dans
  `server/target/aarch64-unknown-linux-gnu/release/` puis
  `server/target/release/` ; le front est déjà embarqué dans le binaire.
- `--no-build --binary <chemin>` : utilise ce binaire explicitement.
- `--help` : usage.

Plus rapide : compiler le binaire aarch64 depuis un PC (cross-compilation) — voir `INSTALL_FR.md` §4.4 à la racine ; `server/.cargo/config.toml` fournit le linker, il reste à installer `gcc-aarch64-linux-gnu` et la cible rustup `aarch64-unknown-linux-gnu`, puis `cargo build --release --target aarch64-unknown-linux-gnu`. Le reste de `install.sh` (paquets, service, helper sudo, udev) se fait toujours sur le Pi.

## Points manuels, hors périmètre du script

1. **DAC I2S** : réglable depuis l'interface (page Réglages, section
   « DAC et audio du Pi ») grâce au helper `piondes-boot-config` posé par
   le script (entrée sudoers NOPASSWD dédiée) — ou à la main dans
   `/boot/firmware/config.txt` (ex. `dtoverlay=hifiberry-dacplus`),
   puis redémarrer. Voir `INSTALL_FR.md` à la racine.
2. **Soloist** : télécharger le binaire depuis Spotify for Developers
   (compte requis) et le credential associé (clé d'API). Le binaire n'est
   pas redistribuable : il ne peut pas être inclus dans ce dépôt ni
   téléchargé par le script. Déposez-le dans `/usr/local/bin/soloist`
   (valeur par défaut de la configuration, modifiable dans l'UI).
   https://developer.spotify.com/documentation/soloist
3. **welle-cli** : pas de paquet Raspberry Pi OS officiel ; compiler depuis
   https://github.com/AlbrechtL/welle.io avec `-DBUILD_WELLE_IO=OFF`.

## Service systemd utilisateur

PipeWire est une session utilisateur : le backend tourne en unité
`systemd --user` avec `loginctl enable-linger` (fait par `install.sh`).

```sh
systemctl --user daemon-reload
systemctl --user enable --now piondes
journalctl --user -u piondes -f
```

L'UI est ensuite disponible sur `http://<ip-du-pi>:8080/`.
