# Plan F6 — correctifs issus de la revue du travail F0–F5 (Cast)

> **État : terminé.** F6.0+F6.1 → PR #165, F6.2 → PR #166,
> F6.3 → cette PR. Conclusions consignées dans `plans/CAST_PLAN.md`
> §30-§30ter. Décisions mainteneur : verrou dans `CastPlayer::play` +
> re-test de génération ; `LOAD_FAILED` explicite ; `update_note`
> dédié ; seams `#[cfg(test)]` ; CI = `patches-v2/` seule.

Destinataire : un agent de développement **sans** le contexte de la
conversation. Ce plan fait suite à `plans/CAST_REVIEW_FIXES_PLAN.md`
(sprints F0–F5, fusionnés dans `main` : PR #159 à #163 et commit
`29e0dd4`). Une revue de ce travail a trouvé **une régression
reproduite**, deux risques de course, et des écarts de test et de
documentation. Les numéros de ligne datent de `main` au commit
`29e0dd4` : **relire le code avant de modifier**.

Le reste du travail F0–F5 est validé (fmt/clippy/lint/build verts,
353 tests, série de patchs v2 au même arbre `a89081a…`) : **ne pas y
toucher** hors des points ci-dessous.

---

## 0. Règles du dépôt (extraits de `CLAUDE.md`)

- Partir de `origin/main` à jour : `git fetch && git checkout -b fix/cast-f6 origin/main`.
- Rust : **`cargo +stable`** ; `cargo +stable fmt --check` et
  `cargo +stable clippy --all-targets` sans warning ; pas de
  `unwrap()`/`expect()` hors tests ; erreurs via `thiserror`.
- Avant de compiler le serveur : `cd web && npm ci && npm run build`.
- Web : `npm run lint` et `npm run build` ; toute chaîne nouvelle dans
  `fr.ts` **et** `en.ts`.
- Config : nouveaux champs `#[serde(default)]`.
- Commits Conventional Commits ; **une PR par sprint**.
- Tests indépendants de l'hôte (ce poste a `vibecast` et `mpv`
  installés, la CI non).
- Ne déclencher **aucune** release (vibecast, PiOndes) ni PR/issue amont
  sans accord explicite du mainteneur.
- Le working tree de `main` peut contenir des modifs non committées
  d'un autre agent (bump de release) : travailler dans une branche et,
  si possible, un worktree séparé.

---

## 1. Constats

Gravité : 🔴 régression / bug avéré · 🟠 probable (à confirmer par un
test) · 🟡 écart · ⚪ mineur.

| Id | Gravité | Constat | Où |
|---|---|---|---|
| **G1** | 🔴 | **`stop_playback` n'invalide pas les lancements en vol.** Depuis F1.3 la tâche de lecture/préchauffage ne se garde que sur `load_generation`. `stop_playback` (exclusivité des sources, `POST /api/cast/stop`, extinction UNDOK) vide la session et arrête mpv, mais n'incrémente ni `load_generation` ni ne remet `pending_load_generation` à 0. Scénario : piste googlevideo en préchauffage (30–75 s) → l'utilisateur lance DAB+/Spotify → la tâche se réveille, la garde passe, `play()` lance mpv, le hook `streaming_started` **coupe l'autre source**, alors que la session Cast n'existe plus. Avant F1, le test sur `session_id` protégeait de ce cas. **Reproduit** par un test jetable (voir §3, F6.1). Les tests F1.4 ne couvrent que le `stop` du sender (qui passe par `clear_session`, lui correct). | `server/src/sources/cast/mod.rs` l.447-458 (`stop_playback`) vs l.460-480 (`clear_session`) ; tâche de lancement l.~985-1085 |
| **G2** | 🟠 | **`CastPlayer::play` n'est pas sérialisé et la branche d'erreur d'une tâche périmée efface la session la plus récente.** Deux `load` rapprochés (zapping radio, « piste suivante ») peuvent avoir chacun une tâche à l'intérieur de `play()` : la garde de génération est évaluée *avant* `play()`, pas pendant. `play()` commence par `stop()` : la seconde tâche tue le mpv de la première ; la première voit `running()` faux ou n'obtient jamais sa socket (5 s) → `Err` → sa branche d'erreur appelle `clear_session()` **sans vérifier la génération** → la session et le mpv de la tâche récente sont détruits. Non testé : le seam `play_recorder` contourne `CastPlayer::play`. | `mod.rs` l.~1027-1062 (branche `Err`) ; `player.rs` l.273-330 (`play`, `stop`) |
| **G3** | 🟡 | **Échec de lancement sur le chemin immédiat non rapporté au sender.** Depuis F1.6 `play()` est dans une tâche : le handler a déjà envoyé « PLAYING ». Si mpv ne se lance pas, la branche d'erreur fait `clear_session()` (session vidée) mais ne pose pas `pending_idle` ni ne rapporte d'erreur : `report_tick` sort dès `session_id == None`. Le sender (Chrome/Android) croit que ça joue. Avant F1 : rien n'était envoyé non plus (pas mieux), mais « PLAYING » n'était pas promis. | `mod.rs` l.1044-1055 ; modèle correct : `stop_playback` (`pending_idle`) et `send_error(..., "LOAD_FAILED", ...)` l.1495 |
| **G4** | 🟡 | **R3 (auto-mise-à-jour) : seul `is_outdated` est testé.** `ensure_current_vibecast` (chemin géré, timeouts, une tentative par démarrage, anti-boucle) n'a aucun test. Il utilise `tokio::task::block_in_place`, qui **panique** sous le runtime `current_thread` d'un `#[tokio::test]` par défaut : il est donc intestable tel quel. De plus le message d'anti-boucle (« la release annonce X, attendu Y ») écrit dans `last_error` est **effacé** au lancement suivant réussi du daemon (`spawn_daemon` met `last_error = None`). Enfin le `vibecast_path` par défaut, le nom nu `vibecast`, est traité comme « chemin personnalisé » : pas de mise à jour automatique (conservateur, mais à documenter ou à résoudre via le PATH). | `mod.rs` l.566-650 (`ensure_current_vibecast`, `block_in_place` l.581), l.427 (`last_error = None`) |
| **G5** | 🟡 | **Dérives documentaires après la bascule vers `patches-v2`** (commit `29e0dd4`) : (a) `install/vibecast/README.md` l.~64 dit encore « la série `patches/` est la source de vérité unique » ; (b) l'en-tête de `.github/workflows/vibecast-series.yml` cite `install/vibecast/patches/` alors que le job applique `patches-v2/` ; (c) `patches-v2/README.md` dit « production depuis vibecast 0.2.2-dmr15 » alors que `dmr15` n'est **pas publié** (`VIBECAST_VERSION = "0.2.2-dmr14"`, épinglé sur une build de l'ancienne série) ; (d) `CAST_PLAN.md` §29 dit « la production reste sur `patches/` » (avant la bascule) ; (e) `CAST_PLAN.md` l.~956 cite `PUT /api/cast` : la route est `POST /api/cast/settings` ; (f) « validation terrain passée » pour la série v2 désigne en réalité la build `dmr14` de l'ancienne série — la conclusion tient parce que l'arbre est **identique** octet pour octet, mais il faut le dire ; (g) `needs_warm_up` porte deux blocs de doc empilés (l.~755-768). | fichiers cités |
| **G6** | ⚪ | **Ids DMR avec espaces** : `validate_cast_settings` fait un `trim` pour contrôler, mais `PUT /api/config` stocke la valeur **brute** ; `spawn_daemon` joint les ids bruts dans `--dmr-app-ids` → vibecast les refuse au démarrage. `sanitize_cast_settings` (lecture) filtre sur la valeur trimmée mais conserve l'élément brut. | `server/src/config/mod.rs` (`validate_cast_settings`, `sanitize_cast_settings`), `mod.rs` `spawn_daemon` |
| **G7** | ⚪ | **Volume Cast, fenêtre de 2 s** : `config.volume` et l'événement `ConfigChanged` n'arrivent qu'après le debounce ; la boucle `apply_configured_volume_at_startup` (24 tours × 5 s après le boot) compare le volume réel à `config.volume` et peut « corriger » vers l'ancienne valeur pendant la fenêtre. Décision mainteneur de 2 s conservée ; seul l'effet de bord est à traiter. | `server/src/audio/mod.rs` (`apply_configured_volume_at_startup`, `debounced_volume_worker`), `main.rs` hook volume |
| **G8** | ⚪ | **Deux points d'injection de test dans le code de production** (`warm_up_release`, `play_recorder` : deux `Mutex<Option<…>>` verrouillés à chaque `load`). Acceptable, mais à isoler (`#[cfg(test)]`) ou à justifier, et à ne pas prendre pour une couverture de `CastPlayer::play` (cf. G2). | `mod.rs` l.169-172, 254-255, ~1030, ~1071 |

---

## 2. Dépendances entre sprints

```
F6.0 (base + test de reproduction G1) ─► F6.1 (G1, G2, G3 : cycle de vie du lancement)
                                        ├─► F6.2 (G4, G6, G7, G8 : auto-update, config, volume, seams)
                                        └─► F6.3 (G5 : documentation) — indépendant
```

F6.1 et F6.2 touchent tous deux `cast/mod.rs` : faire F6.1 d'abord.
F6.3 ne touche aucun Rust.

---

## Sprint F6.0 — Base et reproduction

- [x] **F6.0.1** Branche depuis `origin/main`. `cd web && npm ci && npm run build`. Base : `cargo +stable test` (attendu : 353 OK), `fmt`, `clippy`.
- [x] **F6.0.2 (G1)** Ajouter le test ci-dessous dans `mod.rs` (module `tests`, à côté de `stop_pendant_prechauffage_ne_lance_rien`) et **vérifier qu'il échoue** avant tout correctif :

  ```rust
  /// G1 : stop_playback (exclusivité) pendant un préchauffage ne doit
  /// rien lancer une fois la porte ouverte.
  #[tokio::test]
  async fn stop_playback_pendant_prechauffage_ne_lance_rien() {
      let (manager, release, recorded) = bridged_manager("f6-stop-playback").await;
      let mut sink = RecordingSink::default();
      manager
          .handle_bridge_message(&mut sink, &load_message("https://r1.googlevideo.com/v1"))
          .await;
      tokio::time::sleep(Duration::from_millis(100)).await;
      manager.stop_playback().await;
      let _ = release.send(true);
      tokio::time::sleep(Duration::from_millis(300)).await;
      let recorded = recorded.lock().unwrap_or_else(|e| e.into_inner()).clone();
      assert!(recorded.is_empty(), "lancement après stop_playback : {recorded:?}");
      assert_eq!(manager.pending_load_generation.load(Ordering::Relaxed), 0);
  }
  ```
- [x] **F6.0.3 (G2)** Écrire un test qui **échoue** pour la course de `play()` (voir F6.1.3) ; à défaut de pouvoir le rendre déterministe avec un vrai mpv, le faire avec un faux lecteur (voir F6.1.3). Consigner dans `plans/CAST_PLAN.md` (§30) le résultat de la reproduction.

**Critère de fin F6.0 :** base verte ; les tests G1 et G2 échouent pour la bonne raison.

---

## Sprint F6.1 — Cycle de vie du lancement (G1, G2, G3) — PRIORITAIRE

- [x] **F6.1.1 (G1)** Introduire un helper unique, par exemple `fn invalidate_pending_loads(&self)` : `load_generation.fetch_add(1)` + `pending_load_generation.store(0)` + vidage de `session.pending`. L'appeler depuis **`clear_session` ET `stop_playback`** (et tout autre chemin qui vide la session : `apply()`, désactivation de la source, chute du pont dans `bridge_session`). Vérifier par `grep` que **tous** les endroits qui font `session_id = None` / `session.public = None` passent par ce helper.
- [x] **F6.1.2 (G1)** Tests : le test F6.0.2 passe ; ajouter un cas « `apply()` / désactivation pendant préchauffage ne lance rien » et un cas « chute du pont pendant préchauffage ne lance rien ».
- [x] **F6.1.3 (G2)** Sérialiser le lancement : un `tokio::sync::Mutex<()>` de lancement (dans `CastPlayer` autour de `play`, ou dans `CastManager` autour de la séquence garde + `play`). Après avoir pris le verrou, **re-tester la génération** : une tâche périmée qui obtient le verrou en dernier ne lance rien. Tenir le verrou pendant tout `play()` (y compris l'attente de la socket, ≤ 5 s) est acceptable ; ne **pas** le tenir pendant le préchauffage HTTP.
- [x] **F6.1.4 (G2)** Branche d'erreur de la tâche : n'appeler `clear_session()` **que si la génération est encore la sienne** ; sinon journaliser en `debug` et sortir sans toucher à l'état.
- [x] **F6.1.5 (G2)** Test de la course **sans mpv** : rendre le lancement injectable d'un cran plus bas que `play_recorder` — p. ex. un trait/closure `Launcher` que `CastPlayer::play` appelle, avec un faux qui (a) dort 300 ms puis échoue pour le 1er `load`, (b) réussit pour le 2ᵉ. Attendu : la session du 2ᵉ `load` survit ; un seul lancement actif ; aucune erreur visible du sender.
- [x] **F6.1.6 (G3)** Échec de lancement : dans la branche d'erreur (génération courante), **rapporter au sender** : poser `pending_idle` avec la session **avant** de vider (comme `stop_playback`) et/ou envoyer `send_error(... "LOAD_FAILED" ...)` au prochain tick ; le sender doit voir `IDLE`/erreur, pas « PLAYING » éternel. Test : faux lanceur qui échoue → le `RecordingSink` reçoit un IDLE ou une erreur pour le bon `sessionId`.

**Critère de fin F6.1 :** aucun lancement après `stop_playback`/`apply()`/chute du pont ; une tâche périmée ne peut plus effacer l'état d'une plus récente ; un échec de mpv est visible côté sender ; tests verts ; clippy propre.

---

## Sprint F6.2 — Auto-update, config, volume, seams (G4, G6, G7, G8)

- [x] **F6.2.1 (G4)** Rendre `ensure_current_vibecast` testable : remplacer `block_in_place` par `tokio::task::spawn_blocking(...).await` (ou un appel `tokio::fs::canonicalize`) ; extraire la décision en fonction pure `update_decision(binary, managed_path, installed_version, expected) -> UpdateDecision { Skip(reason) | Install }` testée seule (chemin personnalisé, plus récent, identique, plus ancien, illisible, binaire absent). Le téléchargement lui-même reste derrière une couture (client/URL injectables) pour tester : timeout respecté, une seule tentative, anti-boucle.
- [x] **F6.2.2 (G4)** Conserver le message d'écart de version : champ dédié (`update_note` dans le statut, ou ne pas écraser `last_error` tant que la cause persiste) au lieu de `last_error`, effacé au lancement suivant. Exposer dans `GET /api/cast` ; chaînes fr+en si l'IHM l'affiche.
- [x] **F6.2.3 (G4)** Nom nu `vibecast` (défaut de `vibecast_path`) : le résoudre via le PATH avant de décider « chemin géré ou personnalisé » ; documenter le comportement dans `CLAUDE.md` (section vibecast).
- [x] **F6.2.4 (G6)** Normaliser les ids DMR **à l'écriture** (trim) dans `validate`/`put_config` (ou une fonction `normalize_cast_settings` appelée au même endroit que `normalize_cast_graces`) et dans `sanitize_cast_settings` (stocker la valeur trimmée). Test : `PUT /api/config` avec `" ABCDEF12"` → stocké `"ABCDEF12"`.
- [x] **F6.2.5 (G7)** Volume : mettre à jour **immédiatement** `config.volume` en mémoire (sans écriture disque) à chaque valeur, et ne différer que `save()` ; envoyer `ConfigChanged` tout de suite. Ainsi la boucle de réapplication au boot et l'IHM voient la valeur courante. Test : pendant la fenêtre de debounce, `config.volume` vaut déjà la dernière valeur et aucune écriture n'a eu lieu.
- [x] **F6.2.6 (G8)** Isoler les seams : `#[cfg(test)]` sur `warm_up_release` et `play_recorder` (champs, initialisation et branches), ou les remplacer par un objet `LoadDeps` injecté au constructeur. Aucune régression des tests F1.4.

**Critère de fin F6.2 :** `ensure_current_vibecast` couvert par des tests sans `block_in_place` ; plus de `Mutex` de test verrouillé en production à chaque `load` ; tests verts.

---

## Sprint F6.3 — Documentation (G5) — indépendant

- [x] **F6.3.1** `install/vibecast/README.md` : remplacer le paragraphe « la série `patches/` est la source de vérité unique » par « la série `patches-v2/` est la source de vérité ; `patches/` est l'archive des releases ≤ dmr14 ».
- [x] **F6.3.2** `.github/workflows/vibecast-series.yml` : corriger l'en-tête (`patches-v2/`), et préciser que l'ancienne série n'est plus vérifiée (ou la vérifier aussi tant qu'elle est en archive, au choix du mainteneur).
- [x] **F6.3.3** `install/vibecast/patches-v2/README.md` : remplacer « production depuis 0.2.2-dmr15 » par « série appliquée par `vibecast.yml` ; première release construite avec elle : à publier (`VIBECAST_VERSION` reste `0.2.2-dmr14`, construit depuis `patches/`, **arbre identique** `a89081a…`) ». Ne pas affirmer de validation terrain propre à la série v2.
- [x] **F6.3.4** `plans/CAST_PLAN.md` : corriger §29 (« la production reste sur `patches/` » → ajouter la bascule du commit `29e0dd4`), remplacer `PUT /api/cast` par `POST /api/cast/settings`, ajouter la section §30 « Revue F6 » (constats G1–G8, résultat de la reproduction, correctifs, décisions).
- [x] **F6.3.5** `mod.rs` : supprimer le bloc de doc dupliqué sur `needs_warm_up`.
- [x] **F6.3.6** `plans/CAST_REVIEW_FIXES_PLAN.md` : cocher F0–F5 réellement faits, marquer F2.7 « refusé (décision mainteneur) », F5.5 « en attente d'accord », et renvoyer vers ce plan.

---

## 3. Décisions à valider par le mainteneur

1. **G2 — où poser le verrou de lancement** : dans `CastPlayer::play` (simple, local) ou dans `CastManager` autour de « garde + play » (plus strict) ? Recommandation : dans `CastPlayer`, plus re-test de la génération par l'appelant.
2. **G3 — rapport d'échec de lancement** : IDLE seul (comme `stop_playback`) ou `error LOAD_FAILED` explicite ? Recommandation : `LOAD_FAILED`, que le sender affiche.
3. **G4 — note d'écart de version** : nouveau champ de statut ou `last_error` persistant tant que la cause existe ?
4. **G8 — seams** : `#[cfg(test)]` (plus propre) ou injection au constructeur (plus testable) ?
5. **F6.3.2** : vérifier aussi l'archive `patches/` en CI ?

## 4. Hors périmètre

- Toute release vibecast (`dmr15`) ou PiOndes, toute PR/issue amont (F5.5) sans accord.
- Changements de protocole Cast, vidéo, DRM.
- mpv persistant, `PDEATHSIG` (refusé).
- Le reste de F0–F5, validé.

## 5. Définition de « terminé »

Par sprint : une PR ; `cargo +stable fmt --check`, `clippy --all-targets`
sans warning, `cargo +stable test` vert **avec et sans** `vibecast`/`mpv`
dans le PATH ; `npm run lint && npm run build` verts avec catalogues
fr/en à jour ; pour chaque correctif, un test qui **échouait avant** et
passe après (F6.0 le prouve pour G1 et G2) ; `plans/CAST_PLAN.md` mis à
jour (§30).
