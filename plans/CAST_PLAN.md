# Plan — Vue « Cast » : PiOndes comme récepteur Chromecast Audio

Statut : **spike réalisé le 27/12/2026** (résultats en §2) —
**bloqué au 27/12/2026 faute de matériel d'extraction** : seul un
Chromecast de 1re génération sur micrologiciel ancien est rootable ;
le Chromecast Gen 2 disponible est verrouillé par bootloader (comme
Audio, Ultra et tous les modèles récents), l'extraction y est
impossible. Le développement reprendra si une Gen 1 jamais mise à jour
est obtenue ; en attendant, l'usage « audio YouTube/Android vers le
Pi » reste couvert par le Bluetooth A2DP et Spotify Connect
(cf. `CAST_CERTS.md` pour la procédure à appliquer le jour où le
matériel adéquat est disponible).

## 1. Objectif et principe

Transformer un PiOndes en **récepteur Chromecast Audio** : caster le son
depuis l'app YouTube ou depuis les apps Android qui ont un bouton Cast
natif, sans toucher au protocole Google Cast.

Le récepteur n'est **pas** implémenté par piondes : on utilise
**vibecast** (MIT, Rust pur, https://github.com/emilsvennesson/vibecast),
daemon externe qui tient tout le protocole Google Cast :

```
sender (YouTube / app Android avec bouton Cast)
   -- mDNS _googlecast._tcp + CastV2 TLS (auth device) -->
   vibecast (daemon, port 8009 + bridge joueur 8010)
   -- WebSocket "player bridge" -->
   piondes (joueur audio : SourceKind::Cast, lecture mpv -> PipeWire)
```

Rôle de piondes : un **joueur** du pont WebSocket de vibecast. Il
s'enregistre avec ses capacités **audio-only** et joue les flux qu'on
lui donne — même schéma architectural que shairport-sync pour AirPlay.

## 2. Résultats du spike (machine de dev, 27/12/2026)

Testé avec vibecast **v0.2.2** (x86_64, glibc 2.43 ≥ 2.38 requis).

1. **Sans manifeste de certificats, vibecast refuse de démarrer**
   (erreur `certificate/TLS setup failed` avant même d'ouvrir le pont
   joueur) : le certificat est un prérequis dur, pas une dégradation.
2. Avec un **manifeste auto-signé factice** (openssl + signatures
   aléatoires) : le daemon démarre, récupère la CRL Cast de Google
   (`clients3.google.com`), enregistre ses apps (YouTube `233637DE`,
   Prime Video, DAZN, SVT Play, TV4 Play, Viaplay) et ouvre le pont
   joueur sur `ws://<ip>:8010/player`.
3. **Enregistrement audio-only accepté** : piondes-spike s'enregistre
   avec `audioCodecs: [aac, mp3, opus, vorbis, flac, ac3]`, aucun
   codec vidéo, aucune DRM ; vibecast répond `settingsSnapshot`
   (réglages par app, ex. qualité de stream) puis tient le canal.
4. **Annonce mDNS complète** : `_googlecast._tcp` avec
   `fn=PiOndes — Salon [vibecast]`, `md=Chromecast`, `cd=<md5 du cert
   pair>`, port CastV2 dynamique. L'appareil **apparaît tel quel dans
   le menu Cast**.
5. **Des senders réels du LAN ont vu l'appareil** : trois téléphones/apps
   (3 IPs distinctes) ont tenté la connexion TLS sur le port Cast dès
   l'annonce — échec au handshake, comportement attendu avec des certs
   factices. La couche découverte fonctionne donc de bout en bout ;
   **seule l'authenticité du certificat bloque la session**.
6. Le cycle de vie est **par joueur** : enregistrement → démarrage du
   récepteur + annonce mDNS ; déconnexion → arrêt. piondes doit donc
   rester connecté au pont pour rester castable.

### Inconnues restantes (exigeant de vrais certificats)

- acceptation de bout en bout par un sender réel (auth device) ;
- casting effectif depuis l'app **YouTube** (app dédiée vibecast,
  DASH adaptatif ; piste audio seule à jouer) ;
- comportement des apps audio Android génériques (media receiver par
  défaut) ;
- lecture DASH dans mpv (fallback : démultiplexage maison → pw-play,
  comme la FM).

## 3. Le point dur : les certificats de device

Les senders vérifient une **chaîne émise par la Cast CA de Google** :
certificat device (`cpu`, signé par l'ICA Google) + signature du
certificat TLS pair par la clé privée du device. vibecast ne contient
aucun de ce matériel et **ne signe pas à l'exécution** : il rejoue des
signatures précalculées récoltées sur un vrai Chromecast.

Conséquences pour PiOndes :

- **rien dans l'image ni les releases** (comme Soloist, en plus grave :
  c'est une identité de device, non redistribuable) ;
- l'IHM doit gérer un `certs.json` **fourni par l'utilisateur**
  (coller le JSON, stocké hors config principale, par ex.
  `~/.config/piondes/cast/certs.json`) et afficher un état honnête :
  absent / valide / expiré ;
- les certificats pairs **expirent** (quelques semaines/mois) : le
  manifeste contient une liste, vibecast bascule automatiquement ;
  l'IHM doit anticiper « certificat expiré, régénère un lot » ;
- l'extraction exige un **Chromecast rootable de 1re génération** —
  procédure complète : [`CAST_CERTS.md`](CAST_CERTS.md).

## 4. Couverture et limites

| Besoin | Verdict |
|---|---|
| Audio depuis l'app **YouTube** | Oui — app YouTube dédiée de vibecast (SponsorBlock optionnel) |
| Apps Android à bouton **Cast** standard (VLC, navigateur…) | Oui — media receiver par défaut |
| **Spotify** | Inutile — Soloist couvre déjà, mieux |
| Audio générique Android sans bouton Cast | Déjà couvert (Bluetooth A2DP) |
| Flux **DRM** (Prime Video, films loués) | Non — Widevine indisponible sans CDM |
| « Cast screen » / mirroring | Non — hors périmètre vibecast |

## 5. Architecture cible dans piondes

### Backend (`server/src/sources/cast/`)

- `manager.rs` : cycle de vie du daemon vibecast (spawn/supervision
  type welle-cli ; config : `cast_enabled`, `vibecast_path`,
  `cast_friendly_name`, port bridge) ; état exposé : daemon up, certs
  présents/valides (analyse du `not_valid_after` du manifeste),
  session en cours (titre, sender, position) ;
- `bridge.rs` : client WebSocket tokio → enregistrement audio-only,
  réception `Load/Play/Pause/Seek/Stop/Volume`, rapports `State` /
  `Error` ; reconnexion automatique (le daemon redémarre = le joueur
  se réenregistre) ;
- lecture : **mpv** (déjà installé) avec l'URL du flux → sink PipeWire
  → DSP (camillaDSP/égaliseur) et partage Snapcast comme toute source ;
- `SourceKind::Cast` dans le coordinateur : un `Load` qui arrive
  **arrête la source active** (modèle Bluetooth/AirPlay), le `Stop` du
  sender libère la source ; `Volume` → volume de la source ;
- routes `GET /api/cast/status`, `POST /api/cast/enable`,
  `POST /api/cast/certs` (dépôt du manifeste), `POST /api/cast/install`
  (binaire, modèle redsea) ; docs OpenAPI comme partout.

### IHM

- `CastView.vue` : statut (daemon, certificat : absent/valide/expiré,
  session en cours avec titre), zone de collage du `certs.json`, bouton
  « Installer vibecast », activation/désactivation ; i18n FR+EN avec la
  garde `satisfies typeof fr`.

### Distribution

- vibecast est **MIT et Rust pur** → cross-compile triviale, patron
  camillaDSP/redsea : workflow `vibecast.yml` multiarch
  (aarch64, armv7, x86_64 — les releases officielles ne couvrent pas
  armv7), release `vibecast-v*`, installation depuis l'IHM vers
  `~/.local/bin`, **pas d'embarquement image/playbooks** (inutile sans
  certificat) ;
- glibc ≥ 2.38 : OK pour Trixie (2.41) ; vérifier la GC du binaire
  statique Rust si besoin (pures dépendances Rust attendues).

## 6. Phases

1. **Phase 0 — certificats** (préalable, cf. `CAST_CERTS.md`) :
   extraire un lot de certificats sur un Chromecast rooté de 1re
   génération ; go/no-go du développement entier.
2. **Phase 1 — backend** : `sources/cast/`, `SourceKind::Cast`,
   routes API, tests.
3. **Phase 2 — IHM** : CastView, certificats, i18n, store.
4. **Phase 3 — distribution** : workflow multiarch, module
   d'installation, pas d'image.
5. **Phase 4 — docs** : README/INSTALL FR+EN, site web, CLAUDE.md,
   mise à jour de ce plan.
6. **Optionnels** : FSAPI/UNDOK (mode Cast), skill MCP `/piondes`,
   SponsorBlock exposé dans l'IHM.

## 7. Pièges notés pendant le spike

- vibecast annonce sur **toutes les interfaces** (vu sur des veth
  Docker du poste de dev) : sur un Pi, filtrer si le bridge Docker
  coexiste, ou binder proprement ;
- le port CastV2 du récepteur est **dynamique** (vu 42111 puis 46587),
  le port du pont joueur est fixe (8010, configurable `--player-port`) ;
- le manifeste factice permet le démarrage (utile pour l'IHM en mode
  « non configuré » et pour les tests), mais les senders cassent au
  handshake : l'IHM ne doit jamais laisser croire que ça marchera ;
- `avahi-browse` : le `fn` avec tiret cadratin s'affiche en octets
  échappés, cosmétique uniquement.
