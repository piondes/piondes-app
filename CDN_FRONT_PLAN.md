# Front sur CDN (GitHub Pages) + découverte multi-Pi — plan

> Branche : `feat/cdn-front-pwa`. **Mise à jour : l'option CDN est
> écartée** (mixed content : un PWA HTTPS ne peut pas parler à un Pi
> en HTTP — exigeait HTTPS valide + domaine perso, arbitrage négatif
> pour le moment). Le périmètre retenu est la partie réutilisable :
> **découverte des autres piondes + switcher**, implémentée dans
> `discovery.rs` + `/api/devices` + le titre interactif du front.
> Le reste du document reste l'analyse complète de l'option CDN, pour
> le jour où on voudrait la rouvrir.

> Document d'investigation initial ci-dessous.

## Verdict court

**Oui, c'est faisable — à une condition bloquante : chaque Pi doit
servir du HTTPS avec un certificat valide.** Sans cela, le navigateur
interdit toute requête du PWA (servi en HTTPS par le CDN) vers un
serveur local en HTTP : c'est le mixed content, incontournable. Avec
HTTPS valide sur les Pi, tout le reste (registre de serveurs,
switcher, découverte) est du travail normal.

## Contraintes navigateur (ce qui est impossible et pourquoi)

1. **Mixed content** : une page `https://` (GitHub Pages force HTTPS)
   ne peut pas faire de `fetch`/`WebSocket` vers `http://192.168.x.x`.
   Bloqué par tous les navigateurs. Un scan d'IP LAN en HTTP depuis le
   CDN est donc mort-né.
2. **Pas de sockets** : un navigateur ne sait pas faire de SSDP/mDNS
   (UDP multicast). La découverte UNDOK existante (`ssdp.rs`) ne peut
   pas servir le front. Aucun scan réseau brut possible.
3. **Certificat sur IP / `.local` impossible** : aucune AC publique ne
   signe une IP ni un nom `.local`. Le HTTPS local exige des noms de
   domaine (ex. `piondes-salon.home.<domaine-perso>.fr`).
4. **Private Network Access (PNA, Chrome)** : même avec HTTPS valide,
   Chrome restreint (progressivement) les requêtes d'un site *public*
   vers une IP *privée* : le serveur cible doit répondre au preflight
   avec `Access-Control-Allow-Private-Network: true`. Enforcement non
   finalisé (aujourd'hui : warnings), Safari/Firefox moins stricts.
   À traiter dès la couche CORS, à re-surveiller.
5. **WebSocket** : pas soumis au CORS classique, mais le handshake
   doit être accepté cross-origin côté serveur — à valider en spike.

## Options HTTPS (arbitrage nécessaire)

| Option | Principe | Coût |
|---|---|---|
| **A. Domaine perso + DNS-01** (recommandée) | Wildcard `*.home.<domaine>` signé par Let's Encrypt via challenge DNS (aucun port ouvert), certificats poussés sur les Pi, renouvellement automatisé via l'API du registrar | Exige de posséder un domaine ; outillage de renouvellement à écrire |
| B. AC locale type mkcert | Certificats auto-signés importés dans chaque téléphone | Ingérable à l'échelle : ré-import à chaque renouvellement/telefone |
| C. VPN (Tailscale…) | HTTPS + DNS fournis par le VPN | Complexe pour un usage LAN pur ; hors périmètre maison |
| D. Pas de HTTPS | Front embarqué actuel uniquement ; CDN = vitrine | Le PWA CDN ne pilote rien — ne répond pas au besoin |

## Découverte multi-Pi : ce qui est faisable

1. **Registre local (localStorage du PWA)** — le socle. Première
   connexion par « pairing » : l'UI embarquée du Pi (`http://pi:8080`)
   propose « Ouvrir l'app web » → ouvre
   `https://piondes.github.io/app/#/connect?host=<fqdn>&fp=<uuid>`
   (fqdn = nom HTTPS du Pi, fp = uuid serveur — `dmruuid` existe déjà
   pour UNDOK). Le PWA enregistre le serveur et redirige.
2. **mDNS piondes** : chaque Pi annonce `_piondes._tcp` avec TXT
   (nom, `device_location`, port HTTPS, uuid). Mécanique multicast
   similaire à `ssdp.rs` (port 5353) — un Pi sait donc lister les
   autres via une requête mDNS interne.
3. **Endpoint passerelle** : `GET /api/devices` sur n'importe quel Pi
   → énumère les autres Pi du LAN (via mDNS ci-dessus). Le switcher du
   PWA interroge le serveur *courant* pour peupler la liste des pièces ;
   aucun scan depuis le navigateur n'est nécessaire.
4. **Ajout manuel** en secours : saisie d'un FQDN dans le PWA.

## Travail backend (Rust)

- **A. CORS** : origine(s) autorisées configurables (réglages), + en-tête
  `Access-Control-Allow-Private-Network: true` sur les preflights.
  Petit volume. Prérequis de tout le reste.
- **B. `GET /api/whoami`** : nom, `device_location`, version, uuid.
  Non authentifié, léger, CORS-CDN. Petit volume.
- **C. Annonce mDNS `_piondes._tcp`** (TXT : nom, lieu, port, uuid).
  Volume moyen (multicast 5353, à côté de la mécanique SSDP).
- **D. `GET /api/devices`** : requête mDNS interne + fusion avec le
  registre du snapserver. Volume moyen.
- **E. HTTPS (rustls) sur l'API/front** : chemins de certificats
  configurables, port dédié (443/8443 — le 80 est pris par le mode
  UNDOK), redirection HTTP→HTTPS. **Gros volume** ; dépend de
  l'option HTTPS choisie (outillage DNS-01 côté utilisateur).

## Travail front (Vue)

- **Base d'API configurable** : `client.ts` cible aujourd'hui l'origine
  relative. En mode CDN, le host vient du serveur courant dans le
  registre ; la détection du mode se fait à l'origine du build
  (`VITE_API_MODE`) ou par comparaison origine/registre.
- **Store multi-serveurs (Pinia + localStorage)** : liste de serveurs
  (fqdn, nom, lieu, uuid, dernier utilisé), état en ligne par
  serveur (timeout court), bascule à chaud : reconnexion WS et
  resynchronisation à la pièce sélectionnée.
- **Switcher UX** : dans l'en-tête, menu déroulant des pièces
  (nom + lieu, badge en ligne/hors ligne). Le volume et la source
  restent ceux du serveur courant — un seul serveur pilote la vue à
  la fois (l'exclusivité des sources est par Pi, pas globale). Une vue
  « toute la maison » (volumes groupés) est une extension possible,
  hors périmètre du premier jet.
- **PWA** : le service worker (workbox, déjà en place) s'applique à
  l'origine CDN — shell mis en cache, installable depuis Pages. Pas
  de push.
- **Route `/connect`** : lit les paramètres d'appairage de l'URL,
  enregistre le serveur, redirige vers la vue principale.

## Phases

- **Phase 0 — spike de faisabilité (gate go/no-go)** :
  - page de test statique sur GitHub Pages qui attaque un Pi en HTTP →
    documenter le blocage mixed content (preuve, pas hypothèse) ;
  - HTTPS de test (mkcert, uniquement pour le test desktop) → valider
    CORS + PNA header + WebSocket cross-origin ;
  - réserver l'option A : vérifier que le registrar du domaine
    supporte l'API DNS pour DNS-01.
  - **No-go si** : l'utilisateur ne veut pas de domaine perso →
    bascule sur l'option D (front embarqué + switcher multi-Pi local,
    sans CDN — reste utile, réutilise phases front hors PWA).
- **Phase 1 — socle** : backend A+B ; front : base configurable,
  registre, route `/connect`, switcher manuel (saisie). Demo : le PWA
  CDN pilote deux Pi dont les FQDN sont saisis.
- **Phase 2 — découverte** : backend C+D ; le switcher se peuple tout
  seul depuis le serveur courant.
- **Phase 3 — HTTPS en production** : backend E + outillage DNS-01
  (renouvellement automatique) ; QR d'appairage dans l'UI embarquée.

## Risques / inconnues

- Timeline d'enforcement PNA chez Chrome (et réactions
  Safari/Firefox) — la couche CORS anticide, à retester.
- Renouvellement des certificats DNS-01 : outillage non trivial à
  écrire (script registrar → scp des PEM sur les Pi → reload).
- Le front embarqué reste maintenu : double déploiement du même build
  (embarqué = mêmes fonctionnalités, sans registre).
- WS cross-origin : à valider (handshake) dès la phase 0.
