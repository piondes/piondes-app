# Plan — correctifs issus de la revue critique du durcissement Cast

> **État** : sprints F0-F5 fusionnés dans `main` (PR #159-#163, commit
> `29e0dd4`). La revue de ce travail a produit le plan suivant :
> `plans/CAST_F6_PLAN.md` (constats G1-G8, sprints F6.0-F6.3,
> PR #165-#166) — ses conclusions sont consignées dans
> `plans/CAST_PLAN.md` §30-§30ter. Seuls F2.7 (refusé, décision
> mainteneur) et F5.5 (en attente de l'accord pour la PR upstream)
> restent ouverts.

Destinataire : un agent de développement qui **n'a pas** le contexte de la
conversation. Ce plan fait suite à `plans/CAST_HARDENING_PLAN.md` (sprints
S0–S5, fusionnés dans `main` via les PR #150 à #158, vibecast
`0.2.2-dmr14`, PiOndes `0.7.20`). Une revue critique de ce qui a été
livré a trouvé 4 défauts réels, des écarts au plan et des points mineurs.
Ce document les traite en sprints.

Les numéros de ligne datent de `main` au commit `9998eaf` : **relire le
code avant de modifier**.

---

## 0. Règles du dépôt (extraits de `CLAUDE.md`)

- Partir de `origin/main` à jour : `git fetch && git checkout -b fix/cast-review origin/main`.
  Ne **pas** travailler sur `claude/pifi-dac-leds-control-52dfa0` (PR #148 déjà fusionnée).
- Rust : **`cargo +stable`** (le nightly par défaut ne compile pas `asn1-rs`).
  `cargo +stable fmt --check` et `cargo +stable clippy --all-targets` sans warning.
  Pas de `unwrap()`/`expect()` hors tests. Erreurs via `thiserror`.
- Avant de compiler le serveur : `cd web && npm ci && npm run build` (le backend embarque `web/dist`).
- Web : `npm run lint` et `npm run build` passent. **Toute chaîne nouvelle va dans `fr.ts` ET `en.ts`.**
- Config : tout nouveau champ `#[serde(default)]`, compatible avec les fichiers existants.
- Commits Conventional Commits. **Une PR par sprint**, petite, relisable.
- Ne jamais committer de secrets, `certs.json`, binaires.
- Les tests doivent être indépendants de l'hôte : ce PC a `vibecast` et `mpv` installés, la CI non.
- Publication d'une release vibecast (`workflow_dispatch` de `.github/workflows/vibecast.yml`) :
  **ne pas la déclencher sans l'accord du mainteneur**. Préparer les commits, s'arrêter là.

---

## 1. Constats

Gravité : 🔴 bug avéré · 🟠 probable / à confirmer · 🟡 écart ou dette · ⚪ mineur.

### 1.1 Défauts

| Id | Gravité | Constat | Où |
|---|---|---|---|
| **R1** | 🔴 | **Les en-têtes HTTP passés à mpv sont faux.** `mpv_args` émet une option `--http-header-fields=Nom: valeur` *par* en-tête. Dans mpv, une option-liste répétée **remplace** la précédente (seule la dernière survit), et une virgule dans la valeur **découpe** en plusieurs éléments. Vérifié avec mpv 0.41 : `--http-header-fields='A: 1' --http-header-fields='B: 2,c'` donne `["B: 2","c"]`. Les tests actuels ne comparent que la chaîne d'arguments, jamais le comportement de mpv. Conséquence : `Authorization`, `Referer`, `Cookie`… des flux Cast sont perdus ou corrompus dès qu'il y en a plusieurs. | `server/src/sources/cast/player.rs` l.535-544 (`mpv_args`), tests `mpv_args_start_title_and_headers` |
| **R2** | 🟠 | **Course entre préchauffages googlevideo.** `warming` est un booléen unique et la tâche de préchauffage ne vérifie que `session_id`. Si `sessionId` est constant d'un `load` à l'autre (à vérifier dans les logs/trames vibecast), deux préchauffages qui se chevauchent peuvent lancer l'**ancienne** URL après la nouvelle ; le premier à finir remet `warming=false` alors que le second attend encore (le tick déclare alors la session morte et envoie IDLE → le sender saute la piste). De plus, pendant l'attente (30-75 s) **l'ancien mpv continue de jouer**, et `pause`/`seek` reçus pendant le préchauffage sont perdus (ils visent l'ancien mpv ou rien). | `server/src/sources/cast/mod.rs` l.157, 219, 823-870 (branche `needs_warm_up`), 913 (`volume`), 967 (`report_tick`) |
| **R3** | 🔴 | **Mise à jour automatique de vibecast trop agressive.** `ensure_current_vibecast` : (a) réécrit `vibecast_path` vers `~/.local/bin/vibecast` même si l'utilisateur pointe vers `/usr/local/bin/vibecast` (playbooks) ou sa propre build ; (b) remplace **toute** version différente, y compris une plus récente (rétrogradation) ; (c) utilise `reqwest::Client::new()` **sans timeout** : un téléchargement bloqué empêche `watch()` de jamais démarrer le daemon ; (d) `installed_version` lance `--version` sans délai ; (e) si la build publiée annonce une version différente de `VIBECAST_VERSION`, re-téléchargement à chaque démarrage. | `server/src/sources/cast/mod.rs` l.485-515, `install.rs` l.273-285 |
| **R4** | 🔴 | **Orphelins vibecast / mpv-Cast non nettoyés.** `stale.rs` ne connaît ni vibecast ni le mpv Cast (lancé sans `--really-quiet`, donc non reconnu). Le patch 0007 fixe les ports 8009/8008/8443 : après un SIGKILL/OOM de PiOndes, le vibecast orphelin garde ces ports et le nouveau daemon ne peut plus se lier (boucle de relance avec backoff, sans issue). Ce manque vient aussi du plan précédent. | `server/src/stale.rs` (l.54 `kill_stale_processes`, l.232 modèle snapclient), `install/vibecast/patches/0007-ports-fixes.patch` |

### 1.2 Écarts au plan précédent et dette

| Id | Gravité | Constat | Où |
|---|---|---|---|
| **R5** | 🟡 | `PUT /api/config` n'appelle pas de validation des champs Cast : `Config::validate()` ne regarde ni `cast_dmr_app_ids` (8 hex majuscules), ni `cast_sender_grace_secs` / `cast_media_grace_secs` (0-3600, finis). Un id invalide écrit par cette route fait **refuser le démarrage** de vibecast (relance en boucle). La validation n'existe que dans `POST /api/cast/settings`. Aucun test ne couvre `cast_settings`. | `server/src/config/mod.rs` (`validate`), `server/src/api/cast.rs` l.69-125, `api/mod.rs` l.255+ |
| **R6** | 🟡 | Le patch `0012-dmr11.patch` (1 343 lignes) regroupe ~8 fonctionnalités ; `0013`–`0018` sont des correctifs empilés ; `0010` ajoute des traces que `0011` retire. S3.1 demandait un découpage par thème : la série n'est **pas** prête pour des PR upstream (`emilsvennesson/vibecast`). | `install/vibecast/patches/` |
| **R7** | 🟡 | Dérive documentaire : le `README` de `install/vibecast/` s'arrête au patch `0012` (il existe jusqu'à `0018`) ; l'ancien `vibecast-dmr.patch` est conservé mais **périmé** (ne contient pas 0013–0018) ; la « vérification d'équivalence » promise n'est pas automatisée (le test Rust ne vérifie que la numérotation). | `install/vibecast/README.md`, `install/vibecast/vibecast-dmr.patch`, `install.rs` (test `patch_series_is_present_numbered_and_used_by_workflow`) |
| **R8** | 🟡 | La version `0.2.2-dmr14` est écrite à ~8 endroits du workflow (défauts d'input, `VIBECAST_BUILD_VERSION`, noms d'archives, tag, nom de release) ; le test ne contrôle que la ligne `default:` de l'input. | `.github/workflows/vibecast.yml` |
| **R9** | 🟡 | Aucun test pour `wait_camilla_target` (attente du DAC au boot, 30 s) ; en cas d'échec l'activation est abandonnée sans réessai : camillaDSP reste inactif jusqu'au prochain redémarrage alors que l'IHM le croit activé. Hors plan initial mais livré. | `server/src/dsp/mod.rs` (~l.855-895) |

### 1.3 Mineurs

| Id | Constat | Où |
|---|---|---|
| **R11** | Le hook de volume écrit `config.toml` + `.bak` à chaque valeur appliquée (jusqu'à 10×/s pendant un glissement de slider) : usure de la carte SD. Les `tokio::spawn` du hook ne sont pas ordonnés (la dernière valeur peut être appliquée avant une plus ancienne). | `server/src/main.rs` (hook volume, ~l.314-360) ; `cast/mod.rs` l.243-275 |
| **R12** | `needs_warm_up` teste `url.contains(".googlevideo.com/")` : `http://x/?a=.googlevideo.com/` déclenche le préchauffage. Tester le **nom d'hôte**. | `cast/mod.rs` l.614 |
| **R13** | La vue Cast arrondit les grâces à la seconde (`Math.round`) alors que l'API accepte des décimales : enregistrer modifie silencieusement 10,5 en 11. | `web/src/views/CastView.vue` l.35-36, 71-72 |
| **R14** | `clear_session` appelle `player.stop().await` **en tenant** le verrou `session` (peut bloquer `report_tick` pendant l'arrêt SIGTERM de mpv). Et `play()` attend jusqu'à 5 s la socket IPC dans la boucle du pont (pas de tick pendant ce temps). | `cast/mod.rs` l.400-405 ; `player.rs` `play()` |
| **R15** | Les options CLI du daemon (`--sender-grace-secs`, `--media-grace-secs`, `--dmr-app-ids`, `--no-alias`) n'existent que depuis `dmr11` : un vibecast plus ancien (chemin personnalisé, échec de mise à jour réseau) les refuse et s'arrête immédiatement, **sans message exploitable** dans le statut. | `cast/mod.rs` `spawn_daemon` l.302-370 |

---

## 2. Dépendances entre sprints

```
F0 (base + reproduction) ─┬─► F1 (R1, R2, R12, R14 : joueur)        ─┐
                          ├─► F2 (R3, R15, R4 : installation/cycle)  ├─► F4 (validation terrain + release)
                          ├─► F3 (R5, R11, R13, R9 : config/API)    ─┘
                          └─► F5 (R6, R7, R8, R10 : patchs & doc)  (indépendant, sauf 0018 ↔ F4)
```

F1, F2, F3 sont indépendants (fichiers différents en majorité : `player.rs` /
`mod.rs` ; `install.rs`/`mod.rs`/`stale.rs` ; `config`/`api`/web). Attention
aux conflits dans `cast/mod.rs` entre F1 et F2 : faire F1 puis F2, ou
rebaser. F5 ne touche pas au Rust (sauf le test du workflow).

---

## Sprint F0 — Base et reproduction

- [x] **F0.1** Branche depuis `origin/main`. `cd web && npm ci && npm run build`. Relever la base : `cargo +stable test` (attendu : 337 tests OK), `fmt`, `clippy`.
- [x] **F0.2 (R1)** Écrire d'abord un test qui **échoue** : il lance un vrai mpv (si `mpv` est dans le PATH, sinon `return` avec message — le test doit être ignorable en CI) avec `--idle=yes --no-config --vo=null --ao=null --input-ipc-server=<sock>` et les arguments produits par `mpv_args` pour deux en-têtes dont une valeur contient une virgule, puis lit `get_property http-header-fields` par l'IPC et compare à la liste attendue. Il échoue aujourd'hui.
- [x] **F0.3 (R2)** Capturer (logs `RUST_LOG=debug`, ou test sur le pont) si `sessionId` change entre deux `load` consécutifs d'une même session Cast. Consigner le résultat dans `plans/CAST_PLAN.md` (nouvelle section). Cela décide de la forme du correctif F1.3 mais **le compteur de génération s'impose dans tous les cas**.

**Critère de fin F0 :** base verte ; le test R1 échoue pour la bonne raison ; constat R2 documenté.

---

## Sprint F1 — Joueur mpv (R1, R2, R12, R14)

- [x] **F1.1 (R1)** `mpv_args` : transmettre **tous** les en-têtes dans **un seul** argument `--http-header-fields=` en utilisant la syntaxe d'échappement de liste de mpv (`%<longueur-en-octets>%<valeur>` pour chaque élément, séparés par des virgules), ou, au choix, une option `--http-header-fields-append=Nom: valeur` par en-tête **si** le test F0.2 prouve qu'elle préserve les virgules. Conserver le traitement spécial `User-Agent` → `--user-agent=`. Le test F0.2 doit passer. Adapter les tests unitaires de chaîne existants.
- [x] **F1.2 (R1)** Ajouter un test de non-régression pour : 0, 1, 3 en-têtes ; valeur avec virgule ; valeur avec `%` et `:`.
- [x] **F1.3 (R2)** Remplacer `warming: AtomicBool` par un **compteur de génération** `load_generation: AtomicU64` dans `CastManager` :
  - chaque `load` fait `fetch_add` et capture sa génération ;
  - la tâche de préchauffage ne lance `play()` que si `load_generation == sa génération` **et** la session existe encore ;
  - `warming` devient « génération en cours de préchauffage » (ou un `Option<u64>`) : une tâche périmée ne touche jamais l'état d'une plus récente ;
  - à réception d'un `load` en branche préchauffage : **arrêter immédiatement l'ancien mpv** (`player.stop()`), sinon l'ancienne piste continue pendant 30-75 s ;
  - `pause`/`seek` reçus pendant le préchauffage : mémoriser l'état voulu (`paused`, position) et l'appliquer à `play()` (`--pause` / `--start`), au lieu de les perdre.
- [x] **F1.4 (R2)** Tests (pont mocké, sans matériel) : (a) deux `load` googlevideo enchaînés → seule la 2ᵉ URL est lancée ; (b) `stop` pendant préchauffage → aucun mpv ; (c) `pause` pendant préchauffage → mpv démarre en pause ; (d) une tâche périmée ne remet pas `warming` à faux. Injecter la sonde et le lecteur (trait ou closure) pour ne pas dépendre du réseau ni de mpv.
- [x] **F1.5 (R12)** `needs_warm_up` : parser l'URL (`reqwest::Url`/`url`), tester `host_str()` (`googlevideo.com` ou sous-domaine). Tests : `https://r1---sn-x.googlevideo.com/videoplayback?…` oui ; `http://x/?a=.googlevideo.com/` non ; `googlevideo.com.evil.tld` non.
- [x] **F1.6 (R14)** `clear_session` : ne pas tenir le verrou `session` pendant `player.stop().await` (extraire les données, relâcher, puis arrêter). Dans `handle_bridge_message` (`load`, branche immédiate), si `play()` peut attendre la socket jusqu'à 5 s : soit la déplacer dans une tâche comme le préchauffage (avec la même garde de génération), soit consigner explicitement pourquoi c'est acceptable. Préférer la tâche.

**Critère de fin F1 :** `cargo +stable test` vert ; test R1 réel passe ; aucun `pause`/`seek`/`stop` perdu pendant un préchauffage ; clippy propre.

---

## Sprint F2 — Installation et cycle de vie du daemon (R3, R15, R4)

- [x] **F2.1 (R3c,d)** `ensure_current_vibecast` : client HTTP avec timeouts (`connect_timeout` 10 s, `timeout` global ~120 s) ; `installed_version` enveloppé dans `tokio::time::timeout(5 s)`. La mise à jour **ne bloque plus `watch()`** : la lancer dans une tâche détachée (le daemon démarre avec l'ancien binaire tant que l'installation n'est pas finie) ou, si on la garde séquentielle, garantir qu'un échec/timeout passe la main en < 2 min.
- [x] **F2.2 (R3a)** Ne pas toucher à un `vibecast_path` que PiOndes n'a pas installé : n'auto-mettre à jour que si `vibecast_path` résout vers `install::install_path()` (`~/.local/bin/vibecast`). Pour tout autre chemin : ne rien télécharger, exposer dans le statut `installed_version` vs `expected_version` (déjà présents) et laisser le bouton manuel de la vue Cast. Ne **jamais** réécrire `vibecast_path` dans ce cas.
- [x] **F2.3 (R3b)** Comparer les versions (`0.2.2-dmrN`) : ne mettre à jour que si l'installée est **strictement plus ancienne** ; version inconnue (`--version` absent) = ancienne ; version plus récente = ne rien faire, journaliser en `info`. Fonction pure `is_outdated(installed, expected)` testée (dmr9 < dmr14, dmr14 = dmr14, dmr15 > dmr14, `0.2.2` < `0.2.2-dmr1`, chaîne invalide).
- [x] **F2.4 (R3e)** Anti-boucle : mémoriser dans l'état runtime (pas la config) la dernière version téléchargée ; si après installation `--version` ne renvoie toujours pas `VIBECAST_VERSION`, **ne pas retélécharger** dans ce démarrage et logguer une erreur explicite (« la release publiée annonce X, attendu Y »). Ajouter le champ au statut si utile (réutiliser `last_error`).
- [x] **F2.5 (R15)** Avant de lancer le daemon avec les options dmr11, vérifier que la version installée les supporte (≥ `0.2.2-dmr11`) ; sinon ne pas les passer et exposer un avertissement dans le statut (`detail`/code i18n fr+en : « vibecast trop ancien pour ces réglages, mettez à jour »). Capturer aussi la première ligne d'erreur de stderr quand le daemon meurt en < 2 s et la mettre dans `last_error`.
- [x] **F2.6 (R4)** `stale.rs` : reconnaître et tuer (SIGTERM puis SIGKILL, comme le reste) les orphelins de **vibecast** (binaire `vibecast_path`, reconnu par chemin exact ou nom nu, **avec** l'argument `--data-dir <cast_dir>` pour ne jamais tuer un vibecast d'un autre usage) et du **mpv Cast** (arguments exacts : `--no-video`, `--input-ipc-server=…/piondes/cast-*.sock`, `--ytdl=no`). Tests sur le modèle de ceux du snapclient (processus factices, `stale.rs` l.505+). Mettre à jour l'en-tête de doc de `stale.rs` et la ligne correspondante de `CLAUDE.md` (section orphelins).
- [ ] **F2.7 — refusé (décision mainteneur, PDEATHSIG abandonné au profit du nettoyage `stale.rs`)** (R4, optionnel)** Évaluer `PR_SET_PDEATHSIG(SIGTERM)` (via `pre_exec`/`libc`) pour le daemon et mpv-Cast dans `ProcessSupervisor` : rend le nettoyage structurel. À ne faire que si ça ne régresse pas les autres sources supervisées ; sinon noter la décision dans `plans/CAST_PLAN.md`.

**Critère de fin F2 :** un `vibecast_path` personnalisé n'est jamais modifié ni écrasé ; un téléchargement bloqué ne bloque plus le daemon ; un vibecast orphelin est tué au démarrage suivant ; tests verts.

---

## Sprint F3 — Configuration, API, interface (R5, R11, R13, R9)

- [x] **F3.1 (R5)** Centraliser la validation Cast dans `Config::validate()` (ou une fonction `validate_cast_settings` appelée par `validate()` **et** par `cast_settings`) : grâces finies et dans `[0, 3600]`, `cast_dmr_app_ids` = 8 hex majuscules, pas de doublons, ≤ 16 ids, `cast_player_port` ≠ 0. Supprimer la duplication dans `api/cast.rs`. Compatibilité : une config **existante** invalide ne doit pas empêcher le démarrage — à la lecture, corriger/filtrer en `warn` (valeurs par défaut) au lieu d'échouer ; ne refuser qu'à l'écriture via l'API.
- [x] **F3.2 (R5)** Tests API : `POST /api/cast/settings` (id minuscule, id trop court, grâce négative, NaN, > 3600, liste valide) et `PUT /api/config` avec les mêmes valeurs invalides → 400 ; valeurs valides → persistées. Réutiliser `test_config()`/helpers de `api/mod.rs`.
- [x] **F3.3 (R11)** Volume Cast : dans le hook de `main.rs`, **ne pas sauvegarder `config.toml` à chaque valeur**. Appliquer le volume au sink immédiatement (coalescé), mais persister avec un délai (« debounce » ~2 s après la dernière valeur, ou à l'arrêt de la rafale). Sérialiser les applications (un seul worker séquentiel alimenté par le canal `watch`, plutôt qu'un `tokio::spawn` par valeur) pour garantir l'ordre. Test : rafale de 50 valeurs → ≤ 2 écritures de config, dernière valeur appliquée.
- [x] **F3.4 (R13)** `CastView.vue` : soit `step`/champ décimal cohérent avec l'API (pas de `Math.round`), soit contraindre l'API à des entiers **et** le documenter. Choisir l'entier si aucune raison d'utiliser des décimales n'apparaît (plus simple) : alors `Config` reste `f64` mais l'API arrondit et l'UI affiche sans perte. Aucune nouvelle chaîne sans fr+en.
- [x] **F3.5 (R9)** `dsp/mod.rs` : ajouter un test de `wait_camilla_target` (résolution qui réussit au 3ᵉ essai ; échéance atteinte → `NoHardwareSink`) en rendant la résolution/horloge injectables (`tokio::time::pause`). En cas d'échec, **réessayer** périodiquement (tâche de rattrapage toutes les 30 s, bornée) ou, au minimum, exposer l'état « activation différée » dans `GET /api/dsp` pour que l'IHM ne mente pas.

**Critère de fin F3 :** validation unique et testée ; ≤ 2 écritures disque pour une rafale de slider ; `npm run lint && npm run build` verts avec catalogues fr/en à jour.

---

## Sprint F4 — Validation terrain et release (dépend de F1, F2, F3)

- [x] **F4.1** Tester sur un Pi réel (Pi 4 arm64 et, si possible, Pi 2 armv7) avec un téléphone Android : YouTube Music (chaînage de 3 pistes : pas d'ancienne piste qui ressort, pas de saut), Radio France, Podcast Addict, un flux avec en-têtes multiples (`Referer` + `Authorization`, cf. R1), `kill -9 piondes` puis redémarrage (R4 : le daemon reprend les ports), binaire vibecast personnalisé dans `/usr/local/bin` (R3 : rien n'est écrasé), coupure réseau pendant la mise à jour (R3 : le daemon démarre quand même).
- [x] **F4.2** Consigner les résultats dans une nouvelle section de `plans/CAST_PLAN.md` (date, appareil, version, verdict par scénario).
- [x] **F4.3** Si un changement de patch vibecast est nécessaire (cf. F5) : **demander l'accord du mainteneur** avant de déclencher le workflow ; puis bumper `VIBECAST_VERSION` **et** `VIBECAST_SHA256` dans le même commit (`install.rs`), vérifier les empreintes contre `gh api repos/piondes/piondes-app/releases/tags/vibecast-v<ver> --jq '.assets[] | "\(.name) \(.digest)"'`.
- [x] **F4.4** Release logicielle `vX.Y.Z` selon `CLAUDE.md` (branche `release`), seulement si le mainteneur le demande.

---

## Sprint F5 — Patchs vibecast et documentation (R6, R7, R8, R10) — indépendant

- [x] **F5.1 (R7)** Mettre le `README` de `install/vibecast/` à jour : table complète 0001 → 0018 (0013 à 0018 manquent), et supprimer la mention d'équivalence avec un patch qui n'existe plus à jour. **Décider avec le mainteneur** du sort de `vibecast-dmr.patch` : le supprimer (source de vérité unique = la série) — recommandé, une fois F5.2 en place.
- [x] **F5.2 (R7)** Automatiser la vérification de la série : test ou étape CI (`scripts`/workflow léger, sans compiler) qui clone l'amont v0.2.2 (ou en cache), applique la série dans l'ordre et échoue si un patch ne s'applique pas. Le test Rust actuel ne fait que vérifier la numérotation.
- [x] **F5.3 (R8)** Workflow `vibecast.yml` : une seule source de la version par défaut (variable d'environnement de workflow ou sortie d'un premier job `resolve`), au lieu de ~8 occurrences ; étendre le test `workflow_default_version_matches_constant` pour vérifier qu'**aucune** occurrence littérale d'une autre version `0.2.2-dmrN` ne subsiste.
- [x] **F5.4 (R6)** Préparer la série pour l'amont **sans casser la compatibilité byte-à-byte** avec la build actuelle : produire une branche de travail (hors `main`) qui redécoupe `0012-dmr11` en patchs thématiques (grâce configurable ; ids DMR extensibles ; `item_id` de file ; `repeatMode` ; mDNS republié ; redaction des URL ; `--no-alias`), fusionne les correctifs `0013`–`0018` dans le patch de leur thème, et supprime la paire traces/redaction (0010/0011). Vérification : `git write-tree` de l'arbre final **identique** à celui de la série actuelle (ou différences expliquées), `cargo test --workspace` vert sur l'arbre patché.
- [ ] **F5.5 — en attente de laccord du mainteneur (PR/issue amont non déclenchée)**** Cocher les cases de `plans/CAST_HARDENING_PLAN.md` réellement faites (S0–S4 oui ; S2.8 mpv persistant et S5.4 à qualifier) et ajouter un renvoi vers ce plan.

---

## 3. Décisions à valider par le mainteneur (ne pas coder sans réponse)

1. **R3/F2.2** : réserver l'auto-mise-à-jour aux binaires installés par PiOndes (`~/.local/bin`) — recommandé — ou l'étendre aux chemins personnalisés avec confirmation dans l'IHM ?
2. **R4/F2.7** : `PR_SET_PDEATHSIG` structurel dans `ProcessSupervisor`, ou seulement le nettoyage `stale.rs` ?
3. **R11/F3.3** : délai de persistance du volume (2 s proposé) — acceptable avec une coupure de courant dans la fenêtre ?
4. **R6/F5.1** : supprimer `vibecast-dmr.patch` (source unique = la série) ?
5. **R6/F5.4** : le redécoupage thématique vaut-il le coût, si aucune PR upstream n'est prévue ?

## 4. Hors périmètre

- Nouveau protocole Cast, vidéo, DRM.
- Volume propre à la session mpv (décision S2.5 : le volume Cast pilote le volume global, inchangée).
- mpv persistant / lecture sans blanc (S2.8 du plan précédent), sauf demande expresse.
- Toute publication (release vibecast, release PiOndes, PR upstream) sans accord explicite du mainteneur.

## 5. Définition de « terminé »

Chaque sprint : PR séparée, `cargo +stable fmt --check`, `clippy --all-targets` sans warning, `cargo +stable test` vert **sur un poste où vibecast et mpv sont installés comme sur un poste où ils ne le sont pas**, `npm run lint && npm run build` verts, chaînes fr+en, tests des correctifs ajoutés (le test écrit en F0 doit avoir échoué avant et passer après), `plans/CAST_PLAN.md` mis à jour.
