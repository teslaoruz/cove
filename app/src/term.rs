//! `cove --term CMD…` runs an agent inside the terminal window Cove opened for it and passes everything through
//! untouched. It also listens on a private socket, so Cove can type a task into that session later: terminals
//! offer no common way to do that from outside.
// Unix only. On Windows agents start directly, and a task for an open session goes to the clipboard instead.

/// Why a session did not take a task.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum No {
    Asks,   // it shows a question: Enter would answer it
    Typing, // the user has unsent text in its box
    Gone,   // no session is listening
}

/// Text without terminal escape sequences and white space, lowercased: agents draw spaces by moving the cursor.
#[cfg_attr(windows, allow(dead_code))]
fn plain(out: &[u8]) -> String {
    let (mut s, mut i) = (Vec::with_capacity(out.len()), 0);
    while i < out.len() {
        match (out[i], out.get(i + 1)) {
            (0x1b, Some(b'[')) => {
                i += 2;
                while i < out.len() && !(0x40..=0x7e).contains(&out[i]) { i += 1; }
            }
            (0x1b, Some(b']')) => {
                i += 2;
                while i < out.len() && out[i] != 7 && out[i] != 0x1b { i += 1; }
                if out.get(i) == Some(&0x1b) { i += 1; }
            }
            (0x1b, _) => i += 1,
            (b, _) if b > b' ' => s.push(b.to_ascii_lowercase()),
            _ => {}
        }
        i += 1;
    }
    String::from_utf8_lossy(&s).into_owned()
}

/// Whether the screen drawn by `out` ends in a question (a permission, a folder to trust, a choice).
#[cfg_attr(windows, allow(dead_code))]
fn asks(out: &[u8]) -> bool {
    let t = plain(out);
    ["esctocancel", "entertoselect", "entertoconfirm", "(y/n)", "[y/n]"].iter().any(|p| t.contains(p))
}

/// What to type for `text`: a paste when the program takes pastes (line breaks survive), else one line.
/// Control characters are dropped, so a task can never press keys of its own.
#[cfg_attr(windows, allow(dead_code))]
fn keys(text: &str, paste: bool) -> String {
    let t: String = text.trim().chars().map(|c| if c == '\n' { c } else if c.is_whitespace() { ' ' } else { c }).filter(|c| !c.is_control() || *c == '\n').collect();
    if paste { format!("\x1b[200~{}\x1b[201~", t.replace('\n', "\r")) } else { t.replace('\n', " ") }
}

/// What the user's input `b` says: None = not an answer (arrow keys, the terminal's own reports), else whether text
/// is left unsent in the box afterwards (None inside = as before).
#[cfg_attr(windows, allow(dead_code))]
fn typed(b: &[u8]) -> Option<Option<bool>> {
    if b.starts_with(b"\x1b[") && !b.starts_with(b"\x1b[200~") {
        // terminals that name every key send Esc as ESC[27u and Ctrl+C as ESC[99;5u; ESC[?… is a report
        let key = b.ends_with(b"u") && !b.starts_with(b"\x1b[?");
        return key.then(|| (b == b"\x1b[99;5u" || b == b"\x1b[117;5u").then_some(false));
    }
    if b.starts_with(b"\x1bO") {
        return None;
    }
    match b.last() {
        Some(b'\r' | 3 | 21) => Some(Some(false)), // Enter, Ctrl+C, Ctrl+U
        _ if b.iter().any(|c| *c > b' ' && *c != 0x7f) => Some(Some(true)),
        _ => Some(None),
    }
}

#[cfg(not(unix))]
pub fn wrapper() -> Option<String> { None }
#[cfg(not(unix))]
pub fn open(_root: &str) -> Vec<u32> { vec![] }
#[cfg(not(unix))]
pub fn listens(_pid: u32) -> bool { false }
#[cfg(not(unix))]
pub fn send(_pid: u32, _text: &str) -> Result<(), No> { Err(No::Gone) }
#[cfg(not(unix))]
pub fn run(_argv: &[String]) -> i32 { 1 }

#[cfg(unix)]
pub use unix::{listens, open, run, send, wrapper};

#[cfg(unix)]
mod unix {
    use super::{asks, keys, typed, No};
    use std::ffi::CString;
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    static RESIZED: AtomicBool = AtomicBool::new(true);

    extern "C" fn on_resize(_: libc::c_int) {
        RESIZED.store(true, Ordering::Relaxed);
    }

    /// <pid>.sock takes tasks, <pid>.dir names the folder the session runs in. Only this user may enter.
    fn dir() -> Option<PathBuf> {
        let uid = unsafe { libc::getuid() };
        let d = dirs::runtime_dir().map(|r| r.join("cove-term")).unwrap_or_else(|| std::env::temp_dir().join(format!("cove-term-{uid}")));
        let _ = std::fs::DirBuilder::new().mode(0o700).create(&d);
        // in a shared temp folder someone else could have made it first
        std::fs::symlink_metadata(&d).ok().filter(|m| m.is_dir() && m.uid() == uid && m.mode() & 0o077 == 0).map(|_| d)
    }

    fn alive(pid: u32) -> bool {
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    /// This program, to start agents through; None when it cannot be found (then they start directly).
    pub fn wrapper() -> Option<String> {
        let p = std::env::current_exe().ok()?.to_string_lossy().into_owned();
        let p = p.trim_end_matches(" (deleted)"); // an update replaced the file: the new one is at the same path
        std::path::Path::new(p).is_file().then(|| p.to_string())
    }

    /// Whether process `pid` is such a session.
    pub fn listens(pid: u32) -> bool {
        dir().is_some_and(|d| d.join(format!("{pid}.sock")).exists())
    }

    /// Sessions open in `root` that take tasks, newest first.
    pub fn open(root: &str) -> Vec<u32> {
        let mut v: Vec<(f64, u32)> = dir()
            .and_then(|d| std::fs::read_dir(d).ok())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let pid: u32 = p.file_name()?.to_str()?.strip_suffix(".dir")?.parse().ok()?;
                (alive(pid) && std::fs::read_to_string(&p).ok()? == root).then(|| (crate::scan::mtime(&p), pid))
            })
            .collect();
        v.sort_by(|a, b| b.0.total_cmp(&a.0));
        v.into_iter().map(|x| x.1).collect()
    }

    /// Type `text` into the session and submit it.
    pub fn send(pid: u32, text: &str) -> Result<(), No> {
        let mut s = dir().and_then(|d| UnixStream::connect(d.join(format!("{pid}.sock"))).ok()).ok_or(No::Gone)?;
        let _ = s.set_read_timeout(Some(Duration::from_millis(1500)));
        let _ = s.set_write_timeout(Some(Duration::from_millis(1500)));
        s.write_all(text.as_bytes()).map_err(|_| No::Gone)?;
        let _ = s.shutdown(std::net::Shutdown::Write);
        let mut r = String::new();
        let _ = s.read_to_string(&mut r);
        match r.as_str() {
            "ok" => Ok(()),
            "asks" => Err(No::Asks),
            "typing" => Err(No::Typing),
            _ => Err(No::Gone),
        }
    }

    /// Run `argv` in a terminal of its own inside this one. Returns its exit code.
    pub fn run(argv: &[String]) -> i32 {
        let args: Vec<CString> = argv.iter().filter_map(|a| CString::new(a.as_str()).ok()).collect();
        if args.is_empty() {
            return 2;
        }
        let mut ptrs: Vec<*const libc::c_char> = args.iter().map(|a| a.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let mut old: libc::termios = unsafe { std::mem::zeroed() };
        let mut size: libc::winsize = unsafe { std::mem::zeroed() };
        let tty = unsafe { libc::tcgetattr(0, &mut old) == 0 && libc::ioctl(1, libc::TIOCGWINSZ, &mut size) == 0 };
        let mut master = -1;
        // no threads exist yet, so the child may run ordinary code up to exec
        let pid = if tty { unsafe { libc::forkpty(&mut master, std::ptr::null_mut(), &mut old, &mut size) } } else { 0 };
        if pid <= 0 {
            // the child; or no terminal, or no pty left: run it directly
            unsafe { libc::execvp(ptrs[0], ptrs.as_ptr()) };
            eprintln!("cove: could not start {}: {}", argv[0], std::io::Error::last_os_error());
            unsafe { libc::_exit(127) };
        }
        let mut raw = old;
        unsafe {
            libc::cfmakeraw(&mut raw);
            libc::tcsetattr(0, libc::TCSANOW, &raw);
            libc::signal(libc::SIGWINCH, on_resize as extern "C" fn(libc::c_int) as libc::sighandler_t);
            libc::fcntl(master, libc::F_SETFL, libc::fcntl(master, libc::F_GETFL) | libc::O_NONBLOCK);
        }
        let me = std::process::id();
        let files = dir().map(|d| {
            // left behind by sessions whose window was closed
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let gone = e.path().file_stem().and_then(|s| s.to_str()?.parse().ok()).is_some_and(|p| p == me || !alive(p));
                if gone { let _ = std::fs::remove_file(e.path()); }
            }
            (d.join(format!("{me}.sock")), d.join(format!("{me}.dir")))
        });
        let listener = files.as_ref().and_then(|(sock, _)| UnixListener::bind(sock).ok());
        if let (Some((_, f)), Ok(cwd)) = (&files, std::env::current_dir()) {
            let _ = std::fs::write(f, crate::scan::norm(&cwd.to_string_lossy()));
        }
        pass(master, listener.as_ref());
        let mut status = 0;
        unsafe {
            libc::tcsetattr(0, libc::TCSANOW, &old);
            libc::close(master);
            libc::waitpid(pid, &mut status, 0);
        }
        if let Some((a, b)) = files {
            let _ = std::fs::remove_file(a);
            let _ = std::fs::remove_file(b);
        }
        if libc::WIFEXITED(status) { libc::WEXITSTATUS(status) } else { 128 + libc::WTERMSIG(status) }
    }

    /// Copy bytes both ways until the program ends, and type in the tasks that arrive on `listener`.
    fn pass(master: i32, listener: Option<&UnixListener>) {
        const TAIL: usize = 64 * 1024;
        let start = Instant::now();
        let mut buf = vec![0u8; 64 * 1024];
        let mut input: Vec<u8> = vec![]; // on its way to the program
        let mut tail: Vec<u8> = vec![]; // what it drew since the user last answered it
        let (mut paste, mut draft, mut stdin_open) = (None::<Instant>, false, true);
        let mut inbox: std::collections::VecDeque<String> = Default::default();
        let mut enter: Option<Instant> = None; // when to press Enter after a task was typed
        loop {
            if RESIZED.swap(false, Ordering::Relaxed) {
                unsafe {
                    let mut size: libc::winsize = std::mem::zeroed();
                    if libc::ioctl(1, libc::TIOCGWINSZ, &mut size) == 0 { libc::ioctl(master, libc::TIOCSWINSZ, &size); }
                }
            }
            if enter.is_some_and(|t| Instant::now() >= t) {
                input.push(b'\r');
                enter = None;
            }
            // a program still starting gets its task once it takes pastes; one that never does, after a while
            let ready = paste.map_or(start.elapsed() > Duration::from_secs(15), |t| t.elapsed() > Duration::from_millis(700));
            if ready && enter.is_none() && !draft && !inbox.is_empty() && !asks(&tail) {
                if let Some(t) = inbox.pop_front() {
                    input.extend(keys(&t, paste.is_some()).as_bytes());
                    enter = Some(Instant::now() + Duration::from_millis(250)); // apart from the text, or it counts as part of the paste
                }
            }
            let fd = |fd, events| libc::pollfd { fd, events, revents: 0 };
            let mut fds = [
                fd(if stdin_open { 0 } else { -1 }, libc::POLLIN),
                fd(master, libc::POLLIN | if input.is_empty() { 0 } else { libc::POLLOUT }),
                fd(listener.map_or(-1, |l| l.as_raw_fd()), libc::POLLIN),
            ];
            let wait = if enter.is_some() || !inbox.is_empty() { 50 } else { -1 };
            if unsafe { libc::poll(fds.as_mut_ptr(), 3, wait) } < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted { continue; } // the window was resized
                return;
            }
            if fds[0].revents != 0 {
                let n = unsafe { libc::read(0, buf.as_mut_ptr().cast(), buf.len()) };
                if n <= 0 {
                    stdin_open = false;
                } else {
                    let b = &buf[..n as usize];
                    if let Some(typed) = typed(b) {
                        tail.clear();
                        draft = typed.unwrap_or(draft);
                    }
                    input.extend_from_slice(b);
                }
            }
            if fds[1].revents & libc::POLLOUT != 0 && !input.is_empty() {
                let n = unsafe { libc::write(master, input.as_ptr().cast(), input.len()) };
                if n > 0 { input.drain(..n as usize); }
            }
            if fds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                let n = unsafe { libc::read(master, buf.as_mut_ptr().cast(), buf.len()) };
                if n <= 0 {
                    let again = n < 0 && matches!(std::io::Error::last_os_error().kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted);
                    if again { continue; }
                    return; // the program ended
                }
                let b = &buf[..n as usize];
                let mut out = std::io::stdout().lock();
                if out.write_all(b).and_then(|_| out.flush()).is_err() { return; }
                let from = tail.len().saturating_sub(8); // the mode switch may arrive in two reads
                tail.extend_from_slice(b);
                let new = &tail[from..];
                if paste.is_none() && new.windows(8).any(|w| w == b"\x1b[?2004h") { paste = Some(Instant::now()); }
                if tail.len() > 2 * TAIL { tail.drain(..tail.len() - TAIL); }
            }
            if fds[2].revents != 0 {
                if let Some((mut s, _)) = listener.and_then(|l| l.accept().ok()) {
                    let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
                    let mut t = String::new();
                    let got = (&mut s).take(64 * 1024).read_to_string(&mut t).is_ok() && !t.trim().is_empty();
                    let starting = paste.is_none() && start.elapsed() < Duration::from_secs(15);
                    let r = if !got { "empty" } else if !starting && asks(&tail) { "asks" } else if draft { "typing" } else { inbox.push_back(t); "ok" };
                    let _ = s.write_all(r.as_bytes());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_question_on_screen_is_seen_through_the_drawing() {
        assert!(asks(b"\x1b[2mEsc\x1b[1Cto\x1b[1Ccancel\x1b[22m \xc2\xb7 Tab to amend"));
        assert!(asks(b"Enter to confirm"));
        assert!(!asks(b"\x1b]0;esc to cancel\x07working (esc to interrupt)"));
    }
    #[test]
    fn input_tells_an_answer_from_a_draft() {
        assert_eq!(typed(b"\x1b[A"), None);
        assert_eq!(typed(b"\x1b[?1u"), None);
        assert_eq!(typed(b"\x1b[27u"), Some(None));
        assert_eq!(typed(b"\x1b[99;5u"), Some(Some(false)));
        assert_eq!(typed(b"h"), Some(Some(true)));
        assert_eq!(typed(b"hi\r"), Some(Some(false)));
    }
    #[test]
    fn a_task_cannot_press_keys() {
        assert_eq!(keys("fix\x1b[201~ it\r\nnow\x03", true), "\x1b[200~fix[201~ it \rnow\x1b[201~");
        assert_eq!(keys("a\nb", false), "a b");
    }
}
