# Certificats Cast — extraction depuis un vrai Chromecast

Guide de référence pour produire le `certs.json` attendu par vibecast
(récepteur Google Cast utilisé par la future vue Cast de PiOndes, cf.
[`CAST_PLAN.md`](CAST_PLAN.md)).

> **Avertissements.** Ce matériel est une **identité de device Google**.
> Ne le redistribuez jamais (dépôt, release, forum) : c'est de
> l'usurpation d'identité device et une violation des conditions
> d'utilisation de Google. Le root d'un Chromecast peut le **bricker**
> définitivement. Usage strictement personnel et expérimental.

## 1. Pourquoi c'est nécessaire

Quand un sender (framework Cast d'Android, Chrome, app YouTube) se
connecte à un récepteur Cast, il exige l'**authentification de device** :

1. la connexion CastV2 est en TLS avec un certificat **pair
   auto-signé** (champs `pu` + `pr` du manifeste) ;
2. le sender envoie un challenge d'auth sur le namespace `deviceauth` ;
3. le récepteur répond : le **certificat de device** (`cpu`, signé par
   l'autorité intermédiaire — ICA — de Google) + la chaîne
   intermédiaire (`ica`) + une **signature du certificat pair** par la
   clé privée du device ;
4. le sender vérifie : `cpu` signé par l'ICA (ancre de confiance
   codée dans le framework) **et** signature valide sur `pu`.

vibecast **ne signe pas à l'exécution** : il rejoue des signatures
**précalculées** (`sig_sha1`, `sig_sha256`) récoltées sur un vrai
appareil. La clé privée du device est chiffrée dans la partition
factory du Chromecast — la signature ne peut être produite **que par
l'appareil lui-même**. D'où l'extraction.

Chaque certificat pair a une **fenêtre de validité limitée** (quelques
semaines à quelques mois) : un manifeste contient une **liste** de
paires `pu/pr/signatures`, et vibecast bascule automatiquement sur
celle qui est valide. Prévoyez un **lot couvrant plusieurs mois** lors
de l'extraction, et notez la date de péremption.

## 2. Format du `certs.json`

```json
{
  "cpu": "-----BEGIN CERTIFICATE-----…",   // certificat device (PEM)
  "ica": "-----BEGIN CERTIFICATE-----…",   // chaîne ICA (PEM)
  "crl": "…",                              // optionnel, base64
  "certs": [
    {
      "pu": "-----BEGIN CERTIFICATE-----…",  // certificat TLS pair (PEM)
      "pr": "-----BEGIN PRIVATE KEY-----…",  // sa clé privée (PEM)
      "sig_sha1": "…",                       // signature précalculée, base64
      "sig_sha256": "…"                      // signature précalculée, base64
    }
  ]
}
```

Champs issus du code de vibecast (`vibecast-security` :
`CertificateBundle`) : `pu/pr` servent au TLS CastV2, `cpu/ica/crl` à
la réponse d'auth, `sig_*` sont rejeuées telles quelles selon l'algorithme
demandé par le sender. vibecast détermine la validité de chaque entrée
via les bornes du certificat pair.

## 3. Prérequis matériel : un Chromecast rootable

L'extraction exige un accès **root** au Chromecast, or :

- seuls les **premiers modèles (1re génération, 2013, « Eureka »)** sur
  micrologiciel ancien sont rootables : l'exploite a été corrigée par
  mise à jour et les bootloaders des générations suivantes (2, Audio,
  Ultra, et tout appareil « avec Google TV ») sont verrouillés ;
- il faut donc un Chromecast Gen 1 **jamais mis à jour** (ou déjà
  rooté, ou du stock neuf invendu) — les appareils à jour, y compris
  les Google Home/Nest, **ne conviennent pas**.

Le root passe par un exploit de la partition de récupération
(flashcast / méthodes documentées par la communauté, ex. celles
référencées par `chromecast-tools`, voir §4). **Risque de brick.**

## 4. Procédure d'extraction

L'outillage de référence est
[tristanpenman/chromecast-tools](https://github.com/tristanpenman/chromecast-tools)
(fork allégé de
[EiNSTeiN-/chromecast-widevine-tools](https://github.com/EiNSTeiN-/chromecast-widevine-tools),
MIT) — procuré comme documentation ; le projet est archivé mais les
outils fonctionnent sur un Gen 1 rooté. Principe : la bibliothèque
privée `libGtvCa` du Chromecast sait signer avec la clé de device
(`/factory/client.key.bin`, chiffrée) ; on lui fait signer nos propres
certificats pairs.

1. **Rooter le Chromecast** (Gen 1, firmware ancien) et y activer adb.
2. **Compiler `gtv-ca-sign`** : toolchain ARM fourni (`toolchain/`,
   `make`, ou Dockerfile du dépôt) ; le binaire s'exécute sur le
   Chromecast rooté et imprime une signature SHA1 valide pour un
   condensat donné, avec la clé de `/factory/client.key.bin`.
3. **Générer les paires** : `tools/make-cert.py` (pyOpenSSL) crée un
   certificat pair auto-signé + sa clé et affiche la commande
   `gtv-ca-sign` correspondante.
4. **Signer sur l'appareil** : pousser `gtv-ca-sign` (adb), l'exécuter
   pour chaque certificat pair — SHA1 **et** SHA256 (le sender choisit
   l'algorithme).
5. **Miner un lot** : `tools/cert-miner.sh` automatise (adb + boucle
   `make-cert.py`) la génération d'un lot de paires couvrant plusieurs
   mois.
6. **Récupérer le matériel de device** : `cpu` = `/factory/client.crt`
   (PEM), `ica` = chaîne intermédiaire (livrée avec l'outillage /
   extraite de l'appareil), CRL optionnelle (vibecast la récupère
   lui-même auprès de Google au démarrage si absente).
7. **Assembler le `certs.json`** au format §2 — un objet `certs[]` par
   paire générée, avec les deux signatures en base64.

Vérification : `gtv-ca-sign` sur un condensat connu, puis relecture du
manifeste par vibecast (il refuse de démémarrer si le JSON est
malformé). La validation finale ne peut venir que d'un sender réel.

## 5. Intégration prévue côté PiOndes

- stockage : `~/.config/piondes/cast/certs.json` (jamais dans la
  config principale ni dans aucun dépôt) ;
- l'IHM (future vue Cast) proposera : coller le JSON, afficher
  l'état (absent / valide jusqu'au JJ/MM/AAAA / expiré), et le
  bouton d'installation de vibecast ;
- vibecast est lancé par piondes avec `--data-dir` pointant vers ce
  répertoire (option `--certs` implicite : chemin relatif au data dir) ;
- le fichier est une donnée utilisateur : pas de sauvegarde cloud, pas
  de journalisation de son contenu, permissions `0600`.

## 6. Alternatives (et pourquoi on les écarte)

- **Emprunter un manifeste trouvé en ligne** : usurpation de
  l'identité du device de quelqu'un d'autre, traçable, fragile
  (révocation via CRL) — écarté ;
- **Implémenter CastV2 nous-mêmes** : même contrainte de certificats
  pour un coût de développement énorme — écarté (vibecast fait déjà le
  boulot, en MIT) ;
- **Pas de certificat du tout** : les senders modernes rejettent
  l'appareil au handshake — constaté pendant le spike (trois senders
  réels du LAN ont tenté puis abandonné).
