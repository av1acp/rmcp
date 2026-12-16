# rmcp

**Self-hosted remote MCP server.** One small static binary that gives an MCP client
(Claude, opencode, Cursor, scripts, …) a shell and a filesystem on another machine —
Linux, Android/Termux, or Windows — over a token-protected HTTP endpoint.

- **Zero dependencies.** No crates, no runtime, no Node/Python on the target.
- **Single binary.** ~550–760 KB on the current CI targets.
- **35 tools.** Shell/PTY sessions, file read/write/edit, directory trees, search,
  chunked upload/download, process control, hashing, URL fetch, server introspection.
- **Public or private.** Works behind Tailscale Funnel, a Cloudflare named tunnel,
  a reverse proxy, or an SSH forward on a LAN/VPN.
- **Built-in tunnels (optional).** Quick Cloudflare tunnels and Pinggy, supervised
  with health checks, or run with `--tunnel none` and bring your own ingress.

> **Security warning**
> rmcp is a remote shell. Anyone who has the connector URL (which contains the token)
> can run commands and read/write files **as the user rmcp runs as**. There is no
> sandbox and no per-command confirmation. Read [docs/SECURITY.md](docs/SECURITY.md)
> before exposing it to the internet.

---

## Quick start

```bash
# build (Rust 1.70+)
cargo build --release

# start in the background with no built-in tunnel
./target/release/rmcp start --tunnel none

# show the connector URL
./target/release/rmcp url
```

Output looks like:

```
no public URL yet
[local]
  MCP URL:   http://127.0.0.1:8765/mcp/<48-hex-token>
```

Give the MCP URL to your client. The token is also stored in
`~/.rmcp/token` (`%USERPROFILE%\.rmcp\token` on Windows); the dashboard is at
`/dash/<token>` on the same base URL.

Smoke test:

```bash
BASE=http://127.0.0.1:8765
TOKEN=$(cat ~/.rmcp/token)

curl -s "$BASE/health"                       # -> ok
curl -s -X POST "$BASE/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' | jq '.result.tools | length'
# -> 35
```

---

## Platforms

Prebuilt binaries are produced by CI (`.github/workflows/build.yml`):

| Target | Where it runs |
| --- | --- |
| `x86_64-unknown-linux-musl` | Linux x86_64 (static) |
| `aarch64-unknown-linux-musl` | Linux ARM64 / Raspberry Pi (static) |
| `aarch64-linux-android` | Android / Termux ARM64 |
| `x86_64-linux-android` | Android x86_64 emulators |
| `x86_64-pc-windows-msvc` | Windows 10/11 x64 |
| `aarch64-pc-windows-msvc` | Windows on ARM |

Artifacts are uploaded per target; tags matching `v*` also publish a GitHub Release
with all binaries.

---

## How it works

```
MCP client ──HTTPS──▶ ingress (Tailscale Funnel / tunnel / proxy)
                          │
                          ▼
                 rmcp HTTP server 127.0.0.1:8765
                 ├── /mcp/<token>     JSON-RPC (MCP)
                 ├── /dash/<token>    live dashboard
                 ├── /status/<token>  status JSON
                 ├── /dl/<token>      raw download
                 ├── /up/<token>      raw upload
                 └── /health          unauthenticated health probe
                          │
                          ├── shell sessions (pipes or PTY)
                          ├── filesystem tools
                          └── search / transfer / introspection
```

The server binds **loopback only**. Public access is deliberately somebody else's
problem: a tunnel, Tailscale Funnel, or a reverse proxy terminates TLS and forwards
to `127.0.0.1:8765`.

Details: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

---

## Common commands

```bash
rmcp start [--port 8765] [--tunnel none|cloudflare|pinggy|cloudflare,pinggy]
rmcp serve                 # foreground
rmcp stop | restart | status | url
rmcp rotate                # new token; old URL dies immediately
rmcp logs                  # dump recent server + call log
rmcp monitor               # live view
rmcp install-boot          # Termux:Boot autostart
```

Full reference: [docs/CLI.md](docs/CLI.md).

---

## Connecting clients

| Client | Shape |
| --- | --- |
| Generic HTTP MCP | `https://<host>/mcp/<token>` |
| Bearer-header client | `POST https://<host>/mcp` + `Authorization: Bearer <token>` |
| Claude Code | `claude mcp add --transport http rmcp https://<host>/mcp/<token>` |
| Claude Desktop | `npx mcp-remote https://<host>/mcp/<token>` |
| opencode | `"mcp": { "rmcp": { "type": "remote", "url": "..." } }` |
| Cursor | `~/.cursor/mcp.json` → `mcpServers.rmcp.url` |
| curl / scripts | JSON-RPC over HTTP, see below |

Full client recipes: [docs/CLIENTS.md](docs/CLIENTS.md).

---

## Deploying on Windows with Tailscale Funnel

The recommended stable setup:

1. Copy `rmcp-x86_64-pc-windows-msvc.exe` to a permanent path.
2. Run it under **Task Scheduler** (Windows OpenSSH kills children started directly
   from an SSH session when that session ends).
3. Point Tailscale Funnel at `127.0.0.1:8765`.

Step-by-step, including the exact scheduled-task recipe, verification, upgrade and
uninstall: [docs/DEPLOY-WINDOWS-FUNNEL.md](docs/DEPLOY-WINDOWS-FUNNEL.md).

---

## Documentation

| Document | Contents |
| --- | --- |
| [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | Modules, request flow, data directory, concurrency, limits |
| [docs/CLI.md](docs/CLI.md) | Every command, option, environment variable, autostart |
| [docs/TOOLS.md](docs/TOOLS.md) | All 35 MCP tools: arguments, behavior, limits, examples |
| [docs/HTTP-API.md](docs/HTTP-API.md) | Auth, routes, JSON-RPC methods, error shapes, curl recipes |
| [docs/CLIENTS.md](docs/CLIENTS.md) | Claude, opencode, Cursor, mcp-remote, raw HTTP |
| [docs/DEPLOY-WINDOWS-FUNNEL.md](docs/DEPLOY-WINDOWS-FUNNEL.md) | Windows + Task Scheduler + Tailscale Funnel |
| [docs/SECURITY.md](docs/SECURITY.md) | Token model, exposure, rotation, prompt-injection risk |
| [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) | 404s, port conflicts, Funnel 502, tunnel rate limits, Windows quirks |
| [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) | Build, cross-compile, CI, tests, adding a tool |

---

## Design constraints

- **No external crates.** HTTP, JSON, base64, SHA-256, random tokens and process
  handling are implemented in-tree. This keeps builds reproducible and binaries tiny.
- **Loopback only.** The listener never binds `0.0.0.0`.
- **Token in URL or Bearer header.** 24 random bytes, hex-encoded (48 characters).
  Compared in constant time; failures are delayed by 700 ms.
- **JSON responses, no SSE.** `POST /mcp/<token>` returns `application/json` for
  each request. Notifications get `202 Accepted`.
- **Explicit limits.** 64 MiB request bodies, 4 MiB process output ring buffer,
  8 MiB inline file reads, 4 MiB transfer chunks, 128 concurrent HTTP connections.

---

## Status

`rmcp` is a small, deliberately boring tool. It is feature-complete for remote
shell + file workflows and is easy to audit: the whole server is ~1,700 lines of
Rust with no dependencies.
