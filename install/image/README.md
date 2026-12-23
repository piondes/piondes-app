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
- `rootfs/` — l'overlay injecté : service utilisateur global
  `piondes.service`, service first-boot `piondes-firstboot.service` +
  son script.
- `.github/workflows/release-image.yml` — le build en CI.

## Construire

Le build ne se déclenche **que sur la branche `release-image`**
(pousser cette branche = construire et publier les deux images en
artefacts). Le workflow accepte aussi `workflow_dispatch` pour tester
manuellement depuis une branche de travail.

En local :

```sh
sudo apt install qemu-user-static binfmt-support rsync xz-utils e2fsprogs
sudo install/image/build-image.sh --arch aarch64            # dernière release
sudo install/image/build-image.sh --arch armhf --piondes-version 0.7.7
```

Sortie : `piondes-<version>-<arch>.img.xz` + `.sha256`.

## Contenu de l'image

L'équivalent du playbook Ansible (`install/ansible/` — non modifié) :

| Composant | Source | Méthode |
|---|---|---|
| Raspberry Pi OS Lite Trixie | téléchargement officiel, SHA256 pinné | base |
| PipeWire, mpv, BlueZ, Avahi | apt (dans le chroot) | paquets |
| snapclient + snapserver v0.35.0 | release GitHub snapcast, `.deb` with-pipewire | paquets |
| soloist (Spotify Connect) | tarball officiel Spotify | binaire |
| welle-cli v2.7 | sources welle.io | compilé dans le chroot (flags armhf : retrait `MPG123_NO_LARGENAME` + `-D_FILE_OFFSET_BITS=64`) |
| shairport-sync 5.9 | sources | compilé `--with-pipewire` (le paquet Debian n'a pas ce backend) |
| piondes | release GitHub de ce dépôt | binaire |
| helpers `piondes-{boot-config,power,update}` | `install/` du dépôt | fichiers |

Spécificités image (différences avec l'installation Ansible) :

- **Service utilisateur global** : `piondes.service` vit dans
  `/etc/systemd/user/` (pas dans `~/.config/systemd/user/` de
  l'utilisateur) — l'image est indépendante du nom d'utilisateur. Le
  serveur résout `~/.config/piondes/config.toml` par défaut, aucun
  `PIONDES_CONFIG_PATH` à figer.
- **First-boot** (`piondes-firstboot.service`) : attend l'utilisateur
  créé par la personnalisation rpi-imager, pose les sudoers NOPASSWD
  des helpers, crée la configuration initiale, active le linger
  (session PipeWire au boot sans login) et démarre le service. Se
  désactive après un passage ; réessaie au boot suivant si aucun
  utilisateur n'existe encore.
- **Unicité** : clés SSH supprimées et `machine-id` vidé au build —
  chaque Pi régénère les siennes au premier démarrage.

## Flasher

1. Raspberry Pi Imager → *Choose OS* → *Use custom* → l'image
   `piondes-<version>-<arch>.img.xz` (aarch64 pour Pi 3/4/5, armhf
   pour Pi 1/2).
2. Roue crantée : utilisateur + mot de passe, SSH (clé recommandée),
   WiFi, hostname. **L'utilisateur créé ici est celui auquel
   l'image se lie au premier boot.**
3. Flasher, démarrer, attendre ~1 minute (first-boot) → l'interface
   répond sur `http://<ip-du-pi>:8080/`.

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
- **Mise à jour de l'image** : pousser la branche `release-image`.

## Limites connues (MVP)

- Publication en **artefacts de workflow** (14 jours) — pas encore de
  release GitHub dédiée ni de catalogue `os_list_v3.json` pour faire
  apparaître « PiOndes » directement dans la liste des OS de
  rpi-imager : étape suivante quand la chaîne est validée sur Pi
  réel.
- Compilation armhf sous qemu : lente (~1 h en CI). L'optimisation
  (artefacts `.deb` préconstruits réutilisés par les deux canaux)
  viendra si le temps de build gêne.
- Pas encore de test automatisé post-flash : la validation
  matérielle (Pi 1/2 et 3/4/5, service démarré sans login, DAB+ sur
  armhf) reste manuelle.
