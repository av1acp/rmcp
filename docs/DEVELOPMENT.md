# Development

rmcp is intentionally small: ~1,700 lines of Rust, **no external crates**, one binary
per target. This document covers the layout, build, tests, CI, releases and how to
add a tool.

---

## 1. Repository layout

```
rmcp/
├── Cargo.toml
├── .github/workflows/build.yml
├── README.md
├── docs/
├── src/
│   ├── main.rs      CLI, serve/supervise, status printing, log following
│   ├── http.rs      HTTP/1.1 server, routing, auth, JSON-RPC, dashboard, dl/up
│   ├── json.rs      minimal JSON parser/serializer
│   ├── sys.rs       paths, token, crypto, logs, base64, SHA-256, kill, shell lookup
│   ├── proc.rs      process sessions (pipes/PTY), ring buffer, stdin, wait
│   ├── tools.rs     tool registry + implementations
│   └── tunnel.rs    Cloudflare/Pinggy supervision, URL scraping, watchdog
└── test.py          end-to-end test of every tool
```

Design rules:

- No crates. `Cargo.toml` must stay dependency-free.
- No async runtime. Threads only.
- No `unsafe` unless unavoidable (libc/Win32 calls for PTY, signals, RNG, kill).
- Keep the binary small: release profile uses `opt-level="z"`, LTO, stripped, one
  codegen unit.
- Loopback bind is non-negotiable.

---

## 2. Build

Requirements: Rust stable (edition 2021). No C toolchain needed for the default
target; cross builds use zig or the Android NDK.

```bash
cargo build --release
./target/release/rmcp --help
```

Debug build:

```bash
cargo build
./target/debug/rmcp serve --tunnel none
```

Run tests after changes:

```bash
python3 test.py http://127.0.0.1:8765
```

---

## 3. Cross-compilation

### Linux musl (static)

```bash
rustup target add x86_64-unknown-linux-musl
cargo install cargo-zigbuild
pip install ziglang
cargo zigbuild --release --target x86_64-unknown-linux-musl
```

### Android

```bash
rustup target add aarch64-linux-android
cargo install cargo-ndk
cargo ndk -t arm64-v8a build --release
# output: target/aarch64-linux-android/release/rmcp
```

### Windows (from Windows)

```powershell
rustup target add x86_64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc
```

### Windows ARM64

```powershell
rustup target add aarch64-pc-windows-msvc
cargo build --release --target aarch64-pc-windows-msvc
```

---

## 4. Tests

### `test.py`

End-to-end test over the HTTP API. It starts from an existing server and exercises
every tool, including process sessions, PTY (when available), file operations,
search, chunked transfer, `/dl`/`/up`, config, token rotation and the dashboard.

```bash
# terminal 1
RMCP_HOME=/tmp/rmcp-test ./target/release/rmcp serve --tunnel none --port 8765

# terminal 2
RMCP_HOME=/tmp/rmcp-test python3 test.py http://127.0.0.1:8765
```

Expected tail:

```
== <N> passed, 0 failed
```

Notes:

- The test uses `~/.rmcp/token` unless `RMCP_HOME` is set; keep both commands in sync.
- It creates `~/rmcp/.testtmp` and removes it at the end.
- It rotates the token as part of the test; do not run it against a production
  instance.
- PTY assertions assume a Unix PTY. Run the full suite on Linux/Android; on Windows
  the `pty=true` flag is ignored (pipes are used), so those assertions may fail.

### Manual smoke test

```bash
rmcp start --tunnel none
TOKEN=$(cat ~/.rmcp/token)

curl -s http://127.0.0.1:8765/health
curl -s -X POST "http://127.0.0.1:8765/mcp/$TOKEN" \
  -H 'Content-Type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' | jq '.result.tools | length'
```

### Resilience

For a supervised instance, manual checks are enough:

```bash
# kill the server; supervise should restart it
kill -9 "$(cat "$RMCP_HOME/server.pid")"
sleep 5
cat "$RMCP_HOME/server.pid"      # new pid
curl -s http://127.0.0.1:8765/health

# kill a tunnel; its supervisor thread should recreate it
kill -9 $(cat "$RMCP_HOME/tunnel.pids")
rmcp status
```

Use a temporary `RMCP_HOME` and a non-default port so production is untouched.

---

## 5. CI

`.github/workflows/build.yml`:

- Triggers: tags matching `v*`, and manual `workflow_dispatch`.
- Unix job (ubuntu-latest) matrix:
  - `x86_64-unknown-linux-musl`
  - `aarch64-unknown-linux-musl`
  - `aarch64-linux-android`
  - `x86_64-linux-android`
- Windows job (windows-latest) matrix:
  - `x86_64-pc-windows-msvc`
  - `aarch64-pc-windows-msvc`
- Each job uploads an artifact named `rmcp-<target>`.
- The `release` job runs **only for tags** (`refs/tags/v*`), downloads all artifacts
  and publishes them with `softprops/action-gh-release`.

Typical flow:

```bash
git add .
git commit -m "docs: ..."
git push origin master        # does not trigger CI

# CI artifacts without a release:
gh workflow run build.yml     # or Actions -> build -> Run workflow

# release:
git tag v0.1.0
git push origin v0.1.0
```

A normal push to `master` does **not** trigger a build. `workflow_dispatch`
produces artifacts but does not create a GitHub Release.

### Downloading artifacts

Using the GitHub CLI:

```bash
gh run list --workflow build.yml
gh run download <run-id> -D artifacts
```

Each artifact contains one binary. The web UI downloads each artifact as a ZIP;
`gh run download` extracts them into the destination directory. Run IDs are shown
by `gh run list` and in the Actions URL.

---

## 6. Adding a tool

Tools are declared in one table and implemented in one match. No registration or
schema generation is needed.

### Step 1: declare the schema

In `src/tools.rs`, add an entry to `TOOLS`:

```rust
("my_tool", "One-line description shown to the model.", "path:s! depth:n flag:b"),
```

Format: `name:type`, where type is:

| Suffix | JSON type | Required marker |
| --- | --- | --- |
| `s` | string | `!` |
| `n` | number | `!` |
| `b` | boolean | `!` |
| `a` | array of strings | `!` |

Examples:

- `path:s!` — required string
- `depth:n` — optional number
- `paths:a!` — required array of strings
- `confirm:b!` — required boolean

The description and schema are exposed verbatim by `tools/list`.

### Step 2: implement it

Add a match arm in `fn run(name: &str, a: &J) -> Result<Vec<J>, String>`:

```rust
"my_tool" => {
    let p = path(a, "path")?;                 // expands ~
    let depth = a.num("depth").unwrap_or(2.0) as u32;
    let flag = a.flag("flag");
    // … do the work …
    text(format!("done: {} depth={depth} flag={flag}", p.display()))
}
```

Helpers available:

| Helper | Purpose |
| --- | --- |
| `text(s)` | wrap a string as `content:[{type:"text",…}]` |
| `need(a, "k")` | required string or `missing argument: k` |
| `path(a, "k")` | required string expanded with `~` |
| `a.num("k")` | optional number |
| `a.flag("k")` | optional boolean |
| `a.str("k")` | optional string |
| `a.get("k")` | raw `J` value |
| `session(a)` | resolve `pid` to a process session |
| `sys::*` | paths, token, hashing, kill, shell lookup, logging |
| `proc::*` | spawn/read/interact/kill sessions |

Errors are strings; `call()` converts `Err` into `isError: true` and logs the call.
Panics are caught per call and reported as `internal error (panic)`.

### Step 3: add a test

Extend `test.py` with a call and an assertion:

```python
t("my_tool", "done:", path=d, depth=3, flag=True)
```

### Step 4: document it

Add a section to [docs/TOOLS.md](TOOLS.md) and, if it changes the HTTP surface, to
[HTTP-API.md](HTTP-API.md). Update the count in the README if the total changes.

### Step 5: build and run

```bash
cargo build --release
RMCP_HOME=/tmp/rmcp-dev ./target/release/rmcp serve --tunnel none
python3 test.py http://127.0.0.1:8765
```

---

## 7. Code style

- Rustfmt defaults, 4-space indent.
- Prefer small functions and explicit error strings.
- No panics on user input; return `Err("…")`.
- Avoid `unwrap()` on anything that can fail at runtime. Long-lived shared locks
  (`STATS`, the log lock) use `unwrap_or_else(|e| e.into_inner())` to survive
  poisoning; follow the local pattern in the module.
- Keep Windows and Unix paths working: use `sys::home()`, `sys::expand()`,
  `sys::which()`, and `cfg!(windows)` branches.
- Never add a crate. If a feature seems to need one, implement the minimal subset
  (base64 and SHA-256 are already in `sys.rs`).

Useful checks (if the tools are installed):

```bash
cargo build --release
cargo fmt          # optional: the tree is intentionally compact; cargo fmt --check fails today
cargo clippy       # note: main.rs has #![allow(clippy::all)], so lint output is suppressed
```

---

## 8. Versioning and releases

- Version lives in `Cargo.toml` and is exposed as `serverInfo.version` and
  `get_config.version`.
- Tag releases as `v<semver>` (`v0.1.0`, `v0.2.0`, …).
- CI builds all targets and publishes a GitHub Release for tags.
- The release job uses `softprops/action-gh-release` with `out/*`.

If you change the data format (new config keys, new files), keep backward
compatibility: missing files/keys must be treated as defaults.

---

## 9. Security review checklist for changes

- [ ] Does the change add a new route? If yes, is it behind token auth (except
      `/health`)?
- [ ] Does it read/write arbitrary paths? Are the existing guards (`/`, home,
      destination-inside-source) preserved?
- [ ] Does it execute a command? Is the shell selection consistent with
      `sys::default_shell()`?
- [ ] Does it add unbounded memory or disk usage? Add a cap.
- [ ] Does it log secrets? Remember `calls.jsonl` stores 400 bytes of arguments.
- [ ] Does it work on Windows (paths, `taskkill`, no PTY, PowerShell)?
- [ ] Does it work on Android/Termux (no `/proc` assumptions beyond Linux, `su` vs
      `rish`)?
- [ ] Is the new behavior documented in `docs/`?

---

## 10. Debugging tips

- Run `serve` in the foreground and watch stderr; it prints the local URL.
- `RUST_BACKTRACE=1` helps for panics in development, but tool panics are caught.
- Increase log detail by reading `server.log`; there is no log-level flag.
- For HTTP issues, use `curl -v`; the server speaks HTTP/1.1 keep-alive.
- For tunnel issues, run the provider manually:
  - `cloudflared tunnel --url http://127.0.0.1:8765`
  - `ssh -p 443 -T -R0:127.0.0.1:8765 a.pinggy.io`
  and compare with `~/.rmcp/*.log`.
- To test auth failures, call `/mcp/wrong` and watch the 700 ms delay + log line.
- To test a fresh install without touching production, use
  `RMCP_HOME=/tmp/rmcp-test` and `--port 8766`.
