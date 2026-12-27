# Radio FM RTL-SDR — plan de tâches

> Branche : `plan/fm-radio`. Ce document est le plan de référence de la
> fonctionnalité. Les phases sont réalisées sur des branches
> `feat/fm-*` distinctes, une par phase, chacune validée avant la
> suivante.

## Statut — les six phases IMPLÉMENTÉES

- **Phase 1 (socle backend)** : `server/src/sources/fm/` (FmManager
  + DSP + RDS), `SourceKind::Fm` dans le coordinateur, routes
  `/api/fm*`, MCP `fm`, FSAPI minimal. 281 tests, fumée x86_64 sans
  dongle (503 honnête).
- **Phase 2 (IHM)** : `FmView.vue` (`/fm`), store pinia, carte source
  à l'accueil, chemins rtl_fm/redsea dans Réglages, i18n FR+EN.
- **Phase 3 (RDS)** : initialement « redsea compilé dans l'image
  et les playbooks » — **remplacé en cours de route** par la
  livraison multiarch : workflow `redsea.yml` (binaires
  aarch64/armv7/x86_64, liquid-dsp/fec/fftw liés statiquement,
  release `redsea-v*` du dépôt piondes) et bouton « Installer
  redsea » dans la vue FM (`~/.local/bin`, sans root) ; plus de
  compilation dans l'image/playbooks, seule `libsndfile1` reste
  requise au runtime.
- **Phase 4 (stéréo)** : `FmDecoder` — passe-bande RBJ pilote, PLL,
  démodulation DSB-SC 2·sin(2φ), matrice avec fondu mono/stéréo
  (hystérésis, ~0,5 s), `fm_force_mono`. Vérifié sur MPX synthétique
  (opposition L=−R, identité L=R, mono sans pilote).
- **Phase 5 (scan/seek)** : `rtl_power` en tâche de fond (annulable,
  ~10 s), détection de pics par saut (médiane + 12 dB, grille
  100 kHz), seek suivant/précédent avec bouclage et reprise de la
  fréquence si rien trouvé ; routes `/api/fm/scan`, `/api/fm/seek`,
  IHM ▲▼ + liste des stations. Fumée x86_64 : échec honnête sans
  dongle, aucun processus résiduel.
- **Phase 6 (déploiement + docs)** : paquet `rtl-sdr` dans l'image,
  les playbooks et install.sh ; INSTALL FR/EN (vérifications,
  dépannage, build manuel redsea), README FR/EN (fonctionnalités,
  tableau comparatif, matériel), CLAUDE.md (module fm + pièges),
  ce plan. 297 tests, clippy 0, build front vert.

**Non certifié sans le Pi** : réception réelle (audio, séparation
stéréo, gain MONO_GAIN à l'écoute), PS/RadioText réels, liste des
stations locales au scan — à valider sur le matériel avec antenne.

## 0. Objectif

Ajouter une **source FM** (87,5–108 MHz) à PiOndes, en réutilisant le
dongle RTL-SDR RTL2832U déjà supporté pour le DAB+. L'utilisateur doit
pouvoir :

- accorder une fréquence et écouter ;
- voir les **RDS** (PS, Radiotext, PTY, PI) ;
- sauvegarder des **presets** et scanner la bande ;
- tout piloter depuis l'interface web, comme pour le DAB+.

Contrainte structurante : **le dongle est unique** — FM et DAB+ sont
mutuellement exclusifs, à la manière de ce que fait déjà le
coordinateur de sources (`server/src/sources/coordinator.rs`).

## 1. Faits vérifiés (recherche)

### 1.1 rtl_fm — capture FM

- `rtl_fm` fait partie du paquet Debian **`rtl-sdr`** (outils runtime,
  avec `rtl_power`) ; présent sur la machine de dev (x86_64, 2.0.2),
  donc testable en partie en local.
- **Manque actuel** : l'image (`install/image/build-image.sh`) et les
  playbooks (`install/ansible/piondes-*.yml`) n'installent que
  `librtlsdr-dev` (dépendance de *compilation* de welle-cli). Le paquet
  runtime `rtl-sdr` n'est **pas déployé** : à ajouter partout (image,
  2 playbooks, `install.sh`).
- Commande de capture référence (celle du README de redsea) :
  `rtl_fm -f 89.3M -s 171k -` → **MPX brut** (multiplex stéréo complet
  démodulé, 171 kHz, sans deemphasis) sur stdout. Sans `-M wbfm`, le
  mode FM ne filtre ni ne désaccentue : le MPX contient le L+R
  (0–15 kHz), le pilote (19 kHz), la sous-porteuse L−R DSB-SC (38 kHz)
  et le RDS (57 kHz). Un seul processus possède le dongle.
- Le mode `-M wbfm` de rtl_fm (audio 32 kHz) est **mono uniquement** :
  le patch « merge stereo » est toujours dans la TODO du source. On ne
  l'utilisera pas : il ferait perdre le RDS et la stéréo.

### 1.2 redsea — RDS

- **windytan/redsea** (github.com/windytan/redsea), **activement
  maintenu** (v1.3.1, CI linux/macos/windows, dernier push nov. 2026) :
  décodeur FM-RDS en ligne de commande, **sortie JSON Lines** (une
  ligne = un groupe RDS : `pi`, `ps`, `radiotext`, `prog_type`,
  `radiotext_plus`, `is_music`…).
- Entrée exactement adaptée à notre pipeline :
  `redsea --input mpx -r 171k` consomme le MPX brut sur stdin.
- Pas de binaire précompilé publié : compilation **meson**, deps
  toutes dans Trixie (`libliquid-dev`, `libsndfile1-dev`,
  `nlohmann-json3-dev`, `meson`). Petit projet — job de build image
  dans l'esprit de welle-cli, mais beaucoup plus léger.
- **Dégradation gracieuse possible** : si `redsea` est absent du
  système, la FM fonctionne sans RDS. On en fait une dépendance
  *optionnelle* au runtime (comme camillaDSP l'est devenue).

### 1.3 Alternatives stéréo écartées

- **SoftFM** (démod stéréo + RDS en C++) : le dépôt original (jorisvr)
  et les forks connus (AndySmith, kkuchera, roger-) sont
  **supprimés/absents de GitHub**. Seul snapshot : `zf-lab/SoftFM`
  (2014, ⭐12, GPL) — orphelin de fait ; compiler un projet C++ de 2014
  sans maintenance pour un projet qui vit : mauvais rapport
  risque/bénéfice.
- **csdr / pipeline OpenWebRX** : chaîne multi-processus (demod, stereo
  matrix, deemphasis…), puissant mais lourd à intégrer et à diagnostiquer
  sur un Pi headless ; contredit la simplicité de déploiement du projet.
- **Démod FM stéréo maison en Rust** : depuis le MPX 171 kHz, la
  stéréo est « juste » du DSP — PLL pilote 19 kHz, démodulation DSB-SC
  38 kHz, matrice L/R, deemphasis. Environ 300 lignes de Rust pur
  (~une centaine avec des filtres FIR simples), aucun ajout de
  dépendance C, cohérent avec la philosophie du serveur (rustls/zbus,
  pas d'openssl). **C'est la voie retenue** (phase 4).

## 2. Décisions d'architecture

1. **Un seul processus de capture** : `rtl_fm -f <freq>M -s 171k -E dc`
   (offset DC à activer si nécessaire), stdout = MPX 171 kHz.
   Le serveur lit ce stdout depuis un thread dédié et **distribue** :
   - un enfant `redsea --input mpx -r 171k` alimenté par le même flux
     (le serveur duplique les octets vers son stdin) → RDS ;
   - le **DSP maison** (mono d'abord, stéréo ensuite) → audio.
2. **Audio vers PipeWire comme le DAB+** : le pattern de la source
   DAB+ est un processus propriétaire du dongle (welle-cli) + un
   lecteur (mpv). Ici : `rtl_fm` propriétaire + **`pw-play`** lisant
   le PCM s16 48 kHz stéréo produit par le DSP maison sur stdin
   (`pw-play --rate 48000 --channels 2 --format s16 -`). Même session
   utilisateur que PipeWire, comme le reste du serveur (piège
   documenté dans CLAUDE.md).
3. **MVP mono d'abord, même architecture** : phase 1 = FIR passe-bas
   0–15 kHz + deemphasis (50 µs Europe, configurable 75 µs) + décimation
   vers 48 kHz. Le passage à la stéréo (phase 4) ne change **pas** la
   topologie du pipeline : seul le bloc DSP s'enrichit. On ne commence
   pas par `-M wbfm` : cela éviterait de tout remanier ensuite.
4. **RDS optionnel** : `redsea` absent → la vue FM affiche la
   fréquence et le niveau, sans métadonnées ; un badge « RDS non
   disponible » propose l'installation en un clic (même esprit que le
   bouton « Installer camillaDSP » : téléchargement depuis l'IHM, binaires
   de la release `redsea-v*` du dépôt piondes — décision finale, la
   compilation dans l'image/playbooks a été abandonnée).
5. **Exclusivité du dongle via le coordinateur** : nouveau
   `SourceKind::Fm` + opérations `FmStart { freq_mhz }`,
   `FmStop`. Le coordinateur arrête déjà toute source exclusive avant
   d'en démarrer une autre : DAB+ ↔ FM sera donc sérialisé
   naturellement. Timeout d'opération propre (~15 s : spawn rtl_fm +
   pw-play est rapide, mais le premier accord peut prendre quelques
   secondes).
6. **Scan de bande avec `rtl_power`** (même paquet apt, aucun binaire
   supplémentaire) : `rtl_power -f 87.5M:108M:100k` → CSV de puissance
   par bin ; les pics au-dessus d'un seuil relatif = stations
   candidates. Le seek haut/bas réutilise la même mesure sur une
   seule fréquence.
7. **Disponibilité et messages** : la vue FM vérifie (a) `rtl_fm`
   présent (paquet `rtl-sdr`), (b) le dongle présent (même détection
   que la page Réglages pour le DAB+), (c) le dongle **non occupé par
   le DAB+** — sinon message explicite proposant d'arrêter le DAB+.
   Pas de vue fantôme : sans dongle, la vue reste lisible et indique
   ce qui manque.

## 3. Architecture cible

### Backend (`server/src/sources/fm/`)

```
server/src/sources/fm/
├── mod.rs      — FmManager : spawn/supervision rtl_fm + redsea + pw-play,
│                état (fréquence, RSSI, stéréo, RDS), presets, erreurs
├── dsp.rs      — DSP maison : FIR passe-bas, deemphasis 50/75 µs,
│                décimation → 48 kHz ; phase stéréo : PLL pilote,
│                démod DSB-SC 38 kHz, matrice L/R
├── rds.rs      — parse des lignes JSON redsea → état RDS (PS, PI, PTY,
│                Radiotext, horloge), lissage (le PS arrive par fragments)
└── scan.rs     — rtl_power : scan de bande CSV → stations détectées,
                 mesure RSSI unitaire (seek)
```

- **Modèle welle-cli** : processus persistant possédant le dongle,
  arrêt propre (SIGTERM + attente), redémarrage sur changement de
  fréquence (kill/respawn rtl_fm — l'accord n'est pas une commande
  en cours de vol chez rtl_fm).
- **API** : `GET /api/fm/status`, `POST /api/fm/start`
  (`{"freq_mhz": 98.5}`), `POST /api/fm/stop`, `GET/PUT /api/fm/presets`,
  `POST /api/fm/scan`, `GET /api/fm/scan/results`, `POST /api/fm/seek`
  (`{"direction": "up"|"down"}`). Noms alignés sur les routes DAB+.
- **Config** (`config.toml`) : `fm_freq_mhz` (dernière fréquence),
  `fm_presets` (liste `{ name, freq_mhz }`), `fm_deemphasis_us`
  (50 par défaut, 75 possible), `fm_band` (défaut `87.5–108`).
- **Statut persistant** dans l'état des sources (standby UNDOK etc.) :
  l'arrêt par `sys.power=0` passe par le coordinateur (leçon du bug
  podcasts : ne jamais contourner `SourceOp::Stop`).

### Front (`web/src/views/FmView.vue` + i18n)

- Numérotation : afficheur fréquence (pas 50/100 kHz), boutons
  seek ▲▼, saisie directe, molette de presets ;
- RDS : PS (nom de station), Radiotext défilant, PTY, indicateur
  stéréo, niveau de signal ;
- Scan : liste des stations détectées, un clic = accord + ajout
  preset ;
- i18n **FR + EN**, garde `satisfies typeof fr` dans `en.ts`
  (piège documenté : le `as` ne casse pas le build sur clé manquante) ;
- intégration au sélecteur de source existant, à côté de DAB+.

### Déploiement

- **Paquet `rtl-sdr`** (runtime) : ajouté à l'image, aux deux playbooks
  et à `install.sh` — quelques centaines de Ko, aucun risque ;
- **redsea** : **plus compilé** ni dans l'image ni dans les playbooks —
  workflow GitHub `redsea.yml` (cross-build meson 3 arches,
  liquid-dsp/fec/fftw liés statiquement, tar.gz + SHA256SUMS, release
  `redsea-v*`) et module `server/src/sources/fm/install.rs` : bouton
  « Installer redsea » de la vue FM télécharge le binaire vers
  `~/.local/bin` (sans root), met à jour `fm_redsea_path` ; seule
  `libsndfile1` est requise au runtime (image + playbooks) ;
- pas de dépendance Rust nouvelle (DSP maison, serde déjà là).

## 4. Phases

### Phase 1 — Socle backend mono (branche `feat/fm-backend`)

- `SourceKind::Fm`, opérations coordinateur, timeouts ;
- `FmManager` : spawn `rtl_fm` (MPX 171k) + tee vers `redsea` (si
  présent) + DSP mono (FIR + deemphasis + décimation) + spawn `pw-play`
  (stdin s16 48k) — pattern du module dab ;
- détection disponibilité (binaire `rtl_fm`, dongle, conflit DAB+) ;
- config + persistance presets/fréquence ;
- arrêt propre : SIGTERM rtl_fm/redsea/pw-play, relâchement du dongle,
  réveil DAB+ possible.

**Validation** : `cargo test` (DSP unitaire sur MPX synthétique :
sinus pilote + sous-porteuse générés en test) ; sur machine de dev
(x86_64, `rtl_fm` présent) lecture d'une fréquence si un dongle est
branché, sinon **validation sur le Pi de prod avec antenne** —
l'honnêteté d'usage du projet : ne pas prétendre avoir reçu de la FM
sans l'avoir entendue.

### Phase 2 — IHM mono (branche `feat/fm-view`)

- `FmView.vue` : accord, seek, presets, niveau, i18n FR/EN
  (`satisfies`), intégration sélecteur de source ;
- états d'erreur dongle occupé / absent / rtl_fm manquant.

**Validation** : vue complète sur la machine de dev contre le serveur
mock ou le Pi ; inspection du catalogue i18n complet dans les deux
langues.

### Phase 3 — RDS (branche `feat/fm-rds`)

- parse JSON Lines redsea (`rds.rs`), lissage PS par fragments,
  exposition dans `/api/fm/status` ;
- IHM : PS + Radiotext + PTY, badge « RDS indisponible » si redsea
  absent ;
- ~~build redsea dans l'image + playbooks~~ → remplacé : bouton IHM +
  release multiarch `redsea-v*` (cf. Phase 3).

**Validation** : sur le Pi, PS et Radiotext d'une station nationale
cohérents avec ce qu'affiche un récepteur du commerce ; sans redsea,
dégradation vérifiée.

### Phase 4 — Stéréo maison (branche `feat/fm-stereo`)

- PLL pilote 19 kHz (boucle à coût modéré : détecteur de phase +
  NCO), démod DSB-SC 38 kHz, matrice L/R, deemphasis par canal,
  bascule automatique mono quand le pilote est absent (seuil), toggle
  debug `fm_force_mono` ;
- indicateurs IHM : stéréo/mono.

**Validation** : tests unitaires sur MPX synthétique (L=1 kHz,
R=3 kHz séparés, récupération exacte par canal) ; écoute comparative
mono/stéréo sur le Pi ; chute en mono quand le signal est faible.

### Phase 5 — Scan de bande et seek (branche `feat/fm-scan`)

- `scan.rs` : `rtl_power` → CSV → pics → stations ; RSSI unitaire ;
- IHM : bouton « Scanner la bande FM » (même UX que le scan DAB+),
  liste cliquable, seek ▲▼ avec seuil.

**Validation** : sur le Pi, le scan retrouve les stations puissantes
locales connues ; le seek s'arrête sur la station suivante.

### Phase 6 — Déploiement et documentation (branche `docs/fm`)

- paquet `rtl-sdr` + `libsndfile1` (runtime redsea) : image, playbooks
  aarch64/armhf, `install.sh` ; redsea lui-même : bouton IHM
  (release `redsea-v*`) ;
- `INSTALL.md` / `INSTALL_FR.md` (prérequis : l'antenne compte en FM
  broadcast, bande 87,5–108, table de dépannage : « FM muette »,
  « dongle occupé par le DAB+ ») ;
- `README.md` / `README_FR.md` (fonctionnalités, matériel) ;
- `CLAUDE.md` (module fm, pièges : tee stdout, taux 171k non standard,
  exclusivité dongle, i18n) ;
- site web (fiche + étape du guide d'installation).

**Validation** : rebuild image, `ansible-playbook --syntax-check`,
audit des liens, équivalence FR/EN.

## 5. Questions ouvertes

- **Bande par défaut** : 87,5–108 MHz (Europe). Prévoir une option
  « région » (76–90 Japon, 87,5–108 Chine…) ou rester Europe ? Le DAB+
  actuel est déjà eurocentré — recommandation : Europe seulement,
  option avancée plus tard.
- **Gain RTL-SDR** : rtl_fm gère l'AGC par défaut ; exposer un réglage
  manuel dans la vue avancée, ou le laisser automatique ? Recommandation
  MVP : automatique.
- **RDS dans le « now playing » global** : afficher le PS comme titre
  de la source FM dans le lecteur global (comme le DAB+ le fait pour
  le nom du service) — à confirmer au moment de la phase 3.
- **StereoTool/taux** : 171 kHz impose un resample 171k→48k maison ;
  qualité FIR suffisante pour la FM broadcast (bande audio 15 kHz) —
  à surveiller en écoute.

## 6. Pièges connus du projet à respecter

- **Un seul dongle** : toute la gestion FM passe par le coordinateur ;
  jamais de spawn direct hors `SourceOp` (leçon UNDOK/podcasts) ;
- **Session utilisateur PipeWire** : `pw-play` doit vivre dans la même
  session utilisateur que le serveur (loginctl enable-linger déjà en
  place) ;
- **i18n** : `en.ts` avec `satisfies typeof fr`, pas `as` ;
- **Timeouts coordinateur** : `FmStart`/`FmPlay` ≠ 30 s par défaut —
  raisonner par opération ;
- **redsea n'est plus compilé** dans l'image ni les playbooks : le
  workflow `redsea.yml` le cross-compile pour aarch64/armv7/x86_64
  (liquid-dsp/fec/fftw liés statiquement, une seule dépendance
  runtime : libsndfile1) et le publie en release `redsea-v*` du
  dépôt piondes — installation depuis la vue FM, sans root, comme
  camillaDSP/Soloist ;
- **piège cross-build** : linker liquid statique exige de retirer les
  `.so` de liquid/fec/fftw3f avant meson (le linker résout les `.a`)
  et d'ajouter `-lfec -lfftw3f` (libliquid.a référence les symboles
  fec viterbi et fftwf_*) ; guillemets simples obligatoires dans le
  cross-file meson.
