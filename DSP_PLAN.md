# DSP — module-filter-chain PipeWire + plugins LSP : plan de tâches

> Branche : `feat/dsp-filter-chain`. Ce document est le plan de
> référence de la fonctionnalité. Ne rien merger avant la fin des
> phases 1 et 2.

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

- [ ] Reproduire le spike sur un Pi (Trixie, PipeWire de la distro) :
      fragment + restart + passage audio + gain. Vérifier que le
      restart des services n'interrompt pas durablement mpv, snapclient,
      Soloist et A2DP (reconnexion automatique ? à documenter).
- [ ] `apt install lsp-plugins` (armhf/aarch64) : confirmer le chemin
      des .so LADSPA et le nom des plugins (paquet `lsp-plugins`,
      binaries `ladspa/lsp-plug-in` — vérifier l'URI exacte à utiliser
      dans `plugin =` : p.ex. `http://lsp-plug.in/plugins/ladspa/eq_param_0403`).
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
      coupant). Interactions à spécifier avec le mode partage
      multiroom (le partage capture le default sink : ordre de
      bascule, cas « DSP + partage » = monitor du sink DSP — le PCM
      envoyé aux pièces serait alors **traité**, à trancher :
      documenter le comportement, pas le cacher).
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
