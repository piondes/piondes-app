# Procédure de validation sur Raspberry Pi réel (TEST-02)

Protocole manuel pour les scénarios qui exigent du matériel réel
(dongle RTL-SDR, enceinte Bluetooth, Spotify, snapcast distant). Chaque
scénario donne les commandes, le comportement attendu et le point à
vérifier. À dérouler après chaque release ou changement de
l'orchestration des sources.

Prérequis : un Pi de test avec l'installation complète (binaire frais
installé, service `piondes` actif), et selon les scénarios : un dongle
RTL-SDR (DAB+), un téléphone avec Spotify et Bluetooth, un second Pi
avec snapclient pour le multiroom.

Vérification transversale : après chaque scénario, `GET /api/sources`
doit refléter l'état réel — le champ `phase` (coordinateur) et le
détail par source racontent la même histoire. La réconciliation
périodique (10 s) recoud tout écart restant.

```sh
PI=http://<ip-du-pi>:8080
sources() { curl -s $PI/api/sources | python3 -m json.tool; }
```

## 1. Spotify → Bluetooth

1. `POST $PI/api/spotify` puis lire depuis l'app Spotify (Connect).
2. Connecter le téléphone en Bluetooth et lancer sa lecture.
3. **Attendu** : Spotify passe en pause, la radio s'arrête, le flux
   Bluetooth sort ; `phase` de `bluetooth` = `playing`, `spotify` =
   `paused`.

## 2. Bluetooth → AirPlay

1. Flux Bluetooth actif (scénario 1).
2. Lancer un flux AirPlay depuis un appareil (shairport-sync).
3. **Attendu** : le Bluetooth est déconnecté, AirPlay streame ;
   `airplay` = `playing`, `bluetooth` = `stopped`.

## 3. Radio → Spotify

1. `POST $PI/api/radio/play {"url": "<favorite>"}`.
2. `POST $PI/api/spotify/play`.
3. **Attendu** : la radio s'arrête (mpv tué, groupe de processus
   emporté), Spotify joue ; une seule source active.

## 4. Arrêt brutal de mpv

1. Radio en lecture, repérer le PID (`pgrep -x mpv`).
2. `kill -9 <pid>`.
3. **Attendu** : `/api/radio` ne montre plus « en lecture »
   immédiatement ; le coordinateur recoud `phase` à `stopped` au
   plus tard au cycle de réconciliation suivant (10 s) ; le WS
   `source_changed` pousse la mise à jour au front.

## 5. Crash de PipeWire

1. Source en lecture.
2. `systemctl --user restart pipewire pipewire-pulse` (simule le
   crash + retour).
3. **Attendu** : la lecture reprend ou l'état est signalé honnêtement ;
   le snapclient (s'il tourne) revient sur un sink matériel ; pas
   d'état fantôme « playing » sans son.

## 6. Perte de Snapcast

1. Multiroom actif (snapclient connecté à un snapserver).
2. Couper le snapserver (ou débrancher le réseau).
3. **Attendu** : le client réessaie ; à la réception d'un flux, les
   sources locales sont coupées (exclusivité) ; au retour, la lecture
   repart sans redémarrage manuel.

## 7. Redémarrage du Pi

1. Source en lecture, noter le volume.
2. `sudo reboot` puis attendre le service.
3. **Attendu** : volume restauré à sa valeur sauvegardée, réveils
   conservés, aucune source orpheline (`pgrep -x mpv` vide,
   `pgrep -x shairport-sync` selon activation), processus orphelins
   nettoyés au boot (`stale.rs`).

## 8. Coupure électrique

1. Débrancher l'alimentation pendant une lecture.
2. Rebrancher.
3. **Attendu** : la config est intacte (sauvegarde atomique + fsync),
   le `.bak` existe ; les éventuels processus orphelins d'avant la
   coupure sont tués au démarrage ; le service répond.

## 9. Changements de sources rapides

```sh
for i in $(seq 1 10); do
  curl -s -X POST $PI/api/radio/play -H 'Content-Type: application/json' \
    -d '{"url": "<url1>"}' -o /dev/null &
  curl -s -X POST $PI/api/radio/play -H 'Content-Type: application/json' \
    -d '{"url": "<url2>"}' -o /dev/null &
done; wait
```

**Attendu** : aucune requête ne pend indéfiniment, la dernière gagne,
l'état est cohérent (une seule station en lecture), pas de mpv
orphelin.

## 10. Commandes simultanées depuis plusieurs clients

Ouvrir l'IHM sur deux appareils (ou deux onglets) et piloter
simultanément (volume, source, réveil). **Attendu** : les deux vues
convergent via le WS `source_changed`/`volume_changed` ; les
transitions sont sérialisées (jamais deux sources) ; le backoff de
reconnexion WS a été validé par les tests front
(`useEvents.test.ts`).

## Ce que couvrent les tests automatisés

Les sprints 1 à 4 couvrent automatiquement : transitions sérialisées
et générations ordonnées, échecs de démarrage (état cohérent),
opérations bloquées (délai dépassé), notifications push, crash +
relance de processus supervisés (mpv, shairport-sync), kill externe
détecté, réconciliation des phases fantômes, persistance durable
(0600/fsync), intégrité SHA-256 et rollback de mise à jour, reconnexion
WS front avec backoff. Cette procédure couvre le reste : le matériel.
