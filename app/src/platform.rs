//! What the desktop offers: dark mode, accent colour, whether it blurs behind windows, the clipboard.
use std::process::{Command, Stdio};

/// A command for a program that runs in the background. On Windows it gets no console window: Cove is a GUI app,
/// and each console program it starts would otherwise flash one up.
pub fn bg(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

fn out(cmd: &str, args: &[&str]) -> Option<String> {
    let o = bg(cmd).args(args).stderr(Stdio::null()).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// The desktop's light/dark preference, None if unknown.
pub fn system_dark() -> Option<bool> {
    if cfg!(windows) {
        let s = out("reg", &["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "/v", "AppsUseLightTheme"])?;
        return Some(s.contains("0x0"));
    }
    if cfg!(target_os = "macos") {
        return Some(out("defaults", &["read", "-g", "AppleInterfaceStyle"]).is_some_and(|s| s.contains("Dark")));
    }
    // XDG desktop portal: 1 = prefer dark, 2 = prefer light, 0 = no preference
    if let Some(s) = out("gdbus", &["call", "--session", "--dest", "org.freedesktop.portal.Desktop", "--object-path", "/org/freedesktop/portal/desktop", "--method", "org.freedesktop.portal.Settings.ReadOne", "org.freedesktop.appearance", "color-scheme"]) {
        if s.contains("uint32 1") {
            return Some(true);
        }
        if s.contains("uint32 2") {
            return Some(false);
        }
    }
    let s = out("gsettings", &["get", "org.gnome.desktop.interface", "color-scheme"])?;
    Some(s.contains("dark"))
}

/// Name of a Linux compositor known to blur behind translucent windows, if one is running.
pub fn blur_compositor() -> Option<&'static str> {
    if std::env::var_os("NIRI_SOCKET").is_some() {
        return Some("niri");
    }
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        return Some("Hyprland");
    }
    let de = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default().to_lowercase();
    if de.contains("kde") {
        return Some("KDE Plasma");
    }
    None
}

/// Window opacity for a See-through setting.
pub fn glass_alpha(setting: &str) -> f32 {
    match setting {
        "clear" => 0.80,
        "frosted" => 0.92,
        _ => 1.0, // a page is easiest to read when nothing shows through
    }
}

pub fn glass_note() -> String {
    if cfg!(windows) {
        "What shows through is Windows Mica.".into()
    } else if cfg!(target_os = "macos") {
        "What shows through is blurred by macOS.".into()
    } else {
        match blur_compositor() {
            Some(c) => format!("{c} blurs the desktop behind this window. Auto shows none of it."),
            None => "This desktop does not blur behind windows, so Off reads best.".into(),
        }
    }
}

pub fn copy(text: &str) -> bool {
    let cmds: &[(&str, &[&str])] = if cfg!(windows) {
        &[("clip", &[])]
    } else if cfg!(target_os = "macos") {
        &[("pbcopy", &[])]
    } else {
        &[("wl-copy", &[]), ("xclip", &["-selection", "clipboard"]), ("xsel", &["-ib"])]
    };
    for (c, a) in cmds {
        if let Ok(mut ch) = bg(c).args(*a).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            use std::io::Write;
            if let Some(mut i) = ch.stdin.take() {
                let _ = i.write_all(text.as_bytes());
            }
            return ch.wait().is_ok_and(|s| s.success());
        }
    }
    false
}

/// The system's monospace family by name (code blocks and tables in chat replies).
pub fn mono_font() -> String {
    if cfg!(target_os = "macos") {
        return "Menlo".into();
    }
    if cfg!(windows) {
        return "Consolas".into();
    }
    bg("fc-match")
        .args(["-f", "%{family[0]}", "monospace"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .filter(|f| !f.trim().is_empty())
        .unwrap_or_else(|| "DejaVu Sans Mono".into())
}
