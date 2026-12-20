# Spike UNDOK/FSAPI — serveur factice

Spike de faisabilité (branche `spike/undok-fsapi`) : rendre le serveur
PiOndes contrôlable par l'app Android **UNDOK** (Frontier Silicon,
`com.frontier_silicon.fdock2`), qui pilote les SmartRadios et enceintes
compatibles via le protocole propriétaire **FSAPI**.

## VERDICT : FAISABLE — protocole validé de bout en bout (8 déc. 2025)

UNDOK accepte le stub comme une radio : identification, connexion
(CREATE_SESSION + GET_NOTIFIES), enregistrement du téléphone
(SET controllerName « FP4 »), état (GET_MULTIPLE) et interactions (SET,
presets). Le cahier des charges complet ci-dessous est le fruit des
captures successives de l'app réelle.

## Objectif

UNDOK est fermée et FSAPI n'est documenté nulle part officiellement. Le
risque du projet n'est pas le protocole (connu côté clients open source :
Home Assistant `frontier_silicon` + lib `afsapi`, `node-fsapi`), mais ce
que l'app exige *en plus* (appairage, clés non documentées, vérifications).

Ce stub répond des XML plausibles et **journalise chaque requête**
(`undok-stub.log`) : en pointant UNDOK dessus, on capture le protocole
réel avant de s'engager dans l'implémentation complète côté serveur
PiOndes.

## Ce qu'on sait déjà (vérifié via Home Assistant / afsapi 1.0.3)

- **Découverte** : SSDP (mDNS n'est pas utilisé), `M-SEARCH` avec
  `ST: urn:schemas-frontier-silicon-com:undok:fsapi:1` (second URN
  « invalid:fsapi:1 »), header custom `SPEAKER-NAME`.
- **Descripteur** : `GET http://<ip>:<port>/device` → XML contenant
  `<webfsapi>http://<ip>:<port>/fsapi</webfsapi>`.

## Capture UNDOK réelle (1re session, 8 déc. 2025) — faits confirmés

## Cahier des charges complet (session validée, 8 déc. 2025)

**Séquence de mise en place** :
1. `GET /dd.xml` — 404 accepté (pas de pile UPnP) ; une réponse valide
   déclarant un MediaRenderer générique détourne l'app (elle s'arrête) ;
2. Identification (8 GET ×4 tentatives chacune, l'app re-boucle tant
   qu'elle n'est pas satisfaite) : `sys.info.netRemoteVendorId` (u32),
   `sys.info.dmruuid`, `sys.info.friendlyName`, `sys.info.serialNumber`,
   `sys.info.modelName`, `sys.info.version`, `multiroom.caps.
   protocolVersion` (u32), `sys.caps.fsdca` (u32 0 toléré), puis
   `LIST_GET_NEXT/sys.caps.validModes/-1?maxItems=20` — **avec
   `<listend/>`** : sans lui, l'app rejette et re-boucle (cause du blocage
   le plus long) ;
3. `GET /fsapi/CREATE_SESSION?pin=…` → `<sessionId>` (le sid sert aux
   GET_NOTIFIES ; le `?pin=` accompagne toutes les requêtes) ;
4. Enregistrement du téléphone : `SET/sys.info.controllerName` (nom du
   téléphone, ex. « FP4 »), `SET/sys.net.keepConnected=1`,
   `SET/sys.cfg.irAutoPlayFlag=0` ;
5. Régime établi : `GET_NOTIFIES?pin&sid` en long-polling (le stub
   répond immédiatement → 1300+ requêtes ; un vrai serveur tient la
   connexion ouverte puis renvoie `FS_TIMEOUT`, cf. FSAPI.md) et
   `GET_MULTIPLE?pin&node=…&node=…` pour l'état.

**Nœuds de l'état** (GET_MULTIPLE) : `sys.power`, `sys.mode`,
`play.info.name/text/artist/album/graphicUri/duration`,
`play.position`, `play.status`, `play.errorStr`, `play.repeat`,
`play.shuffle`, `play.shuffleStatus`, `sys.audio.volume`,
`sys.audio.mute`, `sys.caps.volumeSteps`,
`multiroom.caps.maxClients`, `avs.hastoken`, `cast.appName`,
`cast.tos`, `sys.ipod.dockStatus`. GET isolés : `nav.caps`,
`play.caps`, `multiroom.caps.protocolVersion`. Listes :
`sys.caps.validModes`, `sys.caps.eqPresets`.

**Interactions observées** (SET) : `sys.info.controllerName`,
`sys.net.keepConnected`, `sys.cfg.irAutoPlayFlag`,
`nav.preset.delete`. À prévoir pour l'implémentation : `sys.power`,
`sys.mode`, `sys.audio.volume`, `sys.audio.mute`, `play.control`,
`nav.state` + `nav.action.*` (navigation des favoris/stations, cf.
les clients open source).

**Points durs résolus empiriquement** (à ne pas perdre) :
- port 80 obligatoire (l'app ne connaît que l'IP) ;
- toutes les réponses ont pour root `<fsapiResponse>` ;
- items de listes : champs nommés (`validModes` → id/selectable/
  label/streamable/modetype avec id courts IR/Spotify/DAB/MP/FM ;
  presets/nav → champ `name`) ;
- `<listend/>` obligatoire en fin de page de liste atteignant la fin ;
- pas de `CREATE_SESSION` pendant l'identification (pin par requête),
  mais appelé avant le long-polling ;
- codes HTTP : 200 OK / 403 mauvais PIN / 404 sid invalide ou chemin
  inexistant (FSAPI.md) ;
- UA `okhttp/4.10.0`, `Connection: close` à chaque requête.

- **Pas de CREATE_SESSION** : UNDOK authentifie chaque requête avec
  `?pin=1234` directement (pas de sid). `CREATE_SESSION` reste utile
  pour les autres clients (Home Assistant…).
- **Port 80 uniquement** : l'app ne permet de configurer que l'IP.
- **Première requête** : `GET /dd.xml` — descripteur UPnP du device
  (MediaRenderer, `UDN` à garder cohérent avec `netRemote.sys.info.dmruuid`).
- **Clés réclamées à l'identification** :
  `netRemote.sys.info.netRemoteVendorId`, `netRemote.sys.info.dmruuid`,
  `netRemote.sys.info.friendlyName`, `netRemote.sys.info.serialNumber`,
  `netRemote.sys.info.modelName`, `netRemote.sys.info.version`,
  `netRemote.multiroom.caps.protocolVersion`, `netRemote.sys.caps.fsdca`,
  puis `LIST_GET_NEXT/netRemote.sys.caps.validModes/-1?maxItems=20`.
- L'app réessaie chaque clé 3-4 fois en parallèle et recommence le
  cycle tant qu'elle n'est pas satisfaite (valeurs fausses/absentes ?).
- UA : `okhttp/4.10.0`, `Connection: close` sur chaque requête.
- **Valeurs à confirmer par itération** : `netRemoteVendorId` (u32, 1
  pour l'instant), `multiroom.caps.protocolVersion` (2), `fsdca` (0).
- **Format des réponses** (2e itération, corrigé d'après FSAPI.md) :
  toutes les réponses ont pour root `<fsapiResponse>` (y compris les
  listes), les items de `validModes` portent les champs
  `id` (code court : IR/Spotify/DAB/MP/FM), `selectable`, `label`,
  `streamable`, `modetype`. Les listes de presets/nav utilisent le
  champ `name`. `version` suit le format réel des firmwares
  (`ir-mmi-FS2026-…_V2.5.15.…`).
- **Référence précieuse** : `FSAPI.md` (doc leakée, ~40 Ko) dans
  https://github.com/flammy/fsapi — inventaire quasi complet des clés
  netRemote avec exemples réels.
- **Codes HTTP** (FSAPI.md) : 200 = OK ; 403 = mauvais PIN ;
  404 = sid invalide ou chemin inexistant.

## Usage

```sh
cargo build --release
sudo ./target/release/undok-stub [--name PiOndes] [--advertise-ip <ip-lan>]
```

- **Port 80 obligatoire** : UNDOK ne permet de configurer que l'IP, pas
  le port (les radios Frontier servent FSAPI sur 80). Port privilégié :
  lancer en root, ou
  `sudo setcap 'cap_net_bind_service+ep' ./target/release/undok-stub`.
- SSDP sur le port UDP 1900 : répond aux `M-SEARCH` UNDOK et émet des
  `NOTIFY` alive toutes les 30 s — la découverte automatique et la
  configuration manuelle par IP fonctionnent toutes les deux.
- Log complet : stdout + `./undok-stub.log` dans le répertoire courant.
- Les clés inconnues sont répondues `FS_NODE_DOES_NOT_EXIST` en gardant
  une trace `<!-- inconnu: … -->` : le log montre exactement ce que
  l'app demande et manque.

## Procédure de capture

1. Lancer le stub sur une machine du même réseau LAN que le téléphone
   (le Pi convient : `--advertise-ip` = son IP LAN).
2. Sur le téléphone : installer UNDOK (Google Play), ouvrir, lancer un
   scan d'appareils.
3. Si l'app ne découvre pas : vérifier que le multicast SSDP passe
   (isolation client Wi-Fi désactivée, etc.).
4. Explorer l'app (volume, modes, favoris) puis récupérer
   `undok-stub.log` — la séquence des requêtes **est** le cahier des
   charges de l'implémentation.
