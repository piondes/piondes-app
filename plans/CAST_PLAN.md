# Plan — Vue « Cast » : PiOndes comme récepteur Chromecast Audio

Statut : **implémenté le 28/12/2026** (phases 1 à 4) — le spike
(28/12/2026) avait validé le casting de bout en bout depuis Chrome
(app YouTube) : authentification acceptée via le **bundle
multi-fenêtres** (identité AirReceiver, cf. §2 bis et
`CAST_CERTS.md` — plus besoin d'un Chromecast Gen 1 rooté), média
résolu, `load` reçu, audio joué par mpv sur PipeWire. Le module
`server/src/sources/cast/` (manager daemon + pont joueur WebSocket +
lecteur mpv IPC + module d'installation), `SourceKind::Cast` dans le
coordinateur, les routes `POST /api/cast/*` (réglages, certificats,
installation, arrêt), la vue `CastView.vue` (état, session, import du
`certs.json`, bouton d'installation, i18n FR+EN) et le workflow
`.github/workflows/vibecast.yml` (aarch64/armv7/x86_64, release
`vibecast-v*`) sont en place. Restent en « optionnel » : FSAPI/UNDOK
au-delà du mode MP, skill MCP dédié, SponsorBlock.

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

- ~~acceptation de bout en bout par un sender réel~~ **validée le
  28/12/2026** (cf. §2 bis) ;
- ~~comportement des apps audio Android génériques~~ à confirmer côté
  téléphone (le test décisif a été fait depuis Chrome desktop) ;
- app **YouTube Music** Android (vibecast a l'app YouTube `233637DE`,
  le provider gère Lounge/MDX — à valider) ;
- lecture DASH dans mpv : **validée** (piste audio du MPD, `--ao=pipewire`,
  position de reprise respectée).

## 2 bis. La percée authentification (28/12/2026)

Le verrou « certificats de device » est levé par le projet
[cast-audio-receiver-lab](https://github.com/Allcrafter1/cast-audio-receiver-lab)
(fork maintenu de vibecast, add-on Home Assistant, MPL-2.0), qui
documente précisément son mécanisme (`docs/how-it-works.md`) :

- le toggle sender « Bypass Device Auth » (panneau debug GMS) a été
  **retiré par Google** — cette voie est morte ;
- shanocast (rgerganov) a montré la forme de la solution : réponse
  *legacy* sans nonce du sender, signature précalculée **sur les
  octets exacts du certificat TLS pair** — mais son identité publique
  a été **révoquée** (présente dans la CRL Cast) ;
- cast-audio-receiver-lab récolte des fenêtres de credentials de
  l'app Android **AirReceiver** (identité device partagée, non
  révoquée à ce jour) : certificats pairs auto-signés valables ~2 jours,
  générés par manipulation d'horloge sur un Android rooté ;
- le bundle est publié en release publique
  (`Allcrafter1/cast-audio-receiver-bundles`, release `2026.09.20` :
  773 fenêtres quotidiennes, couverture 2026-09-12 → 2030-12-06,
  ~2,7 Mo) au **format `certs.json` natif de vibecast** (`cpu`, `ica`,
  `certs[{pu, pr, sig_sha1, sig_sha256}]`) : directement consommable
  par le binaire upstream, sans fork.

**Validation du 28/12/2026 (machine de dev, vibecast v0.2.2 x86_64
upstream + bundle AirReceiver)** :

1. le daemon démarre avec le bundle, récupère la CRL de Google ;
2. Chrome desktop voit « PiOndes — Salon [vibecast] » et **accepte la
   connexion Cast** : auth TLS + device auth passées ;
3. l'app YouTube (`233637DE`) est lancée, la session Lounge établie,
   le média résolu (1 flux, BUFFERED) ;
4. le joueur audio-only reçoit le `load` complet : titre, sous-titre,
   jaquette, durée, `startTime` (reprise), flux DASH proxifié par
   vibecast (`http://127.0.0.1:8010/manifest/<session>/m0.mpd`) ;
5. mpv (`--no-video --ao=pipewire --start=<startTime>`) décode la
   piste audio du MPD et joue sur le sink — sink PipeWire RUNNING
   avec l'entrée « m0 - mpv » ;
6. les rapports d'état (`BUFFERING` → `PLAYING`, position) maintiennent
   la session côté sender.

**Risques assumés** (documentés par le projet lui-même) : identité
partagée **révocable à tout moment** (précédent shanocast), réponse
legacy sans nonce que les senders peuvent cesser d'accepter,
couverture de bundle limitée dans le temps, dépendance à un tiers
(Allcrafter1) pour le renouvellement des fenêtres. Pour PiOndes :
le bundle est une **entrée fournie par l'utilisateur** (BYO), jamais
embarquée ni commitée — l'IHM documentera sa provenance et sa date
de couverture, et affichera « fenêtre expirée / non couverte » le
cas échéant.

## 3. Les certificats de device

Les senders vérifient une **chaîne émise par la Cast CA de Google** :
certificat device (`cpu`, signé par l'ICA Google) + signature du
certificat TLS pair par la clé privée du device. vibecast ne contient
aucun de ce matériel et **ne signe pas à l'exécution** : il rejoue des
signatures précalculées. Deux voies d'approvisionnement, dans l'ordre
pratique (cf. §2 bis et `CAST_CERTS.md`) :

- **bundle multi-fenêtres AirReceiver** (recommandée) : release
  publique de `Allcrafter1/cast-audio-receiver-bundles`, au format
  `certs.json` natif de vibecast, couverture jusqu'en 2030 ;
- extraction sur un Chromecast Gen 1 rooté (identité propre, mais
  matériel introuvable en pratique) — procédure complète :
  [`CAST_CERTS.md`](CAST_CERTS.md).

Conséquences pour PiOndes :

- **rien dans l'image ni les releases** (comme Soloist, en plus grave :
  c'est une identité de device, non redistribuable) ;
- l'IHM doit gérer un `certs.json` **fourni par l'utilisateur**
  (import du fichier, stocké hors config principale, par ex.
  `~/.config/piondes/cast/certs.json`, mode 0600) et afficher un état
  honnête : absent / couvert jusqu'au <date> / fenêtre expirée ;
- vibecast **bascule automatiquement** de fenêtre en fenêtre à
  l'intérieur du bundle ; l'IHM doit anticiper « couverture bientôt
  épuisée, renouvelle le bundle ».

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
   importer un bundle multi-fenêtres AirReceiver (release publique
   `Allcrafter1/cast-audio-receiver-bundles`, format `certs.json`
   natif) — **validé en spike** ; l'alternative Gen 1 rooté reste
   documentée pour une identité propre.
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

## 8. Apps tierces (Podcast Addict) — correctifs vibecast en patch

Validé en direct avec Podcast Addict (Android), diagnostic par trace
des messages Cast en payload complet. Le patch vit dans
`install/vibecast/vibecast-dmr.patch` (appliqué par le workflow
`vibecast.yml`, release `vibecast-v0.2.2-dmr1`) :

- **ports fixes** 8009/8008/8443 : upstream bind des ports OS-assignés
  qui changent à chaque redémarrage du daemon, et les frameworks
  Cast du téléphone cachent l'appareil avec son port — l'entrée
  périmée fait « vu mais connexion impossible » ;
- **groupes TLS classiques** (X25519/SECP256R1) : le provider rustls
  aws-lc sélectionnait X25519MLKEM768 par défaut et le téléphone
  avortait le handshake (`tls handshake eof` en boucle) — un vrai
  Chromecast sert de toute façon un certificat TLS auto-signé à
  fenêtre courte, la confiance passe par l'auth device ;
- **crate vibecast-apps-dmr** : apps `CC1AD845` (Default Media
  Receiver) et `7A6D1924` (receiver de Podcast Addict) — le runtime
  gère déjà le namespace media, l'app traduit l'URL en
  `PlaybackMedia` ;
- **`contentUrl` prioritaire** sur `contentId` : Podcast Addict met
  un identifiant interne d'épisode dans `contentId` et l'URL du flux
  dans `contentUrl` (champ standard Cast).

Le **partage d'écran système** (bouton Cast de la barre Android, app
`0F5096E5`) n'est pas couvert : c'est le protocole Cast Streaming
(WebRTC, capture écran+audio), hors périmètre de vibecast et du fork
de référence. Pour l'audio de tout le téléphone, le Bluetooth A2DP
(source enceinte) reste le chemin supporté.


## 9. Radio France et navigation de file — vibecast-v0.2.2-dmr2

Deuxième vague d'app tierces, validée avec l'app Radio France (app
receiver `0A236DD3`, comme pour Podcast Addict : enregistrée dans le
crate DMR, le namespace media étant standard) :

- l'app envoie un **QUEUE_LOAD** (sa file d'écoute) et non un LOAD :
  upstream répond un status vide, rien ne joue. Le patch étend
  `QueueLoadRequest` (items, startIndex, currentTime) et joue l'élément
  `startIndex` via le chemin LOAD normal ;
- **navigation de file** : `QUEUE_UPDATE` avec `jump` (ce que les
  senders envoient pour suivant/précédent — confirmé dans pychromecast)
  joue l'élément cible ; les bits `QUEUE_NEXT`/`QUEUE_PREV` (64/128)
  sont annoncés dans `supported_mediaCommands` selon la position ;
  `QUEUE_GET_ITEM_IDS` expose les positions (ids 1..n) quand une file
  existe ; les éditions de file (insert/remove) sont ignorées, la
  lecture continue ;
- **avance automatique** en fin d'élément : côté piondes, mpv tourne
  désormais avec `--keep-open=always` (sinon il quitte à la fin de
  fichier et la fin n'est pas distinguable d'un crash) et le tick
  rapporte `IDLE` avec `idleReason: "FINISHED"` (`CANCELLED` pour
  l'arrêt externe) ; vibecast enchaîne sur l'élément suivant.

Validé par sonde pychromecast : QUEUE_LOAD (3 items), jump +1/-1,
avance automatique à la fin du premier épisode, puis test réel avec
l'app Radio France.

Candidats PR upstream (découpage) : fix TLS groupes classiques, lecture
du `startIndex` d'un QUEUE_LOAD, priorité `contentUrl`, DMR `CC1AD845`,
ports fixes — la file complète et l'id d'app Podcast Addict restent
locales (choix de design upstream : « single-item playback only »).

## 10. YouTube Music — vibecast-v0.2.2-dmr3

L'app YouTube Music lançait l'app receiver `2DB7CC49` — attribué par
erreur au provider **Viaplay** dans vibecast upstream (v0.2.2 comme
master) : la session s'ouvrait sous Viaplay et le sender échouait. Le
registre public des apps Cast de Google (`clients3.google.com`...app
a=2DB7CC49) atteste que cet ID est « YouTube Music ». Le patch
réattribue `2DB7CC49` au provider YouTube (233637DE + 2DB7CC49) et le
retire à Viaplay (6313CF39 seul).

Côté piondes, le lecteur mpv journalise désormais sa stderr
(superviseur `with_stderr_trace`, `--msg-level=all=error` au lieu de
`--really-quiet`) : la première session YTM de validation avait vu le
flux DASH proxifié mourir à l'ouverture ~7 s après le démarrage
(reprise à 47 s) ; sans stderr, le diagnostic était aveugle. Candidat
issue/PR upstream supplémentaire (preuve : registre Google).

## 11. Volume receiver — vibecast-v0.2.2-dmr4

Le curseur de volume de YouTube Music (comme YouTube) envoie son
`SET_VOLUME` sur le namespace **receiver** (`com.google.cast.receiver`,
volume « appareil »), pas media. Le hub vibecast appliquait la mise à
jour à son état interne et rediffusait le statut, mais **ne transmettait
rien au player** : l'app affichait le nouveau niveau, le son ne changeait
pas. Le chemin media (`SET_VOLUME` sur `com.google.cast.media`, lui,
fonctionnait — c'est lui que les senders DMR utilisent).

Le patch fait du volume receiver un volume appareil, comme un vrai
Chromecast : mise à jour du niveau du hub **et** de chaque session
vivante, transfert `PlayerCommand::Volume` au player pour chaque
session, puis notification de l'app. Test end-to-end ajouté dans
`vibecast-core` (`receiver_set_volume_with_live_session_forwards_to_player`).

Candidat issue/PR upstream supplémentaire (même découpage que §10) ;
tests du worktree complets verts (workspace).

## 12. Abonnements (conn, source) écrasés — vibecast-v0.2.2-dmr5

Deuxième cause du « réglage du volume ne marche pas », découverte en
probe : la table des abonnements du hub était indexée
`(connection, sourceId)` — un sender qui réutilise le même sourceId
pour receiver-0 **et** le transport media (pychromecast le fait
toujours : `sender-0` ; des senders Google aussi) voyait son
abonnement receiver **écrasé** par la connexion media. Dès qu'une
session est active, plus aucun broadcast receiver-0 ne lui parvient :
l'écho RECEIVER_STATUS du `SET_VOLUME` (§11) était perdu — le volume
était bien appliqué au player, mais le sender attendait une réponse
qui n'arrivait jamais (timeout pychromecast).

La table devient un `HashSet<(connection, sourceId, transport)>` :
un même sender peut être abonné au receiver et à une session à la
fois, comme sur un vrai Chromecast. Test de régression ajouté :
`receiver_set_volume_reaches_sender_subscribed_to_media_transport`
(CONNECT receiver, LAUNCH, CONNECT transport même sourceId, puis
SET_VOLUME receiver — l'écho doit arriver ET la commande Volume
partir).

Au passage, bug piondes corrigé : `POST /api/cast/install` remplaçait
le binaire mais **ne relançait pas le daemon** — l'ancienne image
resterait active jusqu'au prochain redémarrage (c'est ce qui a fait
échouer le premier test utilisateur du §11). Le handler appelle
désormais `apply()` (relance du daemon), comme l'import de
certificats.

## 13 bis. Retour arrière dmr6 — vibecast-v0.2.2-dmr5

Le patch dmr6 (discovery alignée sur un Google Home : ca=199172 dans
le mDNS, deviceCapabilities=198660 dans DEVICE_INFO, eureka_info
version 13 avec multizone/build_info, responseType sur
GET_APP_AVAILABILITY, rm dérivé du device id) est **révoqué** : après
déploiement, YouTube Music ne se connectait plus du tout (spinner
infini ; le téléphone enchaîne les sondes gms_cast_prober sans jamais
envoyer de LAUNCH), alors que l'état dmr5 fonctionnait — première
connexion difficile mais qui finissait par aboutir.

`VIBECAST_VERSION` revient à `0.2.2-dmr5` et `vibecast-dmr.patch` à sa
version dmr5. La release GitHub `vibecast-v0.2.2-dmr5` (3
architectures) existe déjà : aucun rebuild du workflow n'est
nécessaire.

Pistes restantes si la connexion YTM échoue encore en dmr5 (non
exhaustif, à reprendre avec les traces) :

- profil « haut-parleur » du projet cast-audio-receiver-lab (receiver
  dérivé de vibecast où YTM Music se connecte et joue) : `ca=199428`
  **aligné** entre mDNS et DEVICE_INFO, model « Audio Speaker »,
  `display_supported=false` — testé apparié sur 25 profils ;
- RECEIVER_STATUS d'un vrai speaker : `controlType: master`, `userEq`,
  `version: 2`, sans `applications: []`/`isActiveInput` (le nôtre
  envoie `attenuation` + champs TV) ;
- mDNS multi-adresses (bridges docker en tête) vs une vraie device
  qui n'annonce qu'une adresse LAN ;
- eureka HTTP 8008 toujours en version 12 / build 3.72.446070 (le
  téléphone ne le consulte pas pendant les tentatives observées).

L'auth device a été vérifiée saine au passage : fenêtres TLS
contiguës (773, jusqu'en déc 2030), le daemon sert la fenêtre du
jour et sa signature précalculée vérifie (SHA-256 du DER servi) ;
l'identité device (donneur Chromecast Audio, 2014-2034) n'est pas
dans la CRL Google actuelle.

## 14. mDNS mono-adresse — vibecast-v0.2.2-dmr7

Diagnostic du poste de dev (logcat du téléphone pendant une connexion
YTM, en parallèle de la trace du daemon) : le `MdnsDiscoveryManager`
d'Android loggait ~96 `Error while decoding multicast packet` en trois
minutes, au moment même où le daemon répondait aux requêtes mDNS.
Cause identifiée : l'annonce vibecast publiait **toutes** les adresses
de l'hôte (`enable_addr_auto`) — bridges docker (`172.17.0.1` en tête
des enregistrements A !), loopback, link-locals — soit des réponses à
19 enregistrements additionnels (836 octets), là où un vrai Chromecast
annonce une seule adresse et ~370 octets.

Le patch dmr7 limite l'annonce à **l'adresse LAN primaire** : choix par
la table de routage (socket UDP `connect(2)` vers TEST-NET-1, aucun
paquet émis), sans `enable_addr_auto`. Sans IPv4 routable (sandbox
sans réseau), retour à l'ancien comportement. Aucun autre changement
du profil dmr5 (ca=463365, eureka v8) : le dmr6 ayant cassé YTM, ce
correctif est volontairement minimal.

Tests : workspace complet vert (45 suites) dans le worktree ; le patch
s'applique proprement sur v0.2.2 vierge.

Contexte noté au passage : le téléphone de test tourne un GMS patché
ReVanced (`app.revanced.android.gms`) — pile Cast non standard, qui
peut contribuer aux « premières connexions difficiles ».

## 15. Diagnostics YTM de campagne — reprise de session et canal cloud

Série de tests avec le téléphone en ADB (logcat) et la trace debug du
daemon en parallèle :

- **Receiver sain** : l'app YouTube se lance, le pairing Lounge
  s'établit en ~1 s (écran couplé en cache, loungeToken, polling), et
  le receiver répond à `getMdxSessionStatus` avec un `mdxSessionStatus`
  complet (screenId/deviceId/loungeToken) — vérifié par sonde directe.
- **Le GMS ReVanced du téléphone ne fait pas de cast** : l'app YTM
  modifiée (`anddea.*`) sélectionne la route via
  `app.revanced.android.gms` mais le provider n'établit jamais la
  session (aucune connexion, aucun log) — limite de microG, rien côté
  receiver.
- **Après une coupure Wi-Fi**, l'app officielle se reconnecte puis
  relâche la session ~500 ms plus tard (`MDX.MediaRouteManager:
  Unselecting route because session ended`) : sa couche MDX tente de
  réconcilier la session **cloud** mémorisée côté compte YouTube
  (écran apparié) et son canal cloud (`MDX.CloudChannel`) échoue
  (« Error on hanging get », rafales d'erreurs). Ce n'est pas une
  régression receiver : la même session locale est parfaite, et le
  force-stop de l'app ou un **redémarrage du téléphone** rétablit la
  connexion immédiate (vérifié : connexion au premier coup après
  reboot).
- Pistes si le sujet revient : délai/fenêtre de grâce côté receiver
  pour les reprises MDX, et comparaison de notre `mdxSessionStatus`
  avec celui d'un vrai receiver pour les champs de corrélation
  (`requestId` echo — cf. cast-audio-receiver-lab dev24/dev25).

## 16. Écho du requestId MDX + politique owner + anti-gel — vibecast-v0.2.2-dmr8

Piste issue du diagnostic §15 (cf. cast-audio-receiver-lab dev24/dev25) :
les senders corèlent la réponse `mdxSessionStatus`/`loungeToken` avec
leur requête via le `requestId` optionnel, et ignorent une réponse
« non sollicitée » qui ne le porte pas. Le mobile actuel n'envoie pas
de `requestId`, mais YTM desktop (Chrome) oui, et les versions
futures du sender mobile pourraient l'exiger.

Le patch dmr8 fait précisément ça : `getMdxSessionStatus` et
`getLoungeToken` voient leur `requestId` échoé au niveau racine de la
réponse (absent de la requête = réponse sans le champ, comportement
inchangé ; le statut non sollicité au CONNECT du sender reste sans
requestId, comme un vrai receiver). Test unitaire ajouté sur l'écho.

Deuxième volet du dmr8, constaté en test : la déconnexion YTM pour
caster ailleurs n'arrêtait PAS la session — le premier PiOndes
continuait à jouer indéfiniment (le CLOSE du sender ne faisait que
désabonner, et un socket perdu n'était pas traité). Première
implémentation « arrêt quand plus AUCUN abonné » testée et **rejetée**
en prod : la trace montre que Chrome desktop s'attache comme
**observateur** à chaque session (CONNECT sur le transport, connType 2,
jamais de CLOSE) — il reste donc toujours un abonné et l'arrêt ne se
déclenche jamais.

La version finale suit la politique du lab (youtube-load-recovery),
**owner-based** :

- **ownership** : le lanceur de la session ; transféré uniquement sur
  les CONNECT **forts** du transport (`connType` 0 ou absent — l'app
  de contrôle). Les observateurs faibles (Chrome desktop, GMS —
  `connType` 2) s'abonnent sans jamais prendre la main : leur CONNECT
  ne vole pas l'ownership ni n'annule la grâce ;
- **CLOSE du owner** → arrêt immédiat de la session + broadcast
  RECEIVER_STATUS, même si des observateurs restent abonnés (c'est le
  correctif du bug « déconnexion pour caster ailleurs ») ; le CLOSE
  d'un non-owner ne touche pas à la session ;
- **socket perdu** (téléphone qui quitte le Wi-Fi) → grâce armée
  **seulement si la connexion du owner est morte** ; un sender fort
  qui se raccroche au transport dans le délai annule l'arrêt, reprend
  le contrôle et récupère l'ownership. Grâce de 10 s
  (`HubConfig::sender_grace`, surchargeable ; 300 ms en tests).

Tests : écho du requestId, arrêt immédiat au CLOSE du owner, transfert
d'ownership (le CLOSE de l'ancien owner ne stoppe pas), arrêt malgré
un observateur faible abonné, grâce sur socket perdu, annulation au
raccord, CONNECT faible qui n'annule pas la grâce — workspace complet
vert.

Troisième volet du dmr8 — **anti-gel du hub** : en test, le hub s'est
figé à 18:11 UTC (une rafale de 221 SET_VOLUME, puis plus aucun
message traité ; GET_STATUS sans réponse → apps sans état volume).
Cause racine : tous les envois du hub vers les connexions/player/jobs
d'app se font sur des canaux bornés avec `send().await` **sans
timeout** ; un pair muet (téléphone parti du Wi-Fi, TCP semi-ouvert)
remplit le canal et bloque la boucle du hub pour toujours. Le
correctif :

- `ConnectionHandle::send`, `PlayerSink::send` (bridge) et les
  `jobs` d'app passent en **non-bloquant** (`try_send`, message jeté +
  warning si file pleine) ;
- **timeout d'écriture 10 s** par message côté writer : un pair qui
  n'ACK plus est fauché ;
- **heartbeat receiver** (PING toutes les 5 s, comme un vrai
  Chromecast) + fauchage des connexions silencieuses à 90 s — un
  téléphone parti du Wi-Fi est détecté en ~10 s au lieu de 15 min,
  ce qui déclenche le `Disconnected` → grâce owner → arrêt.

Ce gel explique aussi un faux bug apparu en test : YTM avait marqué
**toute la file « lue en totalité »** après reconnexion. Par
protocole, le receiver n'annonce que les transitions et le remote
**extrapole** la position ; face au silence du hub gelé, YTM a
extrapolé chaque morceau jusqu'à sa fin, l'a marqué joué et enchaîné
sur toute la file. Hub sain + heartbeat = plus de silence indû.

Instrumentation ajoutée au passage (niveau debug, gardée dans le
patch) : le client Lounge journalise chaque commande entrante
(`setPlaylist`, `next`…) et chaque POST sortant (`nowPlaying`,
`onStateChange` avec positions/durées) — ces échanges sont chiffrés
vers youtube.com, invisibles sinon.

Note diagnostic (rien à corriger côté receiver) : l'absence de
slider de volume dans YTM sur le Fairphone vient du stack ReVanced —
le provider microG (`app.revanced.android.gms`,
`CastMediaRouteController`) logue `unimplemented Method:
onUpdateVolume` : les mises à jour de volume du receiver ne sont
jamais propagées aux apps. Le RECEIVER_STATUS est correct
(`controlType: attenuation`, vérifié par sonde) ; le sens
téléphone→receiver fonctionne (221 SET_VOLUME vus en trace). Un
appareil à GMS authentique devrait afficher le slider.

Déployé et validé sur le poste de dev (binaire v0.2.2+dmr8 complet) :
reconnexion YTM avec reprise à la position exacte, déconnexion vers
une autre cible → arrêt du premier PiOndes, reconnexion après coupure
→ reprise du contrôle. Reste : merge → workflow vibecast.yml
(version 0.2.2-dmr8) → release 3 architectures.

## 17. Téléphones officiels invisibles — alignement découverte (dmr9)

Constat de test initial : deux téléphones Android « stock » (GMS
authentique) sur le même Wi-Fi ne voient pas le récepteur dans leur
menu cast, alors que le Fairphone patché (ReVanced) et Chrome desktop
fonctionnent.

Preuve dans la trace du daemon : le téléphone officiel découvre le
récepteur (mDNS OK), ouvre la connexion TLS (OK), envoie le challenge
d'authentification device (`gms_cast_prober`)… puis **ferme la
connexion ~100 ms plus tard**, sans jamais envoyer CONNECT — et
recommence en boucle toutes les 5-6 minutes.

Première hypothèse (invalidée) : le GMS authentique vérifie la
signature du nonce frais, ce qui exigerait la clé privée du device,
absente du bundle `certs.json`. C'était faux. Relecture complète du
repo cast-audio-receiver-lab (Allcrafter1) : son fork
`cast-audio-receiver` fait tourner TLS + device-auth + discovery
ensemble et **est listé par des téléphones stock**. Les vérifications
menées ont éliminé une à une les autres pistes : bundle octet-identique
au bundle publié du lab (773 fenêtres), fenêtre TLS du jour servie
correctement, signatures sig_sha1/sig_sha256 de la fenêtre qui
vérifient contre la clé publique du certificat device, code d'auth
identique au fork (structure AirReceiver).

**Cause racine** : le champ mDNS `cd` doit être le **MD5 (hex
majuscule) du certificat TLS pair réellement servi** (fenêtre courante)
— les senders GMS authentiques vérifient la cohérence mDNS↔TLS avant
même de faire confiance au device. Nous annoncions le
`cloud_device_id` du bundle au lieu du digest du certificat servi.
Secondaires : `ca`=199428 (mDNS) et `deviceCapabilities`=199428
(DEVICE_INFO), valeurs du lab, au lieu de 463365/4101.

Correctif dmr9 (vibecast-v0.2.2-dmr9) :

- `vibecast-discovery/mdns.rs` : `ca: "199428"` ;
  `CastAdvertisement::new` prend un 5e paramètre `cert_digest: &str`
  (normalisé en majuscules → champ `cd`) ;
- `vibecast-receiver/lib.rs` : annonce passée avec
  `bundle.cert_digest_md5()` — le digest suit donc automatiquement la
  fenêtre TLS courante ;
- `vibecast-messages/discovery.rs` : `device_capabilities: 199428` ;
- `vibecast-primitives-ffi/lib.rs` : `CastAdvertiser::start` prend le
  `cert_digest` en paramètre.

Validation en trace sur le poste de dev (28 déc., ~20:32 UTC) : le
téléphone stock (GMS authentique) **passe le challenge d'auth** puis
se comporte en vrai sender — CONNECT GMS, GET_STATUS, rattachement au
transport d'une session en cours, dialogue MEDIA, CLOSE propre ~11 s
après (attach GMS classique à une session active). Le Fairphone
patché (YTM) n'est pas régressé : session YouTube Music lancée et
diffusée après déploiement du binaire dmr9. Le device apparaît
désormais dans le menu cast des téléphones stock.

Conséquence doc : la « limite structurelle » supposée des téléphones
stock est levée ; la doc publique (INSTALL/README/site) a été mise à
jour en ce sens (PR #136). Le streaming cast depuis un téléphone
stock fonctionne ; Bluetooth A2DP reste disponible comme alternative.

## 18. Alias « speaker » — deux profils de découverte (dmr10)

Constat post-dmr9 : des applis tierces (Radio France) filtrent les
appareils de classe « enceinte » au niveau du champ `ca` mDNS — avec le
profil lab (ca=199428) elles ne listent plus le récepteur, alors que le
profil pre-dmr9 (ca=463365) les satisfaisait. Inversement, le profil
lab est celui qui fait lister le device par les téléphones stock GMS.

Solution (option B, double annonce mDNS sur le même listener) : le
receiver publie **deux annonces mDNS** pointant sur le même port
CastV2 :

- **primaire** « {nom} » — ca=199428 (lab, téléphones stock/YTM) ;
- **alias** « {nom} speaker » — ca=463365 (full, Radio France & co),
  UUID dérivé de façon stable du device_id
  (`alias_device_id` : MD5 de `<device_id>-speaker`, formaté UUID).

Les deux servent le même certificat TLS, donc le même `cd` (cohérence
mDNS↔TLS préservée pour chacune). Caster sur l'un ou l'autre arrive
sur le même hub — même lecture, même coordinateur.

Modifications vibecast :

- `vibecast-discovery/mdns.rs` : `ca` paramétrable
  (`DEFAULT_CAPABILITIES`=199428, builder `with_capabilities`) ;
  `alias_device_id()` ; `MdnsResponder::register()` pour un second
  service sur le même daemon ;
- `vibecast-receiver/lib.rs` : construction de l'annonce alias
  (`SPEAKER_ALIAS_CAPABILITIES`=463365) ; un échec d'enregistrement
  de l'alias n'emporte pas l'annonce primaire (warn seulement).

Limite assumée (option B) : DEVICE_INFO est unique (199428) et
retourne l'UUID primaire ; un sender qui recouperait strictement
l'UUID annoncé ↔ DEVICE_INFO pourrait rejeter l'alias. Validé OK en
pratique avec Radio France. Si une appli rechigne, passer à
l'option A : backport des « aliases/endpoints virtuels » du fork du
lab (listener par endpoint → DEVICE_INFO cohérent par profil, en
bonus visibilité d'apps par profil).

Validé sur poste de dev (28 déc.) : Radio France liste et caste
« speaker » ; téléphone stock liste toujours le primaire ; YTM/
Podcast Addict non régressés. Version : vibecast-v0.2.2-dmr10.

## §21. Durcissement côté joueur piondes — sprint 2 (31 déc., 0.7.19-dev)

Décisions et limites issues de `plans/CAST_HARDENING_PLAN.md` S2 :

**P8/P9 — IPC mpv.** Connexion IPC persistante par lecture (une socket,
un lecteur corrélant par `request_id`, `observe_property` sur
`time-pos`/`duration`/`pause`/`eof-reached`) : `position()`/`paused()`/
`eof_reached()` lisent l'état observé sans I/O — le tick d'état ne fait
plus trois connexions par seconde. Chaque commande IPC porte une
échéance de 1,5 s : un mpv bloqué à l'ouverture d'un flux réseau
retourne `PlayerError::Ipc("délai dépassé")` au lieu de figer
`bridge_session` (le pont reste servi). Choix S2.2 : on garde la boucle
`select!` unique du pont, les échéances suffisent à débloquer les
commandes et le tick — pas de canal de commandes dédié.

**S2.5 — volume Cast = volume global PiOndes (décision mainteneur).**
Le `volume` du pont pilote `config.volume` + `set_global_volume`
(sink DAC résolu comme FSAPI/MCP : DSP → multiroom → défaut), jamais
le volume interne de mpv. Conséquences : plus de saut de volume au
chargement (mpv n'a plus de volume par session), cohérence UI/FSAPI/
Cast. Les rafales du slider sont regroupées (100 ms, la dernière valeur
compte). **Limite du pont vibecast** : `PlayerReport` ne connaît que
`State` et `Error` — impossible de remonter un volume au sender ; un
changement fait depuis l'IHM n'apparaît dans l'app sender qu'à son
propre réglage suivant (le hub vibecast garde son état volume interne
indépendant). À considérer côté patch (S3) si un vrai cas d'usage
apparaît.

**P12 — flux et en-têtes.** Le joueur choisit le premier flux dont le
`contentType` commence par `audio/`, sinon le premier ; les
`headers` du flux passent à mpv par `--http-header-fields` (un
argument par en-tête, valeurs validées : pas de saut de ligne, ≤ 8
en-têtes, ≤ 512 octets). `segmentQuery` : sans objet dans le protocole
du pont (pas de champ dédié), les requêtes de segments sont faites par
mpv tel quel.

**P11 — réponses d'état.** `seek`/`volume` répondent l'état **observé**
(PAUSED si mpv est en pause), plus une constante PLAYING.

## §22. Sprint 3 du durcissement — décisions côté patch (31 déc., dmr11)

- **Grâce média 120 s (décision mainteneur)** : les apps DMR (podcasts,
  radios) reçoivent une grâce de reconnexion étendue, 120 s par défaut,
  indépendante de la grâce standard (10 s) — le téléphone qui quitte le
  Wi-Fi n'arrête plus la lecture. Configurable : `[receiver]` du
  config.toml vibecast, options `--sender-grace-secs`/`--media-grace-secs`,
  et côté PiOndes `cast_sender_grace_secs`/`cast_media_grace_secs` (IHM
  Cast, « Réglages avancés »).
- **Alias (décision mainteneur : conserver + option)** : le nom
  « {nom} speaker » reste, avec une option de désactivation
  (`--no-alias`, `cast_alias_enabled`). DEVICE_INFO reste unique —
  limite documentée §18 inchangée.
- **TLS (V9, analyse)** : rustls 0.23 choisit son groupe d'échange par
  `NamedGroup::rank()`, où les groupes hybrides post-quantiques sont
  TOUJOURS préférés (rang 0 vs 2) — indépendant de l'ordre de
  `kx_groups`. Le repli « hybride en dernier » du plan S3.9 est donc
  impossible : groupes classiques conservés, preuve en commentaire
  dans `vibecast-security/src/tls.rs`.
- **Série de patchs** : le monolithe est découpé en
  `install/vibecast/patches/0001..0012` (équivalence vérifiée par
  `write-tree` identique sur un clone vierge de v0.2.2) ; l'ancien
  `vibecast-dmr.patch` reste le temps de la validation terrain (S5),
  puis sera supprimé. 0011 = redaction des payloads en `trace` ;
  0012 = le lot dmr11 (grâces, ids d'apps extensibles, item_id de la
  file, repeatMode, mDNS qui suit les changements d'IP, robustesse
  try_send/Stop).
- **Volume remonté au sender** : toujours impossible (PlayerReport =
  State/Error uniquement, cf. §21) — piste future côté patch si un cas
  d'usage réel apparaît.

## §23. Validation terrain S5 (31 déc., Salon .180, dmr11) — confirmation empirique de P6

Deux symptômes remontés par le mainteneur après le déploiement de dmr11
(existaient avant dmr11) :
1. certaines chansons « vont directement à la fin » ;
2. deuxième chanson d'une file : aucun son, le sender affiche
   pourtant « en lecture ».

Diagnostic sur le Pi (journal debug `piondes::process` + reproduction
pychromecast avec WAV servis sur le LAN) : **le hook `ytdl_hook` de
mpv intercepte toute URL quand `yt-dlp` est dans le PATH** (paquet
système `/usr/bin/yt-dlp` présent sur le Salon, absent de la Cuisine).
yt-dlp refuse l'URL (« Unsupported URL »), mpv abandonne le chargement
(`Failed to recognize file format`, exit 2) — le DMR avait déjà
répondu PLAYING au sender : lecture affichée, aucun son. La variance
entre chansons vient de la forme de l'URL fournie par le provider et
du temps de démarrage de yt-dlp (2–5 s) : le mpv tué avant la fin du
processus yt-dlp passe pour une lecture normale.

- Mitigation immédiate appliquée au Salon : `~/.config/mpv/mpv.conf` →
  `ytdl=no` (lu par le lecteur Cast déployé, qui ne passe pas encore
  `--no-config`). Reproduit et validé : file de 2 éléments enchaînée,
  position/durée rapportées au sender, flux mpv visible dans
  PipeWire, plus aucun exit 2.
- Correctif définitif : S1.6 (PR #151) `--ytdl=no --no-config` —
  dès que la pile sera déployée, le mpv.conf devient inutile.
- Rien dans PiOndes n'utilise yt-dlp : envisager de ne pas
  l'embarquer dans l'image, ou l'y laisser (inoffensif avec --ytdl=no).
- Nota : `RUST_LOG=info,piondes::process=debug` ajouté à l'unité
  systemd du Salon pour la matrice de validation (stderr mpv visible
  dans le journal) — à retirer après S5.

## §24. Silence après reboot : config.volume écrasé à 0 au démarrage (31 déc., cause racine)

Symptôme (Salon .180, remonté pendant S5) : après un reboot du Pi,
aucun son ; redémarrer piondes semblait suffire. Diagnostic par
backtrace (`std::backtrace` temporaire dans `Config::save`, activée
par `PIONDES_TRACE_SAVE=1` — instrumentation retirée) :

- `spawn_volume_applier` (S2.4/S2.5) consommait un `tokio::sync::watch`
  né avec `CastVolumeUpdate::default()` (`percent = 0`) ; `last_applied`
  démarrait à `None`, donc la **valeur initiale du canal** était
  traitée comme une demande du sender : à chaque démarrage du serveur,
  le hook persistait `config.volume = 0` (seul champ modifié, constaté
  par diff config/.bak) et appliquait 0 au DAC. La config empoisonnée
  était rechargée au boot suivant → silence persistant.
- La valeur « volume global appliqué percent=N » du journal est
  trompeuse : la tâche audio lit `config.volume` AVANT l'écriture du
  hook (tâches concurrentes).

Correctif (PR S4-cablage) : la boucle d'application ne réagit qu'aux
vrais envois (`rx.changed()`), jamais à la valeur initiale ; un
« volume 0 » explicite du sender reste appliqué (test
`volume_valeur_initiale_pas_appliquee_au_hook`). Validé sur .180 :
config à 37 → restart → config 37 ; reboot complet → DAC à 37 %,
`volume global appliqué percent=37`, DSP actif.

Complément (même enquête) : au boot, WirePlumber recrée le DAC sous un
autre nom (`…stereo` → `…stereo-fallback`) ; `reapply_volume` et le
surveilleur audio oublient désormais la cible mémorisée après échecs
répétés (`DspManager::forget_target`) et re-résolvent le DAC réel.

Complément §24 (même journée) : le silence après reboot avait une
DEUXIÈME cause, camillaDSP cette fois — la résolution de cible au boot
(`resolve_camilla_target`) tournait avant que le sink DAC existe
(« …stereo-fallback » créé quelques secondes après le service) et
retombait sur la sentinelle « auto » : le YAML généré ne sortait
nulle part, les sources étaient routées dans `piondes_camilla_in` et
le flux mourait dans le sink virtuel (Soloist en lecture, DAC
SUSPENDED). L'activation attend désormais le sink réel (30 s max)
et refuse sinon — le son sort non filtré sur le DAC par défaut
(`CamillaError::NoHardwareSink`). Validé par reboot complet sur .180 :
cible résolue en ~4 s, flux CamillaDSP sur le DAC, volume 89 appliqué.

## §25. Radio France et volume YTM — deux régressions S5 (31 déc., dmr14)

**Radio France (cast cassé)** : le préchauffage CDN introduit pour les
jetons googlevideo s'appliquait à TOUTES les URL. Les flux Radio
France ne passent jamais la sonde (en-têtes requis / géoblocage) : 75 s
d'attente puis « tentative quand même », pendant que le sender
abandonnait (LOAD sans réponse utile). Correctif : `needs_warm_up()`
ne retient que `*.googlevideo.com` ; toute autre source démarre mpv
immédiatement.

**Volume YouTube Music (slider à 0, pas de réglage)** : le protocole
lounge de l'app YouTube répondait `getVolume` par un 100 codé en dur
et **ignorait `setVolume`** — le slider YTM (qui pilote le lounge, pas
le namespace receiver) restait à 0 et ne changeait rien. Correctif
(patch 0015) : `setVolume` (volume 0-100, mute optionnel) est résolu
contre le dernier état connu, écho `onVolumeChanged` avec les vraies
valeurs, et route vers le volume device du hub — même chemin que
SET_VOLUME du namespace receiver (miroir des sessions, commande
PlayerCommand::Volume au pont → hook piondes → volume global,
config persistée). `getVolume` répond l'état mémorisé. Limite
connue : un volume changé par le slider système Android (receiver)
n'est pas repoussé au lounge — l'app YTM le verra au prochain
setVolume.

Binaires de test déployés sur .180 et .38 : vibecast dmr14 (série
0015) + piondes (préchauffage). Découverte mDNS vérifiée (4 appareils).

Complément §25 (suite, même journée) — volume YTM, l'enquête complète :

- Le RECEIVER_STATUS sortant est correct (`controlType:
  "attenuation"`, level, stepInterval) ; Podcast Addict et pychromecast
  pilotent le volume sans problème. YTM **interroge** le lounge
  (`getVolume` → `onVolumeChanged volume=100`) mais son slider n'émet
  RIEN (ni lounge, ni receiver) quand on le déplace, et les touches
  physiques n'ouvrent même pas d'overlay.
- **Le volume YTM fonctionne sur le profil principal (audio, ca
  199428) et échoue sur l'alias « speaker » (ca 463365)** : l'alias
  annonce un UUID différent (md5 du device id) mais le récepteur répond
  toujours l'UUID primaire dans GET_DEVICE_INFO — le client lie son
  contrôle de volume à un appareil fantôme. Non réparable sans un
  second listener TLS/port dédié à l'alias (refusé : état dupliqué).
  Usage : YTM → profil principal ; Radio France → alias.
- Deux bugs trouvés en cours de route, corrigés :
  1. vibecast loggait sur **stdout** (jeté par piondes, `Stdio::null`)
     — patch 0016 : logs sur stderr, désormais pompés dans le journal.
  2. La pompe stderr de piondes lisait `read(&mut Vec vidé)` = slice
     nulle → Ok(0) → tâche sortie → pipe fermé → tout enfant qui écrit
     sur stderr meurt en EPIPE (exit 101). `read_buf` corrige ; les
     anciens binaires (stdout) masquaient le bug.

## §26. Alias : même UUID que le primaire (dmr14, patch 0017)

Décision mainteneur (31 déc., après validation terrain) : l'alias
« {nom} speaker » annonce désormais le MÊME device id que le primaire
(même `bs`/`cd` — même appareil, même certificat) et reste un service
mDNS distinct via un nom d'instance suffixé
(`with_instance_suffix("-speaker")`). Motivation : `GET_DEVICE_INFO`
répond toujours l'UUID primaire — les senders qui lient leur contrôle
de volume sur l'id annoncé (YTM sur l'alias) voyaient un appareil
fantôme (slider 0, touches mortes). Validé : volume YTM sur les deux
profils, Radio France liste toujours l'alias (ca=463365), Chrome garde
les deux entrées. Limite documentée : un client qui dédupliquerait par
id fusionnerait les deux profils — accepté.

## §27. vibecast --version et mise à jour automatique (1er janv., 0.7.20, dmr14)

Trois changements (PR #158) :

1. **Patch 0018** : vibecast expose `--version` (version de build
   injectée par le workflow via `VIBECAST_BUILD_VERSION`). Le serveur
   lit la version installée par ce drapeau ; une build sans le
   drapeau (binaire local de dev) est traitée comme « obsolète ».
2. **Auto-update au démarrage** : `CastManager::watch()` appelle
   `ensure_current_vibecast()` avant tout lancement — si la version
   installée diffère de `VIBECAST_VERSION`, la release épinglée
   (empreintes SHA-256, build dmr14 avec `--version`) est
   téléchargée/installée, `vibecast_path` persisté, événement
   SourceChanged. Échec réseau : `warn`, l'ancien binaire continue.
   Le bouton « Installer » de la vue Cast reste le chemin explicite
   quand le binaire est absent.
3. **Badge version + i18n** : `CastStatus` expose
   `installed_version`/`expected_version` ; la vue Cast affiche un
   badge (ambre si obsolète). Les clés manquantes fr/en de la vue
   (disabled, devices.*, advanced.*, version.*) sont ajoutées — elles
   manquaient symétriquement, le garde-fou `satisfies typeof fr` ne
   les voyait pas.

Piège test : le faux vibecast des tests compte ses lancements ; la
sonde `--version` doit répondre la version attendue et sortir sans
compter, sinon « watch sans certs » voit un spawn fantôme.

## §28. Revue critique : constats F0 (1er janv., 9998eaf)

**R1 confirmé par test d'intégration** (vrai mpv 0.41, ignorable si mpv
absent du PATH) : `mpv_args` émettait un `--http-header-fields=` par
en-tête ; or une option-liste mpv répétée **remplace** la précédente et
la virgule **découpe** la valeur — deux en-têtes + une valeur à virgule
ne survivaient pas (`["X-Extra: a","b"]` seulement).

**F0.3 — sessionId constant entre deux LOAD.** Lu dans
`vibecast-core/src/hub.rs` (amont v0.2.2, l.530-547) : le `session_id`
est un `Uuid::new_v4()` forgé **une fois par LAUNCH** ; un LOAD ultérieur
du même sender rejoint la session existante (« app already running;
joining session »). YTM enchaînant deux pistes envoie donc deux LOAD
avec le **même** sessionId : la garde de la tâche de préchauffage qui ne
teste que `session_id` ne distingue pas les deux chargements, et le
booléen `warming` unique laisse une tâche périmée écraser l'état de la
nouvelle. **Conséquence : compteur de génération obligatoire (F1.3) et
le correctif doit arrêter l'ancien mpv dès qu'un LOAD le remplace.**

**F1 — correctifs appliqués (R1, R2, R12, R14).** R1 : les en-têtes
passent par un `--http-header-fields-append=` par en-tête — vérifié
contre mpv 0.41 : l'option de base répétée **remplace** (seul le
dernier survit), la virgule y **découpe** les valeurs, et l'échappement
`%n%` n'y est **pas honoré** ; seul `-append` cumule et préserve les
virgules. R2 : compteur de génération (`load_generation` +
`pending_load_generation`) — la garde porte sur la génération (le
sessionId ne change pas entre LOAD), l'ancien mpv est arrêté dès qu'un
LOAD le remplace, et pause/seek reçus pendant la fenêtre sont
mémorisés puis appliqués au lancement (rien n'est perdu). Le
préchauffage et le lancement vivent dans une tâche dédiée (R14 : la
boucle du pont n'attend plus la socket IPC de la branche immédiate).
R12 : `needs_warm_up` teste le nom d'hôte (`googlevideo.com` ou
sous-domaine direct). Tests F1.4 : pont mocké via deux seams
(`warm_up_release`, `play_recorder`), aucun réseau ni mpv.

**F2 — installation/cycle de vie (R3, R15, R4).** R3 :
l'auto-update ne touche que le binaire installé par PiOndes
(`~/.local/bin/vibecast`, comparaison canonique) — un chemin
personnalisé n'est ni remplacé ni réécrit ; jamais de rétrogradation
(`is_outdated` : strictement plus ancien seulement, illisible =
obsolète) ; client HTTP borné (connexion 10 s, total 120 s) et sonde
`--version` bornée (5 s) ; la tâche est **détachée** — le daemon
démarre immédiatement sur l'ancien binaire, l'installation réussie
l'arrête et la boucle de surveillance le relance sur le nouveau ;
une seule tentative par démarrage, et si la release publiée
n'annonce pas `VIBECAST_VERSION`, l'écart va dans `last_error` au
lieu de re-télécharger en boucle. R15 : les réglages du récepteur
(grâces, ids DMR, alias) ne sont passés qu'au-dessus de
`0.2.2-dmr11` (`VIBECAST_SETTINGS_MIN_VERSION`) ; sinon le daemon
démarre sur ses défauts et le statut expose `cast_daemon_old`
(i18n fr/en). Mort-né < 2 s : la première ligne du stderr du daemon
(capturée par le superviseur, bornée à 300 caractères) remonte dans
`last_error`. R4 : `stale.rs` reconnaît et tue l'orphelin vibecast
(`--data-dir <config>/cast`, ports fixes 8009/8008/8443) et le mpv
Cast (`--ytdl=no` + IPC `cast-*`, lancé sans `--really-quiet` donc
invisible à la règle générique). Décision mainteneur : PDEATHSIG
refusé — seul le nettoyage `stale.rs` (moindre risque pour les
autres sources supervisées).

**F3 — config/API/interface (R5, R11, R13, R9).** R5 : validation
Cast centralisée dans `Config::validate_cast_settings` (grâces finies
0–3600, ids 8 hex majuscules, pas de doublon, ≤ 16, port non nul),
appelée par `validate()` (donc `PUT /api/config`) et par
`PUT /api/cast` (plus de duplication, application à une copie
candidate : rien n'écrit tant que la copie n'est pas saine). À la
**lecture** d'une config existante, `sanitize_cast_settings` corrige
en avertissant au lieu d'empêcher le démarrage. R11 : le volume Cast
passe par `debounced_volume_worker` (audio) — un seul worker
séquentiel (ordre des applications garanti, plus de spawn par valeur)
et persistance regroupée 2 s après la dernière valeur d'une rafale
(décision mainteneur : debounce 2 s). R13 : grâces normalisées en
**entiers** côté API (`normalize_cast_graces`) — vibecast attend des
secondes entières, l'UI affiche sans perte (`step="1"`). R9 : boucle
d'attente du DAC extraite (`wait_camilla_target_with`, résolution
injectable, testée à l'horloge virtuelle) et rattrapage borné au
démarrage (5 essais / 30 s, arrêté si la config change, `detail`
expose l'échec) — l'IHM ne croit plus camillaDSP activé quand le DAC
n'est pas apparu.

**F5 — patchs & documentation (R6, R7, R8).** R7 : README
d'`install/vibecast/` complété (table 0001→0018), `vibecast-dmr.patch`
monolithique **supprimé** (décision mainteneur : la série est la
source de vérité unique — il datait d'avant 0013-0018) ; la
vérification de la série est automatisée par le workflow
`vibecast-series.yml` (clone v0.2.2 + application dans l'ordre, sans
compiler, à chaque modification du dossier). R8 : `vibecast.yml` n'a
plus qu'**une** occurrence littérale de la version (le défaut
d'input, `required: true` — les 7 replis `|| '0.2.2-dmr14'`
supprimés) ; le test Rust échoue si une seconde ligne porte un
`0.2.2-dmrN`. R6/F5.4 : redécoupage thématique de la série produit
sur la branche `recut/vibecast-thematic`
(`install/vibecast/patches-v2/`) — lot dmr11 éclaté en 8 patchs
thématiques, 0013/0014 fusionnés dans 0009, paire 0010/0011 fusionnée
au niveau `trace`, 0016/0017 dans leur thème ; **arbre final
identique à l'octet près** (`git write-tree` = `a89081a…` pour les
deux séries) et 315 tests verts sur l'arbre patché. Contraintes
d'ordre consignées dans le README de la branche : 0015 (lounge
volume) ne peut pas fusionner dans 0009 (son contexte exige les
traces ET les hunks hub du lot dmr11). CAST_HARDENING_PLAN : cases
cochées (S0-S4, S5.1-S5.3, S5.5), S2.8 écarté et S5.4 qualifié.

## §29. Validation terrain F4 (1er janv., Salon .180 + Cuisine .38, build 95c2b69)

Automatisé, validé depuis le poste de dev :

- **Déploiement** : build aarch64 (`cross`), installé sur les deux Pi,
  service actif, pont vibecast connecté, vibecast 0.2.2-dmr14
  (= expected), bundle de certificats couvert jusqu'à fin 2030.
- **R4 (orphelins)** : `kill -9` du serveur sur le Salon — systemd a
  redémarré le service et le nettoyage `stale.rs` a fait son office :
  exactement **un** vibecast après redémarrage, daemon vivant, pont
  connecté (sans le correctif, l'orphelin gardait 8009/8008/8443 et le
  nouveau daemon crash-loopait — `connected` serait resté faux).
  NB : pas de journal utilisateur persistant sur le Pi, la preuve est
  fonctionnelle (bind + pont), pas la ligne de log.
- **R3 (chemin personnalisé)** : `vibecast_path` pointé sur
  `/tmp/vibecast-custom` puis redémarrage — le chemin **n'a pas été
  réécrit**, le binaire est intact, le daemon tourne dessus
  (`connected: true`) ; config restaurée ensuite.

Validation manuelle du mainteneur (Cuisine .38, 1er janv.) : **tous
les scénarios OK** —

- YTM : enchaînement de pistes sans ancienne piste qui ressort ni saut
  (R2/génération) ; pause pendant le chargement appliquée au
  lancement (parking F1.3).
- Radio France via l'alias : découverte + lecture.
- Podcast Addict : épisode + file, navigation sans blocage.
- Volume slider YTM sur les deux profils : pas de retour à zéro
  (R11 : persistance regroupée).

F4.1 matrice terrain : PASSÉE. F4.3/F4.4 (release) : non déclenchées —
accord du mainteneur requis. La série v2 thématique (F5.4) est dans
`install/vibecast/patches-v2/` (PR #163). **Bascule du 29e0dd4** : le
workflow `vibecast.yml` applique désormais `patches-v2/` — la
première release construite avec elle est vibecast 0.2.2-dmr15
(publiée, build piondes 0.7.21, PR #164) ; `patches/` est l'archive
des releases ≤ dmr14, plus vérifiée en CI (décision mainteneur,
F6.3.2).

## §30. Revue F6 — constats G1-G8 et correctifs (F6.0 + F6.1)

Revue du travail F0-F5 (`plans/CAST_F6_PLAN.md`) : une régression
reproduite (G1), deux risques de course (G2, G3), des écarts de test
et de documentation.

### Reproductions (F6.0, base 29e0dd4)

- **G1** : test `stop_playback_pendant_prechauffage_ne_lance_rien` —
  ÉCHEC pour la bonne raison : « lancement après stop_playback :
  [("https://r1.googlevideo.com/v1", …)] ». `stop_playback` vidait la
  session sans invalider les lancements en vol : la tâche se
  réveillait, la garde passait, lançait un mpv orphelin.
- **G2** : test `tache_perimee_ne_detruit_pas_la_session_recente`
  (lanceur injecté : 1er lancement lent puis échoue, 2e réussit) —
  ÉCHEC : « la session du 2e load a été détruite par la branche
  d'erreur de la tâche périmée ». La branche `Err` appelait
  `clear_session()` sans garde de génération.

### Correctifs (F6.1, même PR que F6.0)

- **G1/F6.1.1** : helper unique `invalidate_pending_loads()` —
  `load_generation += 1`, `pending_load_generation = 0`, vidage de
  `session.pending`. Appelé par `clear_session()` ET
  `stop_playback()`. Grep-vérifié : les seuls endroits qui vident
  directement la session sont ces deux-là ; tous les autres chemins
  (`apply()`, désactivation dans `watch()`, chute du pont dans
  `bridge_session`, STOP du sender) passent par `clear_session()`.
- **G2/F6.1.3** : verrou de lancement `launch_lock` dans
  `CastPlayer` pris en tête de `play()` (jamais pendant le
  préchauffage HTTP) ; après `play()`, la tâche **re-teste** la
  génération avant de toucher l'état (un load plus récent a pu
  arriver pendant le lancement).
- **G2/F6.1.4** : la branche d'erreur ne fait `clear_session()` que
  si la génération est encore la sienne ; sinon `debug` et sortie
  sans rien toucher.
- **G3/F6.1.6** : échec de lancement mémorisé dans
  `pending_error (sessionId, message)` ; `report_tick` l'envoie en
  `send_error(..., "LOAD_FAILED", ...)` — le sender voit l'échec au
  lieu d'un PLAYING éternel. Décision mainteneur : LOAD_FAILED
  explicite (pas IDLE seul).

### Décisions du mainteneur (rappel)

1. G2 : verrou dans `CastPlayer::play` + re-test de génération par
   l'appelant.
2. G3 : `LOAD_FAILED` explicite.
3. G4 : champ de statut dédié `update_note` (F6.2).
4. G8 : seams `#[cfg(test)]` (F6.2) ; le `test_launcher` de G2 est
   déjà `#[cfg(test)]`.
5. F6.3.2 : la CI vérifie `patches-v2/` seule, pas l'archive
   `patches/`.

### Tests

`stop_playback_pendant_prechauffage_ne_lance_rien` (G1),
`tache_perimee_ne_detruit_pas_la_session_recente` (G2, lanceur
injecté), `apply_pendant_prechauffage_ne_lance_rien` (F6.1.2 — la
chute du pont et la désactivation passent par le même
`clear_session`, couvert par grep),
`echec_de_lancement_rapporte_load_failed_au_sender` (G3 : LOAD_FAILED
pour le bon sessionId, consommé au premier tick). Base : 357 tests
verts, clippy 0, fmt OK.

## §30bis. Sprint F6.2 — auto-update, config, volume, seams (G4, G6, G7, G8)

- **G4/F6.2.1** : `ensure_current_vibecast` refondu en trois étages —
  décision pure `install::update_decision` (absent / personnalisé /
  illisible / identique / plus ancien / plus récent, testée seule),
  cœur testable `update_if_needed(binary, managed_path, expected)`
  (chemins en paramètres : les tests n'approchent jamais le vrai
  `~/.local/bin`), téléchargement derrière le seam
  `#[cfg(test)] install_hook`. `block_in_place` remplacé par
  `spawn_blocking` (il paniquait sous le runtime `current_thread`
  des tests). Au passage : `same_path` ne confond plus deux chemins
  **différents** inexistants (l'ancienne comparaison `Option ==
  Option` les déclarait identiques).
- **G4/F6.2.2** : le message d'anti-boucle va dans `update_note`
  (nouveau champ de `GET /api/cast`, jamais effacé au lancement du
  daemon) au lieu de `last_error` (effacé au lancement suivant).
  Décision mainteneur : champ dédié.
- **G4/F6.2.3** : le nom nu `vibecast` (défaut de `vibecast_path`)
  est résolu via le `PATH` avant la décision « géré ou
  personnalisé » — une install `~/.local/bin` découverte par le PATH
  est désormais gérée. Documenté dans `CLAUDE.md`.
- **G6/F6.2.4** : `normalize_cast_settings` (ids DMR trimés +
  grâces entières) appelée par `PUT /api/config` et `PUT /api/cast`
  à l'écriture, et en tête de `sanitize_cast_settings` à la lecture
  (la valeur trimée est stockée, plus la brute que vibecast
  refusait au lancement).
- **G7/F6.2.5** : le hook volume met à jour `config.volume` en
  mémoire et envoie `ConfigChanged` **immédiatement** à chaque
  valeur ; seule la persistance disque reste regroupée (2 s) — la
  boucle de réapplication au boot et l'IHM ne voient plus une
  valeur périmée pendant la fenêtre.
- **G8/F6.2.6** : `warm_up_release` et `play_recorder` sont
  `#[cfg(test)]` (champs, init, branches) ; plus de verrou de seam
  pris en production à chaque `load`. Le `test_launcher` du lecteur
  et le nouvel `install_hook` suivent le même schéma. Décision
  mainteneur : `#[cfg(test)]`, pas d'injection constructeur.

Tests : `update_decision_couvre_tous_les_cas`,
`resolve_in_path_trouve_le_premier_repertoire`,
`same_path_compare_les_chaines`,
`chemin_personnalise_jamais_telecharge_ni_reecrit`,
`anti_boucle_note_persistante_pas_dans_last_error`,
`une_seule_tentative_dauto_mise_a_jour` (binaire factice
`fake_executable`, aucun accès au vrai `~/.local/bin`),
`put_config_trimme_les_ids_dmr`, `cast_settings_trimme_les_ids_dmr`,
`volume_applique_immediatement_persiste_plus_tard`.

## §30ter. Sprint F6.3 — documentation (G5)

- **G5a** : `install/vibecast/README.md` — la vérification (snippet +
  workflow) porte sur `patches-v2/`, la série de production ;
  `patches/` est l'archive des releases ≤ dmr14, **plus vérifiée en
  CI** (décision mainteneur F6.3.2).
- **G5b** : en-tête de `.github/workflows/vibecast-series.yml` corrigé
  (`patches-v2/`, archive non vérifiée).
- **G5c** : `patches-v2/README.md` — dmr15 **est publié** (build
  piondes 0.7.21, workflow `vibecast.yml`) ; précision honnête : la
  validation terrain de CAST_PLAN §29 a porté sur la build dmr14 de
  l'ancienne série, la conclusion vaut par l'arbre identique à
  l'octet près.
- **G5d** : §29 corrigé — la bascule vers `patches-v2/` (commit
  `29e0dd4`) y est consignée avec la release dmr15.
- **G5e** : sans objet — CAST_PLAN citait déjà `PUT /api/cast`, qui
  est la route réelle (`api/cast.rs` : `PUT /api/cast` =
  `cast_settings`) ; le constat G5e du plan F6 reposait sur une
  route erronée (`POST /api/cast/settings`).
- **G5g** : le bloc de doc « Une session de pont » orphelin au-dessus
  de `WARM_UP_TIMEOUT` est retourné à `bridge_session` (sa cible
  réelle).
- **F6.3.6** : `plans/CAST_REVIEW_FIXES_PLAN.md` — cases F0-F5
  cochées, F2.7 « refusé (décision mainteneur) », F5.5 « en attente
  d'accord », renvoi vers `plans/CAST_F6_PLAN.md` et cette section.

## §31. Régression 0.7.22 : LOAD_FAILED (F6.1.6) — constat, A/B, correctif (1er janv.)

**Symptôme** (mainteneur, YTM uniquement, « parfois ») : la piste va
directement à sa fin puis s'arrête ; rechargement de la même piste
sans son ; piste suivante manuelle OK. Pas reproduit avec Radio
France/podcasts. Impression (non confirmée) d'une corrélation avec
le profil choisi (« speaker » vs primaire) — impossible côté
piondes/vibecast : l'alias publie le même device id, mêmes
capacités, même certificat (patch 0017) ; si l'effet existe, il
est côté app.

**Diff comportemental exact 0.7.21 → 0.7.22** (chemin de lecture,
hors tests) : (1) verrou de lancement dans `CastPlayer::play`
(F6.1.3) ; (2) re-test de génération post-`play()` avec retour
anticipé (F6.1.3) ; (3) rapport `error LOAD_FAILED` au sender sur
échec de lancement (F6.1.6). Les branches IDLE/eof de
`report_tick`, le parking pause/seek et le stop-au-préchauffage
sont identiques entre les deux versions.

**A/B terrain** (vibecast 0.2.2-dmr15 partout) :
- Cuisine .38 : 0.7.21 → aucun problème ; 0.7.22 → bug.
- Salon (moodesalon) : build 0.7.22 **sans F6.1.6** (branche
  `diag/cast-no-loadfailed`, sha256 3d3080fba0144445…) → « tout se
  passe bien » (mainteneur).
- Verdict : F6.1.6 est la cause.

**Mécanisme** : tout échec de `play()` — même transitoire (socket
IPC > 5 s, URL googlevideo refusée) — partait en LOAD_FAILED ; YTM
marque la piste finie et l'expérience casse. Avant F6, l'échec
était silencieux (clear_session seule) et le sender gardait son
état.

**Correctif** (PR « retirer le rapport LOAD_FAILED ») : retour au
comportement silencieux — échec journalisé en WARN, session
libérée, rien d'envoyé au sender. G3 (PLAYING éternel si mpv ne
démarre pas) redevient une limite assumée ; toute reprise doit
éviter d'émettre un `error` sur un échec possiblement transitoire.

**Leçon** : les correctifs d'un plan de revue peuvent créer des
régressions de protocole invisibles aux tests (le pont mocké ne
voit pas comment un sender réel réagit à un message légal) —
valider sur le terrain avant release, et privilégier le silence
sur les erreurs dont la permanence n'est pas prouvée.

## §32. Grayjay : pause/stop ignorés — `mediaSessionId` en chaîne (1er janv., dmr15)

**Symptôme** (Cuisine .38, 0.7.21, vibecast dmr15) : cast depuis
GrayJay — le son marche (load OK), mais pause/play/stop/seek sans
effet. YTM, Podcast Addict et Radio France fonctionnent.

**Preuve** (trace RUST_LOG=trace, payloads Cast journalisés) :
GrayJay envoie sur `urn:x-cast:com.google.cast.media` :
- `{"type":"PAUSE","mediaSessionId":"2","requestId":37}` — id en **chaîne** ;
- `{"type":"STOP","mediaSessionId":"4",...}` — id en chaîne ;
- `{"type":"GET_STATUS","mediaSessionId":2,...}` — id en **nombre**.

vibecast (`hub.rs::handle_media`) désérialise via
`serde_json::from_value::<MediaRequest>` ; les requêtes de
transport (`Play/Pause/Seek/MediaStop/MediaSetVolume/QueueUpdate`)
déclarent `media_session_id: i64` — l'échec produit une réponse
« Invalid media request » et **jette la commande**. GrayJay ignore
cette réponse : rien ne se passe. Le LOAD n'a pas de
`mediaSessionId` → il passe ; d'où « son OK, transport KO ».

**Correctif** : patch `0020-dmr-mediasession-string` (série v2) —
désérialiseurs `string_or_i64` / `string_or_opt_i64` sur les 7
champs `media_session_id` des requêtes entrantes (nombre, chaîne
numérique, null) ; chaîne non numérique toujours refusée. Tests :
transport en chaîne/nombre, optionnels chaîne/null, refus « abc ».
Série 0001→0020 vérifiée sur clone vierge du tag v0.2.2 ;
`cargo test --workspace` : 318 tests verts.

Déploiement : release vibecast `0.2.2-dmr16` (accord mainteneur
requis), puis bump `VIBECAST_VERSION` + empreintes côté piondes.
Candidat évident à une remontée amont — tolérance générique et
sans risque pour les senders conformes.

**Volume (suite du §32, même session de test)** : après le
correctif 0020 (pause/stop OK), le curseur de volume GrayJay
restait sans effet. Trace : SET_VOLUME sur le namespace receiver —
`{"volume":{"level":0.472,"muted":null},"requestId":45}` — puis
**rien** : ni forward au pont, ni RECEIVER_STATUS. Cause :
`Patch<T>` (vibecast) rejette le `null` explicite par conception
(« an explicit JSON null is rejected »), et GrayJay sérialise
`muted` à `null`. Toute la `SetVolumeRequest` échouait — receiver
**et** média (même `VolumeUpdate`). Correctif : patch
`0021-dmr-volume-null-tolerant` — helper `patch::nullable` (null →
`Missing`, valeur du mauvais type toujours refusée) sur les 4
champs de `VolumeUpdate` ; le test amont
`set_volume_rejects_explicit_null_for_non_nullable_field` est
retourné en `set_volume_treats_explicit_null_as_omitted`.
Workspace patché (0001-0021) : 320 tests verts, clippy 0, fmt OK ;
série vérifiée sur clone vierge.
## §33. GrayJay : scrub rapide fige le flux — debounce des seeks + watchdog de gel (1er janv.)

**Symptôme** (Cuisine .38, dmr16) : après un scrub rapide dans
GrayJay, la lecture se fige — position gelée à ~2043/4901, état
« PLAYING », sans erreur, indéfiniment.

**Preuve** (trace) : le scrub = **une rafale de ~30 SEEK** (un par
image de drag, 213 s → 2048 s), tous bien transmis (correctif 0020).
Chaque seek force mpv à re-demander les segments DASH au
mini-serveur HTTP de GrayJay (`192.168.1.76:40569`) — le proxy de
l'app sature et ne répond plus ; mpv bufferise à l'infini en
« PLAYING ». Le sender attend pour toujours.

**Correctifs côté piondes** (le proxy de l'app n'est pas sous notre
contrôle) :
- **S-debounce** : les seeks directs (lecture en cours) sont
  regroupés — seul le dernier part à mpv après 500 ms d'accalmie,
  gardé par génération (un seek d'une piste remplacée
  entre-temps ne s'applique pas à la nouvelle). Les seeks pendant
  un lancement en vol restent mémorisés (le dernier gagne) sans
  délai.
- **S-stall (watchdog)** : position figée ≥ 15 s en lecture (mpv
  vivant, pas en pause, pas eof, pas de lancement en vol) →
  relance de mpv sur le même flux (URL + en-têtes stockés à
  chaque `load`) à la position figée ; au plus 3 relances
  consécutives sans progression, compteur remis à zéro dès que la
  position avance. Échec de relance silencieux (leçon §31 :
  jamais d'`error` au sender sur un échec possiblement
  transitoire).

Tests : rafale de 50 seeks → 1 seul au lecteur ; parking pendant
fenêtre ; seek périmé non appliqué ; StallTracker pur (échéance,
budget, remise à zéro, pause). 369 tests verts, clippy 0, fmt OK.

## §34. Salon : seek qui gèle + watchdog en boucle — diagnostic et correctif budget (1er janv., 0.7.23)

**Symptôme** (Salon .180, 0.7.23, vibecast dmr16) : après un seek GrayJay
(YTM audio, « Ben Mazué — Seul en scène », 81 min), la lecture se fige à
la position cible (1562 s) en « PLAYING » — et mpv est relancé sans fin
(compteur de sockets .8 → .14 en ~10 min, une relance toutes les ~20 s).

**Chaîne complète établie sur le terrain** :
- vibecast sert à mpv un MPD **statique** (proxy de manifest du runtime)
  dont les `BaseURL` pointent **directement** vers le mini-serveur HTTP
  du téléphone GrayJay (`192.168.1.76:40569`) : fichier audio + fichier
  vidéo (adaptation sets audio **et** vidéo, mpv 0.40 via le demuxer
  `dash` de FFmpeg 7.1).
- le proxy du téléphone sert **vite** les plages d'octets déjà en cache
  (tests `Range` bornés : 206 en 0,3 s), mais **au compte-gouttes**
  (~32 Ko/s) les plages non cachées (`Range` ouvert : 475 Ko en 15 s) et
  renvoie parfois des **502** et des fichiers tronqués (« partial
  file ») — comportement **identique depuis les deux Pi** (mesuré).
- après un seek loin de la zone écoutée, mpv doit tirer l'audio **et**
  la vidéo (~1-2 Mbps) à la nouvelle position : le compte-gouttes ne
  remplit jamais le demuxer vidéo → `core-idle=true`, position figée,
  aucun log. Ce n'est **pas spécifique au Salon** : la validation du
  .38 portait sur des seeks dans la zone déjà en cache du proxy.

**Bug piondes (le nôtre)** : `StallTracker::observe` remettait
`relaunches` à zéro dès que `last_position != position` — y compris
quand la position passe à `None` pendant que mpv redémarre ( IPC pas
encore connecté). Chaque relance offrait donc un budget neuf → **boucle
infinie** de kill/relance toutes les ~20 s, au lieu de 3 essais.

**Correctif** : une position `None` ne touche plus l'état du tracker
(retour immédiat, ni `last_position` ni budget modifiés). Le budget ne
se remet à zéro que sur une progression réelle (position `Some`
différente). Test `stall_tracker_budget_survit_au_redemarrage_du_lecteur`
(échoue avant, passe après).

**Limites assumées** : quand le proxy du sender ne peut pas servir la
zone du seek, aucune relance côté Pi n'y change rien — le watchdog
essaie 3 fois puis s'arrête (silence au sender, leçon §31). Piste
d'amélioration possible (décision mainteneur) : réécrire le MPD pour
n'exposer que l'adaptation set audio (PiOndes ne diffuse jamais la
vidéo) — l'audio seul (~50-100 kbps) tient dans le débit du
compte-gouttes et le seek redeviendrait jouable.
## §35. MPD audio seul (option A) — implémentation et leçon whitelist lavf (1er janv.)

Suit §34 : la piste « ne pas exposer la vidéo au demuxer DASH » a été
validée par le mainteneur. PiOndes réécrit lui-même les manifests DASH.

**Module `server/src/sources/cast/manifest.rs`** :
- ne touche QUE les URL dont le chemin finit par `.mpd` (le proxy
  vibecast sert `…/manifest/<uuid>/m0.mpd?v=N`) ; radio, googlevideo,
  fichiers directs : aucun changement de comportement ;
- télécharge le manifest avec les mêmes en-têtes que mpv, délais
  bornés (connexion 3 s, total 8 s) — le lancement n'est jamais
  bloqué par un confort ;
- retire les adaptation sets **vidéo** du texte par plages d'octets
  (`roxmltree::Node::range`) : le reste du document est préservé à
  l'octet près ; détecte la vidéo par `mimeType`/`contentType` du set
  ou à défaut de la première représentation ;
- périmètre sûr uniquement : MPD `type="static"` (le live est
  intouchable), XML valide, et toutes les URLs restantes absolues —
  sinon repli silencieux sur l'URL d'origine (jamais d'erreur au
  sender, leçon §31).

**Leçon terrain — whitelist de protocoles lavf** : la première
implémentation servait le MPD réécrit comme **fichier local** à mpv.
Reproduit sur le Salon : lavf blanchiste les sous-protocoles du
demuxer DASH selon le schéma de l'entrée — `file,crypto,data` pour un
fichier — et refuse `http(s)` pour les segments :

    [ffmpeg] https: Protocol 'https' not on whitelist 'file,crypto,data'!
    [ffmpeg/demuxer] dash: Error when loading first fragment of playlist

L'option mpv `--demuxer-lavf-o=protocol_whitelist=…` ne passe pas
(virgules = séparateur de la liste d'options, échappement `%n%`
refusé). **Le MPD réécrit est donc servi par l'API de PiOndes** :
`GET /api/cast/manifest/<token>.mpd` (route interne, jeton aléatoire
128 bits issu de `/dev/urandom`, 404 dès que le flux courant change
ou que la session cesse — le manifest contient des URLs signées).
mpv joue `http://127.0.0.1:<http_port>/api/cast/manifest/<token>.mpd`
: l'entrée `http://` ouvre la whitelist http(s) pour les segments,
exactement comme le manifest de vibecast aujourd'hui.

**Branchement (`mod.rs`)** : dans la tâche de `load`, après la garde
de génération et avant `play()` — la garde est **re-testée après le
téléchargement** ; la session (`media_url` + `manifest_rewrite`) n'est
touchée que si la génération est toujours la sienne. Le manifest est
remplacé au `load` suivant, vidé par `clear_session`. Le watchdog de
gel relance naturellement sur l'URL servie.

**Effet attendu (à valider terrain)** : le demuxer DASH de mpv ne
tirant plus que l'audio (~50-100 kbps, sous le compte-gouttes mesuré
~250 kbps du proxy GrayJay), un seek hors zone cachée redevient
jouable ; et 10-20× moins de trafic demandé au mini-serveur du
téléphone.

**Tests** (383 verts) : strip_video (retrait du set vidéo, audio
intact, document re-parsable ; audio seul = rien à faire ; XML
invalide ; dynamic refusé ; URLs relatives refusées ; vidéo détectée
via la représentation) ; bout en bout sur serveur HTTP de boucle
locale (téléchargement, réécriture, URL servie + jeton hexadécimal
128 bits ; 404 = repli silencieux) ; chemin complet de `load` (mpv
reçoit l'URL de l'API, session pointée dessus, `clear_session` cesse
de servir, média non-MPD intouché, deux loads = ancien jeton 404) ;
route API (404 sans manifest courant).

## §36. Cause racine des seeks gelés : demuxer DASH non cherchable — contournement par fichier audio direct (1er janv.)

Validation 0.7.23+mpdaudio sur le Salon : la réécriture fonctionnait
(mpv jouait bien l'URL servie par l'API, manifest audio seul confirmé
servi) mais le seek gelait encore à 1857 s, mpv `core-idle` et
`cache-speed` à ~500 o/s. Trace ffmpeg (`--msg-level=ffmpeg=trace`)
décisive :

    [ffmpeg/demuxer] dash: DASH seek pos[1857000ms]
    [ffmpeg/demuxer] mov...: root atom offset 0x1c83855: partial file
    [ffmpeg] AVIOContext: Statistics: 1277952 bytes read, 0 seeks

**Le demuxer DASH de FFmpeg (7.1) ouvre le média dans un sous-flux NON
cherchable** : le « seek » à 1857 s ne peut pas sauter à 29,8 Mo (≈0
seek effectué), le mov demuxer lit séquentiellement, la connexion
ouverte du proxy du téléphone coule au compte-gouttes, et il meurt en
« partial file ». C'est la cause de fond de TOUS les gels de seek
depuis §33 — indépendante de la bande vidéo (elle a juste aggravé le
débit), et du Pi.

**Mesures** : le proxy du téléphone (GrayJay) sert toute plage **bornée**
vite (100 Ko en 0,2 s, même à 60 Mo) ; seule la lecture **ouverte**
coule (~32 Ko/s, parfois 500 o/s). Un fichier joué directement est
cherchable nativement en http (plages natives) : test manuel décisif
sur le Salon — `mpv --start=1857 <URL audio>` joue en temps réel
(time-pos 1867,8 → 1882,8 mesuré).

**Correctif** : quand le manifest (réécrit audio seul, ou audio seul
d'origine) se réduit à **un fichier unique** — un seul Period, un seul
adaptation set, une seule représentation, `BaseURL` absolue, aucun
`SegmentTemplate`/`SegmentList`, la disposition « on-demand » du DMR —
le manifest ne sert à rien : mpv reçoit **l'URL du fichier audio
directement** (`Rewritten::Direct`), contournant le demuxer DASH.
Sinon (plusieurs représentations, templates) : le manifest réécrit
reste servi par l'API (chemin `Rewritten::Manifest`, §35) ; sinon
repli silencieux sur l'URL d'origine.

**Effet** : seek éloigné jouable (fichier cherchable), 10-20× moins de
trafic tiré du proxy du téléphone, et le watchdog de gel (§34) devient
rarement nécessaire. Le chemin `Manifest` garde sa limite de seek —
documentée, assumée (rare : échelle de débits audio en Cast).

**Tests** (387 verts) : `single_audio_file` (mono-fichier exigé ;
2 représentations / 2 sets → aucun contournement) ; `Rewritten::Direct`
sur manifest mono-fichier (avec et sans vidéo à stripper) ;
`Rewritten::Manifest` sur échelle de débits ; chemin complet de `load`
pour les deux étages ; serveur HTTP de boucle locale ; route API 404.
