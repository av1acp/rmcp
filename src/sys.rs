// OS helpers, crypto bits, paths, logging. Std + a few libc/Win32 symbols only.
use crate::json::J;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(unix)]
extern "C" {
    pub fn kill(pid: i32, sig: i32) -> i32;
    pub fn setsid() -> i32;
    pub fn signal(sig: i32, h: usize) -> usize;
}

#[cfg(windows)]
#[link(name = "advapi32")]
extern "system" {
    #[link_name = "SystemFunction036"]
    fn rtl_gen_random(buf: *mut u8, len: u32) -> u8;
}

pub fn random(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    #[cfg(unix)]
    {
        use std::io::Read;
        fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("no urandom");
    }
    #[cfg(windows)]
    unsafe { assert!(rtl_gen_random(b.as_mut_ptr(), n as u32) != 0, "rng failed") }
    b
}

pub fn new_token() -> String { random(24).iter().map(|x| format!("{:02x}", x)).collect() }

pub fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |r, (x, y)| r | (x ^ y)) == 0
}

pub fn dir() -> PathBuf {
    let d = std::env::var_os("RMCP_HOME").map(PathBuf::from).unwrap_or_else(|| {
        home().join(".rmcp")
    });
    let _ = fs::create_dir_all(&d);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&d, fs::Permissions::from_mode(0o700));
    }
    d
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from).unwrap_or_else(|| ".".into())
}

pub fn expand(p: &str) -> PathBuf {
    if p == "~" { home() } else if let Some(r) = p.strip_prefix("~/") { home().join(r) } else { PathBuf::from(p) }
}

pub fn read_trim(name: &str) -> Option<String> {
    fs::read_to_string(dir().join(name)).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

pub fn write_private(name: &str, data: &str) {
    let p = dir().join(name);
    let tmp = dir().join(format!("{name}.tmp"));
    if fs::write(&tmp, data).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        let _ = fs::rename(&tmp, &p);
    }
}

pub fn token() -> String {
    read_trim("token").unwrap_or_else(rotate)
}
pub fn rotate() -> String {
    let t = new_token();
    write_private("token", &t);
    log("token rotated");
    t
}

pub fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

pub fn iso(t: u64) -> String {
    let (days, s) = ((t / 86400) as i64, t % 86400);
    let z = days + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

static LOG: Mutex<()> = Mutex::new(());
pub fn append(name: &str, line: &str) {
    let _g = LOG.lock().unwrap_or_else(|e| e.into_inner());
    let p = dir().join(name);
    if fs::metadata(&p).map(|m| m.len() > 5_000_000).unwrap_or(false) {
        let _ = fs::rename(&p, dir().join(format!("{name}.1")));
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{line}");
    }
}
pub fn log(msg: &str) { append("server.log", &format!("{} {msg}", iso(now()))) }

pub fn config() -> J {
    fs::read_to_string(dir().join("config.json")).ok().and_then(|s| J::parse(&s)).unwrap_or(J::Obj(vec![]))
}
pub fn set_config(k: &str, v: J) {
    let mut c = config();
    if let J::Obj(o) = &mut c {
        o.retain(|(n, _)| n != k);
        o.push((k.to_string(), v));
    }
    write_private("config.json", &c.dump());
}

pub fn which(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) && !name.ends_with(".exe") { format!("{name}.exe") } else { name.to_string() };
    let beside = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join(&exe)));
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).map(|d| d.join(&exe)).chain(beside).find(|p| p.is_file())
}

pub fn default_shell() -> String {
    if let Some(s) = config().str("shell") { return s.to_string() }
    if cfg!(windows) { return "powershell".into() }
    if let Ok(s) = std::env::var("SHELL") { return s }
    if PathBuf::from("/system/bin/sh").exists() { "/system/bin/sh".into() } else { "/bin/sh".into() }
}

pub fn root_shell() -> Option<String> {
    if let Some(s) = config().str("root_shell") { return Some(expand(s).display().to_string()) }
    let rish = home().join("shizuku/rish");
    if rish.exists() { return Some(rish.display().to_string()) }
    which("su").map(|p| p.display().to_string())
}

pub fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    { pid > 1 && unsafe { kill(pid as i32, 0) == 0 } }
    #[cfg(windows)]
    {
        std::process::Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string())).unwrap_or(false)
    }
}

pub fn kill_tree(pid: u32, force: bool) -> bool {
    if pid <= 1 { return false }
    #[cfg(unix)]
    unsafe {
        let sig = if force { 9 } else { 15 };
        // process group first, then the single process
        let g = kill(-(pid as i32), sig) == 0;
        let s = kill(pid as i32, sig) == 0;
        g || s
    }
    #[cfg(windows)]
    {
        let mut c = std::process::Command::new("taskkill");
        c.args(["/T", "/PID", &pid.to_string()]);
        if force { c.arg("/F"); }
        c.output().map(|o| o.status.success()).unwrap_or(false)
    }
}

const B64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
pub fn b64(d: &[u8]) -> String {
    let mut o = String::with_capacity((d.len() + 2) / 3 * 4);
    for c in d.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            o.push(if i <= c.len() { B64[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    o
}
pub fn unb64(s: &str) -> Option<Vec<u8>> {
    let (mut acc, mut bits, mut o) = (0u32, 0u32, Vec::with_capacity(s.len() / 4 * 3));
    for c in s.bytes() {
        if c == b'=' || c.is_ascii_whitespace() { continue }
        acc = (acc << 6) | B64.iter().position(|&x| x == c)? as u32;
        bits += 6;
        if bits >= 8 { bits -= 8; o.push((acc >> bits) as u8) }
    }
    Some(o)
}

pub fn sha256(mut r: impl std::io::Read) -> std::io::Result<String> {
    const K: [u32; 64] = [
        0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
        0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
        0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
        0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2];
    let mut h: [u32; 8] = [0x6a09e667,0xbb67ae85,0x3c6ef372,0xa54ff53a,0x510e527f,0x9b05688c,0x1f83d9ab,0x5be0cd19];
    let mut block = |b: &[u8]| {
        let mut w = [0u32; 64];
        for i in 0..16 { w[i] = u32::from_be_bytes([b[4 * i], b[4 * i + 1], b[4 * i + 2], b[4 * i + 3]]) }
        for i in 16..64 {
            let s0 = w[i-15].rotate_right(7) ^ w[i-15].rotate_right(18) ^ (w[i-15] >> 3);
            let s1 = w[i-2].rotate_right(17) ^ w[i-2].rotate_right(19) ^ (w[i-2] >> 10);
            w[i] = w[i-16].wrapping_add(s0).wrapping_add(w[i-7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let [a, b, c, d, e, f, g, hh] = v;
            let t1 = hh.wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
                .wrapping_add((e & f) ^ (!e & g)).wrapping_add(K[i]).wrapping_add(w[i]);
            let t2 = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22)).wrapping_add((a & b) ^ (a & c) ^ (b & c));
            v = [t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g];
        }
        for i in 0..8 { h[i] = h[i].wrapping_add(v[i]) }
    };
    let (mut buf, mut n, mut total) = ([0u8; 64], 0usize, 0u64);
    loop {
        let k = r.read(&mut buf[n..])?;
        if k == 0 { break }
        n += k;
        total += k as u64;
        if n == 64 { block(&buf); n = 0 }
    }
    let mut tail = buf[..n].to_vec();
    tail.push(0x80);
    while tail.len() % 64 != 56 { tail.push(0) }
    tail.extend_from_slice(&(total * 8).to_be_bytes());
    tail.chunks(64).for_each(&mut block);
    Ok(h.iter().map(|x| format!("{x:08x}")).collect())
}
