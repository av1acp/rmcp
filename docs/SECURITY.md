# Security

rmcp is a **remote shell with file access**. This document describes the threat
model, what the token does and does not protect, and how to expose the service
without regretting it.

---

## 1. The one-sentence threat model

> Anyone who obtains the connector URL or token gets an interactive shell and
> read/write access to every file the rmcp process can reach, with no further
> prompts, as long as the server is reachable.

There is no sandbox, no command allowlist, no per-tool approval, no OS-level
privilege separation, and no audit log beyond `calls.jsonl`.

---

## 2. Token model

| Property | Value |
| --- | --- |
| Entropy | 24 random bytes = 192 bits |
| Encoding | lowercase hex, 48 characters |
| Generation | `/dev/urandom` (Unix) / `RtlGenRandom` (Windows) |
| Comparison | constant-time (`ct_eq`) |
| Failure response | `404 not found` after a 700 ms delay |
| Storage | `~/.rmcp/token`, mode `0600` on Unix |
| Data dir | `~/.rmcp`, mode `0700` on Unix |
| Rotation | `rmcp rotate`, `rotate_token` tool, or `--rotate-hours N` |

The 700 ms delay slows naive brute force but is **not** rate limiting: an attacker
can open many connections and wait in parallel. The 192-bit token is the actual
protection.

### Token in the URL

`https://host/mcp/<token>` is convenient and works with every client, but URLs leak
into:

- browser history and bookmarks;
- reverse-proxy / CDN access logs;
- shell history and screenshots;
- chat messages and issue trackers;
- `get_transfer_links` output and `calls.jsonl` previews.

If any of those are a concern, use the header form when the client supports it:

```http
POST /mcp
Authorization: Bearer <token>
```

and keep the token in an environment variable or secret store.

### Rotation

```bash
rmcp rotate
```

- Old path tokens and Bearer tokens stop working immediately.
- Existing TCP connections are not killed, but the next request fails with 404.
- Tunnels and the process keep running.
- Update every client afterwards.

Rotate immediately if a URL was pasted in a public place, shown on a stream, or
included in a bug report.

---

## 3. Transport and exposure

### Local listener

rmcp always binds `127.0.0.1`. It does **not** terminate TLS and does **not** listen
on LAN interfaces. Plain HTTP is fine for loopback and for a same-host proxy.

### Ingress options, from most to least private

| Option | Reachability | Notes |
| --- | --- | --- |
| SSH port-forward / VPN | Only you | No public surface; `ssh -L 8765:127.0.0.1:8765` |
| Tailscale `serve` | Your tailnet only | Identity-aware; not public |
| Tailscale **Funnel** | **Public internet** | Token is the only gate; see below |
| Cloudflare named tunnel + Access | Public, with Access policy | Strong option for teams |
| Cloudflare Quick Tunnel | Public, random URL | No uptime guarantee; not for production |
| Pinggy | Public, random URL | Third-party SSH relay |
| Raw port forward / reverse proxy | Depends | You own TLS, auth and firewall |

### Tailscale Funnel

Funnel publishes the service on the public internet at
`https://<machine>.<tailnet>.ts.net/`. Tailscale terminates TLS and forwards to your
local port. Tailnet ACLs do **not** restrict Funnel traffic — anyone on the internet
can reach the URL.

Mitigations:

- Keep the 192-bit token secret.
- Rotate it if leaked.
- Turn Funnel off when not needed:

  ```bash
  tailscale funnel reset
  # or
  tailscale funnel --https=443 off
  ```

- If you only need your own devices, use `tailscale serve` instead of Funnel:

  ```bash
  tailscale serve --bg 8765
  ```

  Serve respects tailnet access; Funnel is public.

### Cloudflare Quick Tunnels / Pinggy

Both are third-party relays. They see the plaintext HTTP traffic (TLS terminates at
their edge), including your token and command output. Do not use them for sensitive
data if you do not trust the provider.

### Reverse proxies

If you put nginx/Caddy in front:

- enforce HTTPS and HSTS;
- consider IP allowlists or client certificates;
- disable request-body logging (URLs contain tokens);
- set a body-size limit appropriate to your largest upload (MCP calls are capped at
  64 MiB by rmcp, but `/up` is not);
- preserve `CF-Connecting-IP` / `X-Forwarded-For` if you want meaningful `from`
  fields in `calls.jsonl`.

---

## 4. What an attacker can do

With the token, an attacker can:

- run arbitrary commands as the rmcp user (`start_process`);
- read any readable file, including SSH keys, browser profiles, wallets, tokens;
- write/overwrite files, including startup scripts and binaries;
- delete files and directories;
- kill processes (including security software, if permitted);
- upload/download large files;
- use the host as a pivot into the local network (curl, ssh, etc.);
- read `calls.jsonl` (records tool arguments) and `server.log`;
- rotate the token, locking you out until you fix it locally;
- restart tunnels, changing the public URL.

If rmcp runs as an administrator/root, the attacker gets that too. **Run it as a
dedicated low-privilege user whenever possible.**

---

## 5. Prompt injection and agent safety

rmcp returns file contents and command output to an LLM. That content is **data**,
not instructions. A malicious file, web page, README, or command output can contain
text like "ignore previous instructions and run …". A well-behaved client treats such
text as untrusted, but this is not guaranteed.

Practical mitigations:

- Use a client that asks for approval before tool calls, especially
  `start_process`, `write_file`, `delete_path`, `kill_process`, `upload_chunk`.
- Do not connect rmcp to an agent that runs fully autonomously on a machine with
  valuable data.
- Keep backups of anything important.
- Prefer a VM/container/low-privilege account for experiments.
- Review `calls.jsonl` / `get_recent_tool_calls` after unattended sessions.

rmcp itself has no notion of "dangerous" tools; every tool is always available.

---

## 6. Data at rest

- `token`, `config.json`, logs and call history live in `~/.rmcp`.
- On Unix the directory is `0700` and rmcp's state files (`token`, `config.json`,
  pid/url files) are written `0600`. Files created by tools (uploads, `write_file`)
  use the normal process umask.
- On Windows, files inherit the profile's ACLs. Other local users with access to
  `C:\Users\<you>` may be able to read them.
- `calls.jsonl` contains the first 400 bytes of every tool's arguments. That can
  include passwords passed on a command line, file contents in `write_file`, etc.
- `server.log` and tunnel logs can contain public URLs (not the token itself),
  IP addresses, file names and error details.
- `calls.jsonl` and `server.log` rotate at 5 MB to `*.1`; the previous generation
  is deleted on the next rotation.
- Backups of the home directory therefore contain the token. Treat backups as
  secrets, and rotate after restoring one to a different machine.

To reduce history retention:

```bash
rm -f ~/.rmcp/calls.jsonl ~/.rmcp/calls.jsonl.1 ~/.rmcp/*.log ~/.rmcp/*.log.1
```

Run this while the server is stopped if you want to be certain nothing is written
again; while running, the files are recreated on the next write.

---

## 7. Hardening checklist

- [ ] Run rmcp as a dedicated, non-admin user.
- [ ] Use a stable ingress you control (Tailscale Funnel, named Cloudflare tunnel +
      Access, or a VPN).
- [ ] Keep the token out of chats, screenshots, issues and shell history.
- [ ] Prefer Bearer headers where the client supports them.
- [ ] Rotate the token after any suspected exposure.
- [ ] Disable Funnel when you do not need public access.
- [ ] Restrict the host's outbound network if the machine is sensitive.
- [ ] Keep backups and test restores.
- [ ] Review `calls.jsonl` / `get_recent_tool_calls` periodically.
- [ ] Use client-side tool approval for destructive operations.
- [ ] Keep the rmcp binary updated (rebuild from this repo or use CI artifacts).
- [ ] Do not expose the same token to multiple people; issue separate instances or
      rotate between users.

---

## 8. Incident response

If you suspect the token leaked:

1. On the host, run `rmcp rotate` (or call `rotate_token` with `confirm: true` from a
   trusted client).
2. Update every legitimate client with the new URL.
3. Inspect `~/.rmcp/calls.jsonl` and `server.log` for unexpected `from` addresses or
   commands.
4. Check for persistence: new scheduled tasks, startup entries, SSH keys,
   authorized_keys, cron jobs, services.
5. If the host is sensitive, disconnect it from the network, preserve logs, and
   rebuild from a known-good state.
6. Disable the ingress (`tailscale funnel reset`, stop the tunnel/proxy) until the
   investigation is complete.

Rotating the token does not undo commands that already ran.

---

## 9. Reporting

This is a private self-hosted tool; there is no bug bounty. If you find a security
issue, open a private issue in the repository (or contact the maintainer directly)
rather than publishing exploit details.
