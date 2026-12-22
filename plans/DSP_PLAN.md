# DSP — module-filter-chain PipeWire : plan de tâches

> Branche : `feat/dsp-filter-chain`. Ce document est le plan de
> référence de la fonctionnalité. Ne rien merger avant la fin des
> phases 1 et 2.

## Statut — phases 1, 2 et 3 IMPLÉMENTÉES (validation machine de dev + Pi)

### Phase 3 (préampli, presets, AutoEQ, convolveur IR)

- **Préampli** (`dsp_preamp`, dB) : node `bq_raw` à gain constant en
  tête de chaîne — coefficients insensibles à la fréquence
  d'échantillonnage. Validé : -6 dB → RMS exactement 0,501× l'échelle
  pleine, -12 dB → 0,251×.
- **Types étendus** : `lowpass`/`highpass` (`bq_lowpass`/`bq_highpass`)
  en plus des cloches/rampes.
- **Presets nommés** (config `dsp_presets`) : sauvegarde de l'état
  courant (préampli + bandes), application (restart si DSP actif,
  tâche de fond), suppression — routes `/api/dsp/presets*`. Le preset
  ne capture pas l'IR (choix : l'impulse est un réglage de l'appareil,
  pas de la courbe).
- **Import APO/AutoEQ** (`parse_apo`) : `Preamp` + lignes `Filter` ;
  types PK/PE/LS/HS/LP/HP (insensible à la casse), OFF → bande inactive,
  types exotiques comptés ignorés. Route `POST /api/dsp/import` : analyse
  sans application, le front confirme via `PUT /api/dsp`.
- **Convolveur IR** (`dsp_ir_enabled` + dépôt WAV dans
  `~/.local/share/piondes/dsp/ir.wav`, 16 Mo max, en-tête RIFF
  vérifiée) : une node `convolver` par canal en fin de chaîne, canal IR
  explicite (un IR mono est réutilisé pour les deux canaux).
  **La réserve du plan est levée** : PipeWire ré-échantillonne l'IR
  au taux du graphe (`resample_quality` builtin) — un IR mono 44,1 kHz
  à tap unique 0,5 charge et traite sur un flux 48 kHz (atténuation
  mesurée 0,454 ≈ 0,5×44,1/48, artefact du ré-échantillonnage d'un
  tap unique ; les IR réels conservent leur forme).
- **Course corrigée** : drapeau `apply_pending` posé avant le spawn de
  l'application — un poll ne voit plus « inactif » entre la réponse
  HTTP et l'ordonnancement de la tâche (le front pollait trop tôt et
  l'IHM redevenait « prête » pendant le restart).
- **Validation armv7 (Pi 2, .21, Trixie 32 bits, PipeWire 1.4.2)** :
  activation et réponse **-20,0 dB exact** au DAC (358,0 vs 3579,6 en
  direct, ratio 0,1000), labels `bq_*` présents, et **overhead CPU d'un
  EQ 8 bandes × 2 canaux (16 biquads) négligeable** : 20 s de lecture
  stéréo 48 kHz n'ajoutent pas un centième de seconde de CPU au daemon
  (sous 1 % d'un cœur du Pi 2) — la limite matérielle redoutée en
  phase 0 n'existe pas.
- **Presets intégrés** (`builtin_presets()`, non persistés, retournés
  après les presets utilisateur) : Neutre (aucune bande), Parole &
  débats (HP 100 Hz, -2 dB@300 Q1, +2,5 dB@2,5 k Q0,8, préampli -1),
  Musique classique (+1,5@60 Q0,8, -1@3 k Q1), Variété & pop (shelf
  +3@80, -1,5@400, shelf +2@10 k), Nuit (shelf +2@120, shelf -4@6 k).
  Champs `builtin` sur `DspPreset` ; homonymie et suppression refusées
  (400) ; `apply_preset` cherche utilisateur puis intégré et coupe
  proprement le DSP si le preset est sans traitement (Neutre).
  Front : badge intégré dans le select, suppression désactivée.
- **Validation réelle des presets intégrés (moodesalon .180 et
  Pi 2 .21, commit 94c8275)** : les 5 intégrés apparaissent après le
  preset utilisateur ; application de « Parole & débats » avec DSP
  actif → fragment 8 nœuds bq_ (préampli + 3 bandes × 2 canaux),
  sink `piondes_dsp` épinglé défaut ; application de « Neutre » →
  DSP coupé proprement (fragment retiré, défaut rendu au DAC,
  enabled=false persisté) ; refus 400 homonymie/suppression intégrés ;
  preset utilisateur « AutoEQ salon » conservé intact. Note :
  `apply_preset` n'active pas le DSP s'il est coupé — il charge
  préampli+bandes dans la config, l'activation reste à `PUT /api/dsp`
  (comportement voulu).
- **4 presets intégrés supplémentaires** (total : 9) :
  *Bas débit* (HP 70 Hz, -2 dB@3,5 k Q1, shelf -3 dB@8 k, préampli -1 —
  flux DAB+/webradio compressés : sibilance et souffle de codage),
  *Petits haut-parleurs* (HP 120 Hz, shelf +2 dB@200, +1,5 dB@3 k Q0,8 —
  enceintes de bureau/cuisine), *Boost basses* (HP 30 Hz, shelf +4 dB@90,
  préampli -1 — écoute festive, rumble coupé), *Archives & vieux flux*
  (HP 50 Hz, +2 dB@2,5 k Q0,8, shelf -3 dB@9 k — enregistrements
  anciens : rumeur, souffle, présence). Limites assumées : biquads
  seulement (pas de compression dynamique), presets globaux et non
  par source.

### Phases 1-2 (validation machine de dev et Pi réel, moodesalon .180)

Arbitrage utilisateur : **biquads natifs PipeWire** (`builtin`
`bq_peaking`/`bq_lowshelf`/`bq_highshelf`) retenus — zéro dépendance
(lsp-plugins écarté), contrôles `Freq` (Hz) / `Q` / `Gain` (dB)
directement, mêmes formules RBJ que la courbe du front.

Validations end-to-end sur la machine de dev (PipeWire 1.6.2, piondes
local sur port 18080, mesures au monitor DAC via `parec` — attention,
`pw-record --target <sink>` retombe silencieusement sur le micro si le
nœud monitor est caché) :

- Activation par `PUT /api/dsp` : fragment généré, restart, sink
  `piondes_dsp` créé, défaut épinglé, réponse **-20,0 dB exact** à
  440 Hz (8485 → 848,5, répétable).
- Chaîne multi-bandes (lowshelf + peaking liés par canal) : **-4,0 dB
  exact** à 1 kHz.
- Changement de bandes pendant que le DSP tourne : cible DAC
  **mémorisée** et réutilisée (le sink par défaut est le sink DSP, le
  relire donnerait « auto »).
- Désactivation : fragment retiré, sink disparu, défaut revenu au DAC.
- Réconciliation au boot : fragment persistant relu (cible encodée en
  commentaire), sink attendu puis épinglé, sans restart supplémentaire.

Pièges supplémentaires découverts en implémentation (gérés dans le
code, cf. `pin_default_sink` dans `src/dsp.rs`) :

- WirePlumber **restaure son propre sink par défaut** juste après le
  restart : l'épinglage se fait avec retry/vérification.
- WirePlumber **restaure un volume mémorisé au sink DSP** (atténuation
  avant filtrage) : le sink DSP est forcé à 100 % ; le volume global
  vise le DAC cible (aussi dans `apply_configured_volume_at_startup`,
  sinon le surveilleur de volume règle le sink DSP).
- Bascule du partage multiroom pendant que le DSP tourne : la route
  `/api/multiroom/sharing` re-applique le DSP pour re-cibler le
  fragment (DAC ↔ sink multiroom).

## Résultats du spike (machine de dev, PipeWire 1.6.2)

Objectif : charger un filter-chain **dynamiquement, sans process
`pipewire -c` dédié**. Verdict :

| Mécanisme | Résultat |
|---|---|
| `pactl load-module libpipewire-module-filter-chain` | **Refusé** — la compat Pulse tient une liste blanche (null-sink, loopback…) qui n'inclut pas filter-chain (« Aucune entité de ce type ») |
| `pw-cli load-module …` | **Écarté** — charge le module dans le contexte *local* de pw-cli (process client), qui meurt à la sortie : c'est le schéma « process dédié » exclu par la contrainte. Échoue même sur null-sink |
| **Fragment `pipewire.conf.d` + `systemctl --user restart pipewire pipewire-pulse`** | **Validé de bout en bout** |

Preuves du chemin validé :

1. Fragment `~/.config/pipewire/pipewire.conf.d/99-….conf` →
   restart des services utilisateur → le sink DSP et ses deux nœuds
   existent, WirePlumber relie le flux de sortie au DAC.
2. Sinus 440 Hz joué dans le sink DSP → RMS mesuré au monitor du
   DAC : **8412** (lecture directe de référence : 8412) — l'audio
   traverse.
3. Gain du filtre à 0.5 → RMS **4206** (moitié exacte) — le DSP
   traite et le fragment pilote le traitement.

**Décision de conception retenue** : bascule = écriture/suppression
du fragment + restart des services PipeWire utilisateur (~3 s
d'interruption audio, à confirmer sur Pi avec les sources en cours).
Aucun process supplémentaire. Les paramètres de filtres ne peuvent
pas être changés à chaud : chaque modification = nouveau fragment +
restart (le front doit l'assumer explicitement dans son UX).

**Pièges découverts** (à ne pas reproduire) :

- Un nœud `mixer` mono sans `inputs`/`outputs` explicites avale
  l'audio sans erreur (sink en IDLE, silence au DAC). Toujours
  mapper : `inputs = [ "noeudL:In 1" "noeudR:In 1" ]`, `outputs =
  [ "noeudL:Out" "noeudR:Out" ]`.
- Les plugins LADSPA LSP sont **mono** : une EQ stéréo = deux nœuds
  (L/R) avec mapping explicite. C'est la structure de référence du
  générateur de fragment.

## Phase 0 — vérifications à faire sur un Pi (préalable)

### Effet du restart des services PipeWire — validé sur moodesalon (.180)

Test réel : `systemctl --user restart pipewire pipewire-pulse` pendant
une lecture DAB+ avec snapclient, snapserver, soloist et partage
actifs. Résultats :

| Élément | Effet du restart |
|---|---|
| **DAB+ (mpv)** | **Indemne** — même PID, flux re-enregistré automatiquement auprès du nouveau daemon en < 10 s, l'audio continue (RMS vérifié au DAC). Deux restarts successifs, comportement identique |
| **snapclient** | Process tué avec son flux, mais **relancé par piondes** (surveillance existante) ; se reconnecte seul au snapserver et son stream de sortie revient dès que le serveur émet des données |
| **snapserver** | **Indifférent** — serveur TCP pur, ne dépend pas de PipeWire côté daemon |
| **Partage multiroom** | **Cassé par le restart** : le sink virtuel `module-null-sink` est chargé dans le daemon et meurt avec lui ; piondes détecte l'échec de la pompe et restaure proprement le default sink, mais le partage reste coupé — réactivé à la main, la chaîne complète revient (mpv → sink virtuel, Snapclient → DAC). **Tâche : réactivation automatique du partage après restart DSP** (phase 1) |
| **Soloist** | **Validé en lecture réelle** (Spotify Connect en lecture) : le process survit (même PID) mais son flux **ne revient pas** — plus de sink-input « Spotify », silence au DAC (RMS 0), même après 40 s. Contrairement à mpv, soloist ne re-enregistre pas son flux auprès du nouveau daemon. **Reprise validée** : `DELETE /api/spotify` puis `POST /api/spotify` (respawn par piondes, PID neuf) — le flux revient et **Spotify reprend la lecture tout seul** (l'app rejoue vers le device Connect), audio confirmé au RMS. Aucun respawn automatique n'existe dans piondes (pas de watchdog, contrairement à snapclient) : **tâche — relance soloist (stop+start interne) après restart DSP s'il tournait** (phase 1). **Variante pause/play écartée** (test réel) : mettre en pause avant le restart puis relancer par play **ne recrée pas le sink** — soloist passe en « playing » avec une position qui avance mais aucun nœud audio n'existe (RMS 0) : échec silencieux, pire que le kill car l'app et l'IHM affichent une lecture muette. La relance du process est la seule reprise validée |
| **Bluetooth A2DP** | **Validé en lecture réelle** (téléphone en A2DP/aptX HD, lecture en cours) : la connexion BlueZ **survit** au restart, le flux est coupé au restart puis **se ré-enregistre tout seul** auprès du nouveau daemon (sink-input recréé, audio de retour — observé entre 12 et 42 s après le restart, le téléphone n'a pas cessé d'émettre). Comme mpv : auto-récupération, rien à faire côté piondes |

Conclusion : le toggle DSP (restart) est supportable pour mpv, snapclient
et A2DP (auto-récupération), mais le plan doit inclure la
**restauration automatique du partage** et la **relance de soloist**
(stop+start, puis play si lecture en cours) après restart. Tous les
cas d'usage sont maintenant validés en conditions réelles.

### Autres vérifications

- [ ] Reproduire le spike filter-chain sur le Pi (fragment + restart +
      passage audio + gain) sur PipeWire Trixie.
- [ ] `apt install lsp-plugins` (armhf/aarch64) : confirmer le chemin
      des .so LADSPA et l'URI exacte pour `plugin =` (p.ex.
      `http://lsp-plug.in/plugins/ladspa/eq_param_0403`).
- [ ] Mesurer l'overhead CPU d'un EQ 8 bandes × 2 canaux sur un Pi 1
      (armv7) pour statuer sur la limite matérielle documentée.

## Phase 1 — backend : génération et pilotage du fragment

- [ ] Modèle de configuration piondes (TOML, persisté) :
      `dsp_enabled: bool`, `dsp_graph` : liste de bandes PEQ
      (type, fréquence, gain, Q, activé), éventuel gain de sortie.
      Pas d'éditeur de graphe libre : modèle PEQ d'abord.
- [ ] Générateur de fragment `pipewire.conf.d` : PEQ → deux nœuds
      LADSPA LSP (`eq_param_0403` — à confirmer en phase 0) avec
      `control` par bande, mapping `inputs`/`outputs` explicite,
      noms de nœuds préfixés `piondes_dsp_*`.
- [ ] Activation/désactivation : écrire/supprimer le fragment +
      `systemctl --user restart pipewire pipewire-pulse` ; quand actif,
      basculer le default sink vers le sink DSP (et le restaurer en
      coupant). **Après restart : réactiver automatiquement le partage
      multiroom s'il était actif** (le sink virtuel meurt avec le
      daemon, la pompe échoue et piondes nettoie déjà — cf. phase 0).
      Cas « DSP + partage » = monitor du sink DSP — le PCM envoyé aux
      pièces serait alors **traité**, à trancher : documenter le
      comportement, pas le cacher.
- [ ] Après restart : **relancer soloist s'il tournait** (stop+start
      interne, équivalent de `DELETE`+`POST /api/spotify`) — son flux
      ne re-enregistre pas seul, mais Spotify reprend la lecture
      tout seul une fois le process relancé (validé phase 0).
- [ ] Volume global : quand le DSP est actif, `set_global_volume`
      vise le sink DSP (le DAC suit le niveau post-DSP ? vérifier :
      le volume sur le sink DSP est appliqué avant les filtres →
      préférer viser le DAC en sortie du graphe ? à mesurer en
      phase 0).
- [ ] API REST : `GET/PUT /api/dsp` (état, bandes), `POST
      /api/dsp/toggle` ; annoter utoipa + enregistrer dans docs.rs ;
      événements WebSocket (DSPChanged) pour l'UI.
- [ ] Tests : génération de fragment (golden files), modèle PEQ,
      toggle (helpers mockés pour le restart systemctl).

## Phase 2 — front : page Réglages, section DSP

- [ ] Section « DSP (EQ) » dans Réglages : interrupteur actif/inactif
      (avertissement : ~3 s de coupure audio à l'activation), liste
      de bandes PEQ éditables (type, fréquence, gain, Q, on/off).
- [ ] Courbe de réponse live : calcul des biquads côté front
      (RBJ cookbook), affichage de |H(f)| par bande et cumulée —
      canvas simple, pas de dépendance lourde.
- [ ] i18n FR/EN complet ; bouton « appliquer » explicite (le restart
      est le prix, l'UX doit le dire).
- [ ] Persistance : le modèle vit dans la config piondes, pas dans
      le fragment (le fragment est régénérable).

## Phase 3 — extensions (après validation des phases 1-2)

- [ ] Convolveur builtin (IR WAV) en option — réserve du spike :
      comportement IR 44,1 kHz face à un flux 48 kHz à vérifier.
- [ ] Presets (import/export JSON), presets AutoEQ/APO (conversion
      biquad).
- [ ] Crossover (filtres supplémentaires par voie) si demandé.
- [ ] Doc : INSTALL.md/INSTALL_FR.md + site web ; mention dans le
      post diyAudio en réponse à la discussion PipeWire.

## Hors périmètre (décisions actées)

- CamillaDSP : écarté en première intention (daemon + loopback +
  DAC exclusif) ; réévaluer seulement si un besoin de convolution
  sérieuse apparaît.
- EasyEffects / JamesDSP : écartés (GUI desktop, headless hasardeux).
- Chargement à chaud des paramètres sans restart : impossible via
  les mécanismes dynamiques disponibles (pactl : liste blanche ;
  pw-cli : contexte local). Ne pas rouvrir sans nouvelle piste.
