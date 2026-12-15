// MCP tool definitions and implementations
use crate::json::J;
use crate::{obj, proc, sys, tunnel};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

// name | description | params ("name:type", "!" = required)
const TOOLS: &[(&str, &str, &str)] = &[
    ("start_process", "Run a shell command. Returns pid + output; keeps running in background if not done within timeout_ms (default 3000). pty=true for interactive programs, root=true to use the root shell.", "command:s! timeout_ms:n shell:s cwd:s pty:b root:b"),
    ("interact_with_process", "Send input to a running process (newline added unless raw=true). eof=true closes stdin.", "pid:n! input:s timeout_ms:n raw:b eof:b"),
    ("read_process_output", "Read process output. offset 0 = new output, >0 = from line, <0 = last N lines.", "pid:n! offset:n length:n timeout_ms:n"),
    ("force_terminate", "Kill a session started by start_process (whole process tree).", "pid:n!"),
    ("list_sessions", "List process sessions.", ""),
    ("list_processes", "List OS processes.", ""),
    ("kill_process", "Kill any OS process by pid.", "pid:n! force:b"),
    ("read_file", "Read a text file by lines (offset<0 = tail). Binary/images returned base64. is_url=true fetches a URL (needs curl).", "path:s! offset:n length:n is_url:b"),
    ("read_multiple_files", "Read several text files.", "paths:a!"),
    ("write_file", "Write or append a file. mode: rewrite|append. encoding: utf8|base64.", "path:s! content:s! mode:s encoding:s"),
    ("edit_block", "Replace exact text in a file.", "file_path:s! old_string:s! new_string:s! expected_replacements:n"),
    ("create_directory", "mkdir -p", "path:s!"),
    ("list_directory", "List a directory (depth default 2).", "path:s! depth:n"),
    ("move_file", "Move or rename.", "source:s! destination:s!"),
    ("copy_file", "Copy a file or directory tree.", "source:s! destination:s!"),
    ("delete_path", "Delete a file, or a directory with recursive=true.", "path:s! recursive:b"),
    ("get_file_info", "Size, times, permissions, type.", "path:s!"),
    ("hash_file", "SHA-256 of a file.", "path:s!"),
    ("start_search", "Background search. searchType files|content; pattern is case-insensitive, | for alternatives, * ? globs for file names.", "path:s! pattern:s! searchType:s filePattern:s maxResults:n includeHidden:b"),
    ("get_more_search_results", "Read search results.", "sessionId:s! offset:n length:n"),
    ("stop_search", "Stop a search.", "sessionId:s!"),
    ("list_searches", "List searches.", ""),
    ("download_chunk", "Read a file chunk as base64 (for transfer to client).", "path:s! offset:n length:n"),
    ("upload_chunk", "Write a base64 chunk at offset (offset 0 truncates).", "path:s! data:s! offset:n"),
    ("get_transfer_links", "Get HTTP URLs to download/upload a big file directly with curl or a browser.", "path:s!"),
    ("fetch_url", "Download a URL to a file on this device (needs curl).", "url:s! path:s!"),
    ("get_config", "Server config and system info.", ""),
    ("set_config_value", "Set config: shell, root_shell, file_read_line_limit.", "key:s! value:s!"),
    ("who_am_i", "Device identity.", ""),
    ("get_usage_stats", "Tool call statistics.", ""),
    ("get_recent_tool_calls", "Recent tool call log.", "maxResults:n toolName:s"),
    ("get_server_logs", "Tail server log.", "lines:n"),
    ("server_status", "Uptime, tunnels and public URLs.", ""),
    ("rotate_token", "Replace the access token. The current URL stops working immediately; returns the new ones.", "confirm:b!"),
    ("restart_tunnels", "Restart tunnel processes (quick tunnel URLs change).", "confirm:b!"),
];

pub fn list() -> J {
    J::Arr(TOOLS.iter().map(|(n, d, p)| {
        let mut props = Vec::new();
        let mut req = Vec::new();
        for f in p.split_whitespace() {
            let (name, ty) = f.split_once(':').unwrap();
            if ty.ends_with('!') { req.push(J::from(name)) }
            let ty = match &ty[..1] { "n" => "number", "b" => "boolean", "a" => "array", _ => "string" };
            let mut spec = vec![("type".to_string(), J::from(ty))];
            if ty == "array" { spec.push(("items".into(), obj! {"type" => "string"})) }
            props.push((name.to_string(), J::Obj(spec)));
        }
        obj! {"name" => *n, "description" => *d, "inputSchema" => obj!{"type" => "object", "properties" => J::Obj(props), "required" => req}}
    }).collect())
}

pub static CALLS: AtomicU64 = AtomicU64::new(0);
static STATS: Mutex<BTreeMap<String, (u64, u64)>> = Mutex::new(BTreeMap::new());

pub fn call(name: &str, a: &J, who: &str) -> J {
    let t = std::time::Instant::now();
    CALLS.fetch_add(1, Ordering::Relaxed);
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(name, a)))
        .unwrap_or_else(|_| Err("internal error (panic)".into()));
    let ok = res.is_ok();
    {
        let mut s = STATS.lock().unwrap_or_else(|e| e.into_inner());
        let e = s.entry(name.to_string()).or_default();
        e.0 += 1;
        if !ok { e.1 += 1 }
    }
    let mut args = a.dump();
    if args.len() > 400 { let mut i = 400; while !args.is_char_boundary(i) { i -= 1 } args.truncate(i); args.push('…') }
    let line = obj! {"time" => sys::iso(sys::now()), "tool" => name, "ok" => ok, "ms" => t.elapsed().as_millis() as u64, "from" => who, "args" => args};
    sys::append("calls.jsonl", &line.dump());
    let (content, err) = match res {
        Ok(c) => (c, false),
        Err(e) => (vec![obj! {"type" => "text", "text" => e}], true),
    };
    obj! {"content" => content, "isError" => err}
}

fn text(s: impl Into<String>) -> Result<Vec<J>, String> { Ok(vec![obj! {"type" => "text", "text" => s.into()}]) }
fn need<'a>(a: &'a J, k: &str) -> Result<&'a str, String> { a.str(k).ok_or_else(|| format!("missing argument: {k}")) }
fn path(a: &J, k: &str) -> Result<PathBuf, String> { need(a, k).map(sys::expand) }
fn e(x: std::io::Error) -> String { x.to_string() }
fn session(a: &J) -> Result<Arc<proc::Session>, String> {
    let pid = a.num("pid").ok_or("missing pid")? as u32;
    proc::get(pid).ok_or_else(|| format!("no session with pid {pid}"))
}
fn report(s: &proc::Session, offset: i64, length: usize) -> Result<Vec<J>, String> {
    let out = s.output(offset, length);
    text(format!("pid {} {}\n{out}", s.pid, s.status()))
}

fn run(name: &str, a: &J) -> Result<Vec<J>, String> {
    let ms = a.num("timeout_ms").unwrap_or(3000.0) as u64;
    match name {
        "start_process" => {
            let shell = a.str("shell").map(String::from).unwrap_or_else(sys::default_shell);
            let s = proc::spawn(need(a, "command")?, &shell, a.str("cwd"), a.flag("pty"), a.flag("root"))?;
            s.wait(ms, 0);
            report(&s, 0, 1000)
        }
        "interact_with_process" => {
            let s = session(a)?;
            let before = s.len();
            if let Some(i) = a.str("input") {
                let nl = if a.flag("raw") { "" } else { "\n" };
                s.input(&format!("{i}{nl}"))?;
            }
            if a.flag("eof") { s.close_stdin() }
            s.wait(ms, before);
            report(&s, 0, 1000)
        }
        "read_process_output" => {
            let s = session(a)?;
            let off = a.num("offset").unwrap_or(0.0) as i64;
            if off == 0 {
                let read = s.st.lock().unwrap().read;
                s.wait(ms, read);
            }
            report(&s, off, a.num("length").unwrap_or(1000.0) as usize)
        }
        "force_terminate" => {
            let s = session(a)?;
            sys::kill_tree(s.pid, true);
            s.wait(2000, usize::MAX);
            text(format!("pid {} {}", s.pid, s.status()))
        }
        "list_sessions" => text(proc::all().iter().map(|s| format!("pid {} | {} | pty={} | since {} | {}", s.pid, s.status(), s.pty, sys::iso(s.started), s.cmd)).collect::<Vec<_>>().join("\n")),
        "list_processes" => {
            let o = if cfg!(windows) { Command::new("tasklist").output() } else { Command::new("ps").args(["-A", "-o", "pid,ppid,user,rss,args"]).output() };
            let o = o.map_err(e)?;
            text(String::from_utf8_lossy(&o.stdout).into_owned())
        }
        "kill_process" => {
            let pid = a.num("pid").ok_or("missing pid")?;
            if pid <= 1.0 { return Err("refusing pid <= 1".into()) }
            let force = a.flag("force") || a.get("force").is_none();
            if sys::kill_tree(pid as u32, force) { text("killed") } else { Err("kill failed".into()) }
        }
        "read_file" => read_file(a),
        "read_multiple_files" => {
            let Some(J::Arr(v)) = a.get("paths") else { return Err("missing paths".into()) };
            let mut out = String::new();
            for p in v {
                if let J::Str(p) = p {
                    let body = read_limited(&sys::expand(p), 1 << 20).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_else(|x| x);
                    out.push_str(&format!("===== {p} =====\n{body}\n"));
                }
            }
            text(out)
        }
        "write_file" => {
            let p = path(a, "path")?;
            let c = need(a, "content")?;
            let data = if a.str("encoding") == Some("base64") { sys::unb64(c).ok_or("bad base64")? } else { c.as_bytes().to_vec() };
            let app = a.str("mode") == Some("append");
            let mut f = fs::OpenOptions::new().write(true).create(true).append(app).truncate(!app).open(&p).map_err(e)?;
            f.write_all(&data).map_err(e)?;
            text(format!("wrote {} bytes to {}", data.len(), p.display()))
        }
        "edit_block" => {
            let p = path(a, "file_path")?;
            let (old, new) = (need(a, "old_string")?, need(a, "new_string")?);
            let s = fs::read_to_string(&p).map_err(e)?;
            let want = a.num("expected_replacements").unwrap_or(1.0) as usize;
            let n = if old.is_empty() { 0 } else { s.matches(old).count() };
            if n != want || n == 0 { return Err(format!("expected {want} match(es), found {n}; nothing changed")) }
            fs::write(&p, s.replace(old, new)).map_err(e)?;
            text(format!("replaced {n}"))
        }
        "create_directory" => { fs::create_dir_all(path(a, "path")?).map_err(e)?; text("created") }
        "list_directory" => {
            let mut out = Vec::new();
            let root = path(a, "path")?;
            fs::read_dir(&root).map_err(e)?;
            tree(&root, &root, a.num("depth").unwrap_or(2.0) as u32, &mut out);
            text(out.join("\n"))
        }
        "move_file" => {
            let (s, d) = (path(a, "source")?, path(a, "destination")?);
            if fs::rename(&s, &d).is_err() { copy(&s, &d)?; remove(&s)?; }
            text("moved")
        }
        "copy_file" => { let n = copy(&path(a, "source")?, &path(a, "destination")?)?; text(format!("copied {n} file(s)")) }
        "delete_path" => {
            let p = path(a, "path")?;
            if p.parent().is_none() || p == sys::home() { return Err("refusing to delete / or home".into()) }
            if fs::symlink_metadata(&p).map_err(e)?.is_dir() {
                if a.flag("recursive") { fs::remove_dir_all(&p).map_err(e)? } else { fs::remove_dir(&p).map_err(e)? }
            } else { fs::remove_file(&p).map_err(e)? }
            text("deleted")
        }
        "get_file_info" => {
            let p = path(a, "path")?;
            let m = fs::symlink_metadata(&p).map_err(e)?;
            let t = |x: std::io::Result<std::time::SystemTime>| x.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| sys::iso(d.as_secs())).unwrap_or_default();
            #[cfg(unix)]
            let mode = { use std::os::unix::fs::PermissionsExt; format!("{:o}", m.permissions().mode() & 0o7777) };
            #[cfg(windows)]
            let mode = String::from(if m.permissions().readonly() { "readonly" } else { "rw" });
            let kind = if m.is_dir() { "dir" } else if m.file_type().is_symlink() { "symlink" } else { "file" };
            text(obj! {"path" => p.display().to_string(), "type" => kind, "size" => m.len(), "mode" => mode, "modified" => t(m.modified()), "created" => t(m.created())}.dump())
        }
        "hash_file" => text(sys::sha256(fs::File::open(path(a, "path")?).map_err(e)?).map_err(e)?),
        "start_search" => start_search(a),
        "get_more_search_results" => {
            let s = search(need(a, "sessionId")?)?;
            let r = s.results.lock().unwrap();
            let off = a.num("offset").unwrap_or(0.0) as i64;
            let start = if off < 0 { r.len().saturating_sub((-off) as usize) } else { (off as usize).min(r.len()) };
            let len = a.num("length").unwrap_or(100.0) as usize;
            let body = r[start..].iter().take(len).cloned().collect::<Vec<_>>().join("\n");
            text(format!("{} results, {}\n{body}", r.len(), if s.done.load(Ordering::SeqCst) { "done" } else { "searching" }))
        }
        "stop_search" => { search(need(a, "sessionId")?)?.stop.store(true, Ordering::SeqCst); text("stopped") }
        "list_searches" => text(SEARCHES.lock().unwrap().iter().map(|(k, s)| format!("{k}: {} results, done={}", s.results.lock().unwrap().len(), s.done.load(Ordering::SeqCst))).collect::<Vec<_>>().join("\n")),
        "download_chunk" => {
            let mut f = fs::File::open(path(a, "path")?).map_err(e)?;
            let size = f.metadata().map_err(e)?.len();
            let off = a.num("offset").unwrap_or(0.0) as u64;
            f.seek(SeekFrom::Start(off)).map_err(e)?;
            let mut b = Vec::new();
            f.take((a.num("length").unwrap_or(65536.0) as u64).min(4 << 20)).read_to_end(&mut b).map_err(e)?;
            text(obj! {"size" => size, "offset" => off, "bytes" => b.len() as u64, "eof" => off + b.len() as u64 >= size, "data" => sys::b64(&b)}.dump())
        }
        "upload_chunk" => {
            let data = sys::unb64(need(a, "data")?).ok_or("bad base64")?;
            let off = a.num("offset").unwrap_or(0.0) as u64;
            let mut f = fs::OpenOptions::new().write(true).create(true).truncate(off == 0).open(path(a, "path")?).map_err(e)?;
            f.seek(SeekFrom::Start(off)).map_err(e)?;
            f.write_all(&data).map_err(e)?;
            text(format!("{} bytes written at {off}", data.len()))
        }
        "get_transfer_links" => {
            let p = path(a, "path")?.display().to_string();
            let q: String = p.bytes().map(|b| if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
            let t = sys::token();
            let mut out = String::new();
            for u in tunnel::bases() {
                out.push_str(&format!("download: curl -o FILE '{u}/dl/{t}?path={q}'\nupload:   curl -T FILE '{u}/up/{t}?path={q}'\n"));
            }
            text(out)
        }
        "fetch_url" => {
            let url = need(a, "url")?;
            if !url.starts_with("http://") && !url.starts_with("https://") { return Err("only http(s)".into()) }
            let p = path(a, "path")?;
            let o = Command::new("curl").args(["-fsSL", "--max-time", "90", "-o"]).arg(&p).arg("--").arg(url).output().map_err(e)?;
            if !o.status.success() { return Err(String::from_utf8_lossy(&o.stderr).into_owned()) }
            text(format!("saved {} ({} bytes)", p.display(), fs::metadata(&p).map_err(e)?.len()))
        }
        "get_config" => text(obj! {"config" => sys::config(), "version" => env!("CARGO_PKG_VERSION"), "os" => std::env::consts::OS, "arch" => std::env::consts::ARCH,
            "shell" => sys::default_shell(), "root_shell" => sys::root_shell().unwrap_or_default(), "data_dir" => sys::dir().display().to_string()}.dump()),
        "set_config_value" => {
            let k = need(a, "key")?;
            if !["shell", "root_shell", "file_read_line_limit"].contains(&k) { return Err("unknown key".into()) }
            sys::set_config(k, a.get("value").cloned().ok_or("missing value")?);
            text("saved")
        }
        "who_am_i" => {
            let host = Command::new(if cfg!(target_os = "android") { "getprop" } else { "hostname" })
                .args(if cfg!(target_os = "android") { &["ro.product.model"][..] } else { &[] })
                .output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
            let user = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default();
            text(obj! {"host" => host, "user" => user, "home" => sys::home().display().to_string(), "os" => std::env::consts::OS, "arch" => std::env::consts::ARCH}.dump())
        }
        "get_usage_stats" => {
            let s = STATS.lock().unwrap();
            let mut out = format!("total calls: {}\n", CALLS.load(Ordering::Relaxed));
            for (k, (n, f)) in s.iter() { out.push_str(&format!("{k}: {n} ({f} failed)\n")) }
            text(out)
        }
        "get_recent_tool_calls" => {
            let s = fs::read_to_string(sys::dir().join("calls.jsonl")).unwrap_or_default();
            let max = a.num("maxResults").unwrap_or(30.0) as usize;
            let want = a.str("toolName");
            let mut v: Vec<&str> = s.lines().rev().filter(|l| want.map(|w| l.contains(&format!("\"tool\":\"{w}\""))).unwrap_or(true)).take(max).collect();
            v.reverse();
            text(v.join("\n"))
        }
        "get_server_logs" => {
            let s = fs::read_to_string(sys::dir().join("server.log")).unwrap_or_default();
            let mut v: Vec<&str> = s.lines().rev().take(a.num("lines").unwrap_or(50.0) as usize).collect();
            v.reverse();
            text(v.join("\n"))
        }
        "server_status" => text(crate::status_json().dump()),
        "rotate_token" => {
            if !a.flag("confirm") { return Err("set confirm=true".into()) }
            let t = sys::rotate();
            text(format!("new token active.\n{}", tunnel::bases().iter().map(|u| format!("{u}/mcp/{t}")).collect::<Vec<_>>().join("\n")))
        }
        "restart_tunnels" => {
            if !a.flag("confirm") { return Err("set confirm=true".into()) }
            std::thread::spawn(|| { std::thread::sleep(std::time::Duration::from_secs(2)); tunnel::restart(); });
            text("tunnels restart in 2s")
        }
        _ => Err(format!("unknown tool: {name}")),
    }
}

fn read_limited(p: &Path, max: u64) -> Result<Vec<u8>, String> {
    let m = fs::metadata(p).map_err(e)?;
    // /proc and /sys report size 0, so read with a cap instead of trusting metadata
    if m.is_file() && m.len() > max { return Err(format!("file is {} bytes; use download_chunk or get_transfer_links", m.len())) }
    if !m.is_file() && !m.is_dir() { return Err("not a regular file".into()) }
    let mut b = Vec::new();
    fs::File::open(p).map_err(e)?.take(max).read_to_end(&mut b).map_err(e)?;
    Ok(b)
}

fn read_file(a: &J) -> Result<Vec<J>, String> {
    let bytes = if a.flag("is_url") {
        let url = need(a, "path")?;
        if !url.starts_with("http") { return Err("only http(s)".into()) }
        let o = Command::new("curl").args(["-fsSL", "--max-time", "60", "--max-filesize", "8000000", "--", url]).output().map_err(e)?;
        if !o.status.success() { return Err(String::from_utf8_lossy(&o.stderr).into_owned()) }
        o.stdout
    } else {
        read_limited(&path(a, "path")?, 8 << 20)?
    };
    let mime = if bytes.starts_with(b"\x89PNG") { "image/png" } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) { "image/jpeg" }
        else if bytes.starts_with(b"GIF8") { "image/gif" } else if bytes.len() > 12 && &bytes[8..12] == b"WEBP" { "image/webp" } else { "" };
    if !mime.is_empty() { return Ok(vec![obj! {"type" => "image", "data" => sys::b64(&bytes), "mimeType" => mime}]) }
    match String::from_utf8(bytes) {
        Ok(s) => {
            let lines: Vec<&str> = s.split_inclusive('\n').collect();
            let off = a.num("offset").unwrap_or(0.0) as i64;
            let limit = sys::config().num("file_read_line_limit").unwrap_or(1000.0);
            let len = a.num("length").unwrap_or(limit) as usize;
            let start = if off < 0 { lines.len().saturating_sub((-off) as usize) } else { (off as usize).min(lines.len()) };
            let body: String = lines[start..].iter().take(len).copied().collect();
            let shown = lines[start..].len().min(len);
            if shown == lines.len() { text(body) } else { text(format!("[lines {start}..{} of {}]\n{body}", start + shown, lines.len())) }
        }
        Err(x) => text(format!("[binary, {} bytes, base64]\n{}", x.as_bytes().len(), sys::b64(x.as_bytes()))),
    }
}

fn tree(root: &Path, d: &Path, depth: u32, out: &mut Vec<String>) {
    if depth == 0 || out.len() > 3000 { return }
    let Ok(rd) = fs::read_dir(d) else { out.push(format!("[DENIED] {}", d.strip_prefix(root).unwrap_or(d).display())); return };
    let mut v: Vec<_> = rd.flatten().collect();
    v.sort_by_key(|x| x.file_name());
    for x in v.iter().take(if d == root { 2000 } else { 100 }) {
        let dir = x.file_type().map(|t| t.is_dir()).unwrap_or(false);
        out.push(format!("{} {}", if dir { "[DIR]" } else { "[FILE]" }, x.path().strip_prefix(root).unwrap_or(&x.path()).display()));
        if dir { tree(root, &x.path(), depth - 1, out) }
    }
}

fn copy(s: &Path, d: &Path) -> Result<u64, String> {
    let m = fs::metadata(s).map_err(e)?;
    if !m.is_dir() { fs::copy(s, d).map_err(e)?; return Ok(1) }
    let real_s = fs::canonicalize(s).map_err(e)?;
    fs::create_dir_all(d).map_err(e)?;
    if fs::canonicalize(d).map_err(e)?.starts_with(&real_s) { return Err("destination is inside source".into()) }
    let mut n = 0;
    for x in fs::read_dir(s).map_err(e)? {
        let x = x.map_err(e)?;
        n += copy(&x.path(), &d.join(x.file_name()))?;
    }
    Ok(n)
}
fn remove(p: &Path) -> Result<(), String> {
    if p.is_dir() { fs::remove_dir_all(p).map_err(e) } else { fs::remove_file(p).map_err(e) }
}

struct Search { results: Mutex<Vec<String>>, stop: AtomicBool, done: AtomicBool }
static SEARCHES: Mutex<BTreeMap<String, Arc<Search>>> = Mutex::new(BTreeMap::new());
fn search(id: &str) -> Result<Arc<Search>, String> { SEARCHES.lock().unwrap().get(id).cloned().ok_or_else(|| "no such search".into()) }

fn glob(p: &[u8], s: &[u8]) -> bool {
    let (mut i, mut j, mut star, mut mark) = (0, 0, None, 0);
    while j < s.len() {
        if i < p.len() && (p[i] == b'?' || p[i] == s[j]) { i += 1; j += 1 }
        else if i < p.len() && p[i] == b'*' { star = Some(i); mark = j; i += 1 }
        else if let Some(x) = star { i = x + 1; mark += 1; j = mark }
        else { return false }
    }
    p[i..].iter().all(|&c| c == b'*')
}
fn matches(pats: &[String], s: &str) -> bool {
    let s = s.to_lowercase();
    pats.iter().any(|p| if p.contains('*') || p.contains('?') { glob(p.as_bytes(), s.as_bytes()) } else { s.contains(p.as_str()) })
}

fn start_search(a: &J) -> Result<Vec<J>, String> {
    let root = path(a, "path")?;
    let split = |s: &str| s.to_lowercase().split('|').filter(|x| !x.is_empty()).map(String::from).collect::<Vec<_>>();
    let pats = split(need(a, "pattern")?);
    let files = a.str("filePattern").map(split);
    let content = a.str("searchType") == Some("content");
    let max = a.num("maxResults").unwrap_or(1000.0) as usize;
    let hidden = a.flag("includeHidden");
    let s = Arc::new(Search { results: Mutex::new(Vec::new()), stop: AtomicBool::new(false), done: AtomicBool::new(false) });
    let id = format!("s{}", &sys::new_token()[..8]);
    {
        let mut m = SEARCHES.lock().unwrap();
        if m.len() >= 50 { m.retain(|_, s| !s.done.load(Ordering::SeqCst)); }
        m.insert(id.clone(), s.clone());
    }
    let w = s.clone();
    std::thread::spawn(move || {
        let mut stack = vec![root];
        while let Some(d) = stack.pop() {
            let Ok(rd) = fs::read_dir(&d) else { continue };
            for x in rd.flatten() {
                if w.stop.load(Ordering::SeqCst) || w.results.lock().unwrap().len() >= max { w.done.store(true, Ordering::SeqCst); return }
                let name = x.file_name().to_string_lossy().into_owned();
                if !hidden && name.starts_with('.') { continue }
                let Ok(t) = x.file_type() else { continue };
                let p = x.path();
                if t.is_dir() { stack.push(p.clone()) }
                if files.as_ref().map(|f| !matches(f, &name)).unwrap_or(false) { continue }
                if !content {
                    if matches(&pats, &name) { w.results.lock().unwrap().push(p.display().to_string()) }
                } else if t.is_file() {
                    let Ok(b) = read_limited(&p, 4 << 20) else { continue };
                    if b.iter().take(1024).any(|&c| c == 0) { continue }
                    for (i, line) in String::from_utf8_lossy(&b).lines().enumerate() {
                        let low = line.to_lowercase();
                        if pats.iter().any(|q| low.contains(q.as_str())) {
                            let short: String = line.chars().take(200).collect();
                            let mut r = w.results.lock().unwrap();
                            if r.len() >= max { break }
                            r.push(format!("{}:{}: {short}", p.display(), i + 1));
                        }
                    }
                }
            }
        }
        w.done.store(true, Ordering::SeqCst);
    });
    std::thread::sleep(std::time::Duration::from_millis(300));
    let r = s.results.lock().unwrap();
    let first = r.iter().take(20).cloned().collect::<Vec<_>>().join("\n");
    text(format!("sessionId {id} ({} results so far)\n{first}", r.len()))
}
