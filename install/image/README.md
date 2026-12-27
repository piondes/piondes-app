# Images SD PiOndes prêtes à flasher

Images **Raspberry Pi OS Lite (Trixie) préinstallées** avec tout
PiOndes : on flashe avec Raspberry Pi Imager, on crée l'utilisateur /
le WiFi / la clé SSH dans l'écran de personnalisation, et le Pi
démarre avec piondes fonctionnel — sans Ansible, sans compilation sur
le Pi.

Le principe est le **choix A** validé : personnalisation de l'image
officielle (aucun build d'OS depuis zéro), pinnée par somme de
contrôle, avec un service **first-boot** qui lie l'image à
l'utilisateur créé au flashage.

- `build-image.sh` — l'orchestrateur (à lire : l'en-tête documente
  chaque étape).
- `make-oslist.py` — génère `os_list.json` (format rpi-imager) à
  partir des images construites.
- `rootfs/` — l'overlay injecté : service utilisateur global
  `piondes.service`, service first-boot `piondes-firstboot.service` +
  son script.
- `.github/workflows/release-image.yml` — le build en CI.

## Construire et publier

Le build ne se déclenche **que sur la branche `release-image`**.
Pousser cette branche :

1. construit les deux images (aarch64 + armhf) et les expose en
   artefacts (14 jours, pour débogage) ;
2. publie une release GitHub **`image-v<version>`** — permanente,
   contrairement aux artefacts — contenant les `.img.xz`, leurs
   `.sha256` et `os_list.json` ;
3. met à jour `os_list.json` de la release à tag fixe
   **`images-latest`**, dont l'URL est stable quel que soit le
   numéro de version.

La version embarquée est la dernière release `vX.Y.Z` du dépôt (jamais
les tags `image-v*`, qui sont des releases d'images) ; le
`workflow_dispatch` permet de tester depuis une branche de travail
avec une version explicite, sans rien publier.

En local :

```sh
sudo apt install qemu-user-static binfmt-support rsync xz-utils e2fsprogs
sudo install/image/build-image.sh --arch aarch64            # dernière release vX.Y.Z
sudo install/image/build-image.sh --arch armhf --piondes-version 0.7.8
```

Sortie : `piondes-<version>-<arch>.img.xz` + `.sha256`.

## Contenu de l'image

L'équivalent du playbook Ansible (`install/ansible/` — non modifié) :

| Composant | Source | Méthode |
|---|---|---|
| Raspberry Pi OS Lite Trixie | téléchargement officiel, SHA256 pinné | base |
| PipeWire, mpv, BlueZ, Avahi | apt (dans le chroot) | paquets |
| rtl_fm + rtl_power (radio FM) | paquet `rtl-sdr` | apt |
| snapclient + snapserver v0.35.0 | release GitHub snapcast, `.deb` with-pipewire | paquets |
| soloist (Spotify Connect) | **non embarqué** — terms Spotify : « Do not redistribute Spotify Soloist archives or binaries directly », et builds expirant 90 jours après leur build | téléchargé depuis la page Spotify de l'interface (ou install.sh/playbook) |
| camillaDSP (moteur DSP avancé) | **non embarqué** — release camilladsp-v* du dépôt piondes (aarch64, armv7, x86_64, backend PipeWire) | téléchargé depuis la vue DSP de l'interface (bouton « Installer camillaDSP », ~/.local/bin, sans root) |
| welle-cli v2.7 | sources welle.io | compilé dans le chroot (flags armhf : retrait `MPG123_NO_LARGENAME` + `-D_FILE_OFFSET_BITS=64`) |
| redsea v1.3.1 (RDS FM) | **non embarqué** — release redsea-v* du dépôt piondes (aarch64, armv7, x86_64, liquid-dsp/fec/fftw liés statiquement) | téléchargé depuis la vue FM de l'interface (bouton « Installer redsea », ~/.local/bin, sans root ; libsndfile1 embarquée) |
| shairport-sync 5.9 | sources | compilé `--with-pipewire` (le paquet Debian n'a pas ce backend) |
| piondes | release GitHub de ce dépôt | binaire |
| helpers `piondes-{boot-config,power,update}` | `install/` du dépôt | fichiers |

Spécificités image (différences avec l'installation Ansible) :

- **Réglages système d'install.sh reproduits dans le chroot** : règle
  udev RTL-SDR (DAB+ sans root), BlueZ (AutoEnable, classe enceinte
  0x240428, visibilité permanente, bluetoothd sans plugin sap),
  sysctl `ip_unprivileged_port_start=79` (port 80 du listener FSAPI
  pour UNDOK). La conf WirePlumber headless (monitor BlueZ sans
  session seat) est posée par le firstboot, par utilisateur.

- **Service utilisateur global** : `piondes.service` vit dans
  `/etc/systemd/user/` (pas dans `~/.config/systemd/user/` de
  l'utilisateur) — l'image est indépendante du nom d'utilisateur. Le
  serveur résout `~/.config/piondes/config.toml` par défaut, aucun
  `PIONDES_CONFIG_PATH` à figer.
- **First-boot** (`piondes-firstboot.service`) : attend l'utilisateur
  créé par la personnalisation rpi-imager (clou : ordonné après
  cloud-init, jamais `After=multi-user.target` avec
  `WantedBy=multi-user.target` — cycle qui ferait supprimer le job
  par systemd), pose les sudoers NOPASSWD
  des helpers, crée la configuration initiale, active le linger
  (session PipeWire au boot sans login) et démarre le service. Se
  désactive après un passage ; réessaie au boot suivant si aucun
  utilisateur n'existe encore.
- **Unicité** : clés SSH supprimées et `machine-id` vidé au build —
  régénérés au premier démarrage. Les clés SSH sont recréées par
  `piondes-ssh-keys.service` (`ssh-keygen -A`) **avant** sshd : sans
  cela, sshd refuse de démarrer et le Pi est inaccessible en SSH.

## Flasher

Deux chemins :

**A. Depuis Raspberry Pi Imager (recommandé)** — PiOndes apparaît dans
la liste des OS :

```sh
rpi-imager --repo https://github.com/piondes/piondes-app/releases/download/images-latest/os_list.json
```

Puis *Choose Device* (Pi 5/4/3 pour la 64 bits, Pi 2/3/4/5 pour la
32 bits), *Choose OS* → PiOndes. Le JSON est régénéré à chaque build
(hashes et tailles calculés par `make-oslist.py`), `init_format` vaut
`cloudinit-rpi` comme les images officielles Trixie — la
personnalisation (utilisateur, WiFi, SSH) s'appuie sur le mécanisme de
l'image de base, que `piondes-firstboot` attend.

**B. Image personnalisée** — *Choose OS* → *Use custom* → l'image
`piondes-<version>-<arch>.img.xz` (aarch64 pour Pi 3/4/5, armhf pour
Pi 2+ : le binaire piondes est armv7, pas armv6).

Dans les deux cas, roue crantée : utilisateur + mot de passe, SSH
(clé recommandée), WiFi, hostname. **L'utilisateur créé ici est celui
auquel l'image se lie au premier boot.** Flasher, démarrer, attendre
~1 minute (first-boot) → l'interface répond sur
`http://<ip-du-pi>:8080/`.

Vérification du téléchargement : `sha256sum -c
piondes-<version>-<arch>.img.xz.sha256`.

## Maintenance

- **Nouvelle image Raspberry Pi OS** : mettre à jour la paire
  URL + SHA256 dans `build-image.sh` (les deux `BASE_*`).
- **Nouvelle version piondes** : rien à faire — le build embarque la
  dernière release par défaut ; les Pi déjà flashés se mettent à
  jour depuis l'indicateur de l'IHM (helper `piondes-update`).
- **Composants compilés** (welle-cli, shairport-sync) : mêmes
  versions/pins que les playbooks — garder les deux en phase.
- **Mise à jour de l'image** : pousser la branche `release-image`
  (resynchronisée depuis `main`). La release `image-v<version>` est
  recréée si besoin, les assets remplacés (`--clobber`).

## Limites connues (MVP)

- Compilation armhf sous qemu : lente (~1 h en CI). L'optimisation
  (artefacts `.deb` préconstruits réutilisés par les deux canaux)
  viendra si le temps de build gêne.
- Pas encore de test automatisé post-flash : la validation
  matérielle (Pi 2 et 3/4/5, service démarré sans login, DAB+ sur
  armhf) reste manuelle.
- L'image armhf ne couvre pas le Pi 1 (armv6) : le binaire piondes
  est compilé pour armv7 (Pi 2 minimum), comme le workflow de
  release.
