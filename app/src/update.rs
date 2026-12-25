//! Self-update. A copy that the installer put in place asks GitHub for the newest release at startup, then once a
//! day. If it is newer, Cove offers it; only when the user accepts does that release's own installer run in the
//! background (it checks the SHA-256 and swaps the binary), and the new version starts with the next launch.
//! Copies built from source never update themselves.
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

pub const REPO: &str = "teslaoruz/cove";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Where the installer puts the binary (install.sh / install.ps1).
fn install_path() -> Option<PathBuf> {
    if cfg!(windows) {
        Some(dirs::data_local_dir()?.join("Programs").join("Cove").join("cove.exe"))
    } else {
        Some(dirs::home_dir()?.join(".local/bin/cove"))
    }
}

/// True if this running copy is the one the installer manages.
pub fn managed() -> bool {
    let (Ok(me), Some(p)) = (std::env::current_exe(), install_path()) else { return false };
    let canon = |p: &PathBuf| p.canonicalize().unwrap_or_else(|_| p.clone());
    canon(&me) == canon(&p)
}

/// "v1.2.3" newer than "1.2.0"? Anything that does not parse is never newer.
pub fn newer(tag: &str, current: &str) -> bool {
    let parse = |s: &str| -> Option<Vec<u64>> { s.trim().trim_start_matches('v').split('.').map(|x| x.parse().ok()).collect() };
    matches!((parse(tag), parse(current)), (Some(a), Some(b)) if a > b)
}

fn cmd(bin: &str) -> Command {
    let mut c = crate::platform::bg(bin);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c
}

/// Tag of the newest release, through curl (part of Windows 10 and later, and of almost every Linux).
fn latest_tag() -> Option<String> {
    let mut c = cmd("curl");
    c.stdout(Stdio::piped()).args(["-fsSL", "--max-time", "20", "-H", "Accept: application/vnd.github+json"]);
    let out = c.arg(format!("https://api.github.com/repos/{REPO}/releases/latest")).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    v["tag_name"].as_str().map(str::to_string)
}

/// Run the installer of release `tag`. True once it has finished without error.
pub fn install(tag: &str) -> bool {
    let base = format!("https://github.com/{REPO}/releases/download/{tag}");
    let name = if cfg!(windows) { "install.ps1" } else { "install.sh" };
    // download first, so a failed download is not mistaken for a finished install
    // the user's own cache, not the shared /tmp, where another account could plant a file at this name before it runs
    let dir = Some(crate::settings::cache_dir()).filter(|d| std::fs::create_dir_all(d).is_ok()).unwrap_or_else(std::env::temp_dir);
    let script = dir.join(format!("cove-{}-{name}", std::process::id()));
    let got = cmd("curl").args(["-fsSL", "--max-time", "120", "-o"]).arg(&script).arg(format!("{base}/{name}")).status().is_ok_and(|s| s.success());
    let mut run = if cfg!(windows) {
        let mut c = cmd("powershell");
        c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(&script);
        c
    } else {
        let mut c = cmd("sh");
        c.arg(&script);
        c
    };
    let ok = got && run.env("COVE_VERSION", tag).status().is_ok_and(|s| s.success());
    let _ = std::fs::remove_file(&script);
    ok
}

/// On Windows the installer moves files in use (the exe, its DLLs) aside as *.old to replace them; remove those.
pub fn clean_up() {
    let Some(dir) = std::env::current_exe().ok().and_then(|me| me.parent().map(|d| d.to_path_buf())) else { return };
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.path().extension().is_some_and(|x| x == "old") {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Check now and then once a day; `enabled` is asked before each check, `offer` gets a newer tag to put to the user.
/// Nothing is installed until the user accepts (see `install`).
pub fn watch(enabled: impl Fn() -> bool + Send + 'static, offer: impl Fn(String) + Send + 'static) {
    if !managed() {
        return;
    }
    std::thread::spawn(move || loop {
        if enabled() {
            if let Some(tag) = latest_tag().filter(|t| newer(t, VERSION)) {
                offer(tag);
            }
        }
        std::thread::sleep(Duration::from_secs(24 * 3600));
    });
}

/// Check once, now (Settings › About); `done` gets a sentence for the user.
pub fn check_now(done: impl FnOnce(String) + Send + 'static) {
    std::thread::spawn(move || {
        done(match latest_tag() {
            None => "Could not reach GitHub. Try again later.".into(),
            Some(t) if !newer(&t, VERSION) => format!("Cove {VERSION} is the newest version."),
            Some(t) if !managed() => format!("Cove {t} is out. This copy was not installed with the installer: run the install command to update."),
            Some(t) if install(&t) => format!("Cove {t} is installed. Restart Cove to use it."),
            Some(t) => format!("Cove {t} is out, but installing it failed. Run the install command again."),
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions_compare_by_number() {
        assert!(newer("v0.10.0", "0.9.3"));
        assert!(newer("v1.0.0", "0.2.0"));
        assert!(!newer("v0.2.0", "0.2.0"));
        assert!(!newer("v0.1.9", "0.2.0"));
        assert!(!newer("nightly", "0.2.0"));
    }
}
