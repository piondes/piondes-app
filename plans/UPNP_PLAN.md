# Plan UPnP — PiOndes « Media Renderer » (source UPnP/DLNA)

Destinataire : un agent de développement **sans** le contexte de la
conversation. Ce plan ajoute à PiOndes une **source UPnP/DLNA** : le Pi
apparaît comme un *Media Renderer* (`MediaRenderer:1`) que n'importe
quel *control point* du réseau local (BubbleUPnP, Hi-Fi Cast,
Audirvana, « Caster sur un appareil » de Windows, `gupnp-av-cp`…) peut
découvrir et piloter : il envoie une URL audio, PiOndes la joue.

Il est écrit d'après `origin/main` (PR #171, `3e22c5a`). Les références
de fichiers sont des repères : **relire le code avant de modifier**.
Format et vocabulaire : comme `plans/CAST_PLAN.md` et
`plans/AIRPLAY_PLAN.md`.

> **État d'avancement** — U0 (spike, livrable `plans/UPNP_SPIKE.md`),
> U1.1/U1.2 (PR #178 et #180), U2 (PR #181), U3 (PR #182) et U4
> (PR #183) sont fusionnés dans `main` et validés sur le terrain
> (Pi Cuisine). U5 (durcissement : santé SSDP annoncée, nettoyage des
> sockets orphelines, tests mpv réels dont la playlist piégée,
> matrice de compatibilité) est la dernière PR. Gapless
> `SetNextAVTransportURI` : reporté (D4 — aucun client cible du spike
> ne l'utilise).

**Périmètre.** Rôle « renderer » uniquement (recevoir). Hors de ce
plan : piloter d'autres renderers (Sonos, enceintes DLNA — « rôle B »,
cf. §7) et parcourir un serveur de médias (« rôle C », touche au
hors-périmètre « pas de lecteur de fichiers locaux » de `CLAUDE.md`).

---

## 0. Règles du dépôt (extraits de `CLAUDE.md`)

- Partir de `origin/main` à jour : `git fetch && git checkout -b feat/upnp-renderer origin/main`.
  **Une PR par sprint.** Aucune release, aucune PR amont sans accord
  du mainteneur.
- Rust : **`cargo +stable`** (le nightly par défaut échoue sur `asn1-rs`) ;
  `cargo +stable fmt --check` et `cargo +stable clippy --all-targets`
  sans warning ; **pas de `unwrap()`/`expect()` hors tests** ; erreurs
  `thiserror` ; rien de bloquant dans le runtime async (`spawn_blocking`).
- Avant de compiler le serveur : `cd web && npm ci && npm run build`
  (rust-embed a besoin de `web/dist`).
- Web : `npm run lint` et `npm run build` ; **toute chaîne nouvelle
  dans `web/src/i18n/fr.ts` ET `en.ts`** (`en.ts` est vérifié par
  `satisfies typeof fr`). Les détails d'état d'une source passent par
  `SourceStatus::coded` (code stable + params, section `source.` du
  catalogue) : tout nouvel état = un code dans **les deux** catalogues.
- Config : nouveaux champs `#[serde(default)]` ; un fichier existant
  doit se relire sans perte.
- Ne jamais committer de secret. Commits Conventional Commits.
- Tests **indépendants de l'hôte** (la CI n'a pas `mpv`) : la logique
  se teste avec un lecteur factice ; un éventuel test avec le vrai mpv
  est ignoré proprement s'il est absent.
- Le working tree de `main` peut contenir des modifs non committées
  d'un autre agent : travailler dans une branche, si possible un
  worktree séparé.

**Leçons du chantier Cast à appliquer dès la conception** (cf.
`plans/CAST_F6_PLAN.md`, G1/G2/G3) : (1) toute tâche qui lance un
lecteur en différé doit porter un **compteur de génération**, incrémenté
par *tout* chemin qui vide la session (`stop_playback` compris) ;
(2) les lancements du lecteur sont **sérialisés** par un verrou, la
génération étant re-testée après la prise du verrou ; (3) l'échec de
lancement est **rapporté** au control point, jamais avalé ;
(4) `config.volume` est mis à jour en mémoire immédiatement, seul
`save()` est différé.

---

## 1. Ce qu'on réutilise, ce qui gêne

| Id | Constat | Où | Conséquence |
|---|---|---|---|
| **E1** | Le SSDP existe déjà, mais il est **propre à FSAPI** : `spawn()` lie `0.0.0.0:1900` avec `std::net::UdpSocket::bind` (pas de `SO_REUSEADDR`/`SO_REUSEPORT`), répond aux ST UNDOK + `ssdp:all` + `upnp:rootdevice`, et annonce des headers propriétaires. | `server/src/fsapi/ssdp.rs` | Un second lieur du port 1900 **échoue** (`EADDRINUSE`). Il faut **un service SSDP partagé** (une socket, plusieurs « annonceurs ») — ou `SO_REUSEPORT`, cf. décision D2. |
| **E2** | FSAPI répond **404** sur `/dd.xml` *exprès* : « une réponse UPnP valide détourne l'app » UNDOK. | `CLAUDE.md` (FSAPI), `fsapi/mod.rs` | La description du renderer vit sur **son propre port** et ses propres chemins ; les réponses SSDP FSAPI gardent `LOCATION` vers le port FSAPI. Non-régression UNDOK obligatoire (U4). |
| **E3** | Le lecteur mpv piloté par IPC existe **en trois variantes** : radio (aucune IPC), podcast (connexions ponctuelles, `podcast/playback.rs`), Cast (canal persistant, propriétés observées, échéance 1,5 s par commande, `cast/player.rs::PlayerChannel`). | `sources/cast/player.rs`, `podcast/playback.rs` | Ne pas écrire une quatrième. Extraire `PlayerChannel` (cf. U1, décision D1). |
| **E4** | Ajouter une source touche une liste de lieux précis : `SourceKind` (+ test d'aller-retour serde), `Shared::new` (phases), `stop_others` (l.~405-412), `SourceOp::Stop(..)` et `Standby`, la détection d'état réel (l.~682-705), `all_statuses` (+ test `all_statuses_covers_every_kind`), `AppState`, wiring `main.rs`, front (types, vue, routeur, accueil, i18n). | `sources/mod.rs`, `sources/coordinator.rs`, `api/mod.rs`, `main.rs` | Le sprint U2 doit tous les traiter ; les tests existants qui énumèrent les sources cassent s'ils sont oubliés — c'est voulu. |
| **E5** | FSAPI/UNDOK mappe les sources sur des modes : `Airplay | Podcast | Cast => 4` (MP). Statut de lecture et titre sont déduits par source. | `fsapi/mod.rs` (`mode_key`, l.~695 ; statut l.~747 ; titre l.~915) | UPnP est porté par MP comme Cast/AirPlay (décision D5). |
| **E6** | Le volume d'une source push est relié au volume global par un hook (Cast : `set_volume_hook`, `main.rs` l.~314-390, cible = DAC, même résolution que FSAPI/MCP, sauvegarde différée). | `main.rs`, `audio/mod.rs` | Réutiliser ce chemin tel quel pour `RenderingControl`. |
| **E7** | Orphelins : `stale::kill_stale_processes` ne reconnaît un mpv de PiOndes qu'à ses arguments exacts (lecteur `--no-video --really-quiet`, mpv Cast = socket `cast-*` + `--ytdl=no`). | `server/src/stale.rs` | Le mpv UPnP a son **propre marqueur** (`upnp-` dans le nom de socket) et sa règle + test (U2). |
| **E8** | Dépendances déjà présentes : `axum 0.8`, `reqwest 0.12` (rustls), `roxmltree 0.20`, `mdns-sd`, `tokio` full. **Absent** : `socket2` (à ajouter si `SO_REUSEPORT`), un générateur d'UUID — `fsapi::ensure_unique_dmruuid` sait déjà en fabriquer un par installation. | `server/Cargo.toml`, `fsapi/mod.rs` | Pas de nouvelle grosse dépendance : le XML se parse avec `roxmltree` et s'écrit avec `format!` + échappement. |
| **E9** | Le second listener HTTP de FSAPI (`main.rs` l.~440-490) est le **modèle** : bind non fatal (le serveur continue, erreur loggée), `with_graceful_shutdown`, SSDP en tâche séparée, IP LAN recalculée à chaque cycle (jamais 127.0.0.1 annoncé). | `main.rs`, `fsapi/ssdp.rs` | Reproduire ces garanties. |

---

## 2. Dépendances entre sprints

```
U0 (spike, non fusionné) ──► U1 (fondations, sans changement de comportement)
                                  │
                                  ▼
                          U2 (renderer minimal) ──► U3 (événements, métadonnées, gapless)
                                  │                          │
                                  └──────────┬───────────────┘
                                             ▼
                                   U4 (IHM, FSAPI, MCP, docs)
                                             ▼
                                   U5 (durcissement, matrice de compatibilité)
```

U0 peut commencer tout de suite. U1 est une pure refonte : il peut
avancer en parallèle de U0, mais **U2 attend U1 et le cahier des charges
de U0**.

---

## 3. Sprint U0 — Spike : ce que font vraiment les control points

**But** : ne pas deviner le protocole. Même démarche que le spike
FSAPI (`spike/undok-stub`, son README = cahier des charges).

**Travail** (branche `spike/upnp-stub`, **jamais fusionnée dans `main`**) :

- Un stub jetable (binaire Rust ou script, au choix) : SSDP
  (`NOTIFY alive` + réponses M-SEARCH), description d'appareil,
  les trois SCPD, un endpoint de contrôle qui **journalise chaque
  action SOAP reçue** (en-têtes + corps) et répond avec des valeurs
  plausibles, `SUBSCRIBE` accepté et journalisé.
- Le faire piloter par **au moins trois** clients : BubbleUPnP
  (Android), « Caster sur un appareil » de Windows, `gupnp-av-cp`
  (paquet `gupnp-tools`) ; idéalement un quatrième (Audirvana ou
  foobar2000 + composant UPnP).
- Pour chaque client, noter : quelles actions sont appelées, dans quel
  ordre, à quelle cadence (polling de `GetPositionInfo` ? exige-t-il
  l'eventing ?), quels champs DIDL-Lite il envoie, quels types MIME et
  quel `ProtocolInfo` il exige, comment il réagit à une erreur SOAP,
  s'il appelle `SetNextAVTransportURI` (gapless), s'il met
  `SetVolume` sur `RenderingControl` ou sur son propre curseur.
- Tester un **flux radio infini** (pas de durée) et un **fichier**
  (durée connue, seek).

**Livrable** : `plans/UPNP_SPIKE.md` (sur `main`, via une PR de
documentation seule) : tableau client × action, liste des exigences
réelles de chaque client, liste des actions à implémenter **vraiment**
en U2/U3, pièges rencontrés. Le stub n'est pas livré.

**Critère d'acceptation** : les exigences de U2 sont réduites à ce
que les clients appellent réellement ; toute divergence avec le §4
ci-dessous est reportée dans le livrable.

---

## 4. Sprint U1 — Fondations (zéro changement de comportement)

Deux refontes préalables, **chacune dans sa PR**, sans aucune nouvelle
fonctionnalité. Tous les tests existants restent verts.

### U1.1 — Service SSDP partagé (E1, E2, décision D2)

- Extraire de `fsapi/ssdp.rs` un module `server/src/ssdp/` :
  - une **socket unique** sur `0.0.0.0:1900` (jointure multicast,
    reprise indéfinie si le port est pris — comportement actuel à
    conserver : 5 s puis 30 s) ;
  - un trait/une structure **annonceur** (`SsdpAdvertiser`) : liste de
    `NT`/`ST` annoncés, `USN`, `LOCATION` (recalculée par cycle),
    headers additionnels, intervalle `alive` ;
  - dispatch des M-SEARCH : chaque annonceur répond *pour ses propres*
    ST (`ssdp:all` et `upnp:rootdevice` : une réponse **par annonceur
    concerné**, avec son USN) ;
  - respect de `MX` : délai de réponse aléatoire entre 0 et `MX`
    secondes (le code actuel répond immédiatement : acceptable pour
    FSAPI, pas pour un renderer répondant à un réseau chargé) ;
  - `NOTIFY ssdp:byebye` à l'arrêt gracieux (l'annonceur est retiré).
- FSAPI devient **le premier annonceur**. Conserver octet pour octet
  ses messages (tests existants de `ssdp.rs` portés tels quels) :
  l'app UNDOK et la découverte multi-Pi (`discovery.rs`, ST =
  `DISCOVERY_ST`) ne doivent voir **aucune différence**.
- `detect_lan_ip()` reste partagée.

**Tests** : un M-SEARCH `ssdp:all` reçoit deux réponses distinctes dès
qu'un second annonceur est enregistré ; un M-SEARCH sur l'URN FSAPI
n'en reçoit qu'une ; `byebye` émis au retrait ; IP loopback ⇒ rien
n'est envoyé.

### U1.2 — Canal IPC mpv partagé (E3, décision D1)

- Déplacer `PlayerChannel`, `Observed`, `IpcReply`, `warn_ipc_timeout`
  et les constantes d'échéance de `cast/player.rs` vers un module
  commun (`server/src/sources/mpv_ipc.rs`), **sans modifier leur
  comportement**. `CastPlayer` l'importe ; ses tests ne changent pas.
- Rendre la liste des propriétés observées paramétrable (Cast :
  `time-pos`, `duration`, `pause`, `eof-reached` ; UPnP y ajoutera
  `metadata` et `idle-active` en U3).
- **Ne pas migrer le podcast** dans cette PR (risque inutile). À noter
  en dette dans le README du module.

**Critère d'acceptation** : `git diff` de `cast/player.rs` = suppressions
+ `use` ; suite de tests inchangée et verte ; aucun changement de
comportement observable côté Cast.

---

## 5. Sprint U2 — Renderer minimal (backend)

### U2.1 — Configuration et état

Champs (`#[serde(default)]`, `config/mod.rs`, valeurs par défaut dans
`Default`) :

| Champ | Défaut | Rôle |
|---|---|---|
| `upnp_enabled` | `false` | Active le renderer (désactivé par défaut comme AirPlay/Cast). |
| `upnp_device_name` | `""` | Nom annoncé ; vide ⇒ `fsapi::hostname()` (comme AirPlay). |
| `upnp_port` | `8030` (à figer, D3) | Port HTTP du renderer. Éviter : 80, 8080, 8009/8008/8443, 8010, 4953, 1704/1705/1780. |
| `upnp_uuid` | `""` | UUID de l'appareil, **généré au premier lancement** et persisté (même principe que `ensure_unique_dmruuid`, **distinct** de `fsapi_dmruuid`). |

Valider `upnp_port` comme les autres ports (plage, pas d'égalité avec
`http_port`/`fsapi_port`/`cast_player_port`) dans la validation
centrale de `config/mod.rs` ; refuser `PUT /api/config` invalide en 400,
tests comme ceux de `validate_cast_settings`.

### U2.2 — Module `server/src/sources/upnp/`

```
upnp/
├── mod.rs        # UpnpManager : état, cycle de vie, lancement/arrêt, statut, hooks
├── device.rs     # description XML (device + services), SCPD statiques
├── soap.rs       # parsing d'enveloppes SOAP (roxmltree), construction des réponses et erreurs
├── avtransport.rs# actions AVTransport
├── rendering.rs  # actions RenderingControl (volume, mute)
├── connmgr.rs    # ConnectionManager
├── didl.rs       # parsing DIDL-Lite (titre, artiste, album, pochette, durée, protocolInfo)
└── player.rs     # UpnpPlayer : mpv via mpv_ipc::PlayerChannel + trait pour les tests
```

**Serveur HTTP** (`axum`, listener dédié sur `upnp_port`, modèle E9) :

| Chemin | Rôle |
|---|---|
| `GET /upnp/desc.xml` | Description d'appareil (`urn:schemas-upnp-org:device:MediaRenderer:1`, `friendlyName`, `UDN uuid:<upnp_uuid>`, `manufacturer PiOndes`, `modelName`, liste des services). |
| `GET /upnp/{avt,rc,cm}/scpd.xml` | SCPD (statiques, `include_str!` ou générés). |
| `POST /upnp/{avt,rc,cm}/control` | Actions SOAP (`SOAPACTION` obligatoire). |
| `SUBSCRIBE`/`UNSUBSCRIBE /upnp/{..}/event` | Eventing (U3 ; U2 répond **501** proprement). |

`SUBSCRIBE`/`UNSUBSCRIBE` sont des méthodes HTTP non standard : dans
axum, utiliser `any()` + comparaison de `req.method().as_str()`.

**Actions U2** (à réduire/compléter d'après `UPNP_SPIKE.md`) :

- `AVTransport` : `SetAVTransportURI`, `Play`, `Pause`, `Stop`, `Seek`
  (`REL_TIME`, `ABS_TIME`), `GetTransportInfo`, `GetPositionInfo`,
  `GetMediaInfo`, `GetTransportSettings`,
  `GetCurrentTransportActions`. `Next`/`Previous` : erreur SOAP 711
  (« illegal seek target »/non supporté), pas d'invention.
- `RenderingControl` : `GetVolume`, `SetVolume`, `GetMute`, `SetMute`
  (canal `Master`), `ListPresets`.
- `ConnectionManager` : `GetProtocolInfo` (sink : `http-get:*:audio/mpeg:*`,
  `audio/flac`, `audio/x-flac`, `audio/wav`, `audio/x-wav`,
  `audio/L16;rate=44100;channels=2`, `audio/mp4`, `audio/aac`,
  `audio/ogg`, `application/ogg`, `audio/x-ms-wma` si mpv le lit),
  `GetCurrentConnectionIDs`, `GetCurrentConnectionInfo`.
- Erreurs SOAP conformes (`<s:Fault>` avec `UPnPError` : 401 action
  inconnue, 402 argument invalide, 501 échec, 701 transition
  impossible, 714 MIME illégal, 716 ressource introuvable).

**Machine d'états AVTransport** (`TransportState` : `NO_MEDIA_PRESENT`,
`STOPPED`, `TRANSITIONING`, `PLAYING`, `PAUSED_PLAYBACK` ;
`TransportStatus` : `OK` / `ERROR_OCCURRED`) :

- `SetAVTransportURI` mémorise l'URI + métadonnées (état `STOPPED`),
  ne lance rien (comportement standard) ; `Play` lance la lecture
  (`TRANSITIONING` puis `PLAYING`). Certains clients enchaînent
  `SetAVTransportURI`+`Play` à quelques ms d'écart : les deux passent
  par **un seul verrou de lancement** (leçon G2).
- **Génération** : compteur incrémenté par `SetAVTransportURI`,
  `Stop`, et par `stop_playback()` ; toute tâche de lancement en vol
  re-teste sa génération après la prise du verrou **et** avant
  d'appeler le hook `streaming_started` (leçon G1). Test de régression
  dédié : `stop_playback` pendant un lancement en vol ⇒ aucun mpv
  lancé, hook non appelé.
- Échec de lancement de mpv ⇒ `TransportState = STOPPED`,
  `TransportStatus = ERROR_OCCURRED`, action `Play` répond 501 ;
  l'état n'est **jamais** « PLAYING » sans mpv vivant (l'état se lit
  sur le lecteur, pas sur une variable).
- Fin de fichier (`eof-reached`) ⇒ `STOPPED`, position = durée.
- Flux sans durée (radio) : `TrackDuration` = `00:00:00` (convention).

**Lecteur** (`player.rs`) : mpv lancé comme le mpv Cast — `--no-video`,
`--ytdl=no`, `--no-config`, `--load-scripts=no`, `--input-ipc-server=`
vers `$XDG_RUNTIME_DIR` (0700) avec un nom en **`upnp-<pid>.<n>.sock`**,
`--ao` par défaut (sink PipeWire par défaut ⇒ DSP + multiroom),
`--user-agent=PiOndes`. Supervisé par `ProcessSupervisor` (`"upnp-mpv"`).
Sérialisation des lancements par `launch_lock`. Le **trait**
`UpnpPlayer` (play/pause/seek/stop/position/eof/…) permet un faux
lecteur dans les tests.

**Sécurité — obligatoire dès U2** (le renderer exécute des URL venues
du réseau) :

- Schéma d'URL **`http`/`https` uniquement** ; tout le reste (`file:`,
  `ftp:`, `rtsp:`, `data:`, `ytdl://`, chemins nus, `-` etc.) ⇒ erreur
  714/716, mpv jamais lancé. L'URL est passée à mpv **après `--`** :
  jamais interprétée comme une option.
- Hôte cible : refuser `localhost`, 127.0.0.0/8, `::1`, 169.254.0.0/16
  (décision D6 — le renderer ne doit pas servir de relais vers l'API de
  PiOndes, Soloist, vibecast).
- Corps SOAP limité (64 Kio), `Content-Type` vérifié, profondeur XML
  raisonnable ; `roxmltree` ne charge pas d'entités externes.
- Vérifier empiriquement qu'une playlist HLS/M3U8 distante pointant
  vers `file:///…` n'est **pas** suivie par mpv (test manuel documenté
  dans `install/upnp/README.md`, cf. U5).

### U2.3 — Intégration aux sources (E4, E7)

- `SourceKind::Upnp` (sérialisé `"upnp"`), phases, `stop_others`,
  `SourceOp::Stop(SourceKind::Upnp)`, `Standby`, détection d'état réel
  (« une session UPnP est en `PLAYING`/`PAUSED` »), `all_statuses`
  (l'ordre d'affichage : après Cast), `AppState.upnp`, wiring
  `main.rs` (listener + annonceur SSDP + `watch()`), arrêt gracieux.
- Exclusivité bidirectionnelle : passage à `PLAYING` ⇒
  `coordinator.notify_active(SourceKind::Upnp)` (hook
  `set_streaming_started_hook`, même patron qu'AirPlay/Cast) ;
  `stop_playback()` d'une autre source qui démarre ⇒ lecteur arrêté,
  état `STOPPED`, **le renderer reste découvrable** (différence avec
  AirPlay qui redémarre son processus) ; le control point est informé
  (événement en U3 ; en U2, visible au prochain `GetTransportInfo`).
- Volume : `SetVolume`/`SetMute` ⇒ même chemin que le volume Cast
  (E6) ; `GetVolume` lit le volume global. **Décision D9** sur la
  sémantique (volume de l'appareil = volume global du Pi).
- `stale.rs` : règle `upnp-` (socket IPC) + `--ytdl=no` + test
  symétrique de `matches_cast_mpv_…` (un mpv de l'utilisateur, un mpv
  podcast, un mpv Cast ne sont jamais touchés).
- Codes d'état (`SourceStatus::coded`) : `upnp_disabled`,
  `upnp_starting`, `upnp_waiting`, `upnp_playing` (param `title`
  optionnel), `upnp_port_busy` (bind impossible), `upnp_error`
  (param `detail`). **fr.ts et en.ts**.
- `GET /api/tools` : pas d'entrée (rien d'externe à installer — le
  renderer est intégré ; mpv y figure déjà).
- API REST (`api/upnp.rs`, `utoipa`, enregistrée dans `docs.rs`) :
  `GET /api/upnp` (statut), `POST /api/upnp/settings`
  (`enabled`, `device_name` — applique à chaud : réannonce SSDP,
  relance du listener), `POST /api/upnp/stop`.
  Sans MCP/FSAPI à ce stade.

### Tests U2 (tous sans matériel ni mpv)

- SOAP : une requête complète par action contre le routeur axum
  (`tower::ServiceExt::oneshot`), réponses XML vérifiées ; action
  inconnue ⇒ 401 ; argument manquant ⇒ 402 ; corps > 64 Kio ⇒ rejet.
- Machine d'états avec **faux lecteur** : `Set`→`Play`→`Pause`→`Seek`→
  `Stop` ; fin de fichier ; échec de lancement ⇒ `ERROR_OCCURRED` ;
  `Play` sans URI ⇒ 701.
- **Régressions G1/G2 transposées** : (a) `stop_playback` pendant un
  lancement en vol ⇒ aucun lancement, hook non appelé ; (b) deux
  `SetAVTransportURI`+`Play` rapprochés ⇒ un seul lecteur vivant, le
  second l'emporte, l'erreur du premier n'efface pas l'état du second.
- Sécurité : URL `file:///etc/passwd`, `http://127.0.0.1:8080/…`,
  `http://localhost`, `-o…`, chaîne vide ⇒ refusées sans lancer de lecteur.
- Coordinateur : démarrer Spotify/DAB+ pendant `PLAYING` UPnP ⇒ UPnP
  `STOPPED` ; `notify_active(Upnp)` coupe les autres ; tests existants
  (`source_kind_round_trip`, `all_statuses_covers_every_kind`) mis à jour.
- Config : ancien fichier sans `upnp_*` relu avec les défauts.
- `stale.rs` : règle du mpv UPnP.

**Critère d'acceptation** : avec le stub de U0 remplacé par le vrai
renderer, BubbleUPnP et `gupnp-av-cp` voient « <hostname> » et
jouent une radio HTTP et un fichier FLAC, volume et pause/reprise
fonctionnent ; démarrer Spotify coupe la lecture UPnP ; SIGKILL du
serveur puis relance ⇒ aucun mpv orphelin.

---

## 6. Sprint U3 — Événements, métadonnées, gapless

- **Eventing GENA** : `SUBSCRIBE` (réponse `SID: uuid:…`, `TIMEOUT:
  Second-1800`, événement initial complet envoyé **après** la réponse),
  renouvellement, `UNSUBSCRIBE`. Variables évènementielles : `LastChange`
  (AVTransport et RenderingControl, XML `<Event>…<InstanceID val="0">`)
  avec `TransportState`, `TransportStatus`, `CurrentTrackURI`,
  `CurrentTrackMetaData`, `CurrentTrackDuration`, `Volume`, `Mute`.
  `SEQ` croissant par abonné ; regroupement des changements (fenêtre
  ≥ 200 ms — ne pas inonder) ; livraison via `reqwest` avec méthode
  `NOTIFY` (`Method::from_bytes`), délai de 3 s.
- **Sécurité de l'eventing** : l'URL de callback doit être **http** et
  son hôte doit être **l'adresse du pair** qui s'abonne (sinon le
  renderer devient un relais de requêtes) ; au plus 16 abonnés ; un
  abonné qui échoue 3 fois de suite est supprimé ; expirations purgées.
- **Événements issus de PiOndes** : changement de volume global (même
  fait par l'IHM, FSAPI ou MCP) ⇒ `LastChange` `RenderingControl` ;
  arrêt par exclusivité ⇒ `LastChange` `STOPPED`. S'abonner au bus
  `Event` existant (`api/ws.rs`), pas de nouveau canal.
- **Métadonnées** : parsing `didl.rs` (titre, artiste, album,
  `albumArtURI`, durée) ; pour les flux radio, propriété mpv `metadata`
  (ICY `StreamTitle`) ⇒ `CurrentTrackMetaData` mis à jour en cours de
  lecture. `GetPositionInfo` renvoie `TrackURI` et `TrackMetaData`.
  Les infos alimentent `UpnpStatus` (titre, artiste, pochette) pour l'IHM.
- **Gapless** (décision D4 : ici ou reporté) :
  `SetNextAVTransportURI` ⇒ mpv `playlist-append` ; changement de piste
  détecté par `playlist-pos` ⇒ `LastChange` (nouvelle URI/métadonnées) ;
  `Next` devient alors supporté quand une piste suivante existe.

**Tests** : faux control point HTTP local recevant les `NOTIFY` ;
abonnement avec callback vers un autre hôte ⇒ refusé ; 17ᵉ abonné refusé ;
abonné mort purgé ; `LastChange` groupé ; séquence `SEQ` correcte ;
DIDL-Lite réels (captures du spike) parsés, y compris échappés deux
fois (certains clients l'envoient ainsi).

---

## 7. Sprint U4 — IHM, FSAPI, MCP, documentation

- **Front** : `web/src/views/UpnpView.vue` (modèle `AirPlayView.vue` /
  `CastView.vue`) — activation, nom, état, piste en cours (titre,
  artiste, pochette), bouton d'arrêt, port, nombre d'abonnés, message
  clair si le port SSDP/HTTP est occupé. Route `/upnp` paresseuse,
  carte sur l'accueil, client typé dans `web/src/api/`, **toutes les
  chaînes fr + en**. Libellé utilisateur : « UPnP / DLNA ».
- **FSAPI/UNDOK** (E5, D5) : `Upnp` porté par le mode MP, statut de
  lecture et titre issus de `UpnpManager` ; `SET sys.power=0` l'arrête
  (déjà couvert par `Standby`).
- **MCP** (`api/mcp.rs`) : ajouter `SourceKind::Upnp` au statut des
  sources.
- **Docs** : `CLAUDE.md` (nouvelle puce « UPnP/DLNA renderer » dans
  l'intégration externe **et** retrait de « pas de streaming vers des
  enceintes… » **seulement** si le rôle B est engagé — sinon laisser),
  `INSTALL_FR.md` (ports : UDP 1900 multicast + TCP `upnp_port`, pas de
  paquet à installer), `plans/` (ce plan coché, `UPNP_SPIKE.md`),
  `install/upnp/README.md` (matrice de tests manuels, cf. U5).
- **Non-régression UNDOK et multi-Pi** : UNDOK découvre toujours le Pi
  et ne s'y trompe pas (un seul « appareil » dans l'app), le switcher
  multi-Pi de l'accueil liste les autres piondes comme avant ; à valider
  **à la main** et noter le résultat dans la PR.

---

## 8. Sprint U5 — Durcissement et matrice de compatibilité

- **Matrice manuelle** dans `install/upnp/README.md` (client × scénario :
  découverte, lecture radio, lecture fichier + seek, pause/reprise,
  volume depuis le client et depuis l'IHM, arrêt par une autre source,
  reprise après redémarrage du service, changement d'IP) pour BubbleUPnP,
  Windows, gupnp-av-cp + un client supplémentaire. Chaque ligne : OK /
  KO / contournement.
- **Robustesse** : port SSDP 1900 tenu par un autre service (ex.
  `minidlna` sur le même Pi) ⇒ dégradation annoncée (`upnp_port_busy`
  ou SSDP dégradé), jamais de boucle serrée ni de crash ; perte du
  réseau Wi-Fi puis retour ⇒ réannonce ; `byebye` à l'arrêt ; 100
  `SetAVTransportURI` consécutifs ⇒ pas de fuite de processus ni de
  sockets IPC sur disque (le répertoire d'IPC est nettoyé).
- **Test du mpv réel** (ignoré si absent) : un flux HTTP local servi par
  le test, `Play`/`Seek`/`Stop`, et la **playlist HLS piégée** qui vise
  `file:///` (vérifie E2E la barrière de sécurité de U2).
- Vérifier `cargo +stable clippy --all-targets`, `fmt`, `npm run lint`,
  `npm run build`, la suite complète.

---

## 9. Rôle B (hors plan) — ce qu'il faut préserver

Piloter Sonos ou des enceintes DLNA (plan séparé à écrire après U5)
réutilisera : le service SSDP partagé (recherche de `MediaRenderer` et
`ZonePlayer`), le parsing SOAP/DIDL-Lite, `reqwest`, le sink virtuel
`piondes_multiroom` + `parec` du partage Snapcast et un endpoint de flux
HTTP. **Conséquence pour ce plan** : écrire `soap.rs` et `didl.rs` sans
dépendre du manager (fonctions pures, testables, réutilisables côté
client). Ne rien ajouter d'autre pour ce rôle ici.

---

## 10. Décisions qui reviennent au mainteneur

| Id | Question | Recommandation |
|---|---|---|
| **D1** | Extraire `PlayerChannel` dans un module commun (U1.2) ou dupliquer pour ne pas toucher Cast, fraîchement durci ? | Extraire, en PR isolée à diff « déplacement pur » : une 4ᵉ copie du client IPC coûtera plus cher qu'un déplacement relu. |
| **D2** | SSDP : service partagé (U1.1) ou deuxième socket en `SO_REUSEPORT` (ajout de `socket2`) ? | Service partagé : une socket, un seul endroit où réparer les pièges (IP, reprise, `MX`, `byebye`). Le multicast est livré à toutes les sockets d'un groupe (à vérifier sur le Pi), mais un M-SEARCH **unicast** vers `ip:1900` n'irait qu'à l'une d'elles avec `SO_REUSEPORT` ; et deux piles SSDP dupliqueraient les pièges déjà corrigés dans `fsapi/ssdp.rs`. |
| **D3** | Port par défaut du renderer et UUID | `8030`, UUID propre généré une fois (distinct du dmruuid FSAPI). |
| **D4** | Gapless (`SetNextAVTransportURI`) dans U3 ou reporté ? | Dans U3 si le spike montre que les clients cibles l'utilisent ; sinon reporté. |
| **D5** | UPnP porté par le mode MP d'UNDOK (comme Cast/AirPlay) ou sans exposition FSAPI ? | Mode MP, comme Cast. |
| **D6** | Refuser les URL vers localhost/loopback/link-local ? | Oui, sans exception configurable (le renderer n'a aucune raison de lire l'API locale). Les URL LAN restent libres — c'est l'usage normal. |
| **D7** | Le rôle B (Sonos/DLNA en sortie) est-il prévu ? | Décider **avant** U4 : il conditionne la modification du hors-périmètre dans `CLAUDE.md`. |
| **D8** | Nom de la source : `Upnp` ou `Dlna` (côté code et libellé IHM) ? | Code `Upnp`, libellé « UPnP / DLNA ». |
| **D9** | Sémantique du volume : `RenderingControl` = volume global du Pi (comme Cast/FSAPI) ou volume propre à la source ? | Volume global (cohérent avec E6 et le reste de l'IHM). |

---

## 11. Hors périmètre de ce plan

- Rôle C (client MediaServer, navigation NAS, bibliothèque locale).
- Renderer vidéo/image (`--no-video` ; `GetProtocolInfo` n'annonce que
  de l'audio).
- Authentification des control points (usage domestique LAN, comme le
  reste de l'application).
- Mise en groupe synchronisée de plusieurs renderers PiOndes (le
  multiroom passe par Snapcast).
- Migration du lecteur podcast vers `mpv_ipc` (dette notée en U1.2).

---

## 12. Définition de « terminé »

- U1 à U5 fusionnés (une PR chacune) ; `UPNP_SPIKE.md` sur `main`.
- `cargo +stable fmt --check`, `cargo +stable clippy --all-targets`,
  `cargo +stable test`, `npm run lint`, `npm run build` verts.
- Les trois régressions G1/G2/G3 **transposées** ont chacune un test.
- Un control point réel joue une radio et un fichier, règle le volume,
  voit l'arrêt causé par une autre source ; UNDOK et le switcher
  multi-Pi fonctionnent comme avant.
- `CLAUDE.md`, `INSTALL_FR.md` et `install/upnp/README.md` à jour ;
  chaînes fr/en complètes.
- Aucune release déclenchée.
