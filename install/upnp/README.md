# Source UPnP / DLNA — tests manuels

Le renderer UPnP (`MediaRenderer:1`) est intégré au serveur : rien à
installer. Réglages dans l'IHM (`/upnp`) : activation, nom annoncé.
Le rendu écoute sur le port TCP `upnp_port` (défaut 8030) et se
découvre par SSDP (UDP 1900 multicast, service partagé avec la
découverte UNDOK/multi-Pi).

Références : `plans/UPNP_PLAN.md` (conception, décisions D1–D9),
`plans/UPNP_SPIKE.md` (comportement observé des clients).

## Matrice de compatibilité (U5 — à remplir ligne par ligne)

Chaque ligne : OK / KO / contournement. Tester pour chaque client :

1. **Découverte** — le Pi (« <hostname> » ou nom configuré) apparaît
   comme renderer UPnP/DLNA.
2. **Lecture radio HTTP** — un flux infini (aucune durée) : le son
   sort, le titre ICY remonte quand le flux l'envoie.
3. **Lecture fichier + seek** — un FLAC/MP3 local ou réseau : position
   et durée remontent, seek avant/arrière fonctionne.
4. **Pause / reprise / arrêt** — transport fidèle côté client.
5. **Volume** — depuis le client (RenderingControl) **et** depuis
   l'IHM/FSAPI : les deux voient la même valeur (volume global, D9).
6. **Arrêt par une autre source** — démarrer DAB+/Spotify/Cast pendant
   la lecture UPnP : UPnP passe à STOPPED, le renderer **reste
   découvrable**, l'état est visible dans le client (GENA ou polling).
7. **Reprise après redémarrage du service** — `systemctl --user restart
   piondes` : plus aucun mpv orphelin (`pgrep -af 'upnp-'` vide), le
   renderer réapparaît à la découverte.
8. **Changement d'IP** — le Pi change d'adresse (DHCP) : réannonce
   SSDP, `LOCATION` correct.

| Client | 1. Découverte | 2. Radio | 3. Fichier+seek | 4. Transport | 5. Volume | 6. Exclusivité | 7. Redémarrage | 8. IP | Notes |
|---|---|---|---|---|---|---|---|---|---|
| BubbleUPnP (Android) | OK | OK | OK (seek à confirmer) | OK | OK | OK | OK | à vérifier | Validation terrain U2–U4 (Pi Cuisine, proxy local) ; polling 2 s des `Get*`, aucun GENA (spike) ; les métadonnées « Artiste - Titre » du titre DIDL sont décodées |
| gupnp-av-cp (Linux) | OK | à vérifier | à vérifier | OK | à vérifier | à vérifier | à vérifier | à vérifier | S'abonne au GENA ; transitions vérifiées en direct après le correctif NOTIFY (SEQ 0→4, états PLAYING/PAUSED exacts) |
| Windows « Caster sur un appareil » | à vérifier | à vérifier | à vérifier | à vérifier | à vérifier | à vérifier | à vérifier | à vérifier | |
| Hi-Fi Cast (Android) | à vérifier | à vérifier | à vérifier | à vérifier | à vérifier | à vérifier | à vérifier | à vérifier | |

## Barrière d'URI : vérifiée en automatique

`mpv_reel_refuse_une_playlist_distante_vers_file` (sauté si mpv est
absent du PATH) : une playlist M3U servie en HTTP qui référence un
`file:///` local n'est **pas suivie** par mpv (entrées locales d'une
playlist réseau refusées) — le lecteur sort sans rien charger et
l'échec remonte au control point (faute SOAP 501, `ERROR_OCCURRED`).

## Pièges connus

- **Port 8030 occupé** (minidlna, autre renderer) : le statut expose
  `port_busy`, l'IHM affiche le message — le reste du serveur vit.
- **SSDP tenu par un autre service** : reprise 5 s puis 30 s (pas de
  boucle), dégradation **annoncée** dans `GET /api/upnp`
  (`ssdp_healthy`) et l'IHM ; le renderer reste pilotable en direct
  (`http://<ip>:8030/upnp/desc.xml`).
- **Sockets IPC orphelines** : une extinction brutale (SIGKILL) ne
  peut pas nettoyer ; au démarrage du lecteur, les
  `upnp-<pid>.<n>.sock` des serveurs morts sont retirées (les
  processus vivants ne sont jamais touchés).
