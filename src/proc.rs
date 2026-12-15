// Process sessions: pipes or PTY, incremental output, stdin, tree kill.
use crate::sys;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const CAP: usize = 4 << 20;

pub struct State { pub out: Vec<u8>, pub read: usize, pub exit: Option<i32>, pub last: Instant }
pub struct Session {
    pub pid: u32,
    pub cmd: String,
    pub pty: bool,
    pub started: u64,
    pub st: Mutex<State>,
    cv: Condvar,
    stdin: Mutex<Option<Box<dyn Write + Send>>>,
    open: AtomicUsize,
}

static SESSIONS: Mutex<BTreeMap<u32, Arc<Session>>> = Mutex::new(BTreeMap::new());

pub fn get(pid: u32) -> Option<Arc<Session>> { SESSIONS.lock().unwrap().get(&pid).cloned() }
pub fn all() -> Vec<Arc<Session>> { SESSIONS.lock().unwrap().values().cloned().collect() }
pub fn kill_all() { for s in all() { if s.st.lock().unwrap().exit.is_none() { sys::kill_tree(s.pid, true); } } }

#[cfg(any(target_os = "linux", target_os = "android"))]
fn open_pty() -> std::io::Result<(std::fs::File, std::fs::File)> {
    use std::os::fd::{AsRawFd, FromRawFd};
    extern "C" {
        fn posix_openpt(flags: i32) -> i32;
        fn grantpt(fd: i32) -> i32;
        fn unlockpt(fd: i32) -> i32;
        fn ptsname(fd: i32) -> *const std::ffi::c_char;
    }
    static PTS: Mutex<()> = Mutex::new(());
    let _g = PTS.lock().unwrap();
    unsafe {
        // O_RDWR | O_NOCTTY | O_CLOEXEC
        let fd = posix_openpt(2 | 0o400 | 0o2000000);
        if fd < 0 { return Err(std::io::Error::last_os_error()) }
        let master = std::fs::File::from_raw_fd(fd);
        if grantpt(master.as_raw_fd()) != 0 || unlockpt(fd) != 0 { return Err(std::io::Error::last_os_error()) }
        let name = std::ffi::CStr::from_ptr(ptsname(fd)).to_string_lossy().into_owned();
        use std::os::unix::fs::OpenOptionsExt;
        let slave = std::fs::OpenOptions::new().read(true).write(true).custom_flags(0o400).open(name)?;
        Ok((master, slave))
    }
}

fn pump(s: Arc<Session>, mut r: impl Read + Send + 'static) {
    s.open.fetch_add(1, Ordering::SeqCst);
    std::thread::spawn(move || {
        let mut b = [0u8; 8192];
        while let Ok(n) = r.read(&mut b) {
            if n == 0 { break }
            let mut st = s.st.lock().unwrap();
            st.out.extend_from_slice(&b[..n]);
            if st.out.len() > CAP {
                let cut = st.out.len() - CAP;
                st.out.drain(..cut);
                st.read = st.read.saturating_sub(cut);
            }
            st.last = Instant::now();
            s.cv.notify_all();
        }
        s.open.fetch_sub(1, Ordering::SeqCst);
    });
}

pub fn shell_command(command: &str, shell: &str) -> Command {
    let mut c = Command::new(shell);
    let base = shell.to_ascii_lowercase();
    if base.contains("powershell") || base.contains("pwsh") {
        c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
    } else if cfg!(windows) && base.ends_with("cmd") || base.ends_with("cmd.exe") {
        c.args(["/S", "/C", command]);
    } else {
        c.args(["-c", command]);
    }
    c
}

pub fn spawn(command: &str, shell: &str, cwd: Option<&str>, pty: bool, root: bool) -> Result<Arc<Session>, String> {
    let mut cmd = if root {
        let rs = sys::root_shell().ok_or("no root shell found (set config root_shell)")?;
        let mut c = if rs.ends_with("rish") {
            // rish is a shell script; run it through sh so it works from any parent
            let mut c = Command::new("sh");
            c.arg(&rs);
            c
        } else {
            Command::new(&rs)
        };
        c.args(["-c", command]);
        c
    } else {
        shell_command(command, shell)
    };
    match cwd {
        Some(d) => { cmd.current_dir(sys::expand(d)); }
        None => { cmd.current_dir(sys::home()); }
    }
    let want_pty = pty && cfg!(any(target_os = "linux", target_os = "android"));
    let mut master: Option<std::fs::File> = None;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if want_pty {
        use std::os::unix::process::CommandExt;
        extern "C" { fn ioctl(fd: i32, req: std::ffi::c_ulong, ...) -> i32; }
        let (m, s) = open_pty().map_err(|e| format!("pty: {e}"))?;
        cmd.stdin(s.try_clone().map_err(|e| e.to_string())?)
            .stdout(s.try_clone().map_err(|e| e.to_string())?)
            .stderr(s)
            .env("TERM", "dumb");
        unsafe {
            cmd.pre_exec(|| {
                sys::setsid();
                ioctl(0, 0x540E, 0); // TIOCSCTTY
                Ok(())
            });
        }
        master = Some(m);
    }
    if !want_pty {
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
    }
    let mut child: Child = cmd.spawn().map_err(|e| format!("spawn failed: {e}"))?;
    drop(cmd); // closes our copies of the pty slave
    let s = Arc::new(Session {
        pid: child.id(),
        cmd: command.to_string(),
        pty: want_pty,
        started: sys::now(),
        st: Mutex::new(State { out: Vec::new(), read: 0, exit: None, last: Instant::now() }),
        cv: Condvar::new(),
        stdin: Mutex::new(None),
        open: AtomicUsize::new(0),
    });
    if let Some(m) = master {
        let w = m.try_clone().map_err(|e| e.to_string())?;
        *s.stdin.lock().unwrap() = Some(Box::new(w));
        pump(s.clone(), m);
    } else {
        if let Some(i) = child.stdin.take() { *s.stdin.lock().unwrap() = Some(Box::new(i)); }
        if let Some(o) = child.stdout.take() { pump(s.clone(), o); }
        if let Some(e) = child.stderr.take() { pump(s.clone(), e); }
    }
    let w = s.clone();
    std::thread::spawn(move || {
        let code = child.wait().ok().map(|st| {
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                if let Some(sig) = st.signal() { return 128 + sig }
            }
            st.code().unwrap_or(-1)
        });
        // give readers a moment to drain; background grandchildren may keep pipes open
        for _ in 0..50 {
            if w.open.load(Ordering::SeqCst) == 0 { break }
            std::thread::sleep(Duration::from_millis(10));
        }
        w.st.lock().unwrap().exit = Some(code.unwrap_or(-1));
        w.cv.notify_all();
    });
    let mut map = SESSIONS.lock().unwrap();
    if map.len() >= 200 {
        let old: Vec<u32> = map.iter().filter(|(_, s)| s.st.lock().unwrap().exit.is_some()).map(|(p, _)| *p).take(50).collect();
        for p in old { map.remove(&p); }
    }
    map.insert(s.pid, s.clone());
    Ok(s)
}

impl Session {
    /// Wait until exit, timeout, or (if prompt) output goes quiet at something like a prompt.
    pub fn wait(&self, ms: u64, from: usize) {
        let end = Instant::now() + Duration::from_millis(ms.min(120_000));
        let mut st = self.st.lock().unwrap();
        loop {
            if st.exit.is_some() { break }
            if st.out.len() > from && st.last.elapsed() > Duration::from_millis(300) {
                let tail = String::from_utf8_lossy(&st.out[st.out.len().saturating_sub(80)..]).into_owned();
                let t = tail.trim_end_matches(' ');
                if [">>>", "$", "#", ">", ":", "?", "%"].iter().any(|p| t.ends_with(p)) { break }
            }
            let now = Instant::now();
            if now >= end { break }
            st = self.cv.wait_timeout(st, (end - now).min(Duration::from_millis(100))).unwrap().0;
        }
    }
    pub fn input(&self, data: &str) -> Result<(), String> {
        let mut g = self.stdin.lock().unwrap();
        let w = g.as_mut().ok_or("stdin closed")?;
        w.write_all(data.as_bytes()).and_then(|_| w.flush()).map_err(|e| e.to_string())
    }
    pub fn close_stdin(&self) {
        if self.pty { let _ = self.input("\u{4}"); } else { *self.stdin.lock().unwrap() = None; }
    }
    pub fn len(&self) -> usize { self.st.lock().unwrap().out.len() }
    pub fn status(&self) -> String {
        match self.st.lock().unwrap().exit {
            Some(c) => format!("finished (exit {c})"),
            None => "running".into(),
        }
    }
    /// offset 0: new output since last read; >0: from that line; <0: last N lines
    pub fn output(&self, offset: i64, length: usize) -> String {
        let mut st = self.st.lock().unwrap();
        if offset == 0 {
            let start = st.read.min(st.out.len());
            let mut end = st.out.len().min(start + 100_000);
            // do not split a UTF-8 char
            while end < st.out.len() && end > start && (st.out[end] & 0xC0) == 0x80 { end -= 1 }
            st.read = end;
            let more = st.out.len() - end;
            let mut t = String::from_utf8_lossy(&st.out[start..end]).into_owned();
            if more > 0 { t.push_str(&format!("\n[{more} more bytes, read again]")) }
            t
        } else {
            let all = String::from_utf8_lossy(&st.out);
            let lines: Vec<&str> = all.lines().collect();
            let start = if offset < 0 { lines.len().saturating_sub((-offset) as usize) } else { (offset as usize).min(lines.len()) };
            lines[start..].iter().take(length).copied().collect::<Vec<_>>().join("\n")
        }
    }
}
