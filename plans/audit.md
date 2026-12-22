# PiOndes — Audit technique (préambule aux sprints de fiabilisation)

Audit réalisé avant toute modification de code, conformément au plan
`next.md`. Références précises sur `main` au moment de l'audit
(v0.6.1).

## 1. Cartographie de l'architecture actuelle

```
API (axum)  ──►  managers de sources (1 par source, Arc, verrou interne)
   │                    ├── dab/       (welle-cli sous-processus)
   │                    ├── radio/     (mpv sous-processus)
   │                    ├── spotify/   (soloist sous-processus)
   │                    ├── bluetooth/ (BlueZ via D-Bus/zbus)
   │                    ├── airplay.rs (shairport-sync sous-processus)
   │                    └── snapcast/  (snapclient/snapserver sous-processus)
   ├──► AlarmManager (alarm.rs)     — déclenche des lectures à l'heure
   ├──► DspManager (dsp.rs)         — module-filter-chain PipeWire
   └──► events broadcast → WebSocket /api/ws (ws.rs)
```

- `AppState` (`api/mod.rs:39-55`) : Arc de chaque manager + config
  (`Arc<RwLock<Config>>`, persistée en TOML) + canal broadcast
  d'événements.
- Événements WS (`api/ws.rs:21-29`) : `ConfigChanged`,
  `SourceChanged`, `VolumeChanged`, `DspChanged`, `AlarmChanged`.
- `SourceKind` (`sources/mod.rs`) : Dab, Spotify, Bluetooth, Multiroom,
  Radio, Airplay. `SourceStatus` expose `available`/`detail`/`code`
  pour l'UI.

## 2. Sujet par sujet : fichiers et fonctions concernés

### Orchestration des sources (Sprint 1)

L'exclusivité « une seule source principale » est implémentée en **au
moins cinq endroits distincts** :

1. `api/mod.rs:337` — `stop_other_sources(state, active)` : appelée en
   ligne par les handlers REST :
   - `api/dab.rs:116` (`dab_play`), `api/dab.rs` `dab_start`
   - `api/radio.rs:142` (`radio_play`)
   - `api/spotify.rs:53` et `:83` (`spotify_start`, `spotify_play`)
2. `api/mcp.rs:519` et `:587` (`play_dab`, `play_radio`) — mêmes
   appels dupliqués côté MCP.
3. `alarm.rs:485-497` (`trigger`) — copie inline
   (« symétrique de api::stop_other_sources »).
4. `main.rs:141-156` — hook Bluetooth : quand un téléphone démarre un
   streaming A2DP, un `tokio::spawn` détaché coupe les autres sources.
5. `main.rs:176-194` (hook AirPlay) et `main.rs:200+` (hook Spotify
   « lecture lancée depuis l'app ») — même motif de spawn détaché.

Processus observés, risques réellement constatés :

- **Aucune sérialisation des transitions.** Deux requêtes HTTP
  simultanées (ex. `POST /api/dab/play` + `POST /api/radio/play`)
  exécutent des séquences `stop autres sources` puis `start` qui
  s'entrelacent librement : chaque manager a son verrou, mais la
  séquence inter-sources n'est pas atomique. Résultat possible : deux
  sources actives, ou la source stoppée après son démarrage.
- **Pas de génération/epoch.** Les hooks (4, 5) spawent des tâches
  détachées : un ordre de coupure peut s'exécuter *après* un
  changement de source plus récent et couper la mauvaise source.
- **Pas de machine à états explicite** : chaque manager expose son
  propre statut (`DabStatus`, `SpotifyState`, …) sans vocabulaire
  commun (`Stopped/Starting/Playing/…`).
- **Pas de délai d'attente** sur les transitions : un `welle-cli` lent
  ou bloqué retarde indéfiniment la réponse HTTP et, plus grave,
  retarde les hooks de coupure qui partagent les mêmes managers.
- **Incohérence `config.active_source`** : le MCP (`api/mcp.rs:883`) et
  les réveils (`alarm.rs`) persisent `active_source`, mais les handlers
  REST (`dab_play`, `radio_play`, `spotify_play`) ne le font pas — un
  front piloté en REST puis interrogé par MCP/`now_playing`
  (`api/mcp.rs:427`) voit une source active obsolète.

### Gestion des processus externes (Sprint 2)

- `sources/dab/mod.rs:338,427,610` — lancement de `welle-cli`,
  `tokio::spawn` du scan.
- `sources/radio/mod.rs:258` — lancement de `mpv`.
- `sources/spotify/mod.rs:204,347` — lancement de `soloist` + tâche de
  lecture des événements.
- `sources/airplay.rs` — watcher `shairport-sync` (relance sur crash).
- `sources/snapcast/mod.rs` — snapclient/snapserver, démarrage
  automatique, `hardware_sink()`.
- `stale.rs` — nettoyage des processus orphelins au boot, avec tests
  (`matches_soloist_by_binary_path`, etc.).

Constats :

- Chaque manager réimplémente son lancement/arrêt avec ses conventions
  propres ; pas de composant commun de supervision (PID, crash,
  politique de redémarrage, logs) — c'est le but de PROC-02.
- `stale.rs` matche les processus par argv (`is_stale_child`), avec un
  soin particulier pour ne toucher que les nôtres ; les groupes de
  processus ne sont pas utilisés (`process_group` non setté).
- Les enfants tués : vérifier le comportement de `mpv`/`welle-cli`
  quand le parent meurt (risque d'orphelins — mitigé par `stale.rs` au
  boot uniquement, pas à l'exécution).

### Configuration et persistance (Sprint 3)

- `config/mod.rs` — TOML, `.bak` à chaque sauvegarde (`save`,
  `config/mod.rs:243-267`), écriture `tmp` + `rename` atomique — déjà
  correct sur le principe. À vérifier : `fsync` absent (fenêtre de
  perte sur coupure secteur), permissions du fichier et du `.bak`,
  champs inconnus (TOML strict ou permissif ?).
- `Config::load` : restauration `.bak` en cas de corruption, testée.
- Séparation souhaité/réel : `active_source` est un « désiré » sans
  réconciliation avec l'état réel (un Pi redémarré pendant une
  lecture affiche `active_source` obsolète jusqu'à correction).

### Mise à jour (Sprint 4)

- `api/update.rs` — téléchargement GitHub vers `/tmp/updatepionde`,
  helper `piondes-update` (sudoers NOPASSWD) + `schedule_restart`.
- À renforcer : vérification d'intégrité (SHA256SUMS publiés mais non
  vérifiés côté serveur), rollback, protection liens symboliques.

### Tests existants

- `api/mod.rs` (tests intégration état), `config/mod.rs`
  (persistance, `.bak`), `stale.rs` (match argv), `alarm.rs`
  (9 tests), `sources/*` (erreur binaire manquant, noop d'arrêt),
  `api/docs.rs` (spec servie).
- Manquants : transitions concurrentes, échecs de démarrage à chaud,
  crash de processus pendant lecture, reconnexion WS, tests front.

## 3. Proposition d'ordre de correction

1. **Sprint 1 (P1)** — `SourceCoordinator` : acteur Tokio + canal
   mpsc, sérialisation des transitions, états explicites, génération,
   délais d'attente, un point unique d'exclusivité (remplace les 5
   copies), routage REST + MCP + réveils + hooks à travers lui.
2. **Sprint 2 (P1)** — `ProcessSupervisor` commun, en commençant par
   un prototype appliqué à `mpv`/`welle-cli`, puis migration.
3. **Sprint 3 (P2)** — `fsync` + permissions config, réconciliation
   `DesiredState`/`ActualState` (le `active_source` devient le désiré,
   le coordinator publie le réel).
4. **Sprint 4 (P2)** — intégrité + rollback de la mise à jour.
5. **Sprint 5 (P3)** — suite de tests d'intégration (scénarios
   TEST-02) et tests front (TEST-03).
