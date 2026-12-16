# Troubleshooting

Start with the three-layer check:

```bash
# 1. local process
rmcp status
curl -s http://127.0.0.1:8765/health          # -> ok

# 2. local auth
TOKEN=$(cat ~/.rmcp/token)
curl -s -o /dev/null -w '%{http_code}\n' -X POST \
  "http://127.0.0.1:8765/mcp/$TOKEN" \
  -H 'Content-Type: application/json' -d '{"jsonrpc":"2.0","id":1,"method":"ping"}'
# -> 200

# 3. public ingress
curl -s https://<host>/health                  # -> ok
```

Whichever layer fails first is the one to fix.

---

## 1. Connection and authentication

### `404 not found` on every MCP request

The body is literally `not found` (9 bytes). Causes, in order of likelihood:

1. **Wrong token.** Compare with the file:

   ```bash
   cat ~/.rmcp/token
   ```

2. **Missing token path.** `/mcp` alone requires `Authorization: Bearer <token>`.
3. **Token was rotated** (`rmcp rotate`, `rotate_token`, or `--rotate-hours`). Old
   URLs die immediately. Read the new token and update the client.
4. **Wrong route.** Valid routes are `/mcp`, `/dash`, `/status`, `/dl`, `/up`, plus
   `/health`. `/sse`, `/messages`, `/` return 404.
5. **A proxy stripped the path.** Some reverse proxies rewrite `/mcp/<token>`; check
   the proxy config.

Auth failures are logged:

```bash
tail -f ~/.rmcp/server.log | grep 'auth failed'
```

Windows:

```cmd
type %USERPROFILE%\.rmcp\server.log | findstr "auth failed"
```

### Worked yesterday, 404 today

- Token rotated automatically (`--rotate-hours`), or
- the server was stopped and restarted with a different `RMCP_HOME`, or
- you are hitting a different host/instance, or
- the token file was replaced/restored from a backup.

Confirm identity with `who_am_i` once you have a working token; it tells you which
machine you reached.

### `%T%` is empty (Windows CMD)

CMD expands `%VAR%` for the whole line **before** executing it. This fails:

```cmd
set /p T=<%USERPROFILE%\.rmcp\token & curl ... http://127.0.0.1:8765/mcp/%T%
```

Use separate lines:

```cmd
set /p T=<%USERPROFILE%\.rmcp\token
curl ... http://127.0.0.1:8765/mcp/%T%
```

or delayed expansion:

```cmd
cmd /v:on /c "set /p T=<%USERPROFILE%\.rmcp\token & curl ... !T!"
```

PowerShell:

```powershell
$T = (Get-Content "$env:USERPROFILE\.rmcp\token" -Raw).Trim()
curl.exe ... "http://127.0.0.1:8765/mcp/$T"
```

### `&&` fails on Windows

The default shell is PowerShell, where `&&` is invalid in Windows PowerShell 5.1.
Use `;`:

```json
{"command":"hostname; whoami"}
```

Or pass `"shell":"cmd"` and use `&&`.

---

## 2. Server will not start

### `already running (pid N)`

A supervisor or server is alive. Either use it, or stop it:

```bash
rmcp stop
rmcp status
```

If `stop` cannot kill it (permissions), kill the pid manually. Stale PID files are
ignored automatically because liveness is checked.

### `bind 127.0.0.1:8765: …`

Another process owns the port:

```bash
# Linux
ss -ltnp | grep 8765
# macOS
lsof -iTCP:8765 -sTCP:LISTEN
# Windows
netstat -ano | findstr :8765
tasklist /FI "PID eq <pid>"
```

Use another port (`--port 9000`) or stop the other process.

### `start` hangs for ~30 seconds

`start` waits for the server PID and for one URL per requested tunnel provider. If a
provider is slow/rate-limited, it waits the full window and then prints whatever is
available. Check:

```bash
rmcp status
rmcp logs
tail -f ~/.rmcp/cloudflare.log ~/.rmcp/pinggy.log
```

### Process dies when the SSH session ends (Windows)

Expected for a directly started process. Windows OpenSSH terminates the job tree.
Run rmcp from **Task Scheduler** (see
[DEPLOY-WINDOWS-FUNNEL.md](DEPLOY-WINDOWS-FUNNEL.md)), or keep the session open with
a multiplexer. This is not an rmcp bug.

### Supervisor gives up

`server keeps failing, giving up` in `server.log` after 5 consecutive crashes that
each lasted < 10 s. Read the preceding error. Common causes: port conflict, data
directory not writable, missing shell binary, tunnel binary crashing repeatedly.

---

## 3. Ingress (Funnel / proxy / tunnel)

### Funnel returns 502

Tailscale reached the host but `127.0.0.1:8765` refused or timed out:

```cmd
C:\Users\<you>\bin\rmcp.exe status
netstat -ano | findstr LISTENING | findstr :8765
tailscale funnel status
```

- rmcp not running → start the task/server.
- rmcp on another port → repoint Funnel: `tailscale funnel reset` then
  `tailscale funnel --bg --yes <port>`.
- server crashed and supervisor is restarting → check `server.log`.

### Funnel points at the wrong port

```cmd
tailscale serve status --json
tailscale funnel reset
tailscale funnel --bg --yes 8765
```

### Funnel says it is not enabled

Enable **HTTPS certificates** and the `funnel` node attribute for the host in the
Tailscale admin console. `tailscale cert <host>` can confirm certificate
provisioning.

### DNS fails / `NXDOMAIN` for the Funnel host

- New DNS records can take minutes to propagate. Check a public resolver:
  `nslookup <host> 1.1.1.1`.
- Corporate/split DNS may block or misroute the domain.
- Test the service independently with a pinned ingress IP:

  ```bash
  curl --resolve <host>:443:<ingress-ip> https://<host>/health
  ```

If `--resolve` works but plain DNS does not, the service is fine; fix DNS.

### Reverse proxy returns 413

The proxy body limit is too low for your upload. `/mcp` caps at 64 MiB internally;
`/up` streams without an rmcp-side cap. Raise the proxy limit or use chunked tools.

### TLS errors behind a proxy

rmcp speaks plain HTTP. Point the proxy at `http://127.0.0.1:8765`, not `https://`.
Do not enable TLS on the rmcp side; there is none.

---

## 4. Built-in tunnels

### `cloudflare: binary not found in PATH, retry in 60s`

`cloudflared` is not on `PATH` and not next to the rmcp executable. Install it or
place `cloudflared.exe` in the same directory as `rmcp.exe`.

### `quick tunnel provisioning failed with status 429: [10000] Tunnelstore request failed`

Cloudflare rate-limits account-less quick tunnels. Options:

- wait and retry (minutes to hours);
- stop restarts/rotations so you do not burn more requests;
- use a **named** Cloudflare tunnel (`--cf-token` + `--cf-url`);
- use Tailscale Funnel or another stable ingress.

Quick tunnels are explicitly not for production and have no uptime guarantee.

### Quick tunnel URL exists but DNS is `NXDOMAIN`

New `*.trycloudflare.com` hostnames can be unresolvable for seconds to minutes while
DNS propagates. If the supervisor rotates the tunnel too quickly, it never becomes
reachable and every new URL starts from zero again.

Mitigations:

- prefer a stable endpoint;
- do not restart tunnels repeatedly;
- test with `host <name> 1.1.1.1` and the authoritative nameservers;
- remember negative answers can be cached by resolvers (TTL).

### Tunnel keeps restarting

The watchdog checks `GET <url>/health` every 45 s and restarts after 4 consecutive
failures **while the internet is reachable** (TCP to `1.1.1.1:443` or `8.8.8.8:443`).
If `curl` is missing, the health check is skipped (`healthy()` returns `None`), so the
watchdog will not restart an unreachable tunnel. Install `curl` for proper
supervision; `fetch_url` and `read_file is_url=true` also need it.

Logs:

```bash
tail -f ~/.rmcp/cloudflare.log
tail -f ~/.rmcp/pinggy.log
```

### Pinggy: `Permission denied (publickey,password)`

Pinggy's public endpoint may require authentication. Use a Pinggy token:

```bash
rmcp restart --tunnel pinggy --pinggy-token "$PINGGY_TOKEN"
```

or disable Pinggy and use another ingress. The first connection writes the host key
to `~/.rmcp/known_hosts` (`StrictHostKeyChecking=accept-new`).

### `no public URL yet`

- Tunnels are disabled (`--tunnel none`) — expected.
- Providers are still starting — wait and check `status`.
- Binary missing, network blocked, or rate-limited — check logs.

---

## 5. Tools

### `file is N bytes; use download_chunk or get_transfer_links`

`read_file` refuses files over 8 MiB. Use:

- `download_chunk` (4 MiB max per call, base64);
- `/dl/<token>?path=…` (raw HTTP);
- `get_transfer_links` (only for rmcp-managed tunnels).

### `expected 1 match(es), found 0; nothing changed`

`edit_block` does an exact string match, including whitespace, line endings and case.
Read the exact region first (`read_file` with offset/length), copy the text verbatim,
and/or set `expected_replacements` to the real count.

### `refusing to delete / or home`

`delete_path` intentionally blocks the filesystem root and the user's home. Delete
specific children instead.

### `refusing pid <= 1`

`kill_process` blocks pid 0 and 1. Use the correct pid from `list_processes`.

### `no session with pid N`

Sessions are in-memory and do not survive a server restart. Old **exited** sessions
are evicted once 200 sessions accumulate; a mistyped pid or a pid from a previous
server process gives the same error. Start the command again.

### Command returns `running` with little output

The wait ended (timeout or quiet-output heuristic) while the process is still alive.
Use `read_process_output` with the returned pid, or raise `timeout_ms`.

### PTY does not work on Windows

PTYs are implemented only on Linux/Android. On Windows `pty=true` is ignored and
pipes are used. Interactive console programs that require a real terminal may not
work; use their non-interactive flags.

### `no root shell found`

`root=true` needs one of:

- `config.json` → `root_shell`,
- `~/shizuku/rish`,
- `su` on `PATH`.

Set it explicitly:

```json
{"name":"set_config_value","arguments":{"key":"root_shell","value":"/system/xbin/su"}}
```

### Search returns nothing

- Hidden files/dirs are skipped unless `includeHidden=true`.
- Content search skips files > 4 MiB and binary-looking files.
- `pattern` is a case-insensitive substring (`|` for alternatives), not a regex.
- Glob `*`/`?` applies to file names, not content lines.
- `filePattern` filters **file names**, not full paths.
- Permissions may prevent reading the tree.

### `list_directory` looks empty or truncated

- `depth=0` lists nothing; default is 2.
- Root is capped at 2,000 entries, subdirectories at 100, total 3,000 lines.
- `[DENIED]` means the directory could not be read.
- Symlinks are not recursed.

---

## 6. Timeouts and limits

| Symptom | Limit |
| --- | --- |
| Tool call waits then returns partial output | 120 s max wait per call |
| `413 Payload Too Large` | MCP body > 64 MiB |
| `[N more bytes, read again]` | 100,000-byte cap per `offset=0` read |
| Old output missing | 4 MiB per-session ring buffer |
| Connection reset under load | 128 concurrent HTTP connections |
| Headers rejected | 32 KiB header cap |
| Large upload truncated by proxy | proxy body limit, not rmcp |

Tune the process wait with `timeout_ms`; tune reads with `length`/`offset`.

---

## 7. Logs and diagnosis

| File | Contents |
| --- | --- |
| `~/.rmcp/server.log` | startup, shutdown, supervisor restarts, auth failures, tunnel state |
| `~/.rmcp/calls.jsonl` | one JSON line per tool call (args truncated to 400 bytes) |
| `~/.rmcp/cloudflare.log` | cloudflared output |
| `~/.rmcp/pinggy.log` | ssh/Pinggy output |
| `~/.rmcp/urls` | current public URLs |
| `~/.rmcp/tunnel.pids` | managed tunnel PIDs |

Commands:

```bash
rmcp logs
rmcp monitor
tail -100 ~/.rmcp/server.log
```

MCP equivalents: `get_server_logs`, `get_recent_tool_calls`, `server_status`,
`get_usage_stats`.

Status JSON directly:

```bash
TOKEN=$(cat ~/.rmcp/token)
curl -s "http://127.0.0.1:8765/status/$TOKEN" | jq
```

---

## 8. Clean reset

Stop everything and remove runtime state (keeps the token unless you delete it):

```bash
rmcp stop
rm -f ~/.rmcp/server.pid ~/.rmcp/super.pid ~/.rmcp/urls ~/.rmcp/tunnel.pids
rmcp start --tunnel none
```

Full reset (new token, no history):

```bash
rmcp stop
rm -rf ~/.rmcp
rmcp start --tunnel none
```

Windows:

```cmd
C:\Users\<you>\bin\rmcp.exe stop
rmdir /s /q %USERPROFILE%\.rmcp
C:\Users\<you>\rmcp-start.cmd
```

A full reset breaks every saved connector URL.

---

## 9. FAQ

**Does rmcp support SSE?**
No. It returns JSON per POST. Use `mcp-remote` if a client only supports SSE.

**Does it support multiple users?**
No. One token, one identity, one data directory per instance. Run separate instances
on different ports with different `RMCP_HOME` values if needed.

**Can I bind to 0.0.0.0?**
No. The listener is hard-coded to loopback. Use a proxy/tunnel.

**Is the token hashed on disk?**
No. It is stored as plain text in a `0600` file (Unix). Protect the profile and
backups accordingly.

**Why 404 instead of 401?**
To avoid confirming that the endpoint exists and to keep probing cheap. Auth failures
are delayed and logged.

**Why does `status` say not running but the port is open?**
The listener may belong to another process or an older binary with a different
`RMCP_HOME`. Check the pid in `netstat`/`ss`.

**Can I use it over plain LAN HTTP?**
Technically yes (via a port-forward/proxy), but the token and all traffic would be
plaintext. Use TLS at the ingress.
