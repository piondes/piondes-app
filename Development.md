# PiOndes — Development Guide

This document explains how to build PiOndes locally, run the tests, cross-compile
for a Raspberry Pi, deploy to a real device, and where the OpenAPI descriptor and
the other developer-facing interfaces live. For end-user installation, see
[INSTALL.md](INSTALL.md) (English) or [INSTALL_FR.md](INSTALL_FR.md) (French).

PiOndes is a single Rust (axum) server that orchestrates the audio sources
(DAB+, internet radio, Spotify Connect, Bluetooth A2DP, Snapcast multiroom)
and serves a Vue 3 + TypeScript web front-end. The front-end is **embedded in
the binary** via `rust-embed`, so a release build of `server/` must always be
preceded by a build of `web/`.

## Repository layout

| Path | Contents |
|---|---|
| `server/` | Rust backend (axum): REST API, WebSocket events, MCP server, audio orchestration |
| `web/` | Vue 3 + TypeScript + Tailwind front-end (Vite), PWA |
| `install/` | `install.sh` and the Ansible playbooks (`install/ansible/`) |
| `skills/piondes/` | `/piondes` agent skill driving the MCP servers |
| `piondes.github.io/` | Sources of the project website (separate git repository) |
| `MCP_INTEGRATION.md` | Setting up the MCP servers + skill in Claude Code, pi, Vibe, Hermes |
| `plans/` | Internal notes / feature plans (`DSP_PLAN.md`, `AIRPLAY_PLAN.md`, …) |
| `CLAUDE.md` | Internal notes for coding agents (architecture, conventions) |

Key backend modules:

- `server/src/api/` — one file per source (`dab.rs`, `radio.rs`, `spotify.rs`,
  `bluetooth.rs`, `multiroom.rs`, `airplay.rs`, …) plus `alarms.rs`, `dsp.rs`,
  `system.rs`, `update.rs`, `docs.rs` (OpenAPI) and `ws.rs` (WebSocket events).
- `server/src/sources/` — the source implementations and the PipeWire plumbing.
- `server/src/fsapi/` — the FSAPI/UNDOK compatibility server (port 80).
- `server/src/config/` — persisted configuration (TOML).

## Prerequisites

- Rust (stable) with the cross linkers installed for the targets you build:
  `aarch64-linux-gnu-gcc` and/or `arm-linux-gnueabihf-gcc`. The linkers are
  wired in `server/.cargo/config.toml`.
- Node.js + npm (for `web/`).
- On the target Pi: `welle-cli`, `soloist`, `snapclient`, `snapserver`, `mpv`,
  `bluez` — installed by `install.sh` or the Ansible playbooks.

## Building

The web front-end is embedded at compile time (`#[folder = "../web/dist/"]`),
so build it first:

```bash
# Front-end
cd web
npm install
npm run build          # type-check + vite build into web/dist/

# Backend (host build)
cd ../server
cargo build
```

For front-end development, `npm run dev` starts Vite with a proxy that
forwards `/api` to a backend on `http://localhost:8080` — run the Rust server
(with its embedded front or any dev instance) alongside it.

## Cross-compiling for a Raspberry Pi

```bash
# Build the front-end first (see above), then:
cd server
cargo build --release --target aarch64-unknown-linux-gnu   # Pi 3/4/5 (64-bit)
cargo build --release --target armv7-unknown-linux-gnueabihf # Pi 1/2 (armhf)
```

The resulting binary is `server/target/<target>/release/piondes`; it contains
the web front-end and needs no extra asset files.

## Deploying to a Pi manually

On a Pi already installed (via `install.sh` or Ansible), the `piondes-update`
sudoers helper swaps the binary and the service can be restarted:

```bash
scp server/target/aarch64-unknown-linux-gnu/release/piondes \
    <user>@<pi>:/tmp/piondes-p
ssh <user>@<pi> 'sudo piondes-update /tmp/piondes-p && systemctl --user restart piondes'
```

Notes:

- The web UI is a PWA: after a front-end update, reload the page once or twice
  so the service worker picks up the new version.
- `piondes-update` copies to `/usr/local/bin/piondes`; restarting the service
  also kills a local snapserver started by it — restart it from Settings or
  `POST /api/multiroom/server {"enabled":true}` if you test multiroom.

## Tests, lint, formatting

Before every commit, the full gate must pass:

```bash
# Backend
cd server
cargo fmt
cargo clippy        # must be warning-free
cargo test

# Front-end
cd web
npm run type-check
npm run lint
npm run build
```

Commit conventions: Conventional Commits style, subject line in French
(`feat(dab): ...`, `fix(multiroom): ...`), no emoji.

## REST API and the OpenAPI descriptor

The REST API is documented with an OpenAPI 3 spec generated from the
`#[utoipa::path]` annotations on the handlers — there is no hand-written spec
file. To get the spec, run the server and fetch:

- **OpenAPI JSON**: `GET /api-docs/openapi.json`
- **Swagger UI**: `http://<pi>:8080/swagger-ui` (assets embedded in the
  binary, works offline)

When you add or change an endpoint:

1. Annotate the handler with `#[utoipa::path(...)]` (schemas derive
   `utoipa::ToSchema`).
2. Register the handler in the `paths(...)` list of `server/src/api/docs.rs`.
3. Check the result in Swagger UI — the spec is generated, so an annotation
   mistake silently omits the endpoint rather than failing the build.

### Interfaces outside the REST API

Not everything is covered by the OpenAPI spec; three other interfaces exist:

- **WebSocket** — `GET /api/ws`: real-time events (now-playing, source state,
  alarms). See `server/src/api/ws.rs`.
- **MCP** — `POST /mcp`: JSON-RPC server for AI assistants (current track,
  volume, sources, radio selection, alarms, Snapcast). Disabled by default,
  enabled from Settings. See [MCP_INTEGRATION.md](MCP_INTEGRATION.md) and
  `server/src/api/mcp.rs`.
- **FSAPI/UNDOK** — served on port 80 so the UNDOK app can discover and drive
  the device. See `server/src/fsapi/`.

## Releases

Releases are published by the [`release`](.github/workflows/release.yml)
workflow, triggered by any push to the `release` branch:

1. Cross-compile aarch64 + armv7, produce
   `piondes-<version>-aarch64` / `piondes-<version>-armv7` and `SHA256SUMS`.
2. Publish the GitHub Release tagged from the `version` field of
   `server/Cargo.toml`.

To prepare a release `vX.Y.Z`:

1. On `main`, bump `version` in `server/Cargo.toml` (and `Cargo.lock`).
2. Update the default `piondes_release` in
   `install/ansible/piondes-aarch64.yml` and `install/ansible/piondes-armhf.yml`
   to the new tag.
3. Open a PR `main` → `release`. Merging it builds and publishes the release.

## Contributing

1. Fork or branch from `main` (feature branches: `feat/...`, `fix/...`).
2. Make your change, keeping the module boundaries described in `CLAUDE.md`:
   modules talk through their public interfaces, not their internals.
3. Pass the full fmt/lint/test gate (see above) and update the docs when the
   user-visible behaviour changes: `README.md` / `README_FR.md`,
   `INSTALL.md` / `INSTALL_FR.md`, `MCP_INTEGRATION.md` and the website
   (`piondes.github.io/`, separate repo).
4. New API endpoints must be annotated and registered in the OpenAPI spec
   (see above).
5. Open a PR against `main`.
