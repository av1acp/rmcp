# Architecture

This document explains how rmcp is put together: modules, the HTTP/MCP request flow,
process sessions, search, tunnels, the data directory, and the limits that matter in
practice.

---

## 1. Design goals

1. **One binary, no dependencies.** The target machine needs nothing but the binary
   (plus optional `curl`, `cloudflared`, `ssh` for optional features).
2. **Loopback-only listener.** Network exposure is delegated to a tunnel/proxy.
3. **Small auditable surface.** ~1,700 lines of Rust across seven modules.
4. **Useful over clever.** Shell sessions, files, search and transfer cover most
   remote-agent workflows without plugins.

Non-goals: multi-user accounts, sandboxing, per-tool approvals, a web UI beyond the
read-only dashboard, SSE streaming, resource subscriptions, prompts, or sampling.

---

## 2. Module map

| Module | Responsibility |
| --- | --- |
| `main.rs` | CLI parsing, `serve`/`supervise`/`start`/`stop`, status URL printing, log following |
| `http.rs` | HTTP/1.1 server, routing, auth, JSON-RPC dispatch, dashboard, `/dl` + `/up` |
| `json.rs` | Minimal JSON parser/serializer (depth limit 64, `\uXXXX` + surrogate pairs) |
| `sys.rs` | Paths, token generation/rotation, constant-time compare, logging, base64, SHA-256, process kill, shell discovery |
| `proc.rs` | Process sessions: pipes or PTY, ring buffer, stdin, wait heuristics, tree kill |
| `tools.rs` | Tool registry (name/description/schema) and all 35 implementations |
| `tunnel.rs` | Supervised Cloudflare/Pinggy tunnels, URL scraping, health watchdog, restart/backoff |

There is no async runtime. Threads are used directly:

- one accept loop;
- one thread per HTTP connection (capped at 128 active);
- one pump thread per process stream (stdout/stderr or PTY master);
- one waiter thread per spawned process;
- one thread per tunnel provider;
- one thread per tunnel output stream (stdout/stderr);
- one thread per search session.

---

## 3. Startup paths

### `rmcp serve [options]`

Foreground mode:

1. Refuses to start if `server.pid` points to a live process.
2. Binds `127.0.0.1:<port>` (default `8765`).
3. On Unix, cleans up tunnel PIDs left by a crashed instance.
4. Writes `server.pid`, `port`, clears `urls`, ensures `token` exists.
5. Starts tunnels (unless `--tunnel none`).
6. Prints the local MCP URL to stderr.
7. Serves HTTP until SIGTERM/SIGINT; then stops tunnels, kills sessions, removes
   `server.pid`, `urls`, `tunnel.pids`.

### `rmcp start [options]`

1. Refuses if a supervisor/server is already alive.
2. Spawns `rmcp supervise <options>` detached:
   - Unix: `setsid()`, stdio detached;
   - Windows: `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`.
3. Waits up to ~30 s for `server.pid` (and, if tunnels are enabled, for the expected
   number of public URLs).
4. Prints public URLs and the local URL.

### `rmcp supervise`

Writes `super.pid`, then loops:

- spawns `rmcp serve <options>`;
- if the child exits, restarts it after `1 + 2*fails` seconds;
- gives up after 5 consecutive failures that each lasted < 10 s;
- on stop, kills the child tree and removes `super.pid`.

This is what makes `start` survive a server crash (but **not** an SSH session ending
on Windows — see the deployment guide).

---

## 4. HTTP server

Implemented from scratch in `http.rs`.

### Connection handling

- `TcpListener` on `127.0.0.1:port`.
- Maximum **128** concurrent connections; excess connections are closed.
- Read/write timeout: **120 s**.
- HTTP/1.1 keep-alive by default; `Connection: close` honoured.
- Request headers capped at **32 KiB**.
- Request bodies: `Content-Length` or `Transfer-Encoding: chunked`.
- Responses always carry `Content-Length`; no chunked responses, no SSE.

### Routes

| Route | Methods | Auth | Purpose |
| --- | --- | --- | --- |
| `/health` | any (body must be empty) | no | Liveness probe; returns `ok` |
| `/mcp/<token>` | POST, DELETE | yes | MCP JSON-RPC endpoint |
| `/dash/<token>` | GET | yes | Live dashboard (HTML, polls `/status`) |
| `/status/<token>` | GET | yes | Status JSON |
| `/dl/<token>?path=…` | GET | yes | Raw file download |
| `/up/<token>?path=…` | PUT/POST | yes | Raw file upload (`.part` + rename) |
| anything else | — | — | `404 not found` |

Auth accepts either:

- the last path segment: `/mcp/<token>`, or
- `Authorization: Bearer <token>` (useful for `/mcp` without a token path).

Tokens are compared in constant time. A failed attempt is logged and delayed by
**700 ms**, then returns `404` with the same body as an unknown route, so a wrong
token is not distinguished from a missing route.

### MCP dispatch

`POST /mcp/<token>` parses JSON and dispatches:

| Method | Result |
| --- | --- |
| `initialize` | protocol version (echoes requested or `2025-06-18`), `capabilities.tools`, `serverInfo {name:"rmcp", version}`, usage instructions |
| `ping` | `{}` |
| `tools/list` | all 35 tool definitions |
| `tools/call` | executes a tool; tool failures are `isError: true` with HTTP 200 |
| `resources/list` | `[]` |
| `prompts/list` | `[]` |
| anything else | JSON-RPC `-32601` method not found |

Behaviour details:

- **Notifications** (no `id`) get `202 Accepted` with an empty body.
- **Batch arrays** are supported. Responses are returned as an array; if every item
  was a notification, the response is `202`.
- **Parse errors** return HTTP 400 with JSON-RPC `-32700`.
- **Body limit** for MCP is 64 MiB; larger requests get `413`.
- `DELETE /mcp/<token>` returns 200 (session teardown no-op; rmcp is stateless).
- A wrong HTTP method on a known route returns `405` (except `/health`, which does
  not check the method).
- No CORS headers are emitted; the dashboard is same-origin.

See [HTTP-API.md](HTTP-API.md) for wire examples.

### Call log

Every `tools/call` appends one JSON line to `calls.jsonl`:

```json
{"time":"2026-12-15T18:32:58Z","tool":"start_process","ok":true,"ms":42,"from":"203.0.113.7","args":"{\"command\":\"hostname\"}"}
```

- `from` is `CF-Connecting-IP`, else `X-Forwarded-For`, else `local`.
- Arguments are truncated to 400 bytes (UTF-8-safe) with `…`.
- `calls.jsonl` rotates to `calls.jsonl.1` at 5 MB (like `server.log`).
- In-memory per-tool stats power `get_usage_stats` (reset on restart).

---

## 5. Process sessions (`proc.rs`)

### Spawn

`start_process` resolves a shell:

| Platform | Default shell | Invocation |
| --- | --- | --- |
| Windows | `powershell` (configurable) | `-NoProfile -NonInteractive -Command <cmd>` |
| Windows (`cmd`/`cmd.exe`) | if configured | `/S /C <cmd>` |
| Unix | `$SHELL`, `/system/bin/sh` on Android, else `/bin/sh` | `-c <cmd>` |
| `root=true` | `root_shell` config → `~/shizuku/rish` → `su` | `-c <cmd>` (rish via `sh`) |

Working directory defaults to the user's home.

### PTY vs pipes

- **PTY** only on Linux/Android when `pty=true`: `posix_openpt`, `setsid`,
  `TIOCSCTTY`, `TERM=dumb`. Interactive programs and prompts work.
- **Pipes** everywhere else (including **all Windows**, where `pty` is ignored):
  stdin/stdout/stderr are separate pipes, process group on Unix.

### Output buffer

- 4 MiB ring buffer per session.
- Reading at `offset=0` consumes **new** output, up to 100,000 bytes per call; if more
  remains, the response ends with `[N more bytes, read again]`.
- `offset > 0` reads from that **zero-based line**.
- `offset < 0` reads the **last N lines**.
- `length` is the number of lines for non-zero offsets; it is ignored for
  `offset=0` (which always caps at 100,000 bytes).
- UTF-8 boundaries are respected when truncating.

### Waiting heuristic

`start_process`, `interact_with_process` and `read_process_output` wait for exit,
timeout, or "output went quiet for 300 ms and the tail looks like a prompt"
(`>>> $ # > : ? %`). This makes interactive commands usable without a full terminal
emulator, but it is a heuristic — use explicit `timeout_ms` for scripts.

Maximum wait per call is 120 s. A command still running when the wait ends becomes a
background session.

### Session lifecycle

- When **200** sessions exist, up to 50 exited sessions are evicted before a new one
  is added; running sessions are never evicted (so the map can exceed 200 if all are
  running).
- `force_terminate` / `kill_process` kill the whole tree.
- Server shutdown kills all live sessions.
- `list_sessions` shows pid, status, pty flag, start time and command.

---

## 6. Search (`tools.rs`)

`start_search` runs a background walk:

- `searchType`: `files` (default) or `content`.
- Patterns are lowercased; `|` separates alternatives.
- `*`/`?` are treated as globs for file names; otherwise substring match.
- `filePattern` filters names in both modes.
- Hidden entries (name starts with `.`) are skipped unless `includeHidden=true`.
- Content mode reads files up to 4 MiB and skips files with a NUL byte in the first
  1 KiB (binary heuristic).
- Content results are `path:line: text` with the line truncated to 200 chars.
- `maxResults` defaults to 1000; the walk stops when reached.
- Session IDs are `s` + 8 hex chars.
- When 50 sessions exist, finished ones are pruned before a new one is added;
  running searches are never evicted, so the map can exceed 50 if all are running.
- The first call waits 300 ms and returns the first 20 results plus the session ID.
- `get_more_search_results` pages through results; `stop_search` sets a flag.

---

## 7. Files and transfers

- `read_file` caps inline reads at **8 MiB**; larger files must use
  `download_chunk` (4 MiB max per chunk) or `/dl` / `get_transfer_links`.
- Images (PNG/JPEG/GIF/WebP) are returned as MCP `image` content.
- Non-UTF-8 data is returned as base64 text.
- `write_file` supports UTF-8 or base64 and rewrite/append.
- `/up` streams to `<path>.part`, then renames atomically; `upload_chunk` writes at
  an offset directly (offset 0 truncates).
- `copy_file` recurses; refuses a destination inside the source.
- `delete_path` refuses `/` and the user's home; directories need `recursive=true`
  unless empty.

---

## 8. Tunnels (`tunnel.rs`)

Optional. `--tunnel none` disables everything; external ingress (Tailscale Funnel,
reverse proxy, named tunnel via other tooling) is then fully in charge.

### Providers

| Provider | Command | URL source |
| --- | --- | --- |
| `cloudflare` (quick) | `cloudflared tunnel --no-autoupdate --url http://127.0.0.1:<port>` | scraped from output: `*.trycloudflare.com` (excluding `api.`) |
| `cloudflare` (named) | `cloudflared tunnel --no-autoupdate run` + `TUNNEL_TOKEN` | fixed `--cf-url` |
| `pinggy` | `ssh -p 443 -T … -R0:127.0.0.1:<port> a.pinggy.io` | scraped: host containing `pinggy` with ≥2 dots, or `*.pinggy.link` |
| `pinggy` (Pro) | same, with `<token>@pro.pinggy.io` | same |

`cloudflared` and `ssh` are looked up in `PATH`, then next to the rmcp executable.

### Supervision

For each provider, one thread loops:

1. Spawn the tunnel process; record its PID.
2. Scrape stdout/stderr line by line for the public URL.
3. On URL change: update `urls`, log it, and run `--on-url` with:
   - `MCP_URL=<public-url>/mcp/<token>`
   - `MCP_TUNNEL=<provider>`
4. Every 45 s, check `GET <url>/health` with `curl` (15 s timeout).
5. A URL is "bad" if the health check fails, or if no URL appeared within 90 s.
6. Four consecutive bad checks **while the internet is reachable** (TCP to
   `1.1.1.1:443` or `8.8.8.8:443`) cause the tunnel process to be killed.
7. Backoff: 2 s, doubling to 60 s, for processes that lived < 60 s; reset after a
   stable minute. If the host is offline, wait for connectivity first.

Logs go to `cloudflare.log` / `pinggy.log`.

### Known limitations of quick tunnels

- Cloudflare Quick Tunnels are explicitly **not for production** and have no uptime
  guarantee.
- They are rate-limited (`429 Tunnelstore request failed`) and new hostnames can be
  `NXDOMAIN` for seconds to minutes while DNS propagates.
- Every restart produces a new URL.
- Pinggy's public endpoint may require authentication; use `--pinggy-token` or rely
  on stable ingress instead.

For anything long-lived, prefer a stable endpoint (Tailscale Funnel, a named
Cloudflare tunnel with a domain, or your own reverse proxy). See
[DEPLOY-WINDOWS-FUNNEL.md](DEPLOY-WINDOWS-FUNNEL.md).

---

## 9. Data directory

Default `~/.rmcp` (`%USERPROFILE%\.rmcp` on Windows); override with `RMCP_HOME`.
On Unix the directory is created `0700` and rmcp's state files (`token`,
`config.json`, `urls`, pid files) are written `0600`.

| File | Meaning |
| --- | --- |
| `token` | 48-hex-char access token |
| `config.json` | `shell`, `root_shell`, `file_read_line_limit` |
| `server.pid`, `super.pid` | live process IDs |
| `port` | current listening port |
| `urls` | `provider URL` lines for active public tunnels |
| `tunnel.pids` | space-separated tunnel process IDs |
| `calls.jsonl` | one JSON line per tool call (rotates at 5 MB to `calls.jsonl.1`) |
| `server.log` | server/supervisor log (rotates at 5 MB to `server.log.1`) |
| `cloudflare.log`, `pinggy.log` | tunnel stdout/stderr |
| `known_hosts` | SSH known-hosts for Pinggy |

`known_hosts` is written with `StrictHostKeyChecking=accept-new`, so the first
Pinggy connection trusts the host key on first use.

---

## 10. Limits cheat sheet

| Limit | Value |
| --- | --- |
| Concurrent HTTP connections | 128 |
| Request headers | 32 KiB |
| MCP request body | 64 MiB |
| Process output buffer | 4 MiB per session |
| Output per `offset=0` read | 100,000 bytes |
| Wait cap per tool call | 120 s |
| Sessions retained | 200 (exited evicted; running never evicted) |
| Inline file read | 8 MiB |
| `read_multiple_files` per file | 1 MiB |
| Content search file size | 4 MiB |
| Transfer chunk | 4 MiB (default 64 KiB) |
| Search sessions | 50 (finished pruned when full; running never evicted) |
| Search results default cap | 1000 |
| Auth failure delay | 700 ms |
| Token | 24 bytes → 48 hex chars |
