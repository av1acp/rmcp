# CLI reference

```
rmcp <command> [options]
```

`rmcp` with no command prints help. All commands operate on the data directory
`$RMCP_HOME` (default `~/.rmcp`, Windows `%USERPROFILE%\.rmcp`).

---

## Commands

| Command | What it does |
| --- | --- |
| `start [options]` | Start `serve` under a detached supervisor; wait for the server (and tunnel URLs, if enabled); print URLs |
| `serve [options]` | Run the HTTP server in the foreground |
| `stop` | Stop the supervisor/server and all tunnel processes |
| `restart [options]` | `stop` then `start` with the given options |
| `status` | Print `running (pid N)` and the current URLs, or `not running` |
| `url` | Print public URLs and the local URL (same printer as `start`) |
| `rotate` | Generate a new token, write it, print URLs. Old URLs stop working immediately |
| `logs` | Dump the last ~4 KB of `server.log` and `calls.jsonl`, once |
| `monitor` | Follow `server.log` and `calls.jsonl` live |
| `install-boot` | Termux only: write `~/.termux/boot/rmcp` for Termux:Boot |

Exit code is `0` on success, `1` on error (errors are printed to stderr as
`error: …`).

---

## Options (`start` / `serve` / `restart`)

| Option | Default | Meaning |
| --- | --- | --- |
| `--port N` | `8765` | Local TCP port; always bound to `127.0.0.1` |
| `--tunnel LIST` | `cloudflare,pinggy` | Comma list; matching is substring-based. Use `none` to disable all built-in tunnels |
| `--cf-token T` | — | Cloudflare **named** tunnel token (runs `cloudflared tunnel run` with `TUNNEL_TOKEN`) |
| `--cf-url URL` | — | Public URL of that named tunnel; only used together with `--cf-token` |
| `--pinggy-token T` | — | Pinggy Pro token; connects as `T@pro.pinggy.io` |
| `--rotate-hours N` | `0` | Rotate the token every N hours; `0` disables. Breaks saved connector URLs |
| `--on-url CMD` | — | Run `CMD` whenever a tunnel URL changes; env: `MCP_URL`, `MCP_TUNNEL` |

Valid `--tunnel` values in practice:

- `none` — no built-in tunnels (use Tailscale Funnel / proxy / named tunnel elsewhere)
- `cloudflare` — quick Cloudflare tunnel only
- `pinggy` — Pinggy only
- `cloudflare,pinggy` — both (default)

Unknown values are treated as "no provider" because of the substring matching; prefer
the four forms above. Use `none` alone: `--tunnel none,cloudflare` still enables
Cloudflare (substring match) and makes `start` wait for two URLs, so it waits the
full ~30 s.

### Environment

| Variable | Effect |
| --- | --- |
| `RMCP_HOME` | Data directory (default `~/.rmcp`) |
| `RMCP_CF_TOKEN` | Same as `--cf-token` |
| `RMCP_PINGGY_TOKEN` | Same as `--pinggy-token` |

CLI options override the environment.

---

## `start` semantics

1. If `super.pid` or `server.pid` points to a live process, prints
   `already running (pid N)` and exits non-zero without changing anything.
2. Spawns `rmcp supervise <options>` detached:
   - Unix: new session (`setsid`), stdio detached.
   - Windows: `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`.
3. Polls for `server.pid` every 500 ms, up to 60 times.
4. If tunnels are enabled, also waits until `urls` contains one line per requested
   provider (the wait is capped at ~30 s).
5. Prints MCP URLs (the dashboard URL is not printed; append `/dash/<token>` to the
   same base yourself):

```
[cloudflare]
  MCP URL:   https://<random>.trycloudflare.com/mcp/<token>
[local]
  MCP URL:   http://127.0.0.1:8765/mcp/<token>
```

If no tunnel is active:

```
no public URL yet
[local]
  MCP URL:   http://127.0.0.1:8765/mcp/<token>
```

Notes:

- `start` can take up to ~30 s when a tunnel provider is slow or rate-limited.
- The supervisor restarts `serve` if it crashes.
- On **Windows**, a process started from an SSH session is killed when the session
  ends, even though it is detached. Run `rmcp start` from Task Scheduler (or a local
  terminal) for persistence. See [DEPLOY-WINDOWS-FUNNEL.md](DEPLOY-WINDOWS-FUNNEL.md).

---

## `stop` semantics

- Unix: SIGTERM to the supervisor (preferred) or server. Graceful shutdown stops
  tunnels, kills live sessions, removes `server.pid`, `urls`, `tunnel.pids`.
- Windows: `taskkill /T` on the supervisor/server tree, including tunnel children.
- Prints `stopped`, or `not running`.

Stale PID files are ignored (`pid_of` verifies liveness).

---

## `restart`

`stop` followed by `start` with the options given to `restart`. A token is **not**
rotated; tunnel URLs may change.

```bash
rmcp restart --tunnel none
rmcp restart --port 9000 --tunnel cloudflare
```

---

## `rotate`

```bash
rmcp rotate
```

- Generates 24 fresh random bytes, hex-encoded (48 chars).
- Writes `token` (mode `0600` on Unix).
- Old connector URLs and `Authorization: Bearer` tokens stop working immediately.
- Tunnels are untouched; the process keeps running.
- Prints the new URLs for currently known tunnels.

The same action is available as the `rotate_token` MCP tool (requires
`confirm: true`).

---

## `logs` and `monitor`

```bash
rmcp logs       # one-shot: last ~4 KB of server.log, then calls.jsonl
rmcp monitor    # follow both files, refresh every 700 ms
```

Both `server.log` and `calls.jsonl` rotate at 5 MB to `<name>.1` on the next write.
The rotated file is overwritten on the following rotation, so only one old
generation is kept.

The same data is exposed through the `get_server_logs` and
`get_recent_tool_calls` tools.

---

## `install-boot` (Termux)

```bash
rmcp install-boot
```

Writes an executable script:

```sh
#!/data/data/com.termux/files/usr/bin/sh
termux-wake-lock
'/path/to/rmcp' start
```

to `~/.termux/boot/rmcp`. This requires the **Termux:Boot** app and a reboot (or
running the script manually). `termux-wake-lock` is best-effort; if the command is
missing, startup continues.

---

## Examples

### Linux / Termux, no tunnel

```bash
rmcp start --tunnel none
rmcp url
```

### Linux, quick Cloudflare tunnel

```bash
rmcp start --tunnel cloudflare
rmcp status
```

### Named Cloudflare tunnel

Create a named tunnel in the Cloudflare dashboard (or with `cloudflared tunnel
create`), add a public hostname pointing at `http://127.0.0.1:8765`, and copy its
connector token. rmcp's `--cf-token` path runs `cloudflared tunnel run` with
`TUNNEL_TOKEN`, which matches dashboard-managed tunnels:

```bash
rmcp start --tunnel cloudflare \
  --cf-token "$TUNNEL_TOKEN" \
  --cf-url "https://mcp.example.com"
```

`--cf-url` must be the final public base URL; rmcp appends `/mcp/<token>` when
printing connector URLs. It is ignored unless `--cf-token` is also set.

### Pinggy Pro

```bash
rmcp start --tunnel pinggy --pinggy-token "$PINGGY_TOKEN"
```

### Token rotation every 24 h

```bash
rmcp start --tunnel none --rotate-hours 24
```

Every connected client will need the new URL/token after each rotation.

### URL-change hook

```bash
rmcp start --tunnel cloudflare --on-url 'curl -fsS -X POST https://example.com/hook -d "$MCP_URL"'
```

`MCP_URL` contains the full connector URL (including the token); treat it as a
secret. The hook runs detached through the default shell; rmcp does not capture its
output (when started via `start`, its stderr goes to `server.log`).

### External ingress (recommended pattern)

```bash
# rmcp itself does no tunneling
rmcp start --tunnel none

# example: Tailscale Funnel on the same host
tailscale funnel --bg --yes 8765
```

See [DEPLOY-WINDOWS-FUNNEL.md](DEPLOY-WINDOWS-FUNNEL.md) for the full setup.

---

## Autostart recipes

### Termux

```bash
rmcp install-boot
```

### Linux (systemd, user service)

`~/.config/systemd/user/rmcp.service`:

```ini
[Unit]
Description=rmcp remote MCP server
After=network-online.target

[Service]
ExecStart=%h/.local/bin/rmcp serve --tunnel none
Restart=always
RestartSec=2

[Install]
WantedBy=default.target
```

```bash
systemctl --user daemon-reload
systemctl --user enable --now rmcp
systemctl --user status rmcp
loginctl enable-linger "$USER"    # needed if it must run before/without login
```

With `serve`, logs go to the journal (`journalctl --user -u rmcp -f`) and
`~/.rmcp/server.log`.

### Windows

Use Task Scheduler. The full recipe (wrapper `.cmd`, `schtasks`, unlimited runtime,
Tailscale Funnel) is in [DEPLOY-WINDOWS-FUNNEL.md](DEPLOY-WINDOWS-FUNNEL.md).

Do **not** rely on `rmcp start` launched from an SSH session on Windows; OpenSSH
terminates the child tree when the session closes.

---

## Shell and root configuration

The `shell` used by `start_process` is chosen in this order:

1. `config.json` → `shell`
2. Windows: `powershell`
3. `$SHELL`
4. `/system/bin/sh` if present (Android)
5. `/bin/sh`

Set it through the MCP tool:

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call",
 "params":{"name":"set_config_value","arguments":{"key":"shell","value":"bash"}}}
```

`root=true` uses, in order:

1. `config.json` → `root_shell`
2. `~/shizuku/rish` (run through `sh`)
3. `su` from `PATH`

If none exists, the tool returns `no root shell found (set config root_shell)`.

Only `shell`, `root_shell` and `file_read_line_limit` are valid keys for
`set_config_value`.

---

## Troubleshooting quick hits

| Symptom | Likely cause |
| --- | --- |
| `already running (pid N)` | A supervisor/server is alive; `rmcp stop` first |
| `bind 127.0.0.1:8765: …` | Port already in use (`netstat -ano | findstr :8765`) |
| `no public URL yet` | Tunnels disabled, or providers still starting/failing |
| `cloudflare: binary not found in PATH, retry in 60s` | `cloudflared` not installed and not next to the executable |
| `pinggy: spawn failed` | `ssh` missing |
| `404 not found` from the MCP URL | Wrong/missing token or route; see [TROUBLESHOOTING.md](TROUBLESHOOTING.md) |

Full list: [TROUBLESHOOTING.md](TROUBLESHOOTING.md).
