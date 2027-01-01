# UPnP Spike — cahier des charges réel (sprint U0)

Livrable du sprint U0 de `plans/UPNP_PLAN.md`. Produit par le stub
`spike/upnp-stub.py` (branche `spike/upnp-stub`, jamais fusionnée) :
MediaRenderer simulé, SSDP + HTTP + SOAP + GENA, journalisation
exhaustive (`/tmp/upnp-spike.log`, 2 729 lignes, 159 actions SOAP).
Auto-test scripté (`spike/upnp/control_point.py`) + deux clients réels
pilotés à la main le 1er janvier : **BubbleUPnP** (Android 16,
Fairphone FP4, 192.168.1.76) et **gupnp-av-cp** (GUPnP/1.6.9, exécuté
sur le poste de travail). Windows « Caster sur un appareil » et un 4ᵉ
client restent à tester (compléments bienvenus, le stub tourne encore).

## 1. Tableau client × action

| Action | BubbleUPnP | gupnp-av-cp | CP scripté |
|---|---|---|---|
| M-SEARCH `MediaRenderer:1` | oui (×4) | oui (×15) | oui |
| M-SEARCH autres ST | `ZonePlayer:1` (Sonos, ×6), DIAL toutes les ~10 s (bruit de fond) | `MediaServer:1` (×12) | — |
| GET desc.xml | oui (×2 par session) | oui | oui |
| SCPD | non | non | oui (par test) |
| `cm/GetProtocolInfo` | non | oui | oui |
| `avt/SetAVTransportURI` | **oui** (×5) | non | oui |
| `avt/Play` | **oui** (×5, même seconde que Set) | non | oui |
| `avt/Pause` | non testé | non | oui |
| `avt/Seek` | non testé | non | oui (REL_TIME) |
| `avt/Stop` | oui (×1, fin de session) | non | oui |
| `avt/GetPositionInfo` | **polling 2 s** | ×6 | oui |
| `avt/GetMediaInfo` | **polling 2 s** | ×6 | oui |
| `avt/GetTransportInfo` | **polling 2 s** | ×6 | oui |
| `avt/GetCurrentTransportActions` | non | non | oui |
| `avt/SetNextAVTransportURI` | **jamais** | **jamais** | non |
| `avt/Next`/`Previous` | jamais | jamais | non |
| `rc/GetVolume` | **polling 2 s** | ×6 | oui |
| `rc/SetVolume` | **oui** (curseur de l'app → RenderingControl) | non | oui |
| `rc/GetMute`/`SetMute` | non | non | oui |
| SUBSCRIBE GENA | **jamais** (pur polling) | **oui** (avt + rc, événement initial consommé) | oui |
| Renouvellement GENA | — | **oui** (SUBSCRIBE avec SID, sans CALLBACK, ~10 min) | non |
| `listPresets`, ConnectionInfo | non | non | non |

## 2. Exigences réelles relevées

**BubbleUPnP** (client principal cible) :

- **Proxifie le média lui-même** : l'URI envoyée au renderer est
  `http://<téléphone>:<port>/<uuid>/live.wav` — un mini-serveur HTTP
  **sur le téléphone** (même patron que GrayJay en Cast, cf.
  CAST_PLAN §34-36 : enceinte fragile, débit limité, plages bornées
  rapides / lecture ouverte au compte-gouttes). Le renderer ne voit
  jamais l'URL d'origine.
- **Polling état par SOAP toutes les 2 s exactement**, le carré
  `GetVolume` + `GetPositionInfo` + `GetMediaInfo` + `GetTransportInfo`
  — même avec GENA disponible (il ne s'abonne pas). Ces quatre actions
  doivent être **bon marché et cohérentes entre elles** (l'état doit
  être lu sur le lecteur, pas sur une variable).
- `SetAVTransportURI` puis `Play` **dans la même seconde** — confirme
  la leçon G2 : un seul verrou de lancement, la génération protège le
  reste.
- DIDL-Lite complet et **simple échappé** (une fois) :
  `dc:title`, `dc:creator`, `upnp:albumArtURI` (URL absolue sur son
  propre proxy), `upnp:class object.item.audioItem.audioBroadcast`,
  `res@protocolInfo http-get:*:audio/wav:*`. Aucune de nos réponses
  n'a eu besoin de métadonnées structurées pour fonctionner.
- Volume : **via RenderingControl** (SetVolume 69, 70 observés) ;
  le curseur de l'app suit le GetVolume retourné.
- Découverte : NOTIFY alive suffisent (il n'a émis que 4 M-SEARCH
  MediaRenderer sur ~4 min) — l'annonce périodique est le canal
  principal, `alive` toutes les 30 s est confortable.

**gupnp-av-cp** (référence « bonne conduite » UPnP) :

- S'abonne à GENA (avt + rc), consomme l'**événement initial**,
  **renouvelle** son abonnement par `SUBSCRIBE` avec `SID` **sans**
  `CALLBACK`/`NT` (renouvellement) — forme à implémenter
  correctement en U3.
- Callbacks en `http://127.0.0.1:<port>/ServiceProxyN` car il tournait
  sur la même machine que le stub : la règle de sécurité U3
  (« l'hôte du callback = adresse du pair ») doit **accepter le
  loopback quand le pair est la machine du renderer**, sinon ce
  client serait rejeté sur un déploiement local.
- Peu d'actions : inspection (GetProtocolInfo, GetTransportInfo,
  GetMediaInfo, GetVolume) — pas de lecture pendant la session.

**Bruit de fond SSDP** : M-SEARCH `urn:dial-multiscreen-org:service:dial:1`
toutes les ~10 s depuis le téléphone (et un autre appareil
192.168.1.126), recherches `ZonePlayer:1`, `MediaServer:1` — le
renderer doit n'ajouter une réponse **que pour ses propres ST**, sinon
il pollue (le service SSDP partagé U1.1 dispatch par annonceur).

## 3. Conséquences pour U2/U3

1. **U2 minimal suffit pour BubbleUPnP sans eventing** : il ne
   s'abonne pas. U2 doit répondre proprement 501 à SUBSCRIBE (prévu).
   L'eventing GENA (U3) sert à gupnp-av-cp et aux clients soigneux.
2. Les quatre actions pollies 2 Hz doivent retourner un état **lu sur
   le lecteur** (leçon G1/G3 de Cast) : jamais « PLAYING » sans mpv
   vivant, cohérence GetTransportInfo/GetPositionInfo/GetMediaInfo.
3. `SetNextAVTransportURI` **non implémenté** (aucun client ne l'a
   appelé — décision D4 : **reporté**, à revisiter si un futur client
   l'exige). `Next`/`Previous` : erreur SOAP 711 comme prévu.
4. Le média arrive d'un **proxy HTTP fragile sur le téléphone** :
   réutiliser les acquis Cast — lecteur mpv direct sur l'URL (fichier
   cherchable nativement), PAS de réécriture de manifest nécessaire
   (l'URI UPnP est un fichier direct, pas un manifest DASH), et le
   watchdog de gel n'est pas nécessaire ici (pas de session Cast, mais
   la supervision ProcessSupervisor doit relancer mpv proprement).
   Le timeout réseau de mpv s'applique tel quel.
5. Sécurité U2 confirmée : schéma http/https seul, refus localhost —
   **attention** : l'URI BubbleUPnP est bien LAN (téléphone), rien ne
   change ; mais la règle D6 doit rester configurable dans sa
   granularité d'origine (aucune exception vue au spike).
6. GENA en U3 : formes **nouvel abonnement** (CALLBACK+NT),
   **renouvellement** (SID seul), UNSUBSCRIBE (SID). Callback loopback
   autorisé si le pair est la machine du renderer.
7. MX : le respect du délai aléatoire ≤ MX fonctionne (réponses
   entre 0 et 1 s) ; à conserver dans le service partagé (U1.1).

## 4. Pièges rencontrés (à ne pas reproduire)

- **Renouvellement GENA refusé par erreur** : le stub exigeait
  CALLBACK pour tout SUBSCRIBE — un renouvellement (SID sans
  CALLBACK) a été rejeté 412. En U3, distinguer les trois formes.
- **HTTP/1.1 keep-alive vs lecture jusqu'à EOF** : le CP scripté
  bloquait en lisant la réponse SUBSCRIBE jusqu'à EOF (le serveur
  garde la connexion). Lire en-tête par en-tête.
- **Perte de buffer** : recréer `makefile("rb")` à chaque ligne
  perdait le buffer entre lignes (données avalées). Un seul lecteur.
- **Verrou non réentrant** (Python `threading.Lock` sous verrou,
  calcul de position) — même classe de bug que le test Rust F6
  (CAST_PLAN §34) : les verrous de comptage ne sont pas réentrants,
  dans les deux langues.
- **Debian mappe le hostname sur 127.0.1.1** : la détection d'IP LAN
  par `gethostbyname_ex` rend 127.0.0.1 — utiliser un socket UDP
  « connecté » (le `detect_lan_ip` de FSAPI gère déjà ce cas en
  Rust, cf. E9/U1.1).
- Le stub reçoit ses propres NOTIFY (socket multicast jointe au
  groupe) — ignoré, cosmetique.

## 5. Reste à tester (le stub tourne toujours)

- **Windows « Caster sur un appareil »** : quelle URI envoie-t-il pour
  un fichier local ? (question ouverte du plan).
- BubbleUPnP : **pause/reprise et seek** sur un fichier avec durée
  (le fichier de test du stub dure 30 s) ; réaction aux erreurs.
- Un 4ᵉ client si possible (Audirvana, foobar2000).
- Flux infini (`/radio.wav`) : comportement de GetPositionInfo quand
  `TrackDuration` vaut `00:00:00` côté client.

Compléter le tableau §1 au fil des tests ; les conclusions §3
(1-7) restent la base du cahier des charges de U2/U3.
