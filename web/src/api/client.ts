/**
 * Client HTTP typé vers l'API du backend Rust.
 * Les types reflètent la sérialisation serde du serveur (champs snake_case).
 */

export type SourceKind = 'dab' | 'spotify' | 'radio' | 'bluetooth' | 'multiroom' | 'airplay'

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
  snapserver_host: string | null
  snapserver_port: number
  snapclient_path: string
  snapclient_player: string
  snapclient_latency: number
  snapserver_share_port: number
  snapserver_path: string
  /** Démarrage automatique du snapclient au lancement de piondes. */
  multiroom_autostart: 'off' | 'host' | 'mdns'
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
}): Promise<BootConfigStatus> {
  return requestJson<BootConfigStatus>('/api/boot-config', {
    method: 'PUT',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(patch),
  })
}

export const SOURCE_ORDER: SourceKind[] = ['dab', 'spotify', 'radio', 'bluetooth', 'multiroom', 'airplay']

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
}

export function fetchDsp(): Promise<DspStatus> {
  return requestJson<DspStatus>('/api/dsp')
}

/**
 * Modification du DSP : activation, préampli, IR et/ou bandes.
 * L'application redémarre la session PipeWire (quelques secondes de
 * coupure) côté serveur, en tâche de fond — rafraîchir par GET /api/dsp
 * ensuite.
 */
export function updateDsp(patch: {
  enabled?: boolean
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

/** L'arrêt propre est-il possible (helper sudo installé) ? */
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

/** Télécharge le binaire de la release vers /tmp/updatepiondes. */
export function downloadUpdate(): Promise<UpdateDownload> {
  return postJson<UpdateDownload>('/api/system/update/download', {})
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
