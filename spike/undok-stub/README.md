# Spike UNDOK/FSAPI — serveur factice

Spike de faisabilité (branche `spike/undok-fsapi`) : rendre le serveur
PiOndes contrôlable par l'app Android **UNDOK** (Frontier Silicon,
`com.frontier_silicon.fdock2`), qui pilote les SmartRadios et enceintes
compatibles via le protocole propriétaire **FSAPI**.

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
- **Session** : `GET /fsapi/CREATE_SESSION?pin=1234` (PIN par défaut 1234)
  → `<sessionId>`.
- **Requêtes** (GET HTTP, tout dans la query string) :
  `GET/netRemote.<node>`, `SET/netRemote.<node>?value=…`,
  `LIST_GET_NEXT/<node>/<index>?maxItems=…`, `GET_NOTIFIES?sid=…`.
- **Réponses XML** : `<fsapiXxxResponse><status>FS_OK</status>…</fsapiXxxResponse>`,
  valeurs typées (`u8`, `u32`, `s16`, `c8_array`…), listes en
  `<item key="n"><field name="…"><u32>…</u32></field></item>`.
- **Clés netRemote** utiles : `sys.power`, `sys.mode`,
  `sys.caps.validModes`, `sys.audio.volume`, `sys.caps.volumeSteps`,
  `sys.info.friendlyName/radioId/version`, `play.status`, `play.control`,
  `play.info.name/artist/album/text`, `nav.state`, `nav.list`,
  `nav.presets`.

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
