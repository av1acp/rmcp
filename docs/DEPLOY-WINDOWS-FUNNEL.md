# Deploying rmcp on Windows with Tailscale Funnel

This is the recommended stable setup for a Windows host:

```
MCP client ──HTTPS──▶ https://<machine>.<tailnet>.ts.net/
                              │  (Tailscale Funnel, TLS terminated by Tailscale)
                              ▼
                     http://127.0.0.1:8765
                              │
                     rmcp.exe (Task Scheduler)
                              ├── /mcp/<token>
                              ├── /dash/<token>
                              └── /health
```

Why this shape:

- rmcp binds loopback only; Funnel provides a stable public HTTPS URL.
- Task Scheduler keeps rmcp alive across SSH disconnects and logons.
- No inbound firewall ports, no Cloudflare Quick Tunnel rate limits, no URL churn.

Placeholders used below:

- `<you>` — your Windows profile name (e.g. `SHIVA`).
- `<funnel-host>` — `https://<machine>.<tailnet>.ts.net` from `tailscale funnel status`.

---

## 0. Prerequisites

- Windows 10/11, 64-bit (x64 or ARM64).
- Tailscale installed and logged in on the Windows host.
- Funnel enabled for the tailnet:
  - Tailscale admin console → **DNS** → HTTPS certificates enabled.
  - Tailscale admin console → **Access controls** → node attribute `funnel` granted
    to the host (or the tailnet policy allows it).
- The `tailscale` CLI on `PATH` (`tailscale version`).
- Optional: `curl.exe` (bundled with Windows 10 1803+).

Check:

```cmd
tailscale version
tailscale status
tailscale funnel status
```

`tailscale funnel status` may print `No serve config` before setup.

---

## 1. Get the binary

From CI (repository → **Actions** → latest `build` run → artifacts):

- `rmcp-x86_64-pc-windows-msvc.exe` for normal PCs.
- `rmcp-aarch64-pc-windows-msvc.exe` for Windows on ARM.

Or build locally:

```powershell
cargo build --release --target x86_64-pc-windows-msvc
copy target\x86_64-pc-windows-msvc\release\rmcp.exe rmcp.exe
```

Put it in a stable path, not `Downloads`:

```cmd
mkdir C:\Users\<you>\bin 2>nul
copy rmcp-x86_64-pc-windows-msvc.exe C:\Users\<you>\bin\rmcp.exe
```

The examples below use `C:\Users\<you>\bin\rmcp.exe`. Any path without spaces works;
if you use spaces, quote paths in the wrapper and scheduled task. A flat layout such
as `C:\Users\<you>\rmcp.exe` plus `C:\Users\<you>\rmcp-start.cmd` is equally fine —
just keep the wrapper and the task pointed at the same file.

---

## 2. First run (local smoke test)

Run this **from a local terminal** (RDP/console), not from SSH:

```cmd
C:\Users\<you>\bin\rmcp.exe start --tunnel none
C:\Users\<you>\bin\rmcp.exe status
```

Expected:

```
> rmcp.exe start --tunnel none
no public URL yet
[local]
  MCP URL:   http://127.0.0.1:8765/mcp/<48-hex>

> rmcp.exe status
running (pid 1234)
no public URL yet
[local]
  MCP URL:   http://127.0.0.1:8765/mcp/<48-hex>
```

Local checks:

```cmd
curl.exe -s http://127.0.0.1:8765/health
set /p T=<%USERPROFILE%\.rmcp\token
curl.exe -s -X POST http://127.0.0.1:8765/mcp/%T% -H "Content-Type: application/json" -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}"
```

> CMD expands `%T%` before running the line. Put `set /p` and the `curl` on
> **separate lines** (or use `cmd /v:on` + `!T!`).

The response must contain 35 tools. Then:

```cmd
C:\Users\<you>\bin\rmcp.exe stop
```

If the local test fails, fix that before adding Funnel.

---

## 3. Wrapper script

Task Scheduler is happiest with a single executable/script and no complex arguments.
Create `C:\Users\<you>\rmcp-start.cmd`:

```bat
@echo off
cd /d C:\Users\<you>
C:\Users\<you>\bin\rmcp.exe start --tunnel none
```

Notes:

- `--tunnel none` disables rmcp's own Cloudflare/Pinggy tunnels; Funnel is the
  ingress.
- `cd /d` keeps the working directory stable (the process itself defaults to the
  user's home).
- Do not add `pause`; the task would hang.

Test it by double-clicking or:

```cmd
C:\Users\<you>\rmcp-start.cmd
C:\Users\<you>\bin\rmcp.exe status
```

---

## 4. Scheduled task

### Option A: GUI

1. Open **Task Scheduler** → **Create Task** (not "Basic Task").
2. **General**
   - Name: `rmcp`
   - Run only when user is logged on (interactive token).
   - Do not run with highest privileges unless you actually need admin.
3. **Triggers** → New → **At log on** → your user → OK.
4. **Actions** → New → Start a program:
   - Program/script: `C:\Users\<you>\rmcp-start.cmd`
   - Start in: `C:\Users\<you>`
5. **Conditions**
   - Uncheck "Start the task only if the computer is on AC power".
   - Uncheck "Stop if the computer switches to battery power".
6. **Settings**
   - Uncheck "Stop the task if it runs longer than…" (or set it to unlimited).
   - "If the task is already running" → **Do not start a new instance**.
7. OK, then right-click the task → **Run**.

### Option B: command line

```cmd
schtasks /create /tn rmcp ^
  /tr C:\Users\<you>\rmcp-start.cmd ^
  /sc onlogon /f
```

If `schtasks` asks for credentials, use the GUI (Option A) or pass `/ru <you>`
explicitly. The GUI is the most reliable way to get an interactive "run only when
logged on" task without storing a password.

Remove the default 72-hour limit:

```powershell
$s = New-ScheduledTaskSettingsSet `
  -AllowStartIfOnBatteries `
  -DontStopIfGoingOnBatteries `
  -ExecutionTimeLimit ([TimeSpan]::Zero)
Set-ScheduledTask -TaskName rmcp -Settings $s | Out-Null

(Get-ScheduledTask -TaskName rmcp).Settings.ExecutionTimeLimit   # PT0S
```

Start it now and verify:

```cmd
schtasks /run /tn rmcp
timeout /t 5 >nul
C:\Users\<you>\bin\rmcp.exe status
netstat -ano | findstr LISTENING | findstr :8765
```

Expected: `running (pid …)` and a listener on `127.0.0.1:8765`.

### Why not just `rmcp start` over SSH?

Windows OpenSSH associates child processes with the session/job. When the SSH
session ends, the tree is terminated. We verified this: a directly started rmcp
exits shortly after the SSH connection closes. A Task Scheduler-owned process is not
part of that job and survives.

The task may show **Ready** even while rmcp is running. That is expected: the wrapper
runs `rmcp start`, which spawns the detached supervisor and returns immediately, so
the task action itself finishes. The supervisor and server keep running.

### Logon vs. pre-logon

- **Run only when user is logged on** (used here): the task starts at logon, runs in
  the user's session, and stops at logoff. Simple, no stored password.
- **Run whether user is logged on or not**: requires storing the account password
  (or a service account); the process runs in session 0. Shell/file tools still work,
  but desktop interaction and per-user environment differ.

Pick based on whether you need the server before login.

---

## 5. Enable Tailscale Funnel

Clear any previous serve/funnel config, then point Funnel at rmcp:

```cmd
tailscale funnel reset
tailscale funnel --bg --yes 8765
tailscale funnel status
```

Expected:

```
# Funnel on:
#     - https://<machine>.<tailnet>.ts.net

https://<machine>.<tailnet>.ts.net (Funnel on)
|-- / proxy http://127.0.0.1:8765
```

Structure check:

```cmd
tailscale serve status --json
```

```json
{
  "TCP": { "443": { "HTTPS": true } },
  "Web": {
    "<machine>.<tailnet>.ts.net:443": {
      "Handlers": { "/": { "Proxy": "http://127.0.0.1:8765" } }
    }
  },
  "AllowFunnel": { "<machine>.<tailnet>.ts.net:443": true }
}
```

### Get the public hostname

```cmd
tailscale status --json | findstr /i DNSName
tailscale funnel status
```

The `Self.DNSName` (without the trailing dot) is your host, e.g.
`machine.tailXXXX.ts.net`. The public URL is:

```
https://<machine>.<tailnet>.ts.net
```

### If Funnel refuses to start

- `Funnel is not enabled for this tailnet` → enable it in the admin console (HTTPS
  certificates + `funnel` node attribute).
- `HTTPS is not enabled` → enable HTTPS certificates for the tailnet.
- `access denied` → your user/role may not manage serve/funnel; use an admin account
  or the admin console.
- `port 443 already in use` → another serve/funnel config exists; `tailscale funnel reset`
  then set it again.

Funnel only needs **outbound** connectivity from `tailscaled`; no Windows Firewall
inbound rule for 8765 is required (rmcp is loopback-only).

---

## 6. Verify from the public internet

From another machine (or the same host):

```bash
BASE=https://<funnel-host>
TOKEN=<token>            # read from the host, do not paste in public

curl -sS "$BASE/health"  # -> ok
curl -sS -X POST "$BASE/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' \
  | jq '.result.tools | length'          # -> 35

curl -sS -X POST "$BASE/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call",
       "params":{"name":"who_am_i","arguments":{}}}' \
  | jq -r '.result.content[0].text'
```

Expected `who_am_i`:

```json
{"host":"<machine>","user":"<you>","home":"C:\\Users\\<you>",
 "os":"windows","arch":"x86_64"}
```

Run a real command:

```bash
curl -sS -X POST "$BASE/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":3,"method":"tools/call",
       "params":{"name":"start_process",
                 "arguments":{"command":"hostname; whoami","timeout_ms":8000}}}' \
  | jq -r '.result.content[0].text'
```

Note: the Windows default shell is PowerShell, so use `;`, not `&&`.

### DNS caveats

- Funnel publishes A/AAAA records for the tailnet hostname. New/changed records can
  take a few minutes (TTL).
- Some networks/resolvers return stale or negative answers. Check with a public
  resolver:

  ```bash
  nslookup <funnel-host> 1.1.1.1
  # or
  dig +short <funnel-host> @1.1.1.1
  ```

- If DNS is broken locally but the service is up, pin an ingress IP for testing:

  ```bash
  curl --resolve <funnel-host>:443:<ingress-ip> "https://<funnel-host>/health"
  ```

  Funnel ingress IPs are stable per tailnet; get them from public DNS once it
  resolves.

- A 502 from Funnel means Tailscale could not reach `127.0.0.1:8765`: rmcp is down,
  still starting, or the port changed.

---

## 7. Connector URL

Give clients:

```
https://<funnel-host>/mcp/<token>
```

Dashboard:

```
https://<funnel-host>/dash/<token>
```

The token is at:

```cmd
type %USERPROFILE%\.rmcp\token
```

Do not paste the token into public chats, screenshots or issue trackers. If it leaks:

```cmd
C:\Users\<you>\bin\rmcp.exe rotate
```

Then update all clients.

Client recipes: [CLIENTS.md](CLIENTS.md).

---

## 8. Reboot / logon behaviour

- `tailscaled` runs as a Windows service and starts at boot; Funnel config persists.
- The `rmcp` task starts at user logon.
- Until logon, Funnel returns 502 (rmcp not running) — expected.
- After logon, verify:

```cmd
schtasks /query /tn rmcp /fo LIST /v
C:\Users\<you>\bin\rmcp.exe status
tailscale funnel status
```

If the task does not start at logon, check **Task Scheduler → Task Scheduler
Library → rmcp → Last Run Result** and the task history.

---

## 9. Upgrade

```cmd
C:\Users\<you>\bin\rmcp.exe stop
copy /y <new>\rmcp-x86_64-pc-windows-msvc.exe C:\Users\<you>\bin\rmcp.exe
schtasks /run /tn rmcp
timeout /t 5 >nul
C:\Users\<you>\bin\rmcp.exe status
```

- The token and data directory are preserved.
- Funnel config is unchanged.
- If the binary path changes, update `rmcp-start.cmd` (the task points to the
  wrapper, not the exe).

Rollback: stop, copy the previous exe back, run the task.

---

## 10. Uninstall

```cmd
C:\Users\<you>\bin\rmcp.exe stop
schtasks /delete /tn rmcp /f
tailscale funnel reset
```

Optional cleanup:

```cmd
del C:\Users\<you>\bin\rmcp.exe
del C:\Users\<you>\rmcp-start.cmd
rmdir /s /q %USERPROFILE%\.rmcp
```

`.rmcp` contains the token, logs and call history; delete it if you no longer need
the instance. If Funnel was enabled only for rmcp, you can also turn it off in the
Tailscale admin console.

---

## 11. Troubleshooting (Windows-specific)

| Symptom | Cause / fix |
| --- | --- |
| `rmcp.exe start` works, then `status` says `not running` after SSH closes | OpenSSH killed the tree; run via Task Scheduler |
| Task shows **Ready** but `status` works | Normal: `start` spawns the supervisor and exits |
| Funnel returns **502** | rmcp not listening; check `netstat -ano \| findstr :8765`, task, `server.log` |
| Funnel returns **404** on `/mcp/...` | Wrong/missing token; see [TROUBLESHOOTING.md](TROUBLESHOOTING.md) |
| `bind 127.0.0.1:8765: …` | Another process owns the port; `netstat -ano \| findstr :8765` then `taskkill /PID <pid> /F` |
| `tailscale funnel` says not enabled | Enable HTTPS certs + `funnel` node attribute in the admin console |
| `tailscale funnel status` shows old proxy port | `tailscale funnel reset` then `tailscale funnel --bg --yes 8765` |
| DNS `NXDOMAIN` for the Funnel host | Wait for TTL/propagation; test with `nslookup ... 1.1.1.1` and `--resolve` |
| `%T%` is empty in a one-line CMD command | Split `set /p` and `curl` into separate lines |
| `&&` is not a valid statement separator | PowerShell is the default shell; use `;` |
| Token lost | `type %USERPROFILE%\.rmcp\token`, or `rmcp.exe rotate` |
| Task runs but tools see the wrong user | Task is running as another account; check **Run as** / `whoami` via `who_am_i` |
| Antivirus blocks the binary | Add an exclusion or sign the binary; rmcp is a remote-shell tool and may be flagged |

General (non-Windows) issues: [TROUBLESHOOTING.md](TROUBLESHOOTING.md).
