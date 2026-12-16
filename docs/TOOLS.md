# Tools reference

rmcp exposes **35 MCP tools**. Every call returns the standard MCP result:

```json
{"content":[{"type":"text","text":"…"}],"isError":false}
```

- `isError: true` means the tool refused or failed; the reason is in `content[0].text`.
- A few tools can return `{"type":"image", "data":"<base64>", "mimeType":"image/png"}`
  (`read_file` for images).
- Argument types: `string`, `number`, `boolean`, `array of strings`.
- Numbers may be sent as JSON numbers or numeric strings.
- Paths support `~` and `~/…` expansion.
- All tools run with the privileges of the rmcp process. There is no sandbox.

The tool list is defined in `src/tools.rs` (`TOOLS` table). The descriptions and
schemas below match that table.

---

## Process control (7)

### `start_process`

Run a shell command. Returns output if it finishes (or goes quiet) within
`timeout_ms`; otherwise keeps it as a background session.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `command` | string | yes | — | Passed to the shell |
| `timeout_ms` | number | no | `3000` | Max wait per call; capped at 120000 |
| `shell` | string | no | platform default | e.g. `bash`, `cmd`, `powershell` |
| `cwd` | string | no | home | Working directory |
| `pty` | boolean | no | `false` | Linux/Android only; ignored elsewhere (Windows, macOS) |
| `root` | boolean | no | `false` | Use `root_shell` / `rish` / `su` |

Returns:

```
pid 1234 running
<output collected so far>
```

or

```
pid 1234 finished (exit 0)
<output>
```

Example:

```json
{"jsonrpc":"2.0","id":1,"method":"tools/call",
 "params":{"name":"start_process",
           "arguments":{"command":"git status --short","cwd":"~/project","timeout_ms":10000}}}
```

Notes:

- A command still running after the wait becomes a session; use
  `read_process_output` with the returned pid.
- The wait ends early when output has been quiet for 300 ms and the tail looks like
  a prompt (`>>> $ # > : ? %`).
- On Windows the default shell is PowerShell; `&&` is invalid there — use `;`.
- `pty=true` is ignored outside Linux/Android (pipes are used).

---

### `interact_with_process`

Send input to a running session, optionally close stdin, wait, and return new output.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `pid` | number | yes | — | Session pid from `start_process` |
| `input` | string | no | — | Text to write |
| `timeout_ms` | number | no | `3000` | Wait after writing |
| `raw` | boolean | no | `false` | Do not append `\n` |
| `eof` | boolean | no | `false` | Close stdin (PTY: sends Ctrl-D) |

Returns the session status plus output read since the session's read pointer.

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call",
 "params":{"name":"interact_with_process",
           "arguments":{"pid":1234,"input":"y","timeout_ms":5000}}}
```

Notes:

- With pipes, `eof=true` drops stdin, which usually ends `cat`-style programs.
- With a PTY, `eof=true` writes `\x04` (Ctrl-D).
- Errors: `no session with pid N`, `stdin closed`.

---

### `read_process_output`

Read output from a session.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `pid` | number | yes | — | Session pid |
| `offset` | number | no | `0` | `0` = new output; `>0` = from line; `<0` = last N lines |
| `length` | number | no | `1000` | Number of lines when `offset != 0`; ignored for `offset=0` (always capped at 100,000 bytes) |
| `timeout_ms` | number | no | `3000` | Only used when `offset=0` (wait for new output) |

Notes:

- `offset=0` consumes new bytes, up to 100,000 per call. If more remains, the text
  ends with `[N more bytes, read again]`.
- Line offsets are zero-based (`offset=1` starts at the second line).
- Negative offsets return the tail without consuming the read pointer.
- The buffer is a 4 MiB ring; very old output is discarded.

```json
{"jsonrpc":"2.0","id":3,"method":"tools/call",
 "params":{"name":"read_process_output",
           "arguments":{"pid":1234,"offset":-50,"length":50}}}
```

---

### `force_terminate`

Kill a session and its whole process tree, wait up to 2 s, return status.

| Argument | Type | Required |
| --- | --- | --- |
| `pid` | number | yes |

```json
{"name":"force_terminate","arguments":{"pid":1234}}
```

---

### `list_sessions`

No arguments. One line per session:

```
pid 1234 | running | pty=false | since 2026-12-15T18:32:58Z | sleep 60
```

---

### `list_processes`

No arguments. Returns the OS process list:

- Windows: `tasklist`
- Unix: `ps -A -o pid,ppid,user,rss,args`

This includes processes not started by rmcp.

---

### `kill_process`

Kill any OS process by pid.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `pid` | number | yes | — | Refuses `pid <= 1` |
| `force` | boolean | no | `true` | `taskkill /F` / SIGKILL; `false` = SIGTERM / no `/F` |

Returns `killed` or an error.

Use `force_terminate` for sessions started by rmcp; `kill_process` is the escape
hatch for arbitrary pids.

---

## Filesystem (11)

### `read_file`

Read a text file, an image, or a URL.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `path` | string | yes | — | File path, or URL when `is_url=true` |
| `offset` | number | no | `0` | Line offset; negative = tail |
| `length` | number | no | `file_read_line_limit` (1000) | Number of lines |
| `is_url` | boolean | no | `false` | Fetch over HTTP(S) with `curl` |

Behaviour:

- Files larger than **8 MiB** are refused; the error suggests `download_chunk` or
  `get_transfer_links`.
- PNG, JPEG, GIF and WebP are returned as MCP `image` content.
- Other non-UTF-8 data is returned as text with a base64 body.
- When only part of the file is shown, the text starts with
  `[lines A..B of N]`.
- `is_url=true` uses `curl -fsSL --max-time 60 --max-filesize 8000000`.

```json
{"name":"read_file","arguments":{"path":"/var/log/syslog","offset":-100}}
```

---

### `read_multiple_files`

Read several text files in one call.

| Argument | Type | Required | Notes |
| --- | --- | --- | --- |
| `paths` | array of strings | yes | Each file capped at 1 MiB |

Output sections:

```
===== /path/a =====
…

===== /path/b =====
…
```

A per-file error is embedded in that section instead of failing the whole call.

---

### `write_file`

Write or append a file.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `path` | string | yes | — | Target |
| `content` | string | yes | — | UTF-8 text or base64 |
| `mode` | string | no | `rewrite` | `rewrite` or `append` |
| `encoding` | string | no | `utf8` | `utf8` or `base64` |

Returns `wrote N bytes to <path>`.

Notes:

- Parent directories are **not** created; use `create_directory`.
- Rewrite truncates existing content.
- No atomic rename (unlike `/up`); an interrupted write can leave a partial file.

```json
{"name":"write_file",
 "arguments":{"path":"~/notes.txt","content":"hello\n","mode":"append"}}
```

---

### `edit_block`

Replace exact text in a file.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `file_path` | string | yes | — | File to edit |
| `old_string` | string | yes | — | Exact text, no regex |
| `new_string` | string | yes | — | Replacement |
| `expected_replacements` | number | no | `1` | Must match exactly |

Returns `replaced N`, or an error such as:

```
expected 1 match(es), found 3; nothing changed
```

The file is not modified on a mismatch. This is intentional: it prevents accidental
mass edits.

---

### `create_directory`

`mkdir -p`.

| Argument | Type | Required |
| --- | --- | --- |
| `path` | string | yes |

Returns `created`.

---

### `list_directory`

Recursive listing.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `path` | string | yes | — | Root |
| `depth` | number | no | `2` | `0` = nothing, `1` = direct children, … |

Output lines:

```
[DIR] sub
[FILE] sub/a.txt
[FILE] README.md
[DENIED] secret
```

Limits:

- Root: up to 2,000 entries; each subdirectory: up to 100.
- Total: 3,000 lines.
- Entries are sorted by name.
- Symlinks are not followed for recursion.

---

### `move_file`

Move or rename. Tries `rename` first; on cross-device failure, copies then deletes.

| Argument | Type | Required |
| --- | --- | --- |
| `source` | string | yes |
| `destination` | string | yes |

Returns `moved`.

---

### `copy_file`

Copy a file or a directory tree.

| Argument | Type | Required |
| --- | --- | --- |
| `source` | string | yes |
| `destination` | string | yes |

Returns `copied N file(s)`.

- Recursive for directories.
- Refuses a destination inside the source (`destination is inside source`).
- Existing files are overwritten.

---

### `delete_path`

Delete a file or directory.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `path` | string | yes | — | Refuses `/` and the home directory |
| `recursive` | boolean | no | `false` | Needed for non-empty directories |

Returns `deleted`.

Without `recursive`, a non-empty directory fails with the OS error. Symlinks are
removed, not followed.

---

### `get_file_info`

Metadata as JSON.

| Argument | Type | Required |
| --- | --- | --- |
| `path` | string | yes |

```json
{"path":"C:\\Users\\me\\a.txt","type":"file","size":123,
 "mode":"rw","modified":"2026-12-15T18:32:58Z","created":"2026-12-15T18:30:00Z"}
```

- `type`: `file`, `dir` or `symlink` (uses `symlink_metadata`, does not follow links).
- `mode`: Unix octal permissions; Windows `rw` / `readonly`.
- Missing timestamps are empty strings.

---

### `hash_file`

SHA-256 of a file, streaming.

| Argument | Type | Required |
| --- | --- | --- |
| `path` | string | yes |

Returns 64 lowercase hex characters. Works on large files (no full read into memory).

---

## Search (4)

### `start_search`

Start a background file/content search.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `path` | string | yes | — | Root directory |
| `pattern` | string | yes | — | Case-insensitive; `|` = alternatives; `*` `?` globs for file names |
| `searchType` | string | no | `files` | `files` or `content` |
| `filePattern` | string | no | — | Filter on file name (same syntax) |
| `maxResults` | number | no | `1000` | Stop when reached |
| `includeHidden` | boolean | no | `false` | Include names starting with `.` |

Returns after a 300 ms warm-up:

```
sessionId s1a2b3c4 (17 results so far)
/abs/path/a.txt
/abs/path/b.txt
…
```

Content results:

```
/abs/path/a.txt:12: the matching line, truncated to 200 chars
```

Notes:

- Content search reads files up to 4 MiB and skips binary-looking files (NUL byte in
  the first 1 KiB).
- File search matches the **name**, not the full path.
- Hidden directories are skipped entirely unless `includeHidden=true`.
- Walk order is filesystem order (not sorted).
- When 50 search sessions exist, finished ones are pruned before a new session is
  added; running searches are never evicted.

```json
{"name":"start_search",
 "arguments":{"path":"~/project","pattern":"TODO|FIXME","searchType":"content",
              "filePattern":"*.rs","maxResults":200}}
```

---

### `get_more_search_results`

Page through results.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `sessionId` | string | yes | — | From `start_search` |
| `offset` | number | no | `0` | Index; negative = tail |
| `length` | number | no | `100` | Max results to return |

Header:

```
243 results, done
```

or

```
243 results, searching
```

Results are newline-separated.

---

### `stop_search`

Set the stop flag for a search session.

| Argument | Type | Required |
| --- | --- | --- |
| `sessionId` | string | yes |

Returns `stopped`. Already-collected results remain readable.

---

### `list_searches`

No arguments. One line per session:

```
s1a2b3c4: 42 results, done=false
```

---

## Transfer (4)

### `download_chunk`

Read a chunk as base64 for client-side transfer.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `path` | string | yes | — | File |
| `offset` | number | no | `0` | Byte offset |
| `length` | number | no | `65536` | Capped at 4 MiB |

Returns JSON **as text**:

```json
{"size":123456,"offset":0,"bytes":65536,"eof":false,"data":"<base64>"}
```

Loop until `eof` is true.

---

### `upload_chunk`

Write a base64 chunk at an offset.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `path` | string | yes | — | Target |
| `data` | string | yes | — | Base64 |
| `offset` | number | no | `0` | `0` truncates the file first |

Returns `<N> bytes written at <offset>`.

Notes:

- Writes are direct (no `.part` temp, no fsync).
- Use `offset=0` for the first chunk; subsequent chunks append at their byte offset.
- For large files over a stable tunnel, `/up` is faster (no base64 overhead).

---

### `get_transfer_links`

Return ready-made `curl` commands for the current file.

| Argument | Type | Required |
| --- | --- | --- |
| `path` | string | yes |

Output (one pair per **rmcp-managed** tunnel):

```
download: curl -o FILE 'https://<tunnel>/dl/<token>?path=%2Fabs%2Fpath'
upload:   curl -T FILE 'https://<tunnel>/up/<token>?path=%2Fabs%2Fpath'
```

- With `--tunnel none` (e.g. Tailscale Funnel), the output is empty; build the URLs
  manually with your ingress base.
- The token is embedded in the links; treat them as secrets.

---

### `fetch_url`

Download a URL **to the remote machine** (needs `curl`).

| Argument | Type | Required | Notes |
| --- | --- | --- | --- |
| `url` | string | yes | `http://` or `https://` only |
| `path` | string | yes | Destination file |

Uses `curl -fsSL --max-time 90`. Returns `saved <path> (<N> bytes)`.

For fetching into the MCP client instead, use `read_file` with `is_url=true`.

---

## Server & introspection (9)

### `get_config`

No arguments. Returns:

```json
{
  "config": {"file_read_line_limit": 1000},
  "version": "0.1.0",
  "os": "windows",
  "arch": "x86_64",
  "shell": "powershell",
  "root_shell": "",
  "data_dir": "C:\\Users\\me\\.rmcp"
}
```

The `config` object is whatever is stored in `config.json`.

---

### `set_config_value`

Set one of three keys.

| Argument | Type | Required | Allowed values |
| --- | --- | --- | --- |
| `key` | string | yes | `shell`, `root_shell`, `file_read_line_limit` |
| `value` | string | yes | Any string; numbers are parsed by consumers |

Returns `saved`.

Examples:

```json
{"name":"set_config_value","arguments":{"key":"shell","value":"bash"}}
{"name":"set_config_value","arguments":{"key":"file_read_line_limit","value":"2000"}}
```

---

### `who_am_i`

No arguments. Returns:

```json
{"host":"SHIVA","user":"SHIVA","home":"C:\\Users\\SHIVA",
 "os":"windows","arch":"x86_64"}
```

- Android: `host` comes from `getprop ro.product.model`.
- Elsewhere: `hostname`.
- `user` comes from `USER` or `USERNAME`.

---

### `get_usage_stats`

No arguments. In-memory statistics since the current server process started:

```
total calls: 42
read_file: 10 (0 failed)
start_process: 7 (1 failed)
```

Not persisted across restarts.

---

### `get_recent_tool_calls`

Read the tail of `calls.jsonl`.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `maxResults` | number | no | `30` | Newest N |
| `toolName` | string | no | — | Exact tool-name filter |

Returns JSON lines, oldest first within the selected window.

---

### `get_server_logs`

Tail `server.log`.

| Argument | Type | Required | Default |
| --- | --- | --- | --- |
| `lines` | number | no | `50` |

Returns the last N lines as text.

---

### `server_status`

No arguments. Returns the same JSON as `GET /status/<token>`:

- `version`, `pid`, `uptime_s`
- `tool_calls`, `running_processes`
- `tunnels` (name, url, pid, up_since, restarts)
- `recent` (up to 20 call-log strings)

---

### `rotate_token`

Replace the access token immediately.

| Argument | Type | Required | Notes |
| --- | --- | --- | --- |
| `confirm` | boolean | yes | Must be `true` |

Returns the new token (and one URL per active managed tunnel):

```
new token active.
https://<tunnel>/mcp/<new-token>
```

With `--tunnel none`, only the token is returned; build the public URL from your
ingress base.

Old URLs and Bearer tokens return 404 immediately. The current client connection is
not closed, but subsequent requests must use the new token.

---

### `restart_tunnels`

Restart the managed tunnel processes.

| Argument | Type | Required | Notes |
| --- | --- | --- | --- |
| `confirm` | boolean | yes | Must be `true` |

Returns `tunnels restart in 2s`. Quick-tunnel URLs will change.

---

## Cross-cutting behaviour

### Errors

Tool failures are returned as `isError: true` with a human-readable message, not as
JSON-RPC errors. Typical messages:

- `missing argument: <name>`
- `no session with pid N`
- `file is N bytes; use download_chunk or get_transfer_links`
- `refusing to delete / or home`
- `expected 1 match(es), found 0; nothing changed`
- `no root shell found (set config root_shell)`

### Logging

Every call is logged to `calls.jsonl` with time, tool, success, duration, source IP
and a 400-byte argument preview. `get_usage_stats` keeps counters in memory.

### Concurrency

Tools run on independent HTTP connection threads. Process sessions, searches and
statistics are guarded by mutexes. A slow tool blocks only its own request.

### Safety notes

- `start_process`, `write_file`, `edit_block`, `delete_path`, `move_file`,
  `copy_file`, `kill_process` and `upload_chunk` can destroy data or stop critical
  processes.
- There is no confirmation prompt and no path allowlist.
- Treat the token as equivalent to a shell account.
- Prefer a dedicated low-privilege OS user for rmcp when possible.
