# Patchs vibecast (série PiOndes)

Le récepteur Google Cast de PiOndes est
[vibecast](https://github.com/emilsvennesson/vibecast) (MIT, Rust pur),
patché pour nos besoins. Le workflow `.github/workflows/vibecast.yml`
clone le tag amont **v0.2.2** puis applique la série
`patches/NNNN-*.patch` **dans l'ordre lexical**.

## Série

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

L'ordre 0004 (volume) avant 0005 (owner/grâce) suit l'ordre du fichier
de tests amont, dont le gros append fin de fichier mêlait les deux : il
est scindé en deux hunks recalculés (volume d'abord, grâce ensuite).

## Vérification d'équivalence

La série doit produire l'**arbre final à l'octet près** (hérité de
`vibecast-dmr.patch`, conservé le temps de la validation terrain) :

```sh
git clone --branch v0.2.2 --depth 1 \
  https://github.com/emilsvennesson/vibecast.git /tmp/vibecast-series
for p in install/vibecast/patches/*.patch; do
  git -C /tmp/vibecast-series apply "$p" || exit 1
done
# arbre de référence : appliquer vibecast-dmr.patch à un second clone,
# puis comparer les write-tree — ils doivent être égaux.
```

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
