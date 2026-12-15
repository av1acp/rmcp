// Supervised cloudflared + pinggy tunnels with auto-reconnect and health watchdog
use crate::json::J;
use crate::{obj, sys};
use std::io::{BufRead, BufReader, Read};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Cfg {
    pub port: u16,
    pub cloudflare: bool,
    pub pinggy: bool,
    pub cf_token: Option<String>,
    pub cf_url: Option<String>,
    pub pinggy_token: Option<String>,
    pub on_url: Option<String>,
}

pub struct Tun { pub name: &'static str, pub url: Option<String>, pub pid: u32, pub up_since: u64, pub restarts: u64 }
pub static TUNS: Mutex<Vec<Tun>> = Mutex::new(Vec::new());
pub static STOPPING: AtomicBool = AtomicBool::new(false);

pub fn bases() -> Vec<String> { TUNS.lock().unwrap().iter().filter_map(|t| t.url.clone()).collect() }
pub fn status() -> J {
    J::Arr(TUNS.lock().unwrap().iter().map(|t| obj! {"name" => t.name, "url" => t.url.clone().unwrap_or_default(), "pid" => t.pid as u64,
        "up_since" => if t.up_since > 0 { sys::iso(t.up_since) } else { String::new() }, "restarts" => t.restarts}).collect())
}
pub fn restart() { for t in TUNS.lock().unwrap().iter() { if t.pid > 1 { sys::kill_tree(t.pid, true); } } }
pub fn shutdown() { STOPPING.store(true, Ordering::SeqCst); restart(); }

fn update(name: &str, f: impl FnOnce(&mut Tun)) {
    let mut v = TUNS.lock().unwrap();
    if let Some(t) = v.iter_mut().find(|t| t.name == name) { f(t) }
    let urls: String = v.iter().filter_map(|t| t.url.as_ref().map(|u| format!("{} {}\n", t.name, u))).collect();
    sys::write_private("urls", &urls);
    let pids: String = v.iter().filter(|t| t.pid > 1).map(|t| format!("{} ", t.pid)).collect();
    sys::write_private("tunnel.pids", &pids);
}

fn find_url(name: &str, line: &str) -> Option<String> {
    let mut rest = line;
    while let Some(i) = rest.find("https://") {
        let tail = &rest[i + 8..];
        let host: String = tail.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '.').collect();
        let good = match name {
            "cloudflare" => host.ends_with(".trycloudflare.com") && host != "api.trycloudflare.com",
            _ => (host.contains("pinggy") && host.matches('.').count() >= 2 && !host.starts_with("dashboard.") && !host.starts_with("www.")) || host.ends_with(".pinggy.link"),
        };
        if good { return Some(format!("https://{host}")) }
        rest = tail;
    }
    None
}

fn command(name: &str, c: &Cfg) -> Option<Command> {
    let local = format!("127.0.0.1:{}", c.port);
    if name == "cloudflare" {
        let mut cmd = Command::new(sys::which("cloudflared")?);
        cmd.args(["tunnel", "--no-autoupdate"]);
        match &c.cf_token {
            Some(t) => { cmd.arg("run").env("TUNNEL_TOKEN", t); }
            None => { cmd.args(["--url", &format!("http://{local}")]); }
        }
        Some(cmd)
    } else {
        let mut cmd = Command::new(sys::which("ssh")?);
        let known = sys::dir().join("known_hosts");
        cmd.args(["-p", "443", "-T", "-o", "StrictHostKeyChecking=accept-new", "-o", "ServerAliveInterval=20",
            "-o", "ServerAliveCountMax=3", "-o", "ExitOnForwardFailure=yes", "-o", "ConnectTimeout=20"]);
        cmd.arg("-o").arg(format!("UserKnownHostsFile={}", known.display()));
        cmd.arg(format!("-R0:{local}"));
        cmd.arg(match &c.pinggy_token { Some(t) => format!("{t}@pro.pinggy.io"), None => "a.pinggy.io".into() });
        Some(cmd)
    }
}

fn online() -> bool {
    ["1.1.1.1:443", "8.8.8.8:443"].iter().any(|a| a.to_socket_addrs().ok().and_then(|mut i| i.next())
        .map(|a| TcpStream::connect_timeout(&a, Duration::from_secs(4)).is_ok()).unwrap_or(false))
}

fn healthy(url: &str) -> Option<bool> {
    let curl = sys::which("curl")?;
    Some(Command::new(curl).args(["-fsS", "-m", "15", "-o", if cfg!(windows) { "NUL" } else { "/dev/null" }, &format!("{url}/health")])
        .stdout(Stdio::null()).stderr(Stdio::null()).status().map(|s| s.success()).unwrap_or(false))
}

fn watch_output(name: &'static str, r: impl Read + Send + 'static, cfg: Cfg) {
    std::thread::spawn(move || {
        for line in BufReader::new(r).split(b'\n') {
            let Ok(line) = line else { break };
            let line = String::from_utf8_lossy(&line).into_owned();
            sys::append(&format!("{name}.log"), line.trim_end());
            if let Some(url) = find_url(name, &line) {
                let changed = TUNS.lock().unwrap().iter().any(|t| t.name == name && t.url.as_deref() != Some(&url));
                if changed {
                    sys::log(&format!("{name} url: {url}"));
                    update(name, |t| { t.url = Some(url.clone()); t.up_since = sys::now(); });
                    if let Some(hook) = &cfg.on_url {
                        let full = format!("{url}/mcp/{}", sys::token());
                        let mut h = crate::proc::shell_command(hook, &sys::default_shell());
                        if let Ok(mut ch) = h.env("MCP_URL", full).env("MCP_TUNNEL", name).spawn() {
                            std::thread::spawn(move || { let _ = ch.wait(); });
                        }
                    }
                }
            }
        }
    });
}

pub fn start(cfg: Cfg) {
    let mut names = Vec::new();
    if cfg.cloudflare { names.push("cloudflare") }
    if cfg.pinggy { names.push("pinggy") }
    for name in names {
        // named tunnels / pro have a fixed hostname you configure yourself
        let fixed = if name == "cloudflare" && cfg.cf_token.is_some() { cfg.cf_url.clone() } else { None };
        TUNS.lock().unwrap().push(Tun { name, url: fixed.clone(), pid: 0, up_since: 0, restarts: 0 });
        let cfg = cfg.clone();
        std::thread::spawn(move || {
            let mut backoff = 2;
            while !STOPPING.load(Ordering::SeqCst) {
                let Some(mut cmd) = command(name, &cfg) else {
                    sys::log(&format!("{name}: binary not found in PATH, retry in 60s"));
                    std::thread::sleep(Duration::from_secs(60));
                    continue;
                };
                cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
                let started = Instant::now();
                match cmd.spawn() {
                    Ok(mut child) => {
                        update(name, |t| t.pid = child.id());
                        sys::log(&format!("{name} started pid {}", child.id()));
                        watch_output(name, child.stdout.take().unwrap(), cfg.clone());
                        watch_output(name, child.stderr.take().unwrap(), cfg.clone());
                        let (mut fails, mut checked) = (0, Instant::now());
                        while let Ok(None) = child.try_wait() {
                            std::thread::sleep(Duration::from_secs(1));
                            if STOPPING.load(Ordering::SeqCst) { let _ = child.kill(); }
                            if checked.elapsed() < Duration::from_secs(45) { continue }
                            checked = Instant::now();
                            let url = TUNS.lock().unwrap().iter().find(|t| t.name == name).and_then(|t| t.url.clone());
                            // only restart for a dead URL while the internet itself works
                            let bad = match url { Some(u) => healthy(&u) == Some(false), None => started.elapsed() > Duration::from_secs(90) };
                            fails = if bad && online() { fails + 1 } else { 0 };
                            if fails >= 4 { sys::log(&format!("{name}: unhealthy, restarting")); let _ = child.kill(); }
                        }
                        let st = child.wait().map(|s| s.to_string()).unwrap_or_default();
                        sys::log(&format!("{name} exited: {st}"));
                    }
                    Err(x) => sys::log(&format!("{name}: spawn failed: {x}")),
                }
                let keep = fixed.clone();
                update(name, |t| { t.url = keep; t.pid = 0; t.up_since = 0; t.restarts += 1; });
                backoff = if started.elapsed() > Duration::from_secs(60) { 2 } else { (backoff * 2).min(60) };
                if STOPPING.load(Ordering::SeqCst) { break }
                while !online() && !STOPPING.load(Ordering::SeqCst) { std::thread::sleep(Duration::from_secs(5)); backoff = 2; }
                std::thread::sleep(Duration::from_secs(backoff));
            }
        });
    }
}
