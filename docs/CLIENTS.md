# Connecting MCP clients

rmcp is a **streamable HTTP** MCP server: JSON-RPC over `POST`, JSON responses, no SSE
stream, no session ID. Any client that supports "HTTP MCP" or "streamable HTTP" works.

Connector URL:

```
https://<host>/mcp/<token>
```

Local equivalent:

```
http://127.0.0.1:8765/mcp/<token>
```

`<token>` is the 48-hex-character value in `~/.rmcp/token`
(`%USERPROFILE%\.rmcp\token` on Windows). The dashboard is at
`https://<host>/dash/<token>`.

> Treat the URL as a password. Anyone with it can run commands as the rmcp user.

---

## Before connecting: protocol check

A typical client session looks like this:

```text
→ initialize
← result.serverInfo.name = "rmcp"
→ notifications/initialized   (202, no body)
→ tools/list
← 35 tools
```

rmcp is stateless: `initialize` is answered but not enforced, and every request
after it can be sent independently.

Quick manual check:

```bash
BASE=https://<host>
TOKEN=<token>

curl -s -X POST "$BASE/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize",
       "params":{"protocolVersion":"2025-06-18"}}' | jq '.result.serverInfo'

curl -s -X POST "$BASE/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' | jq '.result.tools | length'
```

Expected: `{"name":"rmcp","version":"0.1.0"}` and `35`.

---

## Claude Code

```bash
claude mcp add --transport http rmcp \
  "https://<host>/mcp/<token>"
```

Verify:

```bash
claude mcp list
```

Remove:

```bash
claude mcp remove rmcp
```

If your Claude Code version supports headers, the Bearer form is equivalent:

```bash
claude mcp add --transport http rmcp "https://<host>/mcp" \
  --header "Authorization: Bearer <token>"
```

---

## Claude Desktop (`mcp-remote` bridge)

Claude Desktop's built-in config expects stdio servers. Use the `mcp-remote` bridge:

`claude_desktop_config.json`:

- macOS: `~/Library/Application Support/Claude/claude_desktop_config.json`
- Windows: `%APPDATA%\Claude\claude_desktop_config.json`

```json
{
  "mcpServers": {
    "rmcp": {
      "command": "npx",
      "args": [
        "-y",
        "mcp-remote",
        "https://<host>/mcp/<token>"
      ]
    }
  }
}
```

Restart Claude Desktop. The bridge performs the HTTP handshake and exposes the 35
tools.

Notes:

- Node.js/npx must be installed on the client machine.
- First run may prompt to trust the host.
- If the token is rotated, update this file and restart.

---

## opencode

Project or global config (`opencode.json` / `~/.config/opencode/opencode.json`):

```json
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "rmcp": {
      "type": "remote",
      "url": "https://<host>/mcp/<token>",
      "enabled": true
    }
  }
}
```

With a Bearer header instead of a token path:

```json
{
  "mcp": {
    "rmcp": {
      "type": "remote",
      "url": "https://<host>/mcp",
      "headers": {
        "Authorization": "Bearer <token>"
      }
    }
  }
}
```

Restart opencode (or reload the session) after editing config. Ask the agent to call
`who_am_i` to confirm which machine it is attached to.

---

## Cursor

`~/.cursor/mcp.json` (global) or `.cursor/mcp.json` (project):

```json
{
  "mcpServers": {
    "rmcp": {
      "url": "https://<host>/mcp/<token>"
    }
  }
}
```

Reload the window, then check **Settings → MCP** for the server and its tools.

If your Cursor build supports headers:

```json
{
  "mcpServers": {
    "rmcp": {
      "url": "https://<host>/mcp",
      "headers": { "Authorization": "Bearer <token>" }
    }
  }
}
```

---

## VS Code / GitHub Copilot (HTTP MCP)

`.vscode/mcp.json`:

```json
{
  "servers": {
    "rmcp": {
      "type": "http",
      "url": "https://<host>/mcp/<token>"
    }
  }
}
```

Command palette: **MCP: List Servers** → start/restart → **MCP: List Tools**.

---

## Generic stdio bridge

Any MCP client that only speaks stdio can use `mcp-remote`:

```json
{
  "mcpServers": {
    "rmcp": {
      "command": "npx",
      "args": ["-y", "mcp-remote", "https://<host>/mcp/<token>"]
    }
  }
}
```

Or write a tiny proxy that forwards stdin/stdout JSON-RPC lines to
`POST /mcp/<token>`.

---

## Raw HTTP / scripts

### Python (stdlib only)

```python
import json, os, urllib.request

base = "https://<host>"
token = os.environ["RMCP_TOKEN"]  # or read ~/.rmcp/token

def rpc(method, params=None, id=1):
    body = json.dumps({"jsonrpc": "2.0", "id": id,
                       "method": method, "params": params or {}}).encode()
    req = urllib.request.Request(
        f"{base}/mcp/{token}", data=body,
        headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=30) as r:
        return json.load(r)

print(rpc("initialize", {"protocolVersion": "2025-06-18"})["result"]["serverInfo"])
tools = rpc("tools/list", id=2)["result"]["tools"]
print(len(tools), "tools")

out = rpc("tools/call",
          {"name": "start_process",
           "arguments": {"command": "hostname", "timeout_ms": 5000}}, id=3)
print(out["result"]["content"][0]["text"])
```

### Shell

```bash
BASE=https://<host>
TOKEN=$(cat ~/.rmcp/token)

curl -s -X POST "$BASE/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call",
       "params":{"name":"who_am_i","arguments":{}}}' \
  | jq -r '.result.content[0].text'
```

More wire examples: [HTTP-API.md](HTTP-API.md).

---

## Client compatibility notes

| Topic | Behaviour |
| --- | --- |
| Transport | HTTP POST, JSON responses; no SSE stream |
| Session IDs | None; every request is independent |
| Initialization | `initialize` is answered but not required before other methods |
| Notifications | `202 Accepted`, empty body |
| Batches | Supported |
| Auth | Token path segment or `Authorization: Bearer` |
| CORS | Not enabled; browser apps on other origins cannot call it |
| Reconnect | Stateless; just retry the request |
| Token rotation | All clients must be updated; old URLs 404 immediately |

If a client insists on an SSE endpoint (`text/event-stream`) and offers no HTTP/JSON
mode, put `mcp-remote` in front of rmcp.

---

## Verifying which machine you reached

Call `who_am_i`:

```bash
curl -s -X POST "$BASE/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call",
       "params":{"name":"who_am_i","arguments":{}}}' \
  | jq -r '.result.content[0].text'
```

Expected shape:

```json
{"host":"<hostname>","user":"<user>","home":"<home>",
 "os":"windows|linux|android","arch":"x86_64|aarch64"}
```

This is the quickest way to confirm you are not accidentally attached to the wrong
machine.
