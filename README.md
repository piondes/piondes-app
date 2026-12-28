# PiOndes

French version: [README_FR.md](README_FR.md).

## Overview

Web application that turns a Raspberry Pi into a multi-source radio and streaming platform: DAB+ radio, Spotify Connect, Bluetooth speaker, internet radio and podcasts, driven from a browser, the UNDOK app or an AI agent. The interface is bilingual (French/English); the language choice is remembered by the browser.

Repository: <https://github.com/piondes/piondes-app>

### How PiOndes compares

PiOndes does not pursue the same goal as "audiophile" players: it targets **live sources** (DAB+, internet radio, Spotify, incoming Bluetooth, multiroom) and control from an app or an AI agent, not playback of a large local music library. Factual table, established from each project's official documentation (Dec. 2026):

| | **PiOndes** | [moOde](https://moodeaudio.org) | [Volumio](https://volumio.com) | [IoTSound](https://github.com/iotsound/iotsound) (formerly balenaSound) |
|---|---|---|---|---|
| Local music library / NAS | — | yes (MPD) | yes (MPD) | — |
| Internet radio | yes (VLC/M3U playlists) | yes (built-in directories) | yes (built-in directories) | yes |
| **DAB+ radio** (RTL-SDR dongle) | **yes** | — | — | — |
| **FM radio** (RTL-SDR dongle, RDS) | **yes** | — | — | — |
| Spotify Connect | yes (Soloist) | yes (Soloist) | yes (plugin) | yes (librespot) |
| Bluetooth speaker (A2DP sink) | **yes** | yes (Bluetooth rendering) | — | yes |
| AirPlay / UPnP | **yes** (shairport-sync) / — | yes / yes | yes / yes | yes / yes |
| **Chromecast Audio receiver** (YouTube, Podcast Addict, Cast apps) | **experimental** (vibecast + user-provided device certificate) | — | — | — |
| Multiroom | Snapcast | built-in synchronisation | Premium (6 rooms) | Snapcast |
| Mobile app | installable PWA + **UNDOK** | REST API (third-party clients) | dedicated Volumio app | — |
| **AI agent control (MCP)** | **yes** | — (REST + home-automation MQTT) | — (REST) | — |
| Audio server | PipeWire (+ WirePlumber) | direct ALSA (optional CamillaDSP) | direct ALSA | PulseAudio |
| Hi-res / DSD / DSP | parametric EQ + IR (compressed streams) | yes (DSD, CamillaDSP) | yes (bit-perfect, DSD) | — |
| Form factor | standalone Rust binary + embedded front | dedicated OS image | dedicated OS image | Docker containers (balenaOS) |
| Status | active | active | active (paid Premium features) | **no longer actively developed** (handed to the community, looking for maintainers) |

In short: for an audiophile local library (FLAC/DSD, browsing, UPnP, AirPlay), moOde or Volumio remain the reference; PiOndes focuses on radio in the broad sense (hardware DAB+, streams, incoming Bluetooth), free multiroom and "modern" control (PWA, UNDOK, AI agent) — the two are complementary.

## Features

- **DAB+ radio** — reception through an RTL-SDR dongle (RTL2832U) and `welle-cli`. Full band III scan (channels 5A–13F) with progress, stations remembered across reboots, persistent favourites. The DAB+ channel is never exposed in the interface: switching between stations is transparent.
- **FM radio** — same RTL-SDR dongle, 87.5–108 MHz: tuning with 100 kHz steps, seek next/previous, band scan (`rtl_power`), persistent presets. Decoding is done by the server itself (stereo through a home-grown pilot PLL and DSB-SC demodulator, in pure Rust); RDS station names and RadioText come from `redsea`, **not preinstalled**: the FM view offers a one-click install (prebuilt binary from the piondes repo's `redsea-v*` release, `~/.local/bin`, no root; without it, the FM works without metadata). The dongle is shared with DAB+ — one at a time, handled by the source coordinator.
- **Spotify Connect** — via **Soloist**, Spotify's official headless client. Not bundled in the image (Spotify's terms forbid redistributing it, and builds expire after 90 days): the Spotify page of the interface downloads it in one click, without root, and re-downloads it automatically on expiry. All parameters (binary path, device name, API key, cache...) are configured in the interface and persisted.
- **Bluetooth speaker** — the Pi behaves as an A2DP speaker: phones connect without confirmation (auto-pairing). Visible name, discoverability and pairing are managed from the interface; high-quality codecs (SBC, AAC, aptX, LDAC depending on hardware) negotiated by PipeWire/WirePlumber.
- **AirPlay** — the Pi shows up as an AirPlay speaker for iPhone/iPad/Mac through shairport-sync, compiled with its native PipeWire backend and piloted by the server: enabled from the interface, announced name configurable, source exclusivity both ways (an incoming AirPlay stream cuts the radios; starting a radio drops the AirPlay session). Also selectable as a source in the UNDOK app.
- **Cast (experimental)** — the Pi shows up as a Chromecast Audio receiver through vibecast, installed from the Cast view (no root), with piondes acting as its audio-only player: full session (title, artwork, seek, volume), source exclusivity both ways. Works with YouTube, YouTube Music and third-party apps with a Cast button — validated with Podcast Addict and the Radio France app — plus senders speaking the standard Cast media namespace (Home Assistant `play_media`, file browsers…): queue-casting senders get next/previous and auto-advance across episodes. System-wide screen mirroring is not supported (Bluetooth A2DP covers whole-phone audio). Sender note: stock Google-certified Android phones currently reject this device identity at the Cast auth challenge and do not list the Pi — an open gap, not a hard limit (the reference lab receiver works with stock phones through a fresh AirReceiver identity; see `plans/CAST_PLAN.md` §17); until it is closed, stock phones stream over Bluetooth A2DP. Validated senders today: desktop Chrome and de-Googled/patched-GMS phones. Google Cast device authentication requires a user-provided certificate bundle — never shipped with the image; see `plans/CAST_CERTS.md` for how to obtain one (shared, revocable identity: experimental by nature).
- **Internet radio** — import VLC playlists (XSPF) or M3U from a URL or by file upload. Stations and favourites persisted, streams played by mpv.
- **Podcasts** — subscribe to any RSS/Atom feed (Radio France, iTunes extensions supported): episodes imported without duplicates, a persistent playback queue with drag-and-drop reordering, resume-where-you-left-off across reboots, playback speed and skips, optional downloads for offline listening (interrupted downloads are never treated as available), automatic episode discovery and optional auto-queue/auto-download per subscription. Episodes play through mpv as a first-class audio source, with the same source exclusivity as the radios.
- **Source exclusivity** — only one source plays at a time, enforced by the backend in both directions: starting Spotify stops the radios, starting a radio pauses Spotify and disconnects Bluetooth, an incoming Bluetooth stream (triggered from the Spotify app or the phone) cuts the other sources.
- **Snapcast multiroom** — three independent modes: *client* (the Pi joins a snapserver and plays the multiroom on its DAC), *sharing* (the Pi's local sources are routed to a virtual sink and pushed as PCM to the snapserver, for whole-house playback) and *local server* (piondes runs the Pi's snapserver, other rooms connect to it). Snapserver address and latency are configured in the interface, along with automatic start at boot (configured server or mDNS discovery of a snapserver on the network); when a stream arrives from the snapserver, the other sources are cut.
- **UNDOK control (FSAPI)** — the Pi appears as a SmartRadio in the Android UNDOK app (Frontier Silicon protocol): automatic discovery on the network, volume, mode switching, standby and the Browse button (favourites and DAB+ as well as internet radio stations). Unique identity per install: several Pis coexist as as many distinct devices.
- **AI agent control (MCP)** — piondes embeds an MCP server (Model Context Protocol) on `POST /mcp`: an AI assistant can read the current track, set the volume, switch sources, play a radio (DAB+ or internet), skip to the next song and drive Snapcast. Disabled by default, enabled from Settings (persisted); the Pi's room in the house (`device_location`, e.g. "Kitchen") lets the agent target the right room, and the `/piondes` skill (`skills/`) handles the selection among several Pis. Integration guide for Claude Code, pi, Vibe and Hermes: [MCP_INTEGRATION.md](MCP_INTEGRATION.md).
- **Alarms & sleep timer** — wake up to a favorite station (DAB+ or internet radio only, chosen from the favourites): scheduled by local time, repeated on selected days or one-shot, gentle 60 s fade-in to the target volume, 9-minute snooze, pre-alarm volume restored on stop; a sleep timer stops playback after a delay. A dedicated view in the interface, and MCP tools (`set_alarm`, `list_alarms`, `cancel_alarm`, `set_sleep_timer`) so an agent can handle "wake me up at 7 with FIP in the kitchen".
- **Parametric EQ & impulse response (DSP)** — a virtual `piondes_dsp` sink built on PipeWire's native `module-filter-chain` (built-in `bq_*` biquads and `convolver`, no external plugin): preamp, peaking/low-shelf/high-shelf/low-pass/high-pass bands with a live response curve, named presets (9 built-in listening presets: Neutral, Speech & talk, Classical, Pop, Night, Low bitrate, Small speakers, Bass boost, Old recordings), APO/AutoEQ import and an optional convolution IR (WAV). Disabled by default; enabling it restarts PipeWire (~3 s audio gap), then multiroom sharing and Spotify (Soloist) are restored automatically. An optional **camillaDSP engine** (advanced, one-click install from the web UI, no root) applies EQ changes on the fly, with no audio interruption. Drag the band handles on the curve, search an AutoEq profile for your headphones, watch live VU/clipping/load meters or the 64-band spectrum analyzer, and take full YAML control when needed. Design notes: [DSP_PLAN.md](plans/DSP_PLAN.md).

State is **persisted server-side** (not in the browser): favourites, stations, settings and volume survive Pi reboots.

## Supported hardware

Required:

- A **Raspberry Pi 2, 3, 4 or 5** — Pi 2: Raspberry Pi OS Lite Trixie 32-bit (armhf); Pi 3/4/5: Lite Trixie 64-bit (aarch64), Debian 13. The Pi 1 and Zero are armv6: **not supported** by Trixie 32-bit.
- A micro-SD card (16 GB or more).
- Network access (Ethernet or Wi-Fi).

Other ARM boards (Banana Pi, Orange Pi…) run PiOndes through the [advanced installation](#advanced-installation-other-arm-boards). Audio goes through the Pi's own output or an I2S DAC — see the next sections.

## Quick installation

One step on a Raspberry Pi: flash the **prebuilt PiOndes image** with
[Raspberry Pi Imager](https://www.raspberrypi.com/software/) — the image
ships the OS and every component already installed.

```bash
rpi-imager --repo https://github.com/piondes/piondes-app/releases/download/images-latest/os_list.json
```

Pick the image matching your Pi (**64-bit** for a Pi 3/4/5, **32-bit** for a
Pi 2), set up the **username and password**, **SSH** and the **Wi-Fi** in
the Imager's OS customisation panel, and write the card. On first boot, a
dedicated service binds the image to the user created at flash time and
starts the interface.

A **step-by-step beginner guide with screenshots** (DAC, Spotify,
multiroom) is on the project website: <https://piondes.github.io/guide.html>.
The complete guide — methods, verification, DAC, updating, troubleshooting —
is [INSTALL.md](INSTALL.md) (French version: [INSTALL_FR.md](INSTALL_FR.md)).

## First boot and the web interface

After one to two minutes, the interface is available on
`http://<pi-ip>:8080/` (find the IP on the router, or
`ping <hostname>.local`):

- the **language** (French/English) is chosen top right and remembered by
  the browser;
- the **Settings** page shows the status of every component ("Installed",
  "Missing");
- the REST API is documented and interactive on
  `http://<pi-ip>:8080/swagger-ui/` (OpenAPI spec generated from the code,
  served on `/api-docs/openapi.json`).

All settings are editable from the web interface and persisted in
`~/.config/piondes/config.toml` (or `$PIONDES_CONFIG_PATH` if set); the
file is written with a `config.toml.bak` backup copy on each save. It
notably contains: the default DAB+ channel, DAB+ favourites and last
scan, internet radio stations, the multiroom mode, the global volume, the
Bluetooth name, the full Soloist settings (the API key is a secret: stored
locally, never returned by the API).

## Audio sources and equipment

| Source | Equipment |
|---|---|
| DAB+ and FM radio | RTL-SDR dongle (RTL2832U, e.g. with R820T2) + antenna |
| Spotify Connect | Spotify Premium account + Soloist API key (free, from Spotify for Developers) |
| Bluetooth speaker | the Pi's on-board Bluetooth, or a USB dongle |
| AirPlay | nothing extra |
| Cast (receiver) | a `certs.json` device-certificate bundle, provided by the user (see `plans/CAST_CERTS.md`) — vibecast itself installs from the Cast view |
| Internet radio | nothing extra |
| Podcasts | nothing extra |
| Audio output | the Pi's own output, or an I2S DAC HAT (HiFiBerry, IQaudio, Allo, JustBoom, PiFi, Audiophonics…) — picked from the Settings page |
| Multiroom | one Pi per room, or any existing snapserver |

## Complementary documentation

- [INSTALL.md](INSTALL.md) / [INSTALL_FR.md](INSTALL_FR.md) — complete installation guide (recommended image method, advanced Ansible method, manual/dev path, DAC, updating, troubleshooting).
- Project website — beginner [guide](https://piondes.github.io/guide.html) with screenshots and [videos](https://piondes.github.io/videos.html) of the interface, in French and English.
- [MCP_INTEGRATION.md](MCP_INTEGRATION.md) — controlling PiOndes from an AI agent (Claude Code, pi, Vibe, Hermes) and from the UNDOK app.
- [Development.md](Development.md) — building, testing, cross-compiling, release process.
- [`install/image/README.md`](install/image/README.md) — the prebuilt SD images: contents, build, publication.

## Advanced installation (other ARM boards)

The prebuilt image targets Raspberry Pi hardware. For another ARM board
(Banana Pi, Orange Pi…), start from a **Debian 13 Trixie** image for your
board and provision with the Ansible playbooks:

```bash
# 64-bit board:
ansible-playbook -i <pi-ip>, install/ansible/piondes-aarch64.yml -u <ssh-user>

# 32-bit board:
ansible-playbook -i <pi-ip>, install/ansible/piondes-armhf.yml -u <ssh-user>
```

The playbook installs everything: system packages (PipeWire,
WirePlumber, BlueZ, mpv), Snapcast, Soloist, welle-cli (compiled, with
the armhf patch on 32-bit) and the piondes server — by default the
**GitHub release** binary (`-e piondes_release=v0.7.16` to change,
`-e piondes_binary=…` to test a self-compiled binary). It also sets up
the user systemd service, the sudo helpers (`config.txt`, clean
shutdown, update from the interface) and the dedicated sudoers entry.
Full details — variables, inventory, SSH host key — in
[INSTALL.md](INSTALL.md).

## Development and contributing

A single **Rust** binary ([axum](https://github.com/tokio-rs/axum)
framework) serves the REST + WebSocket API, orchestrates the audio
sources and delivers the embedded front (rust-embed). The
**Vue 3 + TypeScript + Tailwind CSS** client (Vite) talks to the typed
API.

```
Browser ──── HTTP/WS ───> piondes (Rust)
                           ├── DAB+     : welle-cli subprocess + mpv (MP3 stream)
                           ├── Spotify   : Soloist subprocess + WebSocket to its API
                           ├── Bluetooth : D-Bus (BlueZ) — audio through PipeWire
                           ├── IP radio  : mpv on http(s) streams
                           └── Audio     : PipeWire (global volume, routing)
```

- `server/` — Rust backend: `src/sources/` (one module per source), `src/api/` (REST routes + WebSocket, UNDOK/FSAPI server, MCP server), `src/fsapi/` (UNDOK protocol + SSDP discovery), `src/config/` (persistent TOML configuration), `src/audio/` (PipeWire), `src/stale.rs` (orphan cleanup at startup).
- `web/` — Vue 3 front: one view per source, Pinia stores, typed HTTP client, installable PWA.
- `skills/` — `/piondes` skill: control by an AI agent through the MCP servers (one per Pi in the house).
- `install/` — installation script, user systemd unit, example configuration.

```bash
cd server && cargo test          # unit tests (mocked sources)
cd server && cargo clippy       # must be warning-free
cd web && npm run lint          # oxlint + eslint
cd web && npm run build         # Vite build (consumed by the backend)
cd web && npm run dev           # dev server with proxy to the backend
```

Detailed development conventions (style, source exclusivity, child
process management, known pitfalls) are in [`CLAUDE.md`](CLAUDE.md); the
contribution and release workflow is in
[Development.md](Development.md).

## Useful links

- Repository: <https://github.com/piondes/piondes-app>
- Website: <https://piondes.github.io/> (beginner guide, videos)
- Releases: <https://github.com/piondes/piondes-app/releases> — server binaries (`v*`) and SD images (`image-v*`, stable image list under `images-latest`)
- Raspberry Pi Imager image list: <https://github.com/piondes/piondes-app/releases/download/images-latest/os_list.json>
- License: [MIT](LICENSE)
