# HTTP API

rmcp speaks JSON-RPC 2.0 over HTTP/1.1. There is no SSE stream, no session ID and no
extra handshake beyond the token.

- Base URL: `http://127.0.0.1:8765` (or your public ingress).
- Token: 48 hex characters, from `~/.rmcp/token` or the `/mcp/<token>` path.
- Content type: `application/json`.
- Responses: `application/json` (except `/health`, `/dl`, `/dash`, plain-text errors).

---

## Authentication

Two equivalent forms:

```http
POST /mcp/<token> HTTP/1.1
```

```http
POST /mcp HTTP/1.1
Authorization: Bearer <token>
```

A wrong or missing token returns **404** after a 700 ms delay:

```
HTTP/1.1 404 Not Found
Content-Type: text/plain
Content-Length: 9

not found
```

The delay slows brute force but is not a rate limiter. Use a strong token.

---

## Routes

### `GET /health`

Public, no auth, no body. Returns `200` with `ok`. The method is not checked, so
`GET`, `HEAD` and body-less `POST` all answer the same way.

```bash
curl -i http://127.0.0.1:8765/health
```

```
HTTP/1.1 200 OK
Content-Type: text/plain
Content-Length: 2
Cache-Control: no-store
Referrer-Policy: no-referrer
Connection: keep-alive

ok
```

A request with a body returns `400`.

This is the endpoint used by tunnel health checks and by the deployment
verification steps.

---

### `POST /mcp/<token>` — JSON-RPC

Single request:

```bash
TOKEN=$(cat ~/.rmcp/token)
curl -s -X POST "http://127.0.0.1:8765/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'
```

Response:

```json
{"jsonrpc":"2.0","id":1,"result":{"tools":[ ... ]}}
```

Rules:

- `id` is echoed back (string, number or null).
- A request **without** `id` is a notification → `202 Accepted`, empty body.
- A JSON array is a batch → array of responses (or `202` if all notifications).
- Malformed JSON → `400` plus:

```json
{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"parse error"}}
```

- Unknown method → JSON-RPC `-32601`.
- Unknown tool → tool result with `isError: true`, HTTP 200.
- Body larger than 64 MiB → `413 Payload Too Large`.
- Methods other than POST/DELETE → `405`.

### Supported methods

| Method | Params | Result |
| --- | --- | --- |
| `initialize` | `protocolVersion` (optional) | protocol version, capabilities, server info, instructions |
| `ping` | — | `{}` |
| `tools/list` | — | 35 tool definitions |
| `tools/call` | `name`, `arguments` | `{content:[…], isError:bool}` |
| `resources/list` | — | `[]` |
| `prompts/list` | — | `[]` |

`initialize` example:

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}
```

```json
{"jsonrpc":"2.0","id":1,"result":{
  "protocolVersion":"2025-06-18",
  "capabilities":{"tools":{}},
  "serverInfo":{"name":"rmcp","version":"0.1.0"},
  "instructions":"Remote shell and files on a windows x86_64 device. …"
}}
```

`tools/call` example:

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call",
 "params":{"name":"who_am_i","arguments":{}}}
```

```json
{"jsonrpc":"2.0","id":2,"result":{
  "content":[{"type":"text","text":"{\"host\":\"SHIVA\",\"user\":\"SHIVA\",\"home\":\"C:\\\\Users\\\\SHIVA\",\"os\":\"windows\",\"arch\":\"x86_64\"}"}],
  "isError":false
}}
```

Tool failure example (missing argument):

```json
{"jsonrpc":"2.0","id":3,"result":{
  "content":[{"type":"text","text":"missing argument: path"}],
  "isError":true
}}
```

### `DELETE /mcp/<token>`

Returns `200` with an empty body. rmcp is stateless, so this is a no-op kept for
client compatibility.

---

### `GET /status/<token>`

Machine-readable status:

```json
{
  "version": "0.1.0",
  "pid": 8248,
  "uptime_s": 312,
  "tool_calls": 14,
  "running_processes": 1,
  "tunnels": [
    {"name":"cloudflare","url":"https://…trycloudflare.com","pid":1234,
     "up_since":"2026-12-15T18:32:58Z","restarts":0}
  ],
  "recent": ["{\"time\":\"…\",\"tool\":\"who_am_i\",…}"]
}
```

- `tunnels` is `[]` when `--tunnel none`.
- `recent` contains up to 20 JSON **strings** (the last `calls.jsonl` lines).
- `tool_calls` and `uptime_s` are counted from the current server process start.

---

### `GET /dash/<token>`

A tiny HTML dashboard. It polls `/status/<token>` every 2 s and prints the JSON plus
recent calls. No write actions, no external assets.

---

### `GET /dl/<token>?path=<url-encoded-path>`

Streams a file with:

```
Content-Disposition: attachment; filename="<name>"
Content-Type: application/octet-stream
Content-Length: <size>
```

```bash
TOKEN=$(cat ~/.rmcp/token)
curl -fL -o backup.zip \
  "http://127.0.0.1:8765/dl/$TOKEN?path=/home/me/backup.zip"
```

Paths support `~` expansion. A missing/unreadable path returns `404`.

---

### `PUT|POST /up/<token>?path=<url-encoded-path>`

Streams the request body to `<path>.part`, then renames to `<path>`. The parent
directory must already exist.

```bash
curl -fT ./big.iso \
  "http://127.0.0.1:8765/up/$TOKEN?path=/home/me/big.iso"
```

Returns:

```
saved 123456789 bytes
```

`path` is required (`400 path= required`). A failure returns `500` with the OS error.

Large uploads are limited by disk, not by the 64 MiB MCP body cap (which applies only
to `/mcp`).

---

## curl recipes

Set once:

```bash
BASE=http://127.0.0.1:8765
TOKEN=$(cat ~/.rmcp/token)
```

### Health

```bash
curl -s "$BASE/health"
```

### List tools (count)

```bash
curl -s -X POST "$BASE/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' \
  | jq '.result.tools | length'
```

### Run a command

```bash
curl -s -X POST "$BASE/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call",
       "params":{"name":"start_process",
                 "arguments":{"command":"hostname","timeout_ms":5000}}}' \
  | jq -r '.result.content[0].text'
```

### Read a file

```bash
curl -s -X POST "$BASE/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":3,"method":"tools/call",
       "params":{"name":"read_file",
                 "arguments":{"path":"/etc/hostname"}}}' \
  | jq -r '.result.content[0].text'
```

### Bearer auth instead of a token path

```bash
curl -s -X POST "$BASE/mcp" \
  -H "Authorization: Bearer $TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"ping"}'
```

### Batch

```bash
curl -s -X POST "$BASE/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '[{"jsonrpc":"2.0","id":1,"method":"ping"},
       {"jsonrpc":"2.0","method":"notifications/initialized"}]'
```

### Notification

```bash
curl -s -o /dev/null -w '%{http_code}\n' -X POST "$BASE/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","method":"notifications/initialized"}'
# -> 202
```

---

## Raw upload/download over a tunnel

The server does not need to know its public URL for these; just replace the base:

```bash
PUBLIC="https://<host>"
curl -fL -o file.bin "$PUBLIC/dl/$TOKEN?path=/path/to/file.bin"
curl -fT file.bin "$PUBLIC/up/$TOKEN?path=/path/to/file.bin"
```

`get_transfer_links` only knows about **rmcp-managed** tunnels (`--tunnel cloudflare`
or `pinggy`). With `--tunnel none` and Tailscale Funnel, build the URLs manually as
above.

---

## Error summary

| Status | Meaning |
| --- | --- |
| 200 | Success (including tool-level `isError: true`) |
| 202 | Notification / all-notification batch |
| 400 | Bad request body, parse error, `/health` with a body, `/up` without `path` |
| 404 | Unknown route, missing/wrong token, file not found |
| 405 | Wrong method on a known route (except `/health`, which ignores the method) |
| 413 | MCP body > 64 MiB |
| 500 | Upload/write failure |
