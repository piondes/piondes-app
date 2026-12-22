---
name: piondes
description: À charger quand l'utilisateur pilote une enceinte ou radio PiOndes (Raspberry Pi) — volume, lecture en cours, changer de radio ou de source, chanson suivante, réveils, sleep timer, multiroom Snapcast. Invoquable par « /piondes &lt;demande&gt; » (ex. « /piondes augmente le volume dans la cuisine », « /piondes réveille-moi demain à 7h avec FIP dans la chambre »). Plusieurs serveurs MCP piondes peuvent être configurés, un par Pi de la maison : ce skill gère la sélection du bon appareil.
---

# PiOndes — piloter les enceintes de la maison

## Architecture

Le harnais peut avoir **plusieurs serveurs MCP piondes configurés, un par Raspberry Pi** (une enceinte par pièce). Tous exposent les mêmes outils :

| Outil | Rôle |
|---|---|
| `get_device_info` | Identité : nom du Pi + **emplacement dans la maison** |
| `get_playback_status` | Source active, volume, morceau/station en cours, favoris DAB+, favoris radio internet |
| `list_internet_radio_stations` | Toutes les stations radio internet configurées |
| `set_volume` | Volume 0-100 (persisté) |
| `select_source` | Source active : `dab`, `spotify`, `radio`, `bluetooth`, `multiroom` |
| `play_dab_station` | Joue une radio DAB+ (par nom, ou canal + sid) |
| `play_internet_radio` | Joue une radio internet (par nom ou URL) |
| `next_track` | Chanson suivante (Spotify) |
| `snapcast_server` | Démarre/arrête le snapserver local |
| `snapcast_sharing` | Active/coupe le routage du son de ce Pi vers le snapserver (multiroom) |
| `list_alarms` | Réveils programmés, réveil en cours, sleep timer |
| `set_alarm` | Programme/modifie un réveil (station favorite DAB+ ou internet, jours, volume, fade-in) |
| `cancel_alarm` | Supprime un réveil (par id, ou heure + station) |
| `set_sleep_timer` | Coupe la lecture après un délai en minutes (0 annule) |

Identifier les serveurs piondes : ce sont ceux qui exposent `get_device_info` et `get_playback_status`. Le nom du serveur dans le harnais peut être quelconque (ex. `piondes-cuisine`, `piondes-2`) — **la seule source de vérité pour la pièce est `get_device_info`** (champ `location`), pas le nom du serveur.

## Étape 1 — choisir le bon Pi

1. Repérer la pièce dans la demande : mot de lieu (« dans la cuisine », « au salon », « à l'étage », « en bas ») ou contexte de la conversation.
2. **Une pièce est citée** → appeler `get_device_info` sur chaque serveur piondes et prendre celui dont `location` correspond :
   - comparaison souple : minuscules, sans accents, article supprimé (« la cuisine » → « cuisine ») ;
   - synonymes courants : salon/séjour, chambre/chambre à coucher, bureau/atelier, « en bas »/« au rez-de-chaussée » ;
   - si `location` est vide sur un serveur, le signaler à l'utilisateur (à renseigner dans Réglages de piondes).
3. **Aucune pièce citée** :
   - un seul serveur piondes → c'est lui ;
   - plusieurs et la demande est une **question** (« qu'est-ce qui joue ? ») → interroger tous les serveurs et répondre pièce par pièce ;
   - plusieurs et la demande est une **action** → demander laquelle (« laquelle : Salon ou Cuisine ? ») plutôt que deviner.
4. **Demande globale** (« coupe tout », « mets du son partout ») → appliquer l'action sur tous les serveurs piondes, un par un, et résumer par pièce.
5. Ne jamais deviner une pièce : en cas d'échec de correspondance, lister les pièces disponibles (`get_device_info` de chaque serveur) et demander.

## Étape 2 — agir intelligemment

- **« augmente/baisse le volume »** : `get_playback_status` pour lire le volume courant, puis `set_volume` avec ±10 (« un peu » → ±5, « à fond » → 90). Confirmer avec la nouvelle valeur.
- **« mets NRJ / France Inter / une radio »** : chercher d'abord dans `get_playback_status` (favoris DAB+ puis hits du scan), sinon `list_internet_radio_stations`. Jouer avec `play_dab_station` ou `play_internet_radio`. Ne jamais inventer un nom de station : si absente, proposer les plus proches trouvées dans les listes.
- **« qu'est-ce qui joue ? »** : `get_playback_status` → `now_playing` (station DAB+ et son texte DLS, morceau Spotify, flux radio, stream Bluetooth).
- **« chanson suivante »** : `next_track` — uniquement Spotify ; sinon le dire.
- **« mets Spotify / le DAB / la radio / le Bluetooth »** : `select_source` avec la valeur adéquate.
- **Multiroom** : `snapcast_sharing(true)` pousse le son de CE Pi vers le snapserver (toutes les pièces suivent) ; `snapcast_server(true)` démarre le snapserver hébergé par ce Pi. Typiquement : un Pi héberge le snapserver, les autres partagent vers lui.
- **« réveille-moi à 7h avec FIP »** : `set_alarm` avec `time: "07:00"`, la station favorite trouvée via `get_playback_status` (favoris DAB+) ou `list_internet_radio_stations`. Jours acceptés en toute forme (« lundi », « lun », 1, « monday ») ; sans jours = réveil ponctuel. `volume` cible par défaut 30, `fade` (montée douce 60 s) par défaut true. Confirmer avec l'heure, les jours et la station exacte programmée.
- **« réveille-moi demain à 7h »** : `set_alarm` sans `days` (ponctuel, auto-désactivé après déclenchement). « en semaine » → lundi-vendredi.
- **« annule mon réveil »** : `list_alarms` pour voir, puis `cancel_alarm` (id, ou heure + station si non ambigu).
- **« coupe la musique dans 30 minutes »** : `set_sleep_timer` avec `minutes: 30` sur le(s) serveur(s) concerné(s) ; `minutes: 0` annule.
- **Après chaque action** : confirmer en une phrase courte (nouveau volume, station lancée, source changée). Après une lecture radio, mentionner la station exacte jouée.

## Conventions

- Volume : 0-100, jamais au-dessus.
- Les résultats d'outils en erreur (`isError: true`) contiennent un message lisible : le relire, corriger l'argument (souvent le nom exact de la station), rejouer une fois, puis demander à l'utilisateur.
- Agir uniquement sur le serveur choisi — jamais sur les autres Pi sans demande explicite.
- Si un outil échoue parce que le service sous-jacent est absent (welle-cli non installé, pas de Spotify configuré), le dire tel quel : c'est un état du Pi, pas une erreur de l'agent.
