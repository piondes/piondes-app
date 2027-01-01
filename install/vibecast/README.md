# Patchs vibecast (série PiOndes)

Le récepteur Google Cast de PiOndes est
[vibecast](https://github.com/emilsvennesson/vibecast) (MIT, Rust pur),
patché pour nos besoins. Le workflow `.github/workflows/vibecast.yml`
clone le tag amont **v0.2.2** puis applique la série
`patches-v2/NNNN-*.patch` **dans l'ordre lexical** (redécoupage
thématique validé : arbre identique à l'octet près à l'ancienne série,
cf. `patches-v2/README.md`). L'ancienne série `patches/` est conservée
en archive (celle des releases dmr14 et antérieures).

## Série v2 (production, dmr15+)

La table complète de correspondance v2 vit dans
`patches-v2/README.md`. Les grandes lignes : 0001-0008 inchangés,
0009-youtube (+= lecture audio directe, User-Agent), 0010-traces
(0010+0011 fusionnés), lot dmr11 éclaté en patchs thématiques
(0011-0014, 0016-0018), 0015-youtube-lounge-volume et
0019-version-build dédiés.

## Série historique (`patches/`, dmr14 et antérieur)

| Patch | Thème |
|---|---|
| `0001-app-dmr` | App Default Media Receiver (`CC1AD845`) : récepteur de repli des apps tierces (Podcast Addict `7A6D1924`, Radio France `0A236DD3`, Home Assistant…). Enregistrement dans la plateforme. |
| `0002-robustesse` | Heartbeat PING côté récepteur, échéances de lecture/écriture, `try_send` bornés (jamais bloquer le hub sur un pair arrêté de lire). *Contient aussi deux hunks mélangés owner/grâce (12, 15 de hub.rs) : try_send et grâce y sont entrelacés dans le patch d'origine.* |
| `0003-file-attente` | File d'attente : `QUEUE_LOAD` garde la file, `QUEUE_UPDATE` (jump), auto-avance sur FINISHED, `QUEUE_GET_ITEM_IDS`, ids de position. |
| `0004-volume-receiver` | `SET_VOLUME` (namespace receiver) miroité dans chaque session et transmis au joueur. |
| `0005-owner-grâce` | Politique owner : une session n'est gardée que par son sender *fort* (connType 0) ; CLOSE immédiat, perte de socket → grâce de reconnexion (`HubConfig::sender_grace`, défaut 10 s). |
| `0006-découverte-mdns` | mDNS : une seule adresse (IPv4 primaire), `cd` = digest du certificat TLS servi, `ca` paramétrable, alias « {nom} speaker » (profil complet). |
| `0007-ports-fixes` | Ports Cast fixes 8009/8008/8443 (à ouvrir sur le LAN). |
| `0008-tls` | `kx_groups` réduit (X25519 + SECP256R1) : les téléphones stock échouent le handshake avec le groupe hybride en tête. |
| `0009-youtube` | Echo du `requestId` dans `mdxSessionStatus` ; id d'app `2DB7CC49` déplacé de Viaplay vers YouTube. |
| `0010-traces-debug` | Traces de protocole (payload Cast en debug, lounge en debug) — à passer en `trace` si remontée upstream. |
| `0011-redaction-logs` | Les payloads Cast et lounge ne se journalisent plus qu'au niveau `trace` (jamais de jeton signé en info/debug). |
| `0012-dmr11` | Lot de durcissement S3 du plan CAST_HARDENING : `redact_url` (jetons masqués dans le log DMR) ; grâce de reconnexion **configurable** (`[receiver]` du config.toml : `sender_grace_secs` défaut 10, `media_grace_secs` défaut 120 pour les apps média/podcast — décision mainteneur), options CLI/env `--sender-grace-secs`/`--media-grace-secs`/`--dmr-app-ids`/`--no-alias` ; ids d'apps DMR **extensibles** (validés 8 hex majuscules, doublons repliés, conflit inter-apps refusé au démarrage) ; alias « speaker » désactivable ; `QueueItem.item_id` **conservés** (QUEUE_GET_ITEM_IDS, currentItemId, QUEUE_UPDATE accepte `currentItemId`) ; `repeatMode` honoré par l'auto-avance (SINGLE rejoue, ALL boucle, ALL_AND_SHUFFLE traité comme ALL) ; mDNS **republié** quand l'IPv4 primaire change (sondage 30 s, unregister+register) ; analyse TLS consignée (rustls choisit par `rank()`, le groupe hybride ne peut pas être un repli — groupes classiques conservés) ; `AppJob::Stop` jamais jeté (abort de la tâche d'app en repli), heartbeat non silencieux sur file pleine. |
| `0013-youtube-audio-direct` | YouTube : lecture audio **directe** (l'URL googlevideo passe au joueur au lieu du flux HLS vidéo complet). |
| `0014-youtube-user-agent` | YouTube : User-Agent de libmpv accepté par googlevideo (403 sinon). |
| `0015-youtube-lounge-volume` | YouTube Music : volume du lounge miroité vers le joueur (le slider du sender pilote le volume PiOndes, décision S2.5). |
| `0016-vibecast-logs-stderr` | Logs vibecast sur **stderr** (stdout est jeté par piondes — `Stdio::null`) : désormais pompés dans le journal du superviseur. |
| `0017-alias-id-primaire` | Alias « speaker » : **même device id** que le profil primaire (GET_DEVICE_INFO répond toujours l'UUID primaire ; un id différent rendait le slider YTM fantôme sur l'alias), service mDNS distinct par suffixe d'instance. |
| `0018-version-build` | `--version` : version de build cuite dans le binaire (env `VIBECAST_BUILD_VERSION` du workflow) — permet à piondes de comparer installé/attendu (auto-update, badge). |

L'ordre 0004 (volume) avant 0005 (owner/grâce) suit l'ordre du fichier
de tests amont, dont le gros append fin de fichier mêlait les deux : il
est scindé en deux hunks recalculés (volume d'abord, grâce ensuite).

## Vérification de la série

La série **de production** `patches-v2/` doit s'appliquer **dans
l'ordre lexical** sur un clone vierge du tag amont — vérifiée
automiquement par le workflow `vibecast-series.yml` à chaque
modification de `install/vibecast/` (sans compiler). Décision
mainteneur (F6.3.2) : l'archive `patches/` n'est **plus vérifiée**
en CI — elle est conservée pour la seule lecture historique des
releases dmr14 et antérieures :

```sh
git clone --branch v0.2.2 --depth 1 \
  https://github.com/emilsvennesson/vibecast.git /tmp/vibecast-series
for p in install/vibecast/patches-v2/*.patch; do
  git -C /tmp/vibecast-series apply "$p" || exit 1
done
```

L'ancien `vibecast-dmr.patch` monolithique a été **supprimé** (décision
mainteneur, F5.1) — il datait d'avant les correctifs 0013-0018 et ne
pouvait plus servir d'arbre de référence. Source de vérité :
`patches-v2/` ; `patches/` est l'archive des releases ≤ dmr14.

## Régénérer / modifier la série

Chaque patch est un `git diff` normal : on peut le rééditer à la main.
Pour un nouveau changement :

1. cloner v0.2.2 vierge, appliquer la série ;
2. faire le changement, `git diff > /tmp/mon-change.patch` ;
3. insérer le patch au bon endroit de la série (renuméroter si besoin :
   l'ordre lexical est l'ordre d'application) ;
4. rejouer la vérification d'équivalence ci-dessus.

## Rebaser sur une nouvelle version amont

1. mettre à jour `upstream_version` du workflow et cloner le nouveau
   tag ;
2. appliquer la série dans l'ordre, `git apply --3way` par patch pour
   voir les conflits un par un ;
3. résoudre, régénérer chaque patch (`git diff` du fichier résolu) ;
4. vérifier l'équivalence avec l'ancien arbre final attendu, faire
   tourner `cargo test --workspace` sur l'arbre patché ;
5. publier via `workflow_dispatch` (nouvelle version `0.2.2-dmrN`),
   puis mettre à jour `VIBECAST_VERSION` **et**
   `VIBECAST_SHA256` côté `server/src/sources/cast/install.rs`
   (empreintes des trois tarballs) dans le même commit.
