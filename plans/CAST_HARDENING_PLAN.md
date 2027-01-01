# Plan — Durcissement de la source Cast (vibecast) et du patch vibecast

> **État (1er janv.)** : sprints S0–S4 livrés (PR #150–#158), S5.1–S5.3
> et S5.5 livrés ; S2.8 (mpv persistant) écarté, S5.4 (amont) préparé
> (branche `recut/vibecast-thematic`, arbre identique à l'octet près,
> 315 tests verts) — les PR restent à ouvrir. **La revue critique de ce
> qui a été livré et ses correctifs (défauts R1–R15) sont traités dans
> `plans/CAST_REVIEW_FIXES_PLAN.md` (sprints F0–F5).**

Document destiné à un agent d'implémentation. Il est issu d'une **relecture
statique** (aucun code compilé, rien testé sur matériel) de :

- `server/src/sources/cast/{mod,player,install}.rs`, `server/src/api/cast.rs` ;
- `install/vibecast/vibecast-dmr.patch` (≈ 2 300 lignes, appliqué par
  `.github/workflows/vibecast.yml` sur le tag amont `v0.2.2` de
  `emilsvennesson/vibecast`) ;
- `plans/CAST_PLAN.md`, `plans/CAST_CERTS.md`.

Les numéros de ligne datent du commit de départ (`main` après la PR #148) ;
**relire le code avant de modifier**, ils ont pu bouger.

## 0. Règles du dépôt à respecter (extraits de `CLAUDE.md`)

- Rust stable : **`cargo +stable`** (la nightly installée par défaut sur le
  poste de dev ne compile pas `asn1-rs`). `cargo +stable fmt`,
  `cargo +stable clippy --all-targets` sans warning, `cargo +stable test`.
- Pas de `unwrap()`/`expect()` hors tests ; erreurs explicites (`thiserror`).
- Le backend embarque `web/dist` : `cd web && npm install && npm run build`
  **avant** de compiler le serveur. Front : `npm run lint` et `npm run build`.
- **i18n** : toute nouvelle chaîne va dans `web/src/i18n/fr.ts` **et**
  `en.ts` (`en.ts` est vérifié par `satisfies typeof fr`). Les états de
  source passent par un `code` stable (`SourceStatus::coded`), traduit dans
  la section `source.` des catalogues.
- Configuration : tout nouveau champ de `Config` reste compatible avec les
  fichiers existants (`#[serde(default)]` ; ne jamais renommer sans alias).
  Champs secrets masqués par l'API.
- Commits Conventional Commits, impératif court. Ne jamais committer de
  secret, de `certs.json`, ni le binaire vibecast.
- Une PR par sprint (ou par lot cohérent), vers `main`. Les bumps de version
  logicielle vivent sur la branche `release`, pas ici.
- Partir d'une branche neuve depuis `origin/main` à jour
  (`git fetch origin && git checkout -b <nom> origin/main`).
- Documenter chaque changement de comportement dans `CLAUDE.md` (section
  « vibecast + joueur audio ») et `plans/CAST_PLAN.md` quand il y a un piège
  ou une décision à garder en mémoire.

## 1. Constats, numérotés (référencés par les sprints)

Gravité : **H** haute, **M** moyenne, **B** basse. « À vérifier » = constat
non confirmé, à valider avant d'agir.

### 1.1 Côté PiOndes

| Id | Gr. | Constat | Où |
|----|-----|---------|----|
| P1 | M | `write_private` crée `certs.json` (clés privées du device) avec l'umask par défaut puis `chmod 0600` : fenêtre où le fichier est lisible. Le dossier `cast/` est créé avec les droits par défaut. | `cast/mod.rs:741` (`write_private`), `:176` (`cast_dir`), `:329` (`import_certs`) |
| P2 | B | Deux `.lock().unwrap()` sur un `std::sync::Mutex` : contraire à la convention du projet. | `cast/mod.rs:206`, `:380` |
| P3 | M | `watch()` relance vibecast toutes les ~5 s même sans `certs.json` (vibecast refuse de démarrer sans lui) ou avec un bundle expiré. | `cast/mod.rs:360` |
| P4 | M | L'installation télécharge et exécute le binaire sans vérifier d'empreinte, alors que la release publie `*.sha256` et `SHA256SUMS`. | `cast/install.rs:144` (`install_from`), `:174` (`install`) |
| P5 | B | Le workflow a pour valeur par défaut `0.2.2-dmr1`, le code attend `VIBECAST_VERSION = "0.2.2-dmr10"` : un déclenchement par défaut publie une release que l'app ne cherche pas. | `.github/workflows/vibecast.yml` (inputs), `cast/install.rs` |
| P6 | M | mpv lancé sans `--ytdl=no` (mpv active son hook ytdl s'il trouve `yt-dlp`, sur une URL fournie par un appareil du LAN) ni `--no-config` (la config mpv de l'utilisateur peut interférer). | `cast/player.rs:56` (`play`) |
| P7 | B | Socket IPC mpv dans `std::env::temp_dir()` avec un nom prévisible. | `cast/player.rs:56` |
| P8 | **H** | Aucune échéance sur l'IPC mpv : `command()` attend indéfiniment une réponse. Un mpv bloqué à l'ouverture d'un flux réseau fige `bridge_session`, qui traite à la fois les commandes du sender et le tick de rapport (le pont n'est plus servi). | `cast/player.rs:125` (`command`), `cast/mod.rs:399` (`bridge_session`) |
| P9 | M | Une connexion Unix par appel IPC : 3 par seconde (`eof-reached`, `time-pos`, `duration`) pendant la lecture. | `cast/player.rs:165`, `:204`, `cast/mod.rs:594` (`report_tick`) |
| P10 | M | À vérifier : chaque `load` relance mpv → le volume mpv repart à 100 % alors que le sender garde son niveau (changement de morceau d'une file). Une rafale de 221 `SET_VOLUME` avait déjà gelé le hub vibecast (CAST_PLAN §16) : pas de regroupement côté PiOndes (un appel IPC par message). Le volume global PiOndes (UI, FSAPI) n'est jamais renvoyé au sender. | `cast/mod.rs:574` (`"volume"`), `cast/player.rs:56`, `:197` |
| P11 | B | `seek` et `volume` répondent toujours `PLAYING`, même en pause (corrigé au tick suivant, 1 s plus tard). | `cast/mod.rs:561`, `:574` |
| P12 | M | Les `requestHeaders` et `segmentQuery` des flux sont ignorés et seul le premier flux (`streams.first()`) est joué. Suffisant pour la DMR (URL directes), pas pour des apps de service qui exigent des en-têtes. | `cast/mod.rs:485` (`"load"`) |
| P13 | B | Chaque changement de morceau = kill + spawn mpv + attente de la socket par pas de 100 ms : coupure audible entre éléments d'une file. | `cast/player.rs:56`–`:117` |
| P14 | B | Tests dépendants de l'hôte : `api::tests::tools_report_all_nine_with_availability` et `sources::cast::tests::status_disabled_par_defaut` supposent vibecast absent et échouent si `~/.local/bin/vibecast` existe (poste de dev). | `server/src/api/mod.rs:~677`, `cast/mod.rs:~849`, helper `api::tests::test_config` (`api/mod.rs:476`) |
| P15 | B | L'interface Cast n'explique pas que le Pi apparaît **deux fois** (« {nom} » et « {nom} speaker »). | `web/src/views/CastView.vue`, catalogues i18n |

### 1.2 Côté patch vibecast (`install/vibecast/vibecast-dmr.patch`)

| Id | Gr. | Constat |
|----|-----|---------|
| V1 | M | Le patch est un fork de fait : 14 crates, dix itérations (dmr1→dmr10) dans un seul fichier, thèmes mélangés (DMR, file, heartbeat/timeouts, ownership/grâce, mDNS, alias, ports fixes, TLS, volume receiver, `requestId` YouTube, **déplacement de l'id `2DB7CC49` de Viaplay vers YouTube**, traces debug). Difficile à rebaser et à proposer upstream. |
| V2 | M | `QueueItem.item_id` est parsé mais ignoré : `currentItemId` = position+1 et `QUEUE_GET_ITEM_IDS` renvoie `1..n`. Un sender qui compare à ses propres ids peut afficher le mauvais titre. `QUEUE_UPDATE` n'accepte que `jump` (pas `currentItemId`). |
| V3 | B | `repeatMode` est lu puis ignoré (`RepeatOff` codé en dur) ; QUEUE_INSERT/REMOVE/REORDER sont acquittés sans effet ; pas de `QUEUE_GET_ITEMS`. |
| V4 | M | `sender_grace` = 10 s codé en dur (`crates/vibecast-receiver/src/lib.rs`). À vérifier : pour un podcast/une radio, le téléphone qui coupe son Wi-Fi (écran éteint) arrête la lecture en 10 s. Réglé sur YouTube Music. |
| V5 | M | mDNS : l'adresse IPv4 primaire est calculée **une fois** à l'enregistrement (`primary_lan_ipv4`) puis figée ; `enable_addr_auto` n'est plus utilisé dans ce cas → annonce périmée si l'IP change ou si le réseau arrive après le démarrage ; IPv6 supprimé. |
| V6 | M | Alias « speaker » : il annonce le profil **complet** (`ca=463365`, bit vidéo) alors que le principal annonce l'audio seul (`199428`) ; `DEVICE_INFO` reste unique (`199428`, UUID primaire). Naming trompeur et risque d'apps qui proposent de la vidéo. Limite déjà notée dans CAST_PLAN §18. |
| V7 | M | Fuite dans les logs : `tracing::info!(url = %content_url …)` (crate `vibecast-apps-dmr`) écrit l'URL complète du flux, jetons compris ; les traces ajoutées dans `connection.rs` (`payload = ?message.payload_utf8`) et `lounge.rs` dumpent des payloads. |
| V8 | B | Ids d'apps DMR en dur (`CC1AD845`, `7A6D1924` Podcast Addict, `0A236DD3` Radio France). |
| V9 | B | TLS : `kx_groups` réduit à X25519 + SECP256R1 (retrait de X25519MLKEM768). Efficace contre les échecs de handshake observés, mais supprime le post-quantique pour tous. |
| V10 | B | `ConnectionHandle::send` renvoie `CastError::Closed` quand la file est pleine (message jeté) ; le heartbeat s'arrête silencieusement si la file est pleine ; `try_send` sur `AppJob::Stop` peut jeter un Stop (ressources d'app non libérées). À examiner avant d'étendre. |

## 2. Dépendances entre sprints

```
S0 ──> S1 ──> S2           (PiOndes seul, indépendants du patch)
S0 ──> S3 ──> S4 ──> S5    (S3 = patch ; S4 = câblage PiOndes ↔ nouvelles options du patch)
```

S1 et S2 peuvent tourner en parallèle de S3 (fichiers disjoints). S4 exige que
S3 ait produit une release vibecast de test. Une session = un sprint.

---

## Sprint 0 — Préparation et base de tests (≈ ½ jour)

Objectif : un point de départ vert, reproductible.

- [x] **S0.1** Branche depuis `origin/main` à jour ; vérifier
  `cargo +stable test` et `cargo +stable clippy --all-targets`.
- [x] **S0.2 (P14)** Rendre les deux tests indépendants de l'hôte : dans
  `api::tests::test_config()` (ou localement dans les deux tests), fixer
  `vibecast_path` sur un chemin inexistant (ex. `/nonexistent/vibecast`).
  Les autres tests du module `cast` ne doivent pas changer de comportement.
- [x] **S0.3** Écrire le journal de départ : version de vibecast installée
  localement, `rustc +stable --version`, résultat des tests (dans la PR).

Critère de fin : `cargo +stable test` entièrement vert **avec** vibecast
installé dans `~/.local/bin`.

---

## Sprint 1 — Sécurité et robustesse « faciles » côté PiOndes (≈ 1–2 jours)

Fichiers : `server/src/sources/cast/{mod,install,player}.rs`,
`.github/workflows/vibecast.yml`. Aucun changement d'API ni d'interface.

- [x] **S1.1 (P1)** `write_private` : créer le fichier directement en 0600
  (`OpenOptions::new().write(true).create(true).truncate(true).mode(0o600)`
  sous `#[cfg(unix)]`) ; écrire dans un fichier temporaire de même
  répertoire puis `rename` (atomique) ; créer `cast_dir()` avec `0o700`
  (`DirBuilder::mode`) ; si le dossier existe déjà avec des droits plus
  larges, le resserrer. Test : après `import_certs`, `metadata().mode() &
  0o777 == 0o600` (fichier) et `0o700` (dossier) ; aucun fichier
  temporaire résiduel.
- [x] **S1.2 (P2)** Remplacer `last_daemon_spawn: std::sync::Mutex<Instant>`
  par une structure sans panic : `tokio::sync::Mutex`, ou
  `AtomicU64` d'un `Instant` de référence, ou `lock().unwrap_or_else(|e|
  e.into_inner())`. Aucun `unwrap()` ne doit rester hors `#[cfg(test)]`
  dans `cast/mod.rs` (vérifier par `grep`).
- [x] **S1.3 (P3)** `watch()` : ne pas lancer vibecast tant que
  `certs_state()` indique `!present` ou `expired` ; le statut garde ses
  codes (`cast_no_certs`, `cast_certs_expired`). Quand le bundle devient
  valide (import → `apply()`, déjà existant) le daemon démarre. Pour les
  crashs hors certificats, remplacer le délai fixe de 5 s par un backoff
  exponentiel borné (5 s → 60 s), remis à zéro après 30 s de vie du
  daemon. Tests : (a) sans `certs.json`, après plusieurs ticks, le
  superviseur n'a reçu aucun `spawn` (utiliser un faux binaire qui
  incrémente un compteur dans un fichier) ; (b) avec bundle valide, le
  daemon est lancé.
- [x] **S1.4 (P4)** Vérification d'intégrité à l'installation :
  épingler les empreintes SHA-256 des tarballs par version dans le code
  (`const VIBECAST_SHA256: &[(&str, &str)]` : (arch, hex)), calculées après
  la publication de la release correspondante ; refuser l'installation si
  l'empreinte diffère (`VibecastInstallError::Integrity`). Ajouter
  `sha2` si absent. Documenter la procédure de mise à jour des empreintes
  quand `VIBECAST_VERSION` change (dans le doc-comment du module et dans
  `CLAUDE.md`). Tests : tarball modifié → refus ; tarball conforme → OK
  (empreinte injectée par un paramètre de test).
- [x] **S1.5 (P5)** Workflow : mettre les valeurs par défaut des inputs
  `version` et `upstream_version` en cohérence avec
  `install::VIBECAST_VERSION`, et ajouter un test Rust
  (`#[test]`) qui lit `.github/workflows/vibecast.yml` et échoue si le
  défaut ne correspond pas à `VIBECAST_VERSION` (évite la dérive).
- [x] **S1.6 (P6, P7)** Arguments mpv de `CastPlayer::play` : ajouter
  `--ytdl=no`, `--no-config`, `--audio-display=no`, `--network-timeout=15` ;
  placer la socket IPC dans `$XDG_RUNTIME_DIR` (repli `temp_dir()`), dossier
  `piondes/` en 0700, fichier supprimé à l'arrêt (`stop()`). Test : la
  construction des arguments est extraite dans une fonction pure
  `mpv_args(...)` testée (présence des drapeaux, `--start` seulement si
  > 5 s, titre échappé).

Critère de fin : tests verts, clippy sans warning, `grep -n "unwrap()"
server/src/sources/cast/*.rs` ne montre que des lignes sous `mod tests`.

---

## Sprint 2 — Lecteur mpv et pont joueur (≈ 3–4 jours)

Fichiers : `server/src/sources/cast/{player,mod}.rs` (+ tests).

Prérequis : lire `server/src/sources/podcast/` (le lecteur podcast a un IPC
mpv de même modèle) pour **factoriser** plutôt que dupliquer si un
client IPC commun existe ou peut être extrait sans casser le podcast.

- [x] **S2.1 (P8) — priorité absolue.** Échéance sur toutes les opérations
  IPC (`tokio::time::timeout`, 1,5 s par commande, connexion comprise).
  Une expiration retourne `PlayerError::Ipc("délai dépassé")` et est
  journalisée au niveau `warn` (limitée : au plus 1 fois / 10 s). Tests avec
  une fausse socket Unix qui ne répond jamais : `command()` rend la main
  en < 2 s ; `report_tick` ne bloque pas la boucle.
- [x] **S2.2 (P8)** Sortir les opérations IPC lentes de la boucle du pont :
  les commandes du sender (`pause`, `seek`, `volume`) et le tick ne doivent
  plus pouvoir se bloquer mutuellement (soit exécuter les commandes IPC dans
  une tâche dédiée alimentée par un canal, soit garder la boucle `select!`
  mais avec les échéances de S2.1). Documenter le choix.
- [x] **S2.3 (P9)** Connexion IPC **persistante** par lecture : une seule
  `UnixStream`, une tâche lectrice qui parse les lignes JSON, `observe_property`
  sur `time-pos`, `duration`, `pause`, `eof-reached`, `idle-active`, et des
  réponses corrélées par `request_id` (table `HashMap<u64, oneshot>`).
  `position()` / `eof_reached()` lisent le dernier état observé (plus aucun
  appel réseau par tick). Reconnexion/abandon propre à `stop()` et quand
  mpv sort. Test avec un faux serveur IPC qui émet des événements
  `property-change`.
- [x] **S2.4 (P10)** Volume : mémoriser dans `CastManager` le dernier niveau
  demandé par le sender (0–1) et le passer à chaque lancement (`--volume=`,
  0–100). Regrouper les rafales : le message `volume` met à jour une
  valeur partagée (`tokio::sync::watch`), une tâche applique la dernière
  valeur au plus 10 fois/s. Tests : 200 messages `volume` en 100 ms →
  ≤ 2 appels IPC et le dernier niveau est appliqué ; après un `load`,
  mpv est lancé avec le dernier niveau.
  **À vérifier avant d'implémenter** : si vibecast renvoie lui-même un
  `volume` au chargement d'une session (lire `PlayerCommand::Volume` dans
  les sources amont) — si oui, ne garder que le regroupement.
- [x] **S2.5 (P10) — décision de conception à valider par le mainteneur.**
  Faut-il lier le volume Cast au volume global PiOndes (PipeWire) plutôt
  qu'au volume mpv ? Si oui : mapper le niveau Cast sur le volume global,
  et renvoyer au sender le volume global quand il change ailleurs
  (UI/FSAPI) **si** le protocole du pont le permet (message joueur→pont
  à identifier dans les sources de vibecast ; sinon noter la limite dans
  CAST_PLAN). Ne pas implémenter sans cette décision.
- [x] **S2.6 (P11)** Les réponses à `seek`, `volume`, `play`, `pause`
  reflètent l'état réel (`paused`/`playing` observé, S2.3), pas une valeur
  constante. Test par table d'états.
- [x] **S2.7 (P12)** Transmettre à mpv `requestHeaders` du flux choisi :
  `--http-header-fields=…` (valeurs validées : pas de saut de ligne, taille
  bornée) et `--user-agent` si fourni ; choisir le flux audio (premier flux
  dont le `contentType` commence par `audio/` sinon le premier). Appliquer
  `segmentQuery` seulement si mpv le permet sans réécrire l'URL ; sinon
  consigner la limite dans CAST_PLAN. Test : le `load` JSON avec en-têtes
  produit les bons arguments (fonction pure `mpv_args`).
- [ ] **S2.8 (P13) — optionnel / étendu.** *(non fait : hors périmètre assumé, cf. revue F0)* mpv persistant (`--idle=yes`)
  piloté par `loadfile` + `observe_property`, avec préchargement de
  l'élément suivant de la file quand vibecast l'annonce (nécessite un
  signal du pont : à documenter, sinon se limiter à supprimer l'attente de
  socket par pas de 100 ms). À ne faire que si S2.1–S2.4 sont stables
  et validés sur Pi 2 (charge CPU/RAM mesurée).

Critère de fin : sur un Pi (idéalement Pi 2 **et** Pi 4), lecture d'un
podcast puis d'une file de 3 éléments depuis Podcast Addict : pas de
blocage du pont quand on coupe le réseau du flux, pas de saut de volume au
changement de morceau, position affichée correcte côté sender.

---

## Sprint 3 — Patch vibecast : hygiène et correctifs (≈ 4–6 jours)

Fichiers : `install/vibecast/` (nouvelle arborescence), éventuellement
`install/vibecast/README.md`, `.github/workflows/vibecast.yml`.

Environnement de travail : cloner `emilsvennesson/vibecast` au tag `v0.2.2`
dans un répertoire **hors du dépôt**, y appliquer le patch actuel
(`git apply`), vérifier que `cargo test --workspace` passe avant de
commencer.

- [x] **S3.1 (V1) — découpage en série.** Remplacer `vibecast-dmr.patch`
  par une série ordonnée (`install/vibecast/patches/NNNN-*.patch`, générée
  par `git format-patch`) : 0001 app DMR (+ ids d'apps) ; 0002 robustesse
  (heartbeat, timeouts, `try_send`) ; 0003 file d'attente ; 0004 politique
  owner / grâce ; 0005 volume receiver ; 0006 découverte (mDNS mono-adresse,
  `cd`, `ca`, alias) ; 0007 ports fixes ; 0008 TLS ; 0009 YouTube
  (`requestId`, id `2DB7CC49`) ; 0010 traces debug. Le workflow applique la
  série (`git am` ou `git apply` en boucle, ordre lexical). **Le binaire
  produit doit rester strictement équivalent** : comparer
  `git diff upstream..patched` avant/après découpage (diff vide attendu).
  Garder `vibecast-dmr.patch` jusqu'à validation, puis le supprimer.
  Documenter dans `install/vibecast/README.md` : base amont, comment
  régénérer la série, comment rebaser sur une nouvelle version.
- [x] **S3.2 (V7)** Masquer les jetons dans les logs : une fonction
  utilitaire `redact_url(&str) -> String` (schéma + hôte + chemin, requête
  remplacée par `?…`) utilisée par le crate DMR ; les payloads bruts de
  `connection.rs` et `lounge.rs` ne sont journalisés qu'au niveau `trace`
  (pas `debug`) et ne contiennent jamais d'URL de flux non masquée.
  Test unitaire de `redact_url` (jeton en query, userinfo, fragment).
- [x] **S3.3 (V4)** Grâce configurable : option `--sender-grace-secs <n>`
  (+ variable `VIBECAST_SENDER_GRACE_SECS`) dans `vibecast-cli` →
  `ReceiverParams` → `HubConfig::sender_grace` ; défaut inchangé (10 s).
  Option distincte pour les apps « média » (DMR) : `--media-grace-secs`
  (défaut proposé : 120 s, **à valider sur le terrain** avec le point
  V4). Tests dans `vibecast-core/src/tests.rs` (déjà
  des tests de grâce à 300 ms : en ajouter un par catégorie d'app).
  *À vérifier d'abord* : comportement réel d'un Chromecast quand le sender
  disparaît sans CLOSE, et les `connType` observés (CAST_PLAN §16).
- [x] **S3.4 (V8)** Ids d'apps DMR extensibles : liste par défaut en dur
  conservée, complétée par `--dmr-app-ids a,b,c` /
  `VIBECAST_DMR_APP_IDS` ; ids validés (8 caractères hexadécimaux
  majuscules), doublons éliminés, conflit avec un id d'une autre app →
  erreur de démarrage claire. Tests unitaires du parseur.
- [x] **S3.5 (V2)** File : conserver `QueueItem.item_id` (id attribué
  par le sender) ; `current_item_id`, `QUEUE_GET_ITEM_IDS` et les statuts
  utilisent ces ids (repli sur position+1 si absent) ; `QUEUE_UPDATE`
  accepte `currentItemId` en plus de `jump`. Tests : file avec ids non
  contigus (ex. 10, 20, 30), saut par id, saut hors file → statut sans
  changement.
- [x] **S3.6 (V3)** File : honorer `repeatMode` (`REPEAT_OFF`,
  `REPEAT_ALL`, `REPEAT_SINGLE`, `REPEAT_ALL_AND_SHUFFLE` → traité comme
  `REPEAT_ALL`, documenter), l'exposer dans `MEDIA_STATUS` ; auto-avance :
  `REPEAT_SINGLE` relance le même élément, `REPEAT_ALL` reboucle.
  `QUEUE_INSERT` / `QUEUE_REMOVE` : au minimum supprimer/insérer dans
  `coordinator.queue` en gardant `queue_position` cohérent ; `QUEUE_REORDER`
  et `QUEUE_GET_ITEMS` : à implémenter si un sender réel les utilise
  (sinon rester sur l'acquittement, et le consigner dans CAST_PLAN §4).
  Tests dans `vibecast-core`.
- [x] **S3.7 (V5)** mDNS : revenir à `enable_addr_auto()` et restreindre
  l'annonce à l'interface de la route primaire via l'API d'interfaces de
  `mdns-sd` (vérifier le nom exact dans la version du `Cargo.lock`), plutôt
  que figer une adresse. À défaut d'API suffisante : ré-enregistrer le
  service quand `primary_lan_ipv4()` change (sondage toutes les 30 s).
  Test : fonction pure de sélection d'interface/adresse ; manuel : changer
  d'IP (DHCP) sans redémarrer vibecast et vérifier avec
  `avahi-browse -rt _googlecast._tcp`.
- [x] **S3.8 (V6)** Alias : décider entre (a) conserver tel quel et le
  documenter, ou (b) **renommer** l'alias en `"{nom} (all apps)"` /
  équivalent explicite et l'inclure dans la doc ; ne pas changer `ca` sans
  validation terrain (Radio France). Quel que soit le choix, l'option
  d'activation `--no-alias` (variable `VIBECAST_NO_ALIAS`) permet de
  n'annoncer qu'un seul appareil. Décision à tracer dans CAST_PLAN §18.
- [x] **S3.9 (V9)** TLS : réordonner `kx_groups` en
  `[X25519, SECP256R1, X25519MLKEM768]` (le groupe hybride en dernier) **si**
  rustls choisit selon l'ordre du serveur dans la version utilisée —
  vérifier dans le code de rustls du `Cargo.lock` ; sinon laisser tel quel
  et le commenter. Test manuel : handshake avec un téléphone Android connu
  pour échouer avec le groupe hybride en premier.
- [x] **S3.10 (V10)** Examiner les `try_send` : (a) `AppJob::Stop` ne doit
  jamais être jeté (file dédiée non bornée, ou `send` avec échéance plus
  `abort` de la tâche d'app) ; (b) le heartbeat qui rencontre une file
  pleine ferme la connexion au lieu de s'arrêter silencieusement ;
  (c) pour `ConnectionHandle::send`, préférer le **regroupement** (garder
  le dernier `MEDIA_STATUS`) au rejet des messages d'état. Tests de hub
  avec un pair qui ne lit plus.
- [x] **S3.11** Chaque correctif a un test dans le crate concerné ;
  `cargo test --workspace` vert sur le clone patché ; `cargo clippy` sans
  nouveau warning par rapport à l'amont.
- [x] **S3.12** Bump de `VIBECAST_VERSION` (`0.2.2-dmr11`), release de test
  via `workflow_dispatch`, **sans** changer encore la constante de
  production tant que S5 n'est pas validé (publier d'abord sous une
  version de test).

Critère de fin : série de patchs reproductible, binaire des trois
architectures construit par le workflow, `git diff` de non-régression du
découpage vide, tests amont + ajoutés verts.

---

## Sprint 4 — Câblage PiOndes ↔ patch, interface, documentation (≈ 2–3 jours)

Prérequis : S3 terminé et release de test disponible.

- [x] **S4.1** Nouvelles options exposées par PiOndes (`Config`, tous
  `#[serde(default)]`, valeurs par défaut = comportement actuel) :
  `cast_sender_grace_secs`, `cast_media_grace_secs`, `cast_dmr_app_ids`
  (liste), `cast_alias_enabled` (défaut `true`). `spawn_daemon` les passe à
  vibecast (arguments ou variables d'environnement, selon S3). Validation
  côté API (`PUT /api/cast` → 400 si valeur invalide). Tests de
  construction de la ligne de commande.
- [x] **S4.2 (P15)** `CastView.vue` : section « Appareils annoncés »
  expliquant les deux entrées (nom principal / alias) ; champs pour les
  nouvelles options (replié sous « Avancé ») ; **chaînes dans `fr.ts` et
  `en.ts`** ; si un nouvel état de source apparaît, `code` + entrée de la
  section `source.` dans les deux catalogues.
- [x] **S4.3** Si S1.4 est fait : mettre à jour les empreintes pour la
  version de production ; documenter la procédure.
- [x] **S4.4** Documentation : `CLAUDE.md` (section vibecast : options,
  grâce, alias, ports fixes 8009/8008/8443 — **à ouvrir sur le LAN** —,
  empreintes), `INSTALL.md` / `INSTALL_FR.md` / `README*.md` (alias,
  ports), `plans/CAST_PLAN.md` (nouveaux paragraphes datés : décisions
  S2.5, S3.3, S3.8, S3.9), `install/vibecast/README.md`.
- [x] **S4.5** Vérifier que `install/install.sh` et les playbooks ne
  référencent pas de port ou de version obsolète (`grep -rn vibecast
  install/`).

Critère de fin : `npm run lint && npm run build`, `cargo +stable test`,
`cargo +stable clippy --all-targets` verts ; parité fr/en vérifiée par le
build.

---

## Sprint 5 — Validation matérielle, release, remontée upstream (≈ 2–3 jours)

- [x] **S5.1** Matrice de test manuelle (à consigner dans
  `plans/CAST_PLAN.md`, avec date, version, résultat) :
  | Sender | Scénarios |
  |---|---|
  | Téléphone Android stock (GMS) | découverte du principal ; cast d'un média ; CLOSE ; coupure Wi-Fi 5 s / 60 s / 5 min pendant la lecture |
  | YouTube Music (stack ReVanced/microG) | lecture, volume, passage à une autre cible (arrêt du premier Pi) |
  | Podcast Addict | épisode, file, next/prev, fin de file, reprise après coupure Wi-Fi |
  | Radio France | découverte via l'alias, QUEUE_LOAD, next/prev |
  | Home Assistant `play_media` | URL directe MP3/HLS |
  | Sonde `pychromecast` (script du lab) | QUEUE_LOAD 3 éléments, jump ±1, ids non contigus, repeat |
  Mesures sur **Pi 2 et Pi 4** : CPU/RAM de vibecast + mpv en lecture,
  délai entre éléments d'une file, comportement après `kill -STOP` de mpv
  (le pont reste réactif — S2.1).
- [x] **S5.2** Changement d'IP (renouvellement DHCP, bascule eth ↔ Wi-Fi)
  sans redémarrage : l'appareil reste découvrable (S3.7).
- [x] **S5.3** Release : publier `vibecast-v0.2.2-dmr11` (3 architectures)
  par `workflow_dispatch`, relever les empreintes, basculer
  `VIBECAST_VERSION` et les empreintes (S1.4), PR « chore(cast) ».
- [ ] **S5.4 — upstream.** *(série redécoupée prête : branche `recut/vibecast-thematic`, arbre identique vérifié — PR à ouvrir)* Ouvrir des PR/issues sur
  `emilsvennesson/vibecast` pour les correctifs génériques (robustesse
  S3 / 0002, `requestId` YouTube, file 0003, TLS 0008, mDNS 0006 partie
  adresse, DMR 0001). Chaque PR : un thème, tests, description du
  symptôme observé. Suivre les retours dans `plans/CAST_PLAN.md` ; retirer
  du patch local ce qui est fusionné à la prochaine montée de version
  amont.
- [x] **S5.5** Mettre à jour la liste des limites connues (CAST_PLAN §4)
  et clore les constats traités dans ce document (cocher, dater).

Critère de fin : matrice de test renseignée, release publiée, constante
`VIBECAST_VERSION` alignée avec le workflow et les empreintes, PR upstream
ouvertes.

---

## 3. Hors périmètre (à ne pas traiter dans ce plan)

- Support vidéo / mirroring (cf. CAST_PLAN §4).
- Modification du mécanisme d'obtention des certificats de device
  (`plans/CAST_CERTS.md`) : fragilité connue (expiration, révocation
  éventuelle, question pour toute distribution) mais décision de conception
  du mainteneur, pas un chantier de ce plan.
- Authentification de l'API PiOndes (usage domestique, cf. `CLAUDE.md`).

## 4. Points à faire trancher par le mainteneur avant de coder

1. **S2.5** : volume Cast = volume mpv (actuel) ou volume global PiOndes ?
2. **S3.3** : valeur par défaut de la grâce pour les apps média (10 s /
   120 s / autre) et périmètre (DMR seule ou toutes les apps).
3. **S3.8** : conserver le nom « {nom} speaker » ou renommer l'alias ;
   activer l'alias par défaut ou non.
4. **S1.4** : empreintes épinglées dans le code (recommandé) ou signature
   de release (plus lourd).
5. **S2.8** : mpv persistant (gain : lecture sans coupure) vs risque sur
   Pi 2 — on le fait ou on s'arrête à S2.7 ?
