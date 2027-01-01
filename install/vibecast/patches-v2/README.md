# Série v2 — redécoupage thématique (branche de travail, F5.4)

Cette série est le redécoupage thématique de l'ancienne `../patches/`
préparé pour une remontée amont (emilsvennesson/vibecast) : le lot
`0012-dmr11` (y compris ses extensions 0013-0018) y est éclaté en
patchs thématiques. **Elle est la série appliquée par le workflow
`vibecast.yml`** : la première release construite avec elle est
**vibecast 0.2.2-dmr15** (publiée, build piondes 0.7.21) —
`../patches/` est l'archive des releases dmr14 et antérieures.

Précision honnête : la validation terrain (CAST_PLAN §29, Cuisine
.38) a été menée sur la build dmr14 de l'ancienne série — la
conclusion vaut pour cette série parce que l'arbre final est
identique à l'octet près (cf. ci-dessous), pas par une validation
propre à la série v2.

## Vérification (1er janv.)

- Arbre final **identique à l'octet près** à la série de production :
  `git write-tree` = `a89081a77e8376ca070b45856ce54fd7df17f319` pour les
  deux séries sur un clone vierge du tag amont v0.2.2.
- `cargo test --workspace` sur l'arbre patché : 315 tests passés, 0 échec.

## Correspondance

| v2 | Contenu | Origine |
|---|---|---|
| `0001`–`0008` | inchangés | série actuelle |
| `0009-youtube` | + lecture audio directe, User-Agent libmpv | 0013, 0014 fusionnés |
| `0010-traces` | traces de protocole **fusionnées** au niveau `trace` | 0010 + 0011 fusionnés (paire ajout/retrait supprimée) |
| `0011-dmr-stop-heartbeat` | `AppJob::Stop` jamais jeté, heartbeat non silencieux | lot dmr11 |
| `0012-dmr-grace-configurable` | grâces configurables (CLI/env/config) | lot dmr11 |
| `0013-dmr-ids-extensibles` | ids d'apps DMR extensibles, validés au démarrage | lot dmr11 |
| `0014-dmr-file-ids-repeat` | `item_id` conservés, `currentItemId`, `repeatMode` | lot dmr11 |
| `0015-youtube-lounge-volume` | volume lounge → joueur | 0015 (dépend des traces et du lot dmr11 : ne peut pas fusionner dans 0009) |
| `0016-dmr-mdns-alias` | mDNS republié (IP change), `--no-alias`, alias = id primaire | lot dmr11 + 0017 |
| `0017-dmr-traces-redaction` | `redact_url` (jetons masqués), logs sur stderr | lot dmr11 + 0016 |
| `0018-dmr-tls` | analyse TLS consignée | lot dmr11 |
| `0019-version-build` | `--version` | 0018 |
| `0020-dmr-mediasession-string` | `mediaSessionId` accepté en nombre **ou** chaîne numérique dans les requêtes média entrantes (GrayJay l'envoie en chaîne : PAUSE/STOP perdus en « Invalid media request ») | correctif terrain GrayJay (1er janv.) |
| `0021-dmr-volume-null-tolerant` | `null` explicite traité comme champ omis dans `VolumeUpdate` (SET_VOLUME receiver **et** média) — GrayJay envoie `{"level":0.47,"muted":null}` : toute la commande était rejetée | correctif terrain GrayJay (1er janv.) |

## Contraintes d'ordre (leçons de la vérification)

- `0015-youtube-lounge-volume` exige les traces (`0010`) ET les hunks
  hub du lot dmr11 (`0011`-`0014`) dans son contexte — d'où sa
  position, il ne peut pas fusionner dans `0009`.
- La paire 0010/0011 fusionnée ne peut pas s'appliquer après les hunks
  `main.rs` de la grâce configurable (contexte décalé).
