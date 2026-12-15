// rmcp: self-hosted remote MCP server, zero crates
#![allow(clippy::all)]
mod json;
mod sys;
mod proc;
mod tools;
mod tunnel;
mod http;

use json::J;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

static STOP: AtomicBool = AtomicBool::new(false);
static STARTED: AtomicU64 = AtomicU64::new(0);

const HELP: &str = "rmcp - self-hosted remote MCP server
USAGE: rmcp <command> [options]
  start      run in background (auto-restarts on crash)
  serve      run in foreground
  stop | restart | status
  url        print connector URL(s) and dashboard
  rotate     new token (old URL dies immediately)
  logs       last log lines
  monitor    live view of tool calls and server events
  install-boot   (Termux) start on device boot
OPTIONS (start/serve):
  --port N              local port (default 8765)
  --tunnel LIST         cloudflare,pinggy | cloudflare | pinggy | none (default both)
  --cf-token T          named Cloudflare tunnel (stable URL)
  --cf-url URL          public URL of that named tunnel
  --pinggy-token T      Pinggy Pro token (stable URL, no 60 min limit)
  --rotate-hours N      rotate token automatically (breaks saved connector URL)
  --on-url CMD          run CMD when a URL changes (env MCP_URL)
ENV: RMCP_HOME (default ~/.rmcp)";

fn opt(a: &[String], k: &str) -> Option<String> { a.iter().position(|x| x == k).and_then(|i| a.get(i + 1)).cloned() }

pub fn status_json() -> J {
    let calls = fs::read_to_string(sys::dir().join("calls.jsonl")).unwrap_or_default();
    let mut recent: Vec<J> = calls.lines().rev().take(20).map(J::from).collect();
    recent.reverse();
    let running = proc::all().iter().filter(|s| s.st.lock().unwrap().exit.is_none()).count() as u64;
    obj! {"version" => env!("CARGO_PKG_VERSION"), "pid" => std::process::id() as u64, "uptime_s" => sys::now().saturating_sub(STARTED.load(Ordering::Relaxed)),
        "tool_calls" => tools::CALLS.load(Ordering::Relaxed), "running_processes" => running, "tunnels" => tunnel::status(), "recent" => recent}
}

fn pid_of(name: &str) -> Option<u32> {
    let pid: u32 = sys::read_trim(name)?.parse().ok()?;
    if !sys::alive(pid) { return None }
    // guard against a recycled pid
    if cfg!(any(target_os = "linux", target_os = "android")) {
        let c = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let c = String::from_utf8_lossy(&c);
        if !c.contains("\0serve") && !c.contains("\0supervise") { return None }
    }
    Some(pid)
}

fn on_signals() {
    #[cfg(unix)]
    {
        extern "C" fn h(_: i32) { STOP.store(true, Ordering::SeqCst) }
        let f: extern "C" fn(i32) = h;
        unsafe { sys::signal(15, f as usize); sys::signal(2, f as usize); sys::signal(1, 1 /* SIG_IGN */); }
    }
}

fn serve(a: &[String]) -> Result<(), String> {
    if let Some(p) = pid_of("server.pid") { return Err(format!("already running (pid {p})")) }
    let port: u16 = opt(a, "--port").map(|p| p.parse().map_err(|_| "bad --port")).transpose()?.unwrap_or(8765);
    let listener = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("bind 127.0.0.1:{port}: {e}"))?;
    // clean up tunnels left behind by a crashed instance
    #[cfg(any(target_os = "linux", target_os = "android"))]
    for p in sys::read_trim("tunnel.pids").unwrap_or_default().split_whitespace() {
        let c = fs::read_to_string(format!("/proc/{p}/cmdline")).unwrap_or_default();
        if c.contains("127.0.0.1:") { if let Ok(p) = p.parse() { sys::kill_tree(p, true); } }
    }
    sys::write_private("server.pid", &std::process::id().to_string());
    sys::write_private("port", &port.to_string());
    sys::write_private("urls", "");
    sys::token();
    STARTED.store(sys::now(), Ordering::Relaxed);
    on_signals();
    let which = opt(a, "--tunnel").unwrap_or_else(|| "cloudflare,pinggy".into());
    tunnel::start(tunnel::Cfg {
        port,
        cloudflare: which.contains("cloudflare"),
        pinggy: which.contains("pinggy"),
        cf_token: opt(a, "--cf-token").or_else(|| std::env::var("RMCP_CF_TOKEN").ok()),
        cf_url: opt(a, "--cf-url").map(|u| u.trim_end_matches('/').to_string()),
        pinggy_token: opt(a, "--pinggy-token").or_else(|| std::env::var("RMCP_PINGGY_TOKEN").ok()),
        on_url: opt(a, "--on-url"),
    });
    if let Some(wl) = sys::which("termux-wake-lock") { let _ = Command::new(wl).spawn().map(|mut c| c.wait()); }
    sys::log(&format!("server listening on 127.0.0.1:{port}"));
    eprintln!("listening on 127.0.0.1:{port}\nlocal URL: http://127.0.0.1:{port}/mcp/{}", sys::token());
    std::thread::spawn(move || http::serve(listener));
    let rotate_every: u64 = opt(a, "--rotate-hours").and_then(|h| h.parse::<u64>().ok()).unwrap_or(0) * 3600;
    let mut last = sys::now();
    while !STOP.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(300));
        if rotate_every > 0 && sys::now() - last >= rotate_every { sys::rotate(); last = sys::now(); }
    }
    sys::log("shutting down");
    tunnel::shutdown();
    proc::kill_all();
    std::thread::sleep(Duration::from_millis(500));
    for f in ["server.pid", "urls", "tunnel.pids"] { let _ = fs::remove_file(sys::dir().join(f)); }
    Ok(())
}

fn supervise(a: &[String]) -> Result<(), String> {
    sys::write_private("super.pid", &std::process::id().to_string());
    on_signals();
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut fails = 0u32;
    while !STOP.load(Ordering::SeqCst) {
        let start = sys::now();
        let mut child = Command::new(&exe).arg("serve").args(a).stdin(Stdio::null()).spawn().map_err(|e| e.to_string())?;
        loop {
            if let Ok(Some(st)) = child.try_wait() {
                if !STOP.load(Ordering::SeqCst) { sys::log(&format!("server exited ({st}), restarting")) }
                break;
            }
            if STOP.load(Ordering::SeqCst) {
                #[cfg(unix)]
                unsafe { sys::kill(child.id() as i32, 15); }
                #[cfg(windows)]
                sys::kill_tree(child.id(), true);
                let _ = child.wait();
                break;
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        fails = if sys::now() - start < 10 { fails + 1 } else { 0 };
        if fails >= 5 { sys::log("server keeps failing, giving up"); break }
        if !STOP.load(Ordering::SeqCst) { std::thread::sleep(Duration::from_secs(1 + fails as u64 * 2)); }
    }
    let _ = fs::remove_file(sys::dir().join("super.pid"));
    Ok(())
}

fn start(a: &[String]) -> Result<(), String> {
    if let Some(p) = pid_of("super.pid").or_else(|| pid_of("server.pid")) { return Err(format!("already running (pid {p})")) }
    let log = fs::OpenOptions::new().create(true).append(true).open(sys::dir().join("server.log")).map_err(|e| e.to_string())?;
    let mut c = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    c.arg("supervise").args(a).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        c.pre_exec(|| { sys::setsid(); Ok(()) });
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000 | 0x0000_0200); // no window, new process group
    }
    c.spawn().map_err(|e| e.to_string())?;
    let want_tunnel = opt(a, "--tunnel").map(|t| t != "none").unwrap_or(true);
    let want = opt(a, "--tunnel").unwrap_or_else(|| "cloudflare,pinggy".into()).split(',').count();
    for i in 0..60 {
        std::thread::sleep(Duration::from_millis(500));
        if pid_of("server.pid").is_none() { if i > 10 { return Err("failed to start, see `rmcp logs`".into()) } continue }
        if !want_tunnel || sys::read_trim("urls").map(|u| u.lines().count() >= want).unwrap_or(false) { break }
    }
    print_urls();
    Ok(())
}

fn stop() {
    // on Windows there are no signals, so kill the whole tree
    let p = pid_of("super.pid").or_else(|| pid_of("server.pid"));
    let Some(p) = p else { println!("not running"); return };
    #[cfg(unix)]
    unsafe { sys::kill(p as i32, 15); }
    #[cfg(windows)]
    sys::kill_tree(p, true);
    for _ in 0..50 {
        if pid_of("super.pid").is_none() && pid_of("server.pid").is_none() { break }
        std::thread::sleep(Duration::from_millis(200));
    }
    println!("stopped");
}

fn print_urls() {
    let t = sys::token();
    let port = sys::read_trim("port").unwrap_or_else(|| "8765".into());
    let urls = sys::read_trim("urls").unwrap_or_default();
    for l in urls.lines() {
        if let Some((n, u)) = l.split_once(' ') { println!("[{n}]\n  MCP URL:   {u}/mcp/{t}\n  dashboard: {u}/dash/{t}") }
    }
    if urls.is_empty() { println!("no public URL yet") }
    println!("[local]\n  MCP URL:   http://127.0.0.1:{port}/mcp/{t}");
}

fn follow(once: bool) {
    let files = ["server.log", "calls.jsonl"];
    let mut pos: Vec<u64> = files.iter().map(|f| fs::metadata(sys::dir().join(f)).map(|m| m.len()).unwrap_or(0).saturating_sub(4000)).collect();
    loop {
        for (i, f) in files.iter().enumerate() {
            let Ok(mut h) = fs::File::open(sys::dir().join(f)) else { continue };
            let len = h.metadata().map(|m| m.len()).unwrap_or(0);
            if len < pos[i] { pos[i] = 0 }
            if len == pos[i] { continue }
            let _ = h.seek(SeekFrom::Start(pos[i]));
            let mut b = Vec::new();
            let _ = h.read_to_end(&mut b);
            pos[i] += b.len() as u64;
            println!("--- {f}");
            print!("{}", String::from_utf8_lossy(&b));
        }
        if once { break }
        std::thread::sleep(Duration::from_millis(700));
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let rest = a.get(1..).unwrap_or(&[]);
    let r = match a.first().map(String::as_str) {
        Some("serve") => serve(rest),
        Some("supervise") => supervise(rest),
        Some("start") => start(rest),
        Some("stop") => { stop(); Ok(()) }
        Some("restart") => { stop(); start(rest) }
        Some("status") => {
            match pid_of("server.pid") {
                Some(p) => { println!("running (pid {p})"); print_urls(); }
                None => println!("not running"),
            }
            Ok(())
        }
        Some("url") => { print_urls(); Ok(()) }
        Some("rotate") => { sys::rotate(); print_urls(); Ok(()) }
        Some("logs") => { follow(true); Ok(()) }
        Some("monitor") => { follow(false); Ok(()) }
        Some("install-boot") => (|| {
            let d = sys::home().join(".termux/boot");
            fs::create_dir_all(&d).map_err(|e| e.to_string())?;
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let f = d.join("rmcp");
            fs::write(&f, format!("#!/data/data/com.termux/files/usr/bin/sh\ntermux-wake-lock\n'{}' start\n", exe.display())).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&f, fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
            }
            println!("installed {} (needs the Termux:Boot app)", f.display());
            Ok(())
        })(),
        _ => { println!("{HELP}"); Ok(()) }
    };
    if let Err(e) = r { eprintln!("error: {e}"); std::process::exit(1) }
}
