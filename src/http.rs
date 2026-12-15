// Minimal HTTP/1.1 server: MCP (streamable HTTP, JSON responses), dashboard, file transfer
use crate::json::J;
use crate::{obj, sys, tools};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

static ACTIVE: AtomicUsize = AtomicUsize::new(0);

pub fn serve(l: TcpListener) {
    for c in l.incoming() {
        let Ok(c) = c else { std::thread::sleep(Duration::from_millis(200)); continue };
        if ACTIVE.load(Ordering::SeqCst) >= 128 { continue }
        ACTIVE.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || {
            struct G;
            impl Drop for G { fn drop(&mut self) { ACTIVE.fetch_sub(1, Ordering::SeqCst); } }
            let _g = G;
            let _ = connection(c);
        });
    }
}

struct Req { method: String, path: String, query: String, headers: Vec<(String, String)> }
impl Req {
    fn h(&self, k: &str) -> Option<&str> { self.headers.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str()) }
}

struct Body<'a> { r: &'a mut BufReader<TcpStream>, left: u64, chunked: bool, done: bool }
impl Body<'_> {
    fn line(&mut self) -> std::io::Result<String> {
        let mut s = String::new();
        (&mut *self.r).take(1024).read_line(&mut s)?;
        Ok(s)
    }
}
impl Read for Body<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.done { return Ok(0) }
        let bad = || std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "truncated body");
        if self.left == 0 {
            if !self.chunked { self.done = true; return Ok(0) }
            let mut l = self.line()?;
            if l == "\r\n" { l = self.line()? }
            self.left = u64::from_str_radix(l.trim().split(';').next().unwrap_or(""), 16).map_err(|_| bad())?;
            if self.left == 0 {
                while !matches!(self.line()?.as_str(), "\r\n" | "") {}
                self.done = true;
                return Ok(0);
            }
        }
        let n = buf.len().min(self.left as usize);
        let k = self.r.read(&mut buf[..n])?;
        if k == 0 { return Err(bad()) }
        self.left -= k as u64;
        Ok(k)
    }
}

fn send(w: &mut TcpStream, status: &str, ctype: &str, body: &[u8], keep: bool) -> std::io::Result<()> {
    let head = format!("HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: {}\r\n\r\n",
        body.len(), if keep { "keep-alive" } else { "close" });
    let mut out = head.into_bytes();
    out.extend_from_slice(body);
    w.write_all(&out)
}

fn unpct(s: &str) -> String {
    let b = s.as_bytes();
    let (mut o, mut i) = (Vec::new(), 0);
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                o.push(v); i += 3; continue;
            }
        }
        o.push(b[i]); i += 1;
    }
    String::from_utf8_lossy(&o).into_owned()
}

fn connection(c: TcpStream) -> std::io::Result<()> {
    c.set_read_timeout(Some(Duration::from_secs(120)))?;
    c.set_write_timeout(Some(Duration::from_secs(120)))?;
    let mut w = c.try_clone()?;
    let mut r = BufReader::new(c);
    loop {
        let mut head = Vec::new();
        {
            let mut limited = (&mut r).take(32 * 1024);
            loop {
                let mut l = String::new();
                if limited.read_line(&mut l)? == 0 { return Ok(()) }
                let l = l.trim_end().to_string();
                if l.is_empty() { break }
                head.push(l);
            }
        }
        let Some(first) = head.first() else { return Ok(()) };
        let mut p = first.split_whitespace();
        let method = p.next().unwrap_or("").to_string();
        let target = p.next().unwrap_or("/");
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let req = Req { method, path: path.to_string(), query: query.to_string(),
            headers: head[1..].iter().filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string())).collect() };
        let chunked = req.h("transfer-encoding").map(|v| v.contains("chunked")).unwrap_or(false);
        let len: u64 = req.h("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
        let keep = !req.h("connection").map(|v| v.eq_ignore_ascii_case("close")).unwrap_or(false);
        let who = req.h("cf-connecting-ip").or_else(|| req.h("x-forwarded-for")).unwrap_or("local").to_string();

        if req.path == "/health" {
            if len > 0 || chunked { return send(&mut w, "400 Bad Request", "text/plain", b"", false) }
            send(&mut w, "200 OK", "text/plain", b"ok", keep)?;
            if !keep { return Ok(()) }
            continue;
        }
        // auth: /<route>/<token> or Bearer header
        let mut seg = req.path.trim_start_matches('/').splitn(2, '/');
        let route = seg.next().unwrap_or("");
        let given = seg.next().map(|s| s.trim_end_matches('/').to_string())
            .or_else(|| req.h("authorization").and_then(|a| a.strip_prefix("Bearer ")).map(String::from)).unwrap_or_default();
        if !["mcp", "dash", "status", "dl", "up"].contains(&route) {
            return send(&mut w, "404 Not Found", "text/plain", b"not found", false);
        }
        if !sys::ct_eq(&given, &sys::token()) {
            sys::log(&format!("auth failed from {who} on /{route}"));
            std::thread::sleep(Duration::from_millis(700));
            return send(&mut w, "404 Not Found", "text/plain", b"not found", false);
        }
        if req.h("expect").map(|v| v.eq_ignore_ascii_case("100-continue")).unwrap_or(false) {
            w.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        let mut body = Body { r: &mut r, left: if chunked { 0 } else { len }, chunked, done: false };
        let file = req.query.split('&').find_map(|kv| kv.strip_prefix("path=")).map(|p| sys::expand(&unpct(p)));
        match (route, req.method.as_str()) {
            ("mcp", "POST") => {
                let mut b = Vec::new();
                (&mut body).take(64 << 20).read_to_end(&mut b)?;
                if !body.done && (body.chunked || body.left > 0) { return send(&mut w, "413 Payload Too Large", "text/plain", b"", false) }
                match J::parse(&String::from_utf8_lossy(&b)) {
                    None => send(&mut w, "400 Bad Request", "application/json", br#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"parse error"}}"#, keep)?,
                    Some(J::Arr(v)) => {
                        let out: Vec<J> = v.iter().filter_map(|m| rpc(m, &who)).collect();
                        if out.is_empty() { send(&mut w, "202 Accepted", "application/json", b"", keep)? }
                        else { send(&mut w, "200 OK", "application/json", J::Arr(out).dump().as_bytes(), keep)? }
                    }
                    Some(m) => match rpc(&m, &who) {
                        Some(out) => send(&mut w, "200 OK", "application/json", out.dump().as_bytes(), keep)?,
                        None => send(&mut w, "202 Accepted", "application/json", b"", keep)?,
                    },
                }
            }
            ("mcp", "DELETE") => send(&mut w, "200 OK", "text/plain", b"", keep)?,
            ("mcp", _) => send(&mut w, "405 Method Not Allowed", "text/plain", b"", false)?,
            ("status", "GET") => send(&mut w, "200 OK", "application/json", crate::status_json().dump().as_bytes(), keep)?,
            ("dash", "GET") => send(&mut w, "200 OK", "text/html; charset=utf-8", dashboard().as_bytes(), keep)?,
            ("dl", "GET") => {
                let f = file.as_ref().and_then(|p| fs::File::open(p).ok().filter(|_| p.is_file()));
                let Some(mut f) = f else { return send(&mut w, "404 Not Found", "text/plain", b"no such file", false) };
                let size = f.metadata()?.len();
                let name: String = file.as_ref().unwrap().file_name().map(|n| n.to_string_lossy().replace(['"', '\r', '\n'], "_")).unwrap_or_default();
                sys::log(&format!("download {name} ({size} bytes) by {who}"));
                write!(w, "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"{name}\"\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n")?;
                std::io::copy(&mut f, &mut w)?;
                return Ok(());
            }
            ("up", "PUT") | ("up", "POST") => {
                let Some(p) = file else { return send(&mut w, "400 Bad Request", "text/plain", b"path= required", false) };
                let mut tmp = p.clone().into_os_string();
                tmp.push(".part");
                let res = fs::File::create(&tmp).and_then(|mut f| std::io::copy(&mut body, &mut f)).and_then(|n| fs::rename(&tmp, &p).map(|_| n));
                match res {
                    Ok(n) => { sys::log(&format!("upload {} ({n} bytes) by {who}", p.display())); send(&mut w, "200 OK", "text/plain", format!("saved {n} bytes\n").as_bytes(), false)? }
                    Err(x) => { let _ = fs::remove_file(&tmp); send(&mut w, "500 Internal Server Error", "text/plain", x.to_string().as_bytes(), false)? }
                }
                return Ok(());
            }
            _ => return send(&mut w, "405 Method Not Allowed", "text/plain", b"", false),
        }
        // drain any unread body so keep-alive stays in sync
        if !body.done && (body.chunked || body.left > 0) { std::io::copy(&mut body, &mut std::io::sink())?; }
        if !keep { return Ok(()) }
    }
}

fn rpc(m: &J, who: &str) -> Option<J> {
    let id = m.get("id")?.clone(); // notifications get no reply
    let method = m.str("method")?;
    let params = m.get("params").cloned().unwrap_or(J::Obj(vec![]));
    let result = match method {
        "initialize" => obj! {
            "protocolVersion" => params.str("protocolVersion").unwrap_or("2025-06-18"),
            "capabilities" => obj!{"tools" => obj!{}},
            "serverInfo" => obj!{"name" => "rmcp", "version" => env!("CARGO_PKG_VERSION")},
            "instructions" => format!("Remote shell and files on a {} {} device. Ask the user before destructive or irreversible actions, especially flashing or writing partitions.", std::env::consts::OS, std::env::consts::ARCH),
        },
        "ping" => obj! {},
        "tools/list" => obj! {"tools" => tools::list()},
        "tools/call" => tools::call(params.str("name").unwrap_or(""), params.get("arguments").unwrap_or(&J::Obj(vec![])), who),
        "resources/list" => obj! {"resources" => Vec::<J>::new()},
        "prompts/list" => obj! {"prompts" => Vec::<J>::new()},
        _ => return Some(obj! {"jsonrpc" => "2.0", "id" => id, "error" => obj!{"code" => -32601.0, "message" => "method not found"}}),
    };
    Some(obj! {"jsonrpc" => "2.0", "id" => id, "result" => result})
}

fn dashboard() -> String {
    r#"<!doctype html><meta charset=utf-8><meta name=viewport content="width=device-width,initial-scale=1"><title>rmcp monitor</title>
<style>:root{color-scheme:light dark}body{font:13px monospace;margin:12px}pre{white-space:pre-wrap;word-break:break-all}</style>
<h3>rmcp live monitor</h3><pre id=s>loading…</pre>
<script>const t=location.pathname.split('/')[2];async function f(){try{const j=await(await fetch('/status/'+t)).json();
const r=j.recent;delete j.recent;document.getElementById('s').textContent=JSON.stringify(j,null,2)+'\n\nRECENT CALLS\n'+r.join('\n')}
catch(e){document.getElementById('s').textContent='offline / token changed'}setTimeout(f,2000)}f()</script>"#.to_string()
}
