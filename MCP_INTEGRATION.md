# PiOndes — MCP servers and skill integration / Intégration des serveurs MCP et du skill

[English](#english) · [Français](#français)

---

<a id="english"></a>

# English

Each Raspberry Pi running PiOndes embeds an **MCP server** (Model
Context Protocol, streamable HTTP) that lets an AI agent drive the
speaker: read the current track, set the volume, switch sources, play
a DAB+ or internet radio station, start/stop the local Snapcast
server or share the Pi's audio to the multiroom.

- **Endpoint**: `http://<pi-ip>:8080/mcp` (HTTP POST — streamable
  HTTP, **not** stdio, **not** legacy SSE)
- **Authentication**: none
- **One server per room**: configure one entry per Pi; the skill (below)
  picks the right one from the room each Pi declares.

Prerequisites on each Pi (web interface, Settings page):

1. Enable **"MCP server (AI assistant)"** — persisted across reboots.
2. Fill in **the room of the Pi in the house** (e.g. "Kitchen") — the
   agent uses it to target "turn up the volume in the kitchen".

Example inventory used throughout this guide:

| Server name | Pi | Room |
|---|---|---|
| `piondes-kitchen` | 192.168.1.38 | Kitchen |
| `piondes-bedroom` | 192.168.1.144 | Master bedroom |
| `piondes-living` | 192.168.1.180 | Living room |

Exposed tools (identical on every Pi): `get_device_info`,
`get_playback_status`, `list_internet_radio_stations`, `set_volume`,
`select_source`, `play_dab_station`, `play_internet_radio`,
`next_track`, `snapcast_server`, `snapcast_sharing`, `list_alarms`,
`set_alarm`, `cancel_alarm`, `set_sleep_timer`.

## Claude Code

```bash
# per server (user scope by default; --scope project writes .mcp.json)
claude mcp add --transport http piondes-kitchen http://192.168.1.38:8080/mcp
claude mcp add --transport http piondes-bedroom http://192.168.1.144:8080/mcp
claude mcp add --transport http piondes-living http://192.168.1.180:8080/mcp
claude mcp list
```

Or in a project's `.mcp.json`:

```json
{
  "mcpServers": {
    "piondes-kitchen": { "type": "http", "url": "http://192.168.1.38:8080/mcp" },
    "piondes-bedroom": { "type": "http", "url": "http://192.168.1.144:8080/mcp" },
    "piondes-living": { "type": "http", "url": "http://192.168.1.180:8080/mcp" }
  }
}
```

Skill: copy the `skills/piondes/` directory of the repository into
`~/.claude/skills/` (personal) or `.claude/skills/` (project). It is
invoked with `/piondes <request>` (e.g. `/piondes turn up the volume
in the kitchen`).

## pi

```bash
# user level by default; add -l to write the project configuration
pi mcp add piondes-kitchen --url http://192.168.1.38:8080/mcp
pi mcp add piondes-bedroom --url http://192.168.1.144:8080/mcp
pi mcp add piondes-living --url http://192.168.1.180:8080/mcp
pi mcp list
```

Or in `~/.pi/agent/mcp.json` (user) / `.pi/mcp.json` (project):

```json
{
  "mcpServers": {
    "piondes-kitchen": { "url": "http://192.168.1.38:8080/mcp" },
    "piondes-bedroom": { "url": "http://192.168.1.144:8080/mcp" },
    "piondes-living": { "url": "http://192.168.1.180:8080/mcp" }
  }
}
```

Skill: copy `skills/piondes/` into `~/.pi/agent/skills/` (user) or
`.pi/skills/` (project); the Agent Skills standard locations
(`~/.agents/skills/`, `.agents/skills/`) are also supported. Invoke
with `/skill:piondes <request>`.

## Vibe (Mistral)

In `~/.vibe/config.toml` (user) or `.vibe/config.toml` (trusted
project):

```toml
[[mcp_servers]]
name = "piondes-kitchen"
transport = "http"
url = "http://192.168.1.38:8080/mcp"

[[mcp_servers]]
name = "piondes-bedroom"
transport = "http"
url = "http://192.168.1.144:8080/mcp"

[[mcp_servers]]
name = "piondes-living"
transport = "http"
url = "http://192.168.1.180:8080/mcp"
```

(No `auth` section: piondes does not require authentication.) Reload
with `/reload` in the session.

Skill: copy `skills/piondes/` into `~/.vibe/skills/` (user),
`.vibe/skills/` (project) or `~/.agents/skills/`. Invoke with
`/piondes <request>`.

## Hermes

In `config.yaml` (standard `mcpServers` schema):

```yaml
mcpServers:
  piondes-kitchen:
    type: http
    url: http://192.168.1.38:8080/mcp
  piondes-bedroom:
    type: http
    url: http://192.168.1.144:8080/mcp
  piondes-living:
    type: http
    url: http://192.168.1.180:8080/mcp
```

If Hermes uses a slightly different schema, the two frequent variants
are a `mcp.servers:` nesting or a list of `{name, url}` entries —
whatever the shape, the only per-server facts are the **URL**
`http://<pi-ip>:8080/mcp` and the **HTTP (streamable)** transport.

If Hermes supports Agent Skills directories, copy `skills/piondes/`
into its skills directory to get the same smart routing.

## Verifying

From a machine on the LAN, a configured agent answers questions like
"what is playing in the kitchen?". To check a server by hand:

```bash
curl -s http://192.168.1.38:8080/mcp \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"curl","version":"0"}}}'
```

A `serverInfo` with `"name": "piondes"` answers. Common issues:
"connection refused" → piondes not running on the Pi (`systemctl
--user status piondes`); tools not listed → MCP disabled in Settings.

---

<a id="français"></a>

# Français

Chaque Raspberry Pi sous PiOndes embarque un **serveur MCP** (Model
Context Protocol, streamable HTTP) qui permet à un agent IA de
piloter l'enceinte : lire le morceau en cours, régler le volume,
changer de source, jouer une radio DAB+ ou internet, démarrer/arrêter
le snapserver local ou partager le son du Pi vers le multiroom.

- **Point d'accès** : `http://<ip-du-pi>:8080/mcp` (HTTP POST —
  streamable HTTP, **pas** stdio, **pas** SSE legacy)
- **Authentification** : aucune
- **Un serveur par pièce** : configurez une entrée par Pi ; le skill
  (ci-dessous) choisit le bon d'après la pièce déclarée par chacun.

Prérequis sur chaque Pi (interface web, page Réglages) :

1. Activer **« Serveur MCP (assistant IA) »** — conservé après
   redémarrage.
2. Renseigner **l'emplacement du Pi dans la maison** (ex. « Cuisine »)
   — l'agent s'en sert pour cibler « augmente le volume dans la
   cuisine ».

Exemple d'inventaire utilisé dans ce guide :

| Nom du serveur | Pi | Pièce |
|---|---|---|
| `piondes-cuisine` | 192.168.1.38 | Cuisine |
| `piondes-chambre-parent` | 192.168.1.144 | Chambre parent |
| `piondes-salon` | 192.168.1.180 | Salle |

Outils exposés (identiques sur chaque Pi) : `get_device_info`,
`get_playback_status`, `list_internet_radio_stations`, `set_volume`,
`select_source`, `play_dab_station`, `play_internet_radio`,
`next_track`, `snapcast_server`, `snapcast_sharing`, `list_alarms`,
`set_alarm`, `cancel_alarm`, `set_sleep_timer`.

## Claude Code

```bash
# par serveur (portée utilisateur par défaut ; --scope project écrit .mcp.json)
claude mcp add --transport http piondes-cuisine http://192.168.1.38:8080/mcp
claude mcp add --transport http piondes-chambre-parent http://192.168.1.144:8080/mcp
claude mcp add --transport http piondes-salon http://192.168.1.180:8080/mcp
claude mcp list
```

Ou dans le `.mcp.json` d'un projet :

```json
{
  "mcpServers": {
    "piondes-cuisine": { "type": "http", "url": "http://192.168.1.38:8080/mcp" },
    "piondes-chambre-parent": { "type": "http", "url": "http://192.168.1.144:8080/mcp" },
    "piondes-salon": { "type": "http", "url": "http://192.168.1.180:8080/mcp" }
  }
}
```

Skill : copier le répertoire `skills/piondes/` du dépôt dans
`~/.claude/skills/` (personnel) ou `.claude/skills/` (projet).
Invoqué par `/piondes <demande>` (ex. `/piondes augmente le volume
dans la cuisine`).

## pi

```bash
# niveau utilisateur par défaut ; ajouter -l pour la configuration projet
pi mcp add piondes-cuisine --url http://192.168.1.38:8080/mcp
pi mcp add piondes-chambre-parent --url http://192.168.1.144:8080/mcp
pi mcp add piondes-salon --url http://192.168.1.180:8080/mcp
pi mcp list
```

Ou dans `~/.pi/agent/mcp.json` (utilisateur) / `.pi/mcp.json`
(projet) :

```json
{
  "mcpServers": {
    "piondes-cuisine": { "url": "http://192.168.1.38:8080/mcp" },
    "piondes-chambre-parent": { "url": "http://192.168.1.144:8080/mcp" },
    "piondes-salon": { "url": "http://192.168.1.180:8080/mcp" }
  }
}
```

Skill : copier `skills/piondes/` dans `~/.pi/agent/skills/`
(utilisateur) ou `.pi/skills/` (projet) ; les emplacements standard
Agent Skills (`~/.agents/skills/`, `.agents/skills/`) sont aussi
reconnus. Invocation : `/skill:piondes <demande>`.

## Vibe (Mistral)

Dans `~/.vibe/config.toml` (utilisateur) ou `.vibe/config.toml`
(projet de confiance) :

```toml
[[mcp_servers]]
name = "piondes-cuisine"
transport = "http"
url = "http://192.168.1.38:8080/mcp"

[[mcp_servers]]
name = "piondes-chambre-parent"
transport = "http"
url = "http://192.168.1.144:8080/mcp"

[[mcp_servers]]
name = "piondes-salon"
transport = "http"
url = "http://192.168.1.180:8080/mcp"
```

(Pas de section `auth` : piondes ne demande pas d'authentification.)
Recharger avec `/reload` dans la session.

Skill : copier `skills/piondes/` dans `~/.vibe/skills/`
(utilisateur), `.vibe/skills/` (projet) ou `~/.agents/skills/`.
Invocation : `/piondes <demande>`.

## Hermes

Dans `config.yaml` (schéma standard `mcpServers`) :

```yaml
mcpServers:
  piondes-cuisine:
    type: http
    url: http://192.168.1.38:8080/mcp
  piondes-chambre-parent:
    type: http
    url: http://192.168.1.144:8080/mcp
  piondes-salon:
    type: http
    url: http://192.168.1.180:8080/mcp
```

Si Hermes utilise un schéma légèrement différent, les deux variantes
fréquentes sont l'imbrication `mcp.servers:` ou une liste d'entrées
`{name, url}` — quelle que soit la forme, les seules données par
serveur sont l'**URL** `http://<ip-du-pi>:8080/mcp` et le transport
**HTTP (streamable)**.

Si Hermes gère les répertoires Agent Skills, copier `skills/piondes/`
dans son répertoire de skills pour obtenir le même routage intelligent.

## Vérification

Depuis une machine du réseau local, un agent configuré répond à des
demandes comme « qu'est-ce qui joue dans la cuisine ? ». Pour tester
un serveur à la main :

```bash
curl -s http://192.168.1.38:8080/mcp \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"curl","version":"0"}}}'
```

Un `serverInfo` avec `"name": "piondes"` répond. Problèmes courants :
« connection refused » → piondes ne tourne pas sur le Pi (`systemctl
--user status piondes`) ; outils absents → MCP désactivé dans les
Réglages.
