/**
 * Client HTTP typé vers l'API du backend Rust.
 * Les types reflètent la sérialisation serde du serveur (champs snake_case).
 */

export type SourceKind =
  | 'dab'
  | 'fm'
  | 'spotify'
  | 'radio'
  | 'podcast'
  | 'bluetooth'
  | 'multiroom'
  | 'airplay'
  | 'cast'
  | 'upnp'

export interface SourceStatus {
  kind: SourceKind
  available: boolean
  detail: string | null
  /** Code d'état stable : clé i18n `source.<code>` côté front. */
  code: string | null
  /** Paramètres du code d'état (ex. label, host), déjà formatés. */
  params?: Record<string, string> | null
}

export interface AppConfig {
  http_port: number
  active_source: SourceKind
  volume: number
  dab_channel: string
  /** Radio FM : dernière fréquence accordée (MHz). */
  fm_freq_mhz: number
  /** Radio FM : presets persistés (nom + fréquence). */
  fm_presets: FmPreset[]
  /** Radio FM : constante de désaccentuation (µs, 50 ou 75). */
  fm_deemphasis_us: number
  /** Radio FM : bornes de la bande (MHz). */
  fm_min_freq_mhz: number
  fm_max_freq_mhz: number
  /** Radio FM : chemins des outils (rtl-sdr, redsea, pw-play). */
  fm_rtl_fm_path: string
  fm_redsea_path: string
  fm_player_path: string
  snapserver_host: string | null
  snapserver_port: number
  snapclient_path: string
  snapclient_latency: number
  snapserver_share_port: number
  snapserver_path: string
  /** Démarrage automatique du snapclient au lancement de piondes. */
  multiroom_autostart: 'off' | 'host' | 'mdns'
  /** Podcasts : actualisation automatique des flux actifs, en minutes (0 = off). */
  podcast_refresh_minutes: number
  /** Podcasts : répertoire des épisodes téléchargés (null = défaut). */
  podcast_storage_dir: string | null
  /** Podcasts : taille maximum du stockage en Mo (0 = illimité). */
  podcast_storage_limit_mb: number
  /** Podcasts : nombre maximum d'épisodes téléchargés (0 = illimité). */
  podcast_storage_max_episodes: number
  /** Podcasts : préférence de lecture (local si téléchargé, flux, local uniquement). */
  podcast_playback_mode: 'auto' | 'streaming_first' | 'local_only'
  /** Podcasts : vitesse de lecture des épisodes. */
  podcast_speed: number
  /** Podcasts : durée du saut avant/arrière, en secondes. */
  podcast_skip_seconds: number
  /** Podcasts : enchaîner sur le prochain épisode de la file à la fin. */
  podcast_auto_advance: boolean
  /** Podcasts : ordre d'entrée en file automatique des nouveaux épisodes. */
  podcast_auto_queue_order: 'newest_first' | 'oldest_first'
  soloist_ws_port: number
  soloist_path: string
  soloist_device_name: string
  /** Masquée par l'API : « ***masqué*** » = inchangée, « » = effacée. */
  soloist_api_key: string | null
  soloist_data_dir: string | null
  soloist_cache_dir: string | null
  soloist_cache_size_mb: number | null
  soloist_audio_device: string | null
  soloist_initial_volume: number
  bluetooth_name: string
  welle_cli_path: string
  media_player_path: string
  /** Serveur MCP (assistant IA) sur POST /mcp : désactivé par défaut. */
  mcp_enabled: boolean
  /** Emplacement du Pi dans la maison (ex. « Cuisine »), vide = non renseigné. */
  device_location: string
}

/** Outil externe piloté par piondes (disponibilité affichée dans l'UI). */
export interface ToolStatus {
  id: string
  name: string
  path: string
  available: boolean
}

export function fetchTools(): Promise<ToolStatus[]> {
  return requestJson<ToolStatus[]>('/api/tools')
}

/** État du boot (config.txt) : bloc géré par PiOndes + capacité d'écriture. */
export interface BootConfigStatus {
  readable: boolean
  writable: boolean
  mode: 'direct' | 'sudo' | null
  detail: string | null
  audio: boolean
  overlays: string[]
  hdmi: boolean
  bluetooth: boolean
  wifi: boolean
  leds: boolean
  eth_leds: boolean
  eth_leds_supported: boolean
  /** LED du DAC allumées (faux si l'overlay porte `leds_off`). */
  dac_leds: boolean
  external_lines: string[]
}

export function fetchBootConfig(): Promise<BootConfigStatus> {
  return requestJson<BootConfigStatus>('/api/boot-config')
}

/** Applique les réglages DAC/audio (effective après redémarrage du Pi). */
export function updateBootConfig(patch: {
  audio: boolean
  overlays: string[]
  hdmi: boolean
  bluetooth: boolean
  wifi: boolean
  leds: boolean
  eth_leds: boolean
  dac_leds: boolean
}): Promise<BootConfigStatus> {
  return requestJson<BootConfigStatus>('/api/boot-config', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(patch),
  })
}

export const SOURCE_ORDER: SourceKind[] = [
  'dab',
  'fm',
  'spotify',
  'radio',
  'podcast',
  'bluetooth',
  'multiroom',
  'airplay',
  'cast',
  'upnp',
]

async function requestJson<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch(path, init)
  if (!response.ok) {
    const detail = await response.text()
    throw new Error(`${init?.method ?? 'GET'} ${path} a échoué (${response.status}) : ${detail}`)
  }
  return (await response.json()) as T
}

function postJson<T>(path: string, body: unknown): Promise<T> {
  return requestJson<T>(path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  })
}

export function fetchSources(): Promise<SourceStatus[]> {
  return requestJson<SourceStatus[]>('/api/sources')
}

export function fetchConfig(): Promise<AppConfig> {
  return requestJson<AppConfig>('/api/config')
}

/** État de la source AirPlay (shairport-sync). */
export interface AirplayStatus {
  available: boolean
  enabled: boolean
  running: boolean
  streaming: boolean
  device_name: string
  detail: string | null
}

export function fetchAirplay(): Promise<AirplayStatus> {
  return requestJson<AirplayStatus>('/api/airplay')
}

export function updateAirplay(patch: { enabled?: boolean; device_name?: string }): Promise<AirplayStatus> {
  return requestJson<AirplayStatus>('/api/airplay', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(patch),
  })
}

// --- Source Cast (vibecast, récepteur Google Cast) ---

/** État du bundle de certificats de device. */
export interface CastCertsState {
  present: boolean
  /** Nombre de fenêtres de certificats du bundle. */
  windows: number
  /** Fin de couverture (« AAAA-MM-JJ »), si lisible. */
  covered_until: string | null
  /** Aucune fenêtre valide aujourd'hui : les senders rejettent. */
  expired: boolean
}

/** Session Cast en cours (média reçu d'un sender). */
export interface CastSession {
  title: string | null
  subtitle: string | null
  image_url: string | null
  duration: number | null
  position: number | null
  state: 'playing' | 'paused' | string
}

/** État de la source Cast. */
export interface CastStatus {
  available: boolean
  enabled: boolean
  running: boolean
  connected: boolean
  certs: CastCertsState
  session: CastSession | null
  device_name: string
  sender_grace_secs: number
  media_grace_secs: number
  dmr_app_ids: string[]
  alias_enabled: boolean
  installed_version: string | null
  expected_version: string
  detail: string | null
}

export function fetchCast(): Promise<CastStatus> {
  return requestJson<CastStatus>('/api/cast')
}

export function updateCast(patch: {
  enabled?: boolean
  device_name?: string
  sender_grace_secs?: number
  media_grace_secs?: number
  dmr_app_ids?: string[]
  alias_enabled?: boolean
}): Promise<CastStatus> {
  return requestJson<CastStatus>('/api/cast', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(patch),
  })
}

/** Importe le bundle certs.json (contenu complet), relance le daemon. */
export function importCastCerts(content: string): Promise<CastCertsState> {
  return postJson<CastCertsState>('/api/cast/certs', { content })
}

/** Télécharge vibecast depuis la release piondes, sans root. */
export function installVibecast(): Promise<VibecastInstallReport> {
  return postJson<VibecastInstallReport>('/api/cast/install', {})
}

export interface VibecastInstallReport {
  /** Chemin du binaire installé (~/.local/bin/vibecast). */
  path: string
  /** Version installée. */
  version: string
}

/** Coupe la session Cast en cours (l'appareil reste castable). */
export function stopCast(): Promise<CastStatus> {
  return postJson<CastStatus>('/api/cast/stop', {})
}

// --- Source UPnP/DLNA (renderer MediaRenderer:1) ---

/** État de la source UPnP/DLNA. */
export interface UpnpStatus {
  enabled: boolean
  device_name: string
  port: number
  transport: 'NO_MEDIA_PRESENT' | 'STOPPED' | 'TRANSITIONING' | 'PLAYING' | 'PAUSED_PLAYBACK' | string
  status: 'OK' | 'ERROR_OCCURRED' | string
  title: string | null
  artist: string | null
  album: string | null
  uri: string | null
  error: string | null
  /** Abonnés GENA vivants (control points qui reçoivent les événements). */
  subscribers: number
  /** Le port HTTP du renderer est occupé : le renderer n'est pas joignable. */
  port_busy: boolean
  /** Le service SSDP tient le port 1900 : la découverte vit. */
  ssdp_healthy: boolean
}

export function fetchUpnp(): Promise<UpnpStatus> {
  return requestJson<UpnpStatus>('/api/upnp')
}

export function updateUpnp(patch: { enabled?: boolean; device_name?: string }): Promise<UpnpStatus> {
  return postJson<UpnpStatus>('/api/upnp/settings', patch)
}

/** Coupe la lecture UPnP en cours (le renderer reste découvrable). */
export function stopUpnp(): Promise<UpnpStatus> {
  return postJson<UpnpStatus>('/api/upnp/stop', {})
}

/** Autre piondes découvert sur le réseau local (ce Pi exclu). */
export interface DiscoveredDevice {
  name: string
  room: string
  ip: string
  web_port: number
  uuid: string
}

/** Découverte des autres piondes (SSDP, mise en cache ~30 s serveur). */
export function fetchDevices(): Promise<DiscoveredDevice[]> {
  return requestJson<DiscoveredDevice[]>('/api/devices')
}

/**
 * Modification partielle de la configuration : n'envoie QUE les champs à
 * changer — le serveur fusionne avec l'état courant. Ne jamais envoyer une
 * copie complète : elle écraserait les valeurs modifiées entre-temps.
 */
export function updateConfig(patch: Partial<AppConfig>): Promise<AppConfig> {
  return requestJson<AppConfig>('/api/config', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(patch),
  })
}

// --- Égaliseur DSP (module-filter-chain PipeWire, désactivé par défaut) ---

export type DspBandKind = 'peaking' | 'lowshelf' | 'highshelf' | 'lowpass' | 'highpass'

export interface DspBand {
  kind: DspBandKind
  /** Fréquence centrale en Hz (10 à 20000). */
  frequency: number
  /** Gain en dB (-24 à +24 ; les coupures l'ignorent). */
  gain: number
  /** Facteur de qualité (0.1 à 20). */
  q: number
  /** Bande active : seules les bandes actives sont appliquées. */
  enabled: boolean
}

export interface DspPreset {
  name: string
  preamp: number
  bands: DspBand[]
  /** Preset intégré (livré par le serveur, non supprimable). */
  builtin?: boolean
}

export interface DspIrStatus {
  enabled: boolean
  path: string | null
  present: boolean
}

export interface DspStatus {
  enabled: boolean
  active: boolean
  applying: boolean
  preamp: number
  bands: DspBand[]
  presets: string[]
  ir: DspIrStatus
  target: string | null
  detail: string | null
  /** Moteur de filtrage : « internal » ou « camilladsp ». */
  engine: string
  /** Mode avancé camillaDSP : le YAML de l'utilisateur a la main. */
  advanced: boolean
  /** État du moteur camillaDSP (informatif quand le moteur est interne). */
  camilla: CamillaStatus
}

/** État du moteur camillaDSP (option « moteur avancé »). */
export interface CamillaStatus {
  installed: boolean
  running: boolean
  state: string | null
  version: string | null
  /** Mesures scrutées par le serveur (moteur camilladsp actif). */
  meters: CamillaMeters
  detail: string | null
}

/** Mesures camillaDSP : RMS/crête par canal (dB), écrêtage, charge. */
export interface CamillaMeters {
  rms: [number, number] | null
  peak: [number, number] | null
  clipped: number | null
  load: number | null
}

export function fetchDsp(): Promise<DspStatus> {
  return requestJson<DspStatus>('/api/dsp')
}

/**
 * Modification du DSP : activation, moteur, préampli, IR et/ou bandes.
 * Moteur « internal » : l'application redémarre la session PipeWire
 * (quelques secondes de coupure) côté serveur, en tâche de fond.
 * Moteur « camilladsp » : les changements s'appliquent à chaud, sans
 * coupure. Rafraîchir par GET /api/dsp ensuite.
 */
export function updateDsp(patch: {
  enabled?: boolean
  engine?: string
  preamp?: number
  ir_enabled?: boolean
  bands?: DspBand[]
}): Promise<DspStatus> {
  return requestJson<DspStatus>('/api/dsp', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(patch),
  })
}

export function fetchDspPresets(): Promise<DspPreset[]> {
  return requestJson<DspPreset[]>('/api/dsp/presets')
}

/** Sauvegarde l'état courant (préampli + bandes) sous un nom. */
export function saveDspPreset(name: string): Promise<DspPreset[]> {
  return postJson('/api/dsp/presets', { name })
}

/** Applique un preset : redémarre PipeWire si le DSP est actif. */
export function applyDspPreset(name: string): Promise<DspStatus> {
  return postJson('/api/dsp/presets/apply', { name })
}

export function deleteDspPreset(name: string): Promise<DspPreset[]> {
  return requestJson<DspPreset[]>(`/api/dsp/presets/${encodeURIComponent(name)}`, {
    method: 'DELETE',
  })
}

/** Analyse d'un texte APO/AutoEQ : retourne préampli + bandes, sans appliquer. */
export function importDspApo(text: string): Promise<DspImportResult> {
  return postJson('/api/dsp/import', { text })
}

export interface DspImportResult {
  preamp: number
  bands: DspBand[]
  skipped: number
}

/** Dépose un WAV d'impulse pour le convolveur (16 Mo max). */
export function uploadDspIr(file: File): Promise<DspStatus> {
  return requestJson<DspStatus>('/api/dsp/ir', { method: 'POST', body: file })
}

export function removeDspIr(): Promise<DspStatus> {
  return requestJson<DspStatus>('/api/dsp/ir', { method: 'DELETE' })
}

// --- camillaDSP : mesures, YAML avancé, reprise de contrôle ---

/** Remet à zéro le compteur d'échantillons écrêtés camillaDSP. */
export function resetDspClipping(): Promise<DspStatus> {
  return requestJson<DspStatus>('/api/dsp/camilla/reset-clipping', { method: 'POST' })
}

export interface CamillaConfigStatus {
  advanced: boolean
  installed: boolean
  running: boolean
  /** Contenu du fichier camilladsp.yml (null s'il n'existe pas). */
  yaml: string | null
}

/** Lit le YAML camillaDSP courant et l'état du mode avancé. */
export function fetchCamillaConfig(): Promise<CamillaConfigStatus> {
  return requestJson<CamillaConfigStatus>('/api/dsp/camilla/config')
}

export interface CamillaInstallReport {
  path: string
  version: string | null
}

/**
 * Télécharge et installe camillaDSP (release du dépôt piondes) vers
 * ~/.local/bin/camilladsp — sans root. Met à jour camilladsp_path :
 * le moteur devient sélectionnable au retour.
 */
export function installCamilla(): Promise<CamillaInstallReport> {
  return requestJson<CamillaInstallReport>('/api/dsp/camilla/install', { method: 'POST' })
}

/**
 * Dépose un YAML camillaDSP avancé : validé par camillaDSP puis
 * appliqué à chaud si `apply`. Active le mode avancé (l'éditeur de
 * bandes passe en lecture seule jusqu'à `releaseCamillaControl`).
 */
export function putCamillaConfig(yaml: string, apply: boolean): Promise<DspStatus> {
  return requestJson<DspStatus>('/api/dsp/camilla/config', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ yaml, apply }),
  })
}

/** Reprend la main : régénère le YAML depuis les bandes de l'éditeur. */
export function releaseCamillaControl(): Promise<DspStatus> {
  return requestJson<DspStatus>('/api/dsp/camilla/release', { method: 'POST' })
}

// --- AutoEq : profils de correction par nom de casque/écouteur ---

export interface AutoEqProfile {
  name: string
  path: string
  sha: string
  source: string
}

/** Recherche un profil AutoEq (dépôt jaakkopasanen/AutoEq, proxy serveur). */
export function searchAutoEq(query: string): Promise<AutoEqProfile[]> {
  return requestJson<AutoEqProfile[]>(`/api/dsp/autoeq/search?q=${encodeURIComponent(query)}`)
}

/** Récupère le contenu d'un profil AutoEq au format AutoEq/APO. */
export function fetchAutoEqProfile(sha: string): Promise<{ content: string }> {
  return requestJson<{ content: string }>(`/api/dsp/autoeq/profile?sha=${encodeURIComponent(sha)}`)
}

// --- Analyseur de spectre (FFT maison, activable) ---

export interface SpectrumStatus {
  enabled: boolean
  running: boolean
  detail: string | null
  /** 64 bandes log (20 Hz à 20 kHz) en dBFS, plancher -60 dB. */
  bands: number[]
}

/** État de l'analyseur + dernier frame (poll ~10 Hz quand actif). */
export function fetchSpectrum(): Promise<SpectrumStatus> {
  return requestJson<SpectrumStatus>('/api/dsp/spectrum')
}

/** Active ou arrête l'analyseur (persisté, effet immédiat). */
export function updateSpectrum(enabled: boolean): Promise<SpectrumStatus> {
  return requestJson<SpectrumStatus>('/api/dsp/spectrum', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ enabled }),
  })
}

// --- Arrêt propre du Pi (helper root piondes-power) ---

export interface PoweroffStatus {
  available: boolean
  detail: string | null
}

/** Identité de la machine hôte (modèle de la carte, nom d'hôte). */
export interface SystemInfo {
  model: string | null
  hostname: string
}

/** Modèle du Pi (device tree) et nom d'hôte — affichés dans Réglages. */
export function fetchSystemInfo(): Promise<SystemInfo> {
  return requestJson<SystemInfo>('/api/system/info')
}

/** L'arrêt/redémarrage du Pi est-il possible (helper sudo installé) ? */
export function fetchPoweroff(): Promise<PoweroffStatus> {
  return requestJson<PoweroffStatus>('/api/system/poweroff')
}

/** Déclenche l'arrêt propre — le serveur s'éteint juste après. */
export function requestPoweroff(): Promise<PoweroffStatus> {
  return requestJson<PoweroffStatus>('/api/system/poweroff', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({}),
  })
}

/** Déclenche le redémarrage du Pi (helper root piondes-power reboot). */
export function requestReboot(): Promise<PoweroffStatus> {
  return requestJson<PoweroffStatus>('/api/system/reboot', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({}),
  })
}

/** Déclenche le redémarrage du service utilisateur piondes (sans root). */
export function requestServiceRestart(): Promise<{ restarting: boolean }> {
  return requestJson<{ restarting: boolean }>('/api/system/restart', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({}),
  })
}

// --- Mise à jour depuis les releases GitHub ---

export interface UpdateStatus {
  current: string
  latest: string | null
  available: boolean
  asset: string | null
  /** Le helper sudo piondes-update est accessible. */
  can_install: boolean
  detail: string | null
}

/** Compare la version courante à la dernière release GitHub. */
export function fetchUpdateCheck(): Promise<UpdateStatus> {
  return requestJson<UpdateStatus>('/api/system/update')
}

export interface UpdateDownload {
  path: string
  size: number
}

/** Release logicielle proposée par la section avancée. */
export interface UpdateRelease {
  version: string
  /** Version actuellement installée. */
  current: boolean
}

/** Releases disponibles (vX.Y.Z, de la plus récente à la plus ancienne). */
export function fetchUpdateReleases(): Promise<UpdateRelease[]> {
  return requestJson<UpdateRelease[]>('/api/system/update/releases')
}

/** Télécharge le binaire de la release vers /tmp/updatepiondes.
 * `version` explicite : déploiement d'une version précise (retour
 * arrière autorisé) ; sinon la dernière release. */
export function downloadUpdate(version?: string): Promise<UpdateDownload> {
  const qs = version ? `?version=${encodeURIComponent(version)}` : ''
  return postJson<UpdateDownload>(`/api/system/update/download${qs}`, {})
}

/** Installe le binaire téléchargé (helper sudo NOPASSWD) puis redémarre. */
export function applyUpdate(): Promise<void> {
  return postJson<void>('/api/system/update/apply', {})
}

// --- Source DAB+ (welle-cli) ---

export interface DabCurrent {
  sid: string
  label: string
  dls: string | null
}

export interface DabStatus {
  /** Un scan des canaux est en cours : la réception n'est pas pilotable. */
  scanning: boolean
  running: boolean
  synced: boolean
  channel: string
  snr: number | null
  ensemble: string | null
  current: DabCurrent | null
  error: string | null
}

export interface DabService {
  sid: string
  label: string
  short_label: string | null
  pty: string | null
  dls: string | null
}

export function fetchDabStatus(): Promise<DabStatus> {
  return requestJson<DabStatus>('/api/dab')
}

export function startDab(channel?: string): Promise<DabStatus> {
  return postJson<DabStatus>('/api/dab', { channel: channel ?? null })
}

export function stopDab(): Promise<DabStatus> {
  return requestJson<DabStatus>('/api/dab', { method: 'DELETE' })
}

export function fetchDabServices(): Promise<DabService[]> {
  return requestJson<DabService[]>('/api/dab/services')
}

export function playDabService(sid: string, channel?: string): Promise<DabStatus> {
  return postJson<DabStatus>('/api/dab/play', { sid, channel: channel ?? null })
}

export function stopDabPlayback(): Promise<DabStatus> {
  return requestJson<DabStatus>('/api/dab/play', { method: 'DELETE' })
}

// --- Scan des canaux DAB ---

export type ScanPhase = 'idle' | 'running' | 'done' | 'cancelled'

export interface ScanHit {
  channel: string
  sid: string
  label: string
  pty: string | null
}

export interface ScanStatus {
  phase: ScanPhase
  current_channel: string | null
  channels_done: number
  channels_total: number
  hits: ScanHit[]
  error: string | null
}

export function fetchDabScan(): Promise<ScanStatus> {
  return requestJson<ScanStatus>('/api/dab/scan')
}

export function startDabScan(channels?: string[]): Promise<ScanStatus> {
  return postJson<ScanStatus>('/api/dab/scan', { channels: channels ?? null })
}

export function cancelDabScan(): Promise<ScanStatus> {
  return requestJson<ScanStatus>('/api/dab/scan', { method: 'DELETE' })
}

// --- Favoris DAB ---

export interface DabFavorite {
  channel: string
  sid: string
  label: string
}

export function fetchDabFavorites(): Promise<DabFavorite[]> {
  return requestJson<DabFavorite[]>('/api/dab/favorites')
}

export function addDabFavorite(favorite: DabFavorite): Promise<DabFavorite[]> {
  return postJson<DabFavorite[]>('/api/dab/favorites', favorite)
}

export function removeDabFavorite(channel: string, sid: string): Promise<DabFavorite[]> {
  return requestJson<DabFavorite[]>(`/api/dab/favorites/${encodeURIComponent(channel)}/${encodeURIComponent(sid)}`, {
    method: 'DELETE',
  })
}

// --- Radio FM (RTL-SDR) ---

export interface FmRds {
  /** Code d'identification du programme (ex. « 0xD3C2 »). */
  pi: string | null
  /** Nom du programme (PS) — null tant que rien n'est décodé. */
  ps: string | null
  /** Texte dynamique (RadioText). */
  radiotext: string | null
  /** Type de programme (PTY). */
  prog_type: string | null
}

export interface FmStatus {
  running: boolean
  freq_mhz: number
  /** Décodage stéréo actif (mono tant que le DSP stéréo n'est pas là). */
  stereo: boolean
  /** Dernier état RDS consolidé (champs null sans décodage ou sans redsea). */
  rds: FmRds
  /** redsea est-il installé ? (sinon : FM sans métadonnées) */
  rds_available: boolean
  error: string | null
}

export interface FmPreset {
  name: string
  /** Fréquence en MHz (ex. 98.5). */
  freq_mhz: number
}

export function fetchFmStatus(): Promise<FmStatus> {
  return requestJson<FmStatus>('/api/fm')
}

/** Accorde la fréquence et joue (exclusivité des sources côté serveur). */
export function startFm(freqMhz?: number): Promise<FmStatus> {
  return postJson<FmStatus>('/api/fm', { freq_mhz: freqMhz ?? null })
}

/** Arrête la réception (le dongle RTL-SDR est libéré). */
export function stopFm(): Promise<FmStatus> {
  return requestJson<FmStatus>('/api/fm', { method: 'DELETE' })
}

export function fetchFmPresets(): Promise<FmPreset[]> {
  return requestJson<FmPreset[]>('/api/fm/presets')
}

/** Ajoute un preset ou met à jour sa fréquence (le nom est la clé). */
export function addFmPreset(preset: FmPreset): Promise<FmPreset[]> {
  return postJson<FmPreset[]>('/api/fm/presets', preset)
}

export function removeFmPreset(name: string): Promise<FmPreset[]> {
  return requestJson<FmPreset[]>(`/api/fm/presets/${encodeURIComponent(name)}`, {
    method: 'DELETE',
  })
}

// --- Scan de bande et seek FM ---

export type FmScanPhase = 'idle' | 'running' | 'done' | 'cancelled'

export interface FmScanHit {
  /** Fréquence du pic (MHz, grille 100 kHz). */
  freq_mhz: number
  /** Puissance du pic (dBm, échelle rtl_power). */
  power_db: number
}

export interface FmScanStatus {
  phase: FmScanPhase
  hits: FmScanHit[]
  error: string | null
}

export function fetchFmScan(): Promise<FmScanStatus> {
  return requestJson<FmScanStatus>('/api/fm/scan')
}

/** Démarre le scan de bande en tâche de fond (~10 s) ; la réception s'arrête. */
export function startFmScan(): Promise<FmScanStatus> {
  return postJson<FmScanStatus>('/api/fm/scan', {})
}

export function cancelFmScan(): Promise<FmScanStatus> {
  return requestJson<FmScanStatus>('/api/fm/scan', { method: 'DELETE' })
}

/** Station suivante/précédente : balayage puis accord (bloquant, ~10 s). */
export function seekFm(up: boolean): Promise<FmStatus> {
  return postJson<FmStatus>('/api/fm/seek', { up })
}

// --- Installation de redsea (RDS, sans root) ---

export interface RedseaInstallReport {
  /** Chemin du binaire installé (~/.local/bin/redsea). */
  path: string
  /** Version rapportée par `redsea --version`. */
  version: string | null
}

/** Télécharge redsea depuis la release piondes, sans root. */
export function installRedsea(): Promise<RedseaInstallReport> {
  return postJson<RedseaInstallReport>('/api/fm/redsea/install', {})
}

// --- Source Spotify (Soloist) ---

export interface SpotifyTrack {
  uri: string
  name: string | null
  album: string | null
  artists: string[]
  cover_url: string | null
  duration_ms: number | null
}

export interface SpotifyState {
  running: boolean
  logged_in: boolean
  is_active: boolean
  device_name: string | null
  /** idle, playing, paused, buffering. */
  status: string | null
  track: SpotifyTrack | null
  context_name: string | null
  position_ms: number | null
  position_timestamp_ms: number | null
  position_speed: number | null
  volume: number | null
  shuffle: boolean | null
  repeat: string | null
}

export function fetchSpotify(): Promise<SpotifyState> {
  return requestJson<SpotifyState>('/api/spotify')
}

export function startSpotify(): Promise<SpotifyState> {
  return postJson<SpotifyState>('/api/spotify', {})
}

export function stopSpotify(): Promise<SpotifyState> {
  return requestJson<SpotifyState>('/api/spotify', { method: 'DELETE' })
}

export function spotifyPlay(uri?: string): Promise<SpotifyState> {
  return postJson<SpotifyState>('/api/spotify/play', { uri: uri ?? null })
}

export function spotifyPause(): Promise<SpotifyState> {
  return postJson<SpotifyState>('/api/spotify/pause', {})
}

export function spotifyNext(): Promise<SpotifyState> {
  return postJson<SpotifyState>('/api/spotify/next', {})
}

export function spotifyPrev(): Promise<SpotifyState> {
  return postJson<SpotifyState>('/api/spotify/prev', {})
}

export function spotifySeek(positionMs: number): Promise<SpotifyState> {
  return postJson<SpotifyState>('/api/spotify/seek', { position_ms: positionMs })
}

export function spotifySetVolume(volume: number): Promise<SpotifyState> {
  return postJson<SpotifyState>('/api/spotify/volume', { volume })
}

export function spotifySetShuffle(enabled: boolean): Promise<SpotifyState> {
  return postJson<SpotifyState>('/api/spotify/shuffle', { enabled })
}

export function spotifySetRepeat(mode: 'off' | 'context' | 'track'): Promise<SpotifyState> {
  return postJson<SpotifyState>('/api/spotify/repeat', { mode })
}

export function spotifyActivate(): Promise<SpotifyState> {
  return postJson<SpotifyState>('/api/spotify/activate', {})
}

// --- Installation de Soloist (sans root, CDN officiel Spotify) ---

export interface SoloistInstallReport {
  path: string
  version: string | null
}

/** Télécharge Soloist depuis le CDN officiel Spotify vers ~/.local/bin
 * (les termes de Spotify interdisent de l'embarquer dans l'image).
 * Met à jour soloist_path dans la configuration ; sert aussi au
 * re-téléchargement d'un build expiré (90 jours). */
export function installSoloist(): Promise<SoloistInstallReport> {
  return postJson<SoloistInstallReport>('/api/spotify/soloist/install', {})
}

// --- Source radio internet (playlists VLC / M3U) ---

export interface RadioStation {
  name: string
  url: string
  favorite: boolean
}

export interface RadioCurrent {
  name: string
  url: string
}

export interface RadioStatus {
  playing: RadioCurrent | null
  stations: number
  favorites: number
}

export function fetchRadioStatus(): Promise<RadioStatus> {
  return requestJson<RadioStatus>('/api/radio')
}

export function fetchRadioStations(): Promise<RadioStation[]> {
  return requestJson<RadioStation[]>('/api/radio/stations')
}

/** Importe une playlist (export VLC XSPF ou M3U) et fusionne les stations. */
export function importRadioPlaylist(url: string): Promise<RadioStation[]> {
  return postJson<RadioStation[]>('/api/radio/stations', { url })
}

/** Importe une playlist téléversée depuis l'ordinateur (contenu du fichier). */
export function importRadioPlaylistContent(content: string): Promise<RadioStation[]> {
  return postJson<RadioStation[]>('/api/radio/stations', { content })
}

export function toggleRadioFavorite(url: string): Promise<RadioStation[]> {
  return postJson<RadioStation[]>('/api/radio/favorite', { url })
}

export function removeRadioStation(url: string): Promise<RadioStation[]> {
  return requestJson<RadioStation[]>('/api/radio/stations', {
    method: 'DELETE',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ url }),
  })
}

export function playRadio(url: string): Promise<RadioStatus> {
  return postJson<RadioStatus>('/api/radio/play', { url })
}

export function stopRadioPlayback(): Promise<RadioStatus> {
  return requestJson<RadioStatus>('/api/radio/play', { method: 'DELETE' })
}

// --- Source Bluetooth (enceinte A2DP via BlueZ) ---

export interface BtDevice {
  address: string
  name: string
  connected: boolean
  paired: boolean
  trusted: boolean
}

export interface BtStream {
  address: string
  name: string
  codec: string | null
}

export interface BluetoothStatus {
  adapter_present: boolean
  /** Adaptateur allumé (Powered) : requis pour Discoverable. */
  powered: boolean
  address: string | null
  alias: string
  discoverable: boolean
  pairable: boolean
  devices: BtDevice[]
  streaming: BtStream | null
}

export function fetchBluetoothStatus(): Promise<BluetoothStatus> {
  return requestJson<BluetoothStatus>('/api/bluetooth')
}

/** Réglages de l'enceinte : au moins un champ, les autres restent inchangés. */
export function updateBluetoothSettings(patch: {
  name?: string
  discoverable?: boolean
  pairable?: boolean
}): Promise<BluetoothStatus> {
  return postJson<BluetoothStatus>('/api/bluetooth/settings', patch)
}

export function bluetoothDisconnect(address: string): Promise<BluetoothStatus> {
  return postJson<BluetoothStatus>('/api/bluetooth/disconnect', { address })
}

export function bluetoothSetTrust(address: string, trusted: boolean): Promise<BluetoothStatus> {
  return postJson<BluetoothStatus>('/api/bluetooth/trust', { address, trusted })
}

/** Oublie un appareil (appairage inclus). */
export function bluetoothForgetDevice(address: string): Promise<BluetoothStatus> {
  return requestJson<BluetoothStatus>('/api/bluetooth/settings', {
    method: 'DELETE',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ address }),
  })
}

// --- Multiroom Snapcast (snapclient) ---

export interface ServerStatus {
  running: boolean
  detail: string | null
}

export interface ShareStatus {
  enabled: boolean
  running: boolean
  connected: boolean
  port: number
  detail: string | null
}

export interface MultiroomStatus {
  running: boolean
  connected: boolean
  host: string | null
  port: number
  latency: number
  detail: string | null
  /** Le snapserver diffuse : le client reçoit un flux audio. */
  receiving: boolean
  /** Recherche mDNS d'un snapserver en cours. */
  discovery: boolean
  server: ServerStatus
  sharing: ShareStatus
}

export function fetchMultiroomStatus(): Promise<MultiroomStatus> {
  return requestJson<MultiroomStatus>('/api/multiroom')
}

/** Rejoint le snapserver configuré (redémarre le client : applique les réglages). */
export function startMultiroom(): Promise<MultiroomStatus> {
  return postJson<MultiroomStatus>('/api/multiroom', {})
}

/** Quitte le multiroom. */
export function stopMultiroom(): Promise<MultiroomStatus> {
  return requestJson<MultiroomStatus>('/api/multiroom', { method: 'DELETE' })
}

/** Active ou désactive le mode « partage » des sources locales. */
export function setMultiroomSharing(enabled: boolean): Promise<MultiroomStatus> {
  return postJson<MultiroomStatus>('/api/multiroom/sharing', { enabled })
}

/** Lance le snapserver local (redémarre s'il tournait : applique les réglages). */
export function startMultiroomServer(): Promise<MultiroomStatus> {
  return postJson<MultiroomStatus>('/api/multiroom/server', {})
}

/** Arrête le snapserver local. */
export function stopMultiroomServer(): Promise<MultiroomStatus> {
  return requestJson<MultiroomStatus>('/api/multiroom/server', { method: 'DELETE' })
}

// --- Réveils (DAB+/radio internet) et minuterie d'endormissement ---

export type AlarmSource = 'dab' | 'radio'

export interface Alarm {
  id: string
  label: string
  hour: number
  minute: number
  /** 0 = dimanche … 6 = samedi ; vide = ponctuel. */
  days: number[]
  enabled: boolean
  source: AlarmSource
  station_name: string
  dab_channel: string | null
  dab_sid: string | null
  radio_url: string | null
  volume: number
  fade: boolean
  last_fired: string | null
}

/** Réveil en cours de déclenchement. */
export interface AlarmRinging {
  alarm: Alarm
  started_at: string
}

/** Minuterie d'endormissement. */
export interface SleepState {
  deadline: string
  remaining_seconds: number
}

export interface AlarmsResponse {
  alarms: Alarm[]
  /** Prochain déclenchement par identifiant (ISO 8601 local). */
  next_trigger: Record<string, string>
  ringing: AlarmRinging | null
  sleep: SleepState | null
  /** Heure actuelle du serveur (heure locale du Pi, ISO 8601). */
  now: string
}

export interface AlarmUpsertRequest {
  label: string
  hour: number
  minute: number
  days: number[]
  enabled: boolean
  source: AlarmSource
  station_name: string
  dab_channel?: string | null
  dab_sid?: string | null
  radio_url?: string | null
  volume: number
  fade: boolean
}

export function fetchAlarms(): Promise<AlarmsResponse> {
  return requestJson<AlarmsResponse>('/api/alarms')
}

export function createAlarm(request: AlarmUpsertRequest): Promise<Alarm> {
  return postJson<Alarm>('/api/alarms', request)
}

export function updateAlarm(id: string, request: AlarmUpsertRequest): Promise<Alarm> {
  return requestJson<Alarm>(`/api/alarms/${encodeURIComponent(id)}`, {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(request),
  })
}

export function deleteAlarm(id: string): Promise<void> {
  return requestJson<void>(`/api/alarms/${encodeURIComponent(id)}`, { method: 'DELETE' })
}

/** Déclenche un réveil immédiatement (bouton « tester »). */
export function testAlarm(id: string): Promise<void> {
  return postJson<void>(`/api/alarms/${encodeURIComponent(id)}/test`, {})
}

/** Arrête le réveil en cours (restaure le volume d'avant-réveil). */
export function stopRingingAlarm(): Promise<void> {
  return postJson<void>('/api/alarms/stop', {})
}

/** Reporte le réveil en cours de 9 minutes. */
export function snoozeRingingAlarm(): Promise<void> {
  return postJson<void>('/api/alarms/snooze', {})
}

/** Programme la minuterie d'endormissement (minutes ; 0 annule). */
export function setSleepTimer(minutes: number): Promise<SleepState | null> {
  return postJson<SleepState | null>('/api/sleep', { minutes })
}

/** Annule la minuterie d'endormissement. */
export function cancelSleepTimer(): Promise<void> {
  return requestJson<void>('/api/sleep', { method: 'DELETE' })
}

// --- Podcasts (POD-01 à POD-08) ---

export interface Podcast {
  id: string
  feed_url: string
  title: string
  title_override: string | null
  description: string | null
  link: string | null
  image_url: string | null
  author: string | null
  language: string | null
  enabled: boolean
  auto_queue: boolean
  auto_download: boolean
  added_at: string
  last_update: string | null
  last_error: string | null
}

/** Abonnement dénombré, tel qu'affiché par l'API (podcast aplati). */
export interface PodcastSummary {
  id: string
  title: string
  title_override: string | null
  display_title: string
  description: string | null
  image_url: string | null
  enabled: boolean
  auto_queue: boolean
  auto_download: boolean
  feed_url: string
  last_update: string | null
  last_error: string | null
  episode_count: number
  unread_count: number
  latest_episode: string | null
}

export type EpisodePlaybackState = 'unread' | 'in_progress' | 'finished'

/** Épisode tel qu'affiché par l'API (métadonnées + progression).
 * `duration` : durée totale connue (mpv ou métadonnées du flux) — la
 * vue du serveur écrase le champ aplati de l'épisode. */
export interface EpisodeView {
  id: string
  podcast_id: string
  guid: string | null
  title: string
  description: string | null
  audio_url: string
  mime_type: string | null
  file_size: number | null
  duration: number | null
  image_url: string | null
  pub_date: string | null
  podcast_title: string
  playback_state: EpisodePlaybackState
  position: number
  /** Un fichier local complet existe. */
  downloaded: boolean
}

/** Entrée de la file de lecture ordonnée. */
export interface QueueView {
  position: number
  current: boolean
  /** Champs de l'épisode (aplatis par le serveur). */
  id: string
  title: string
  podcast_title: string
  playback_state: EpisodePlaybackState
  downloaded: boolean
}

export interface PlaybackStatus {
  episode: EpisodeView | null
  position: number | null
  duration: number | null
  paused: boolean
  speed: number
  queue_length: number
}

export interface ActiveDownloadView {
  episode_id: string
  bytes: number
  total: number | null
}

export interface CompletedDownloadView {
  episode_id: string
  filename: string
  bytes: number
  downloaded_at: string
  episode: EpisodeView | null
}

export interface DownloadsStatus {
  active: ActiveDownloadView[]
  completed: CompletedDownloadView[]
  storage: {
    dir: string
    limit_mb: number
    max_episodes: number
    used_bytes: number
  }
}

export function fetchPodcasts(): Promise<PodcastSummary[]> {
  return requestJson<PodcastSummary[]>('/api/podcasts')
}

export function addPodcast(url: string): Promise<PodcastSummary> {
  return postJson<PodcastSummary>('/api/podcasts', { url })
}

export function refreshPodcast(id: string): Promise<{ new_episodes: number }> {
  return postJson<{ new_episodes: number }>(
    `/api/podcasts/${encodeURIComponent(id)}/refresh`,
    {},
  )
}

export function refreshAllPodcasts(): Promise<{ new_episodes: number }> {
  return postJson<{ new_episodes: number }>('/api/podcasts/refresh-all', {})
}

export function deletePodcast(id: string): Promise<void> {
  return requestJson<void>(`/api/podcasts/${encodeURIComponent(id)}`, { method: 'DELETE' })
}

export interface PodcastPatch {
  enabled?: boolean
  title_override?: string
  auto_queue?: boolean
  auto_download?: boolean
}

export function updatePodcast(id: string, patch: PodcastPatch): Promise<PodcastSummary> {
  return requestJson<PodcastSummary>(`/api/podcasts/${encodeURIComponent(id)}`, {
    method: 'PATCH',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(patch),
  })
}

export function fetchEpisodes(podcastId: string): Promise<EpisodeView[]> {
  return requestJson<EpisodeView[]>(`/api/podcasts/${encodeURIComponent(podcastId)}/episodes`)
}

// File de lecture (POD-04)

export function fetchPodcastQueue(): Promise<QueueView[]> {
  return requestJson<QueueView[]>('/api/podcasts/queue')
}

export function enqueueEpisode(episodeId: string): Promise<void> {
  return postJson<void>('/api/podcasts/queue/enqueue', { episode_id: episodeId })
}

export function enqueueEpisodeNext(episodeId: string): Promise<void> {
  return postJson<void>('/api/podcasts/queue/enqueue-next', { episode_id: episodeId })
}

export function enqueuePodcastEpisodes(
  podcastId: string,
  onlyUnread: boolean,
): Promise<{ added: number }> {
  return postJson<{ added: number }>('/api/podcasts/queue/enqueue-podcast', {
    podcast_id: podcastId,
    only_unread: onlyUnread,
  })
}

export function removeQueuedEpisode(episodeId: string): Promise<void> {
  return requestJson<void>(
    `/api/podcasts/queue/${encodeURIComponent(episodeId)}`,
    { method: 'DELETE' },
  )
}

export function reorderPodcastQueue(from: number, to: number): Promise<void> {
  return requestJson<void>('/api/podcasts/queue', {
    method: 'PATCH',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ from, to }),
  })
}

export function clearPodcastQueue(): Promise<void> {
  return requestJson<void>('/api/podcasts/queue', { method: 'DELETE' })
}

// Lecture (POD-05/07/08)

export function playPodcastEpisode(episodeId: string): Promise<PlaybackStatus> {
  return postJson<PlaybackStatus>('/api/podcasts/play', { episode_id: episodeId })
}

export function stopPodcastPlayback(): Promise<PlaybackStatus> {
  return requestJson<PlaybackStatus>('/api/podcasts/play', { method: 'DELETE' })
}

export function fetchPodcastPlayback(): Promise<PlaybackStatus> {
  return requestJson<PlaybackStatus>('/api/podcasts/playback')
}

export function pausePodcast(): Promise<PlaybackStatus> {
  return postJson<PlaybackStatus>('/api/podcasts/playback/pause', {})
}

export function resumePodcast(): Promise<PlaybackStatus> {
  return postJson<PlaybackStatus>('/api/podcasts/playback/resume', {})
}

export function seekPodcast(position: number): Promise<PlaybackStatus> {
  return postJson<PlaybackStatus>('/api/podcasts/playback/seek', { position })
}

export function setPodcastSpeed(speed: number): Promise<PlaybackStatus> {
  return postJson<PlaybackStatus>('/api/podcasts/playback/speed', { speed })
}

export function skipPodcast(forward: boolean): Promise<PlaybackStatus> {
  return postJson<PlaybackStatus>(
    `/api/podcasts/playback/skip-${forward ? 'forward' : 'back'}`,
    {},
  )
}

export type EpisodeMark = 'read' | 'unread' | 'reset'

export function markPodcastEpisode(
  episodeId: string,
  mark: EpisodeMark,
): Promise<void> {
  return postJson<void>(`/api/podcasts/episodes/${encodeURIComponent(episodeId)}/mark`, {
    mark,
  })
}

// Téléchargements (POD-06)

export function fetchPodcastDownloads(): Promise<DownloadsStatus> {
  return requestJson<DownloadsStatus>('/api/podcasts/downloads')
}

export function downloadPodcastEpisode(
  episodeId: string,
): Promise<{ started: boolean }> {
  return postJson<{ started: boolean }>(
    `/api/podcasts/episodes/${encodeURIComponent(episodeId)}/download`,
    {},
  )
}

export function cancelPodcastDownload(episodeId: string): Promise<void> {
  return postJson<void>(
    `/api/podcasts/episodes/${encodeURIComponent(episodeId)}/download/cancel`,
    {},
  )
}

export function deletePodcastDownload(episodeId: string): Promise<void> {
  return requestJson<void>(
    `/api/podcasts/episodes/${encodeURIComponent(episodeId)}/download`,
    { method: 'DELETE' },
  )
}
