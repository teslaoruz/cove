//! Starting things: a coding agent in a terminal, the editor, the file manager, the browser.
use crate::settings::Settings;
use std::path::Path;
use std::process::{Command, Stdio};

/// (key, label, binary) of terminals the app knows how to start in a folder.
pub const TERMINALS: &[(&str, &str, &str)] = &[
    ("foot", "foot", "foot"),
    ("kitty", "kitty", "kitty"),
    ("alacritty", "Alacritty", "alacritty"),
    ("wezterm", "WezTerm", "wezterm"),
    ("ghostty", "Ghostty", "ghostty"),
    ("konsole", "Konsole", "konsole"),
    ("gnome-terminal", "GNOME Terminal", "gnome-terminal"),
    ("ptyxis", "Ptyxis", "ptyxis"),
    ("xterm", "xterm", "xterm"),
    ("wt", "Windows Terminal", "wt.exe"),
    ("terminal-app", "Terminal", "open"),
];
pub const EDITORS: &[(&str, &str)] = &[("code", "VS Code"), ("codium", "VSCodium"), ("cursor", "Cursor"), ("zed", "Zed"), ("subl", "Sublime Text"), ("nvim", "Neovim"), ("idea", "IntelliJ IDEA")];
pub const BROWSERS: &[(&str, &str)] = &[("", "System default"), ("google-chrome-stable", "Chrome"), ("firefox", "Firefox"), ("chromium", "Chromium"), ("brave", "Brave"), ("microsoft-edge", "Edge")];
pub const FILE_MANAGERS: &[(&str, &str)] = &[("", "System default"), ("nautilus", "Files"), ("dolphin", "Dolphin"), ("thunar", "Thunar"), ("nemo", "Nemo"), ("pcmanfm", "PCManFM")];
/// (binary, label) of the coding agents Cove can start. Cove reads the sessions of the first three only.
pub const AGENTS: &[(&str, &str)] = &[
    ("claude", "Claude Code"),
    ("codex", "Codex"),
    ("opencode", "opencode"),
    ("gemini", "Gemini CLI"),
    ("copilot", "GitHub Copilot CLI"),
    ("cursor-agent", "Cursor CLI"),
    ("qwen", "Qwen Code"),
    ("aider", "Aider"),
    ("goose", "Goose"),
];

/// Agents whose conversations Cove can hold itself (Chat, history, hand-over).
pub const CHAT_AGENTS: &[&str] = &["claude", "codex", "opencode"];

/// The agent Chat talks to: the chosen chat agent, else the coding agent when it can chat, else Claude Code.
pub fn chat_agent(s: &Settings) -> &str {
    [s.chat_agent.as_str(), s.agent.as_str()].into_iter().find(|a| CHAT_AGENTS.contains(a)).unwrap_or("claude")
}

pub fn label(agent: &str) -> &str {
    AGENTS.iter().find(|a| a.0 == agent).map(|a| a.1).unwrap_or(agent)
}

/// Each agent's colour, so it reads the same in the picker, the sidebar and the running-agent list.
pub fn agent_color(agent: &str) -> (u8, u8, u8) {
    match agent {
        "claude" => (0xd9, 0x77, 0x57),
        "codex" => (0x10, 0xa3, 0x7f),
        "opencode" => (0xe8, 0xb3, 0x3b),
        "gemini" => (0x42, 0x85, 0xf4),
        "copilot" => (0x89, 0x57, 0xe5),
        "cursor-agent" => (0x2f, 0xc6, 0xd8),
        "qwen" => (0x61, 0x5c, 0xed),
        "aider" => (0xe5, 0x48, 0x4d),
        "goose" => (0xd9, 0x4f, 0xa8),
        _ => (0x8e, 0x8e, 0x93),
    }
}

/// Ollama's address; it speaks both the OpenAI and the Anthropic API there.
pub const OLLAMA: &str = "http://localhost:11434";

/// opencode's provider entry for one Ollama model, merged into OPENCODE_CONFIG_CONTENT.
pub fn opencode_ollama(model: &str) -> serde_json::Value {
    serde_json::json!({ "provider": { "ollama": { "npm": "@ai-sdk/openai-compatible", "name": "Ollama", "options": { "baseURL": format!("{OLLAMA}/v1") }, "models": { model: { "name": model } } } } })
}

/// Arguments and environment that run `agent` on a local Ollama model; None when the setting is off or the agent
/// cannot use one. The arguments go right after the program name.
pub fn local_model(agent: &str, model: &str) -> Option<(Vec<String>, Vec<(&'static str, String)>)> {
    let m = model.trim();
    if m.is_empty() {
        return None;
    }
    match agent {
        // Claude Code talks to Ollama's Anthropic-compatible API
        "claude" => Some((vec!["--model".into(), m.into()], vec![("ANTHROPIC_BASE_URL", OLLAMA.into()), ("ANTHROPIC_AUTH_TOKEN", "ollama".into()), ("ANTHROPIC_API_KEY", String::new())])),
        "codex" => Some((vec!["--oss".into(), "-m".into(), m.into()], vec![])),
        // shortcut: opencode's background service may not read OPENCODE_CONFIG_CONTENT; check with a real session
        "opencode" => Some((vec!["-m".into(), format!("ollama/{m}")], vec![("OPENCODE_CONFIG_CONTENT", opencode_ollama(m).to_string())])),
        "aider" => Some((vec!["--model".into(), format!("ollama_chat/{m}")], vec![("OLLAMA_API_BASE", OLLAMA.into())])),
        _ => None,
    }
}

pub fn which(bin: &str) -> Option<std::path::PathBuf> {
    let exts: &[&str] = if cfg!(windows) { &["", ".exe", ".cmd", ".bat"] } else { &[""] };
    let mut dirs: Vec<std::path::PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(h) = dirs::home_dir() {
        dirs.push(h.join(".local/bin")); // the desktop session's PATH often lacks it
    }
    dirs.into_iter().flat_map(|d| exts.iter().map(move |e| d.join(format!("{bin}{e}")))).find(|p| p.is_file())
}

pub fn installed(list: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
    list.iter().copied().filter(|(bin, _)| bin.is_empty() || which(bin).is_some()).collect()
}

pub fn installed_terminals() -> Vec<(&'static str, &'static str)> {
    TERMINALS
        .iter()
        .filter(|(k, _, bin)| if *k == "terminal-app" { cfg!(target_os = "macos") } else { which(bin).is_some() })
        .map(|(k, l, _)| (*k, *l))
        .collect()
}

fn default_terminal() -> &'static str {
    installed_terminals().first().map(|t| t.0).unwrap_or(if cfg!(windows) { "cmd" } else { "xterm" })
}

/// Quote one argument for the shell the terminal runs: POSIX sh, or cmd.exe on Windows.
pub fn sh_quote(s: &str) -> String {
    if cfg!(windows) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

pub enum Mode<'a> {
    New(Option<&'a str>), // optional first prompt
    Continue,
    ContinueWith(&'a str), // continue the last session with a new message
    Resume(&'a str),
}

/// Command line that starts `agent` in the given mode.
#[cfg(test)]
pub fn agent_cmd(agent: &str, mode: &Mode) -> String {
    agent_cmd_with(agent, mode, &[])
}

/// Like `agent_cmd`, with `extra` arguments right after the program (a local model, for example).
pub fn agent_cmd_with(agent: &str, mode: &Mode, extra: &[String]) -> String {
    let exe = which(agent).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| agent.to_string());
    let exe = sh_quote(&exe) + &extra.iter().map(|a| format!(" {}", sh_quote(a))).collect::<String>();
    let args = match (agent, mode) {
        // Gemini CLI and its fork Qwen Code: -i starts an interactive session with a first prompt
        ("gemini" | "qwen", Mode::New(Some(p))) => format!(" -i {}", sh_quote(p)),
        ("gemini" | "qwen", Mode::Continue) => " --resume latest".into(),
        ("gemini" | "qwen", Mode::ContinueWith(p)) => format!(" --resume latest -i {}", sh_quote(p)),
        ("gemini" | "qwen", Mode::Resume(id)) => format!(" --resume {}", sh_quote(id)),
        ("copilot", Mode::New(Some(p))) => format!(" -i {}", sh_quote(p)),
        ("copilot", Mode::ContinueWith(p)) => format!(" --continue -i {}", sh_quote(p)),
        ("cursor-agent", Mode::Continue | Mode::ContinueWith(_)) => " resume".into(),
        ("cursor-agent", Mode::Resume(id)) => format!(" --resume {}", sh_quote(id)),
        // Aider reads its arguments as files, so a first prompt is not passed; it keeps one chat per folder
        ("aider", Mode::New(_)) => String::new(),
        ("aider", _) => " --restore-chat-history".into(),
        ("goose", Mode::New(None)) => " session".into(),
        ("goose", Mode::New(Some(p))) => format!(" run --interactive -t {}", sh_quote(p)),
        ("goose", _) => " session --resume".into(),
        ("codex", Mode::Continue) => " resume --last".to_string(),
        ("codex", Mode::ContinueWith(p)) => format!(" resume --last {}", sh_quote(p)),
        ("opencode", Mode::ContinueWith(p)) => format!(" --continue --prompt {}", sh_quote(p)),
        (_, Mode::ContinueWith(p)) => format!(" --continue {}", sh_quote(p)),
        ("codex", Mode::New(Some(p))) => format!(" {}", sh_quote(p)),
        ("opencode", Mode::Continue) => " --continue".into(),
        ("opencode", Mode::New(Some(p))) => format!(" --prompt {}", sh_quote(p)),
        (_, Mode::Continue) => " --continue".into(),
        ("codex", Mode::Resume(id)) => format!(" resume {}", sh_quote(id)),
        ("opencode", Mode::Resume(id)) => format!(" --session {}", sh_quote(id)),
        (_, Mode::Resume(id)) => format!(" --resume {}", sh_quote(id)),
        (_, Mode::New(Some(p))) => format!(" {}", sh_quote(p)),
        _ => String::new(),
    };
    format!("{exe}{args}")
}

/// Make `claude` use the claude.ai subscription login, never an API key that happens to be in the environment.
pub fn subscription_only(c: &mut Command) {
    c.env_remove("ANTHROPIC_API_KEY").env_remove("ANTHROPIC_AUTH_TOKEN");
}

fn spawn(mut c: Command) -> std::io::Result<()> {
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0); // the terminal outlives the hub
    }
    let mut ch = c.spawn()?;
    std::thread::spawn(move || ch.wait()); // reap it when it ends, or it stays as a zombie while Cove runs
    Ok(())
}

/// Open a terminal in `dir`, running `cmd` (a shell command line) if given, keeping the window open on failure.
pub fn terminal(s: &Settings, dir: &str, cmd: Option<&str>) -> std::io::Result<()> {
    terminal_env(s, dir, cmd, &[])
}

/// The title a terminal window gets when Cove starts something in `dir`: the project's name.
pub fn window_title(dir: &str) -> String {
    Path::new(dir).file_name().map(|n| n.to_string_lossy().replace('_', " ")).unwrap_or_else(|| "Cove".into())
}

/// Options for a plain title bar that looks like the top of the terminal: its colours, its font, no buttons.
fn foot_bar([bg, fg, alpha]: &[String; 3]) -> Vec<String> {
    let a = (alpha.parse::<f32>().unwrap_or(1.0).clamp(0.0, 1.0) * 255.0).round() as u8;
    ["preferred=client".into(), "size=26".into(), "border-width=0".into(), "button-width=0".into(), format!("color={a:02x}{bg}"), format!("button-color=ff{fg}")]
        .iter()
        .flat_map(|o: &String| ["-o".into(), format!("csd.{o}")])
        .collect()
}

/// Background, foreground and alpha of a new foot window, from the user's foot config.
/// shortcut: read once per window, so an open window keeps its bar colour when the theme changes
fn foot_colors(file: &Path) -> [String; 3] {
    let palette = || ["242424".into(), "ffffff".into(), "1".into()]; // foot's own defaults
    let mut out = FootTheme { light: false, colors: [palette(), palette()] };
    read_foot(file, &mut out, 0);
    let [dark, light] = out.colors;
    if out.light { light } else { dark }
}

struct FootTheme {
    light: bool, // new windows start in the light colours
    colors: [[String; 3]; 2], // dark, light
}

fn read_foot(file: &Path, out: &mut FootTheme, depth: u8) {
    let Ok(text) = std::fs::read_to_string(file) else { return };
    let mut section = "main";
    for line in text.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name;
            continue;
        }
        let Some((k, v)) = line.split_once('=').map(|(k, v)| (k.trim(), v.trim())) else { continue };
        let colors = match section {
            "main" => {
                if k == "initial-color-theme" {
                    out.light = v == "light";
                } else if k == "include" && depth < 8 {
                    let p = v.strip_prefix("~/").and_then(|r| Some(dirs::home_dir()?.join(r))).unwrap_or_else(|| v.into());
                    read_foot(&p, out, depth + 1);
                }
                continue;
            }
            "colors" | "colors-dark" => &mut out.colors[0],
            "colors-light" => &mut out.colors[1],
            _ => continue,
        };
        let hex = v.len() == 6 && v.bytes().all(|b| b.is_ascii_hexdigit());
        match k {
            "background" if hex => colors[0] = v.into(),
            "foreground" if hex => colors[1] = v.into(),
            "alpha" => colors[2] = v.into(),
            _ => {}
        }
    }
}

/// `terminal` with extra environment for the program it runs.
pub fn terminal_env(s: &Settings, dir: &str, cmd: Option<&str>, env: &[(&str, String)]) -> std::io::Result<()> {
    let key = if s.terminal.is_empty() { default_terminal() } else { s.terminal.as_str() };
    // a window that runs something is named after its project, and Claude Code is asked not to rename it
    let title = (s.window_titles && cmd.is_some()).then(|| window_title(dir));
    let mut env = env.to_vec();
    if title.is_some() {
        env.push(("CLAUDE_CODE_DISABLE_TERMINAL_TITLE", "1".into()));
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let t = title.clone().unwrap_or_default().replace('"', "");
        let mut c = if key == "wt" {
            let mut c = Command::new("wt.exe");
            if !t.is_empty() { c.args(["--title", &t, "--suppressApplicationTitle"]); }
            c.args(["-d", dir, "cmd"]);
            c
        } else {
            // start takes its first quoted argument as the window title; it must stay quoted even without spaces
            let mut c = Command::new("cmd");
            c.args(["/c", "start"]).raw_arg(format!("\"{t}\"")).arg("cmd");
            c.current_dir(dir);
            c
        };
        if let Some(cmd) = cmd { c.args(["/k", cmd]); }
        return spawn(with_env(c, &env));
    }
    #[cfg(target_os = "macos")]
    if key == "terminal-app" {
        let script = format!("cd {} && {}", sh_quote(dir), cmd.unwrap_or("clear"));
        let mut c = Command::new("osascript");
        c.args(["-e", &format!("tell application \"Terminal\" to do script {}", applescript_quote(&script)), "-e", "tell application \"Terminal\" to activate"]);
        return spawn(with_env(c, &env));
    }
    // the title is set with the standard escape sequence, which every terminal here understands
    let set_title = title.as_deref().map(|t| format!("printf '\\033]2;%s\\007' {}; ", sh_quote(t))).unwrap_or_default();
    let wrapped = cmd.map(|cmd| format!("{set_title}{cmd}; s=$?; [ $s -eq 0 ] || {{ echo \"exited $s - press Enter\"; read _; }}"));
    let bin = TERMINALS.iter().find(|t| t.0 == key).map(|t| t.2).unwrap_or(key);
    let mut c = Command::new(bin);
    let run: &[&str] = match key {
        "foot" => {
            c.args(["-D", dir]);
            // niri draws no title bars, so foot draws its own
            if s.window_titles && std::env::var_os("NIRI_SOCKET").is_some() {
                c.args(foot_bar(&foot_colors(&dirs::config_dir().unwrap_or_default().join("foot/foot.ini"))));
            }
            &[]
        }
        "kitty" => { c.args(["--directory", dir]); &[] }
        "alacritty" => { c.args(["--working-directory", dir]); &["-e"] }
        "wezterm" => { c.args(["start", "--cwd", dir]); &["--"] }
        "ghostty" => { c.arg(format!("--working-directory={dir}")); &["-e"] }
        "konsole" => { c.args(["--workdir", dir]); &["-e"] }
        "gnome-terminal" | "ptyxis" => { c.arg(format!("--working-directory={dir}")); &["--"] }
        _ => { c.current_dir(dir); &["-e"] }
    };
    if let Some(w) = wrapped {
        c.args(run).args(["sh", "-c", &w]);
    }
    if Path::new(dir).is_dir() {
        c.current_dir(dir);
    }
    spawn(with_env(c, &env))
}

fn with_env(mut c: Command, env: &[(&str, String)]) -> Command {
    c.envs(env.iter().map(|(k, v)| (*k, v.as_str())));
    c
}

#[cfg(target_os = "macos")]
fn applescript_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

pub fn agent(s: &Settings, dir: &str, mode: Mode) -> std::io::Result<()> {
    let (extra, env) = local_model(&s.agent, &s.local_model).unwrap_or_default();
    terminal_env(s, dir, Some(&agent_cmd_in(&s.agent, &mode, &extra)), &env)
}

/// The agent's command line, run through `cove --term` where that exists, so Cove can send it tasks later.
pub fn agent_cmd_in(agent: &str, mode: &Mode, extra: &[String]) -> String {
    let cmd = agent_cmd_with(agent, mode, extra);
    crate::term::wrapper().map_or(cmd.clone(), |w| format!("{} --term {cmd}", sh_quote(&w)))
}

/// Open a path or URL with the system handler.
pub fn system_open(target: &str) -> std::io::Result<()> {
    let mut c = if cfg!(windows) {
        let mut c = crate::platform::bg("cmd"); // no console flash: start opens the target in its own app
        c.args(["/c", "start", "", target]);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(target);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(target);
        c
    };
    c.stdin(Stdio::null());
    spawn(c)
}

pub fn editor(s: &Settings, path: &str) -> std::io::Result<()> {
    if s.editor == "nvim" {
        return terminal(s, path, Some("nvim ."));
    }
    let mut c = crate::platform::bg(which(&s.editor).unwrap_or_else(|| s.editor.clone().into())); // code is a .cmd on Windows
    c.arg(path);
    spawn(c)
}

pub fn files(s: &Settings, path: &str) -> std::io::Result<()> {
    if s.files.is_empty() {
        return system_open(path);
    }
    let mut c = crate::platform::bg(&s.files);
    c.arg(path);
    spawn(c)
}

pub fn browser(s: &Settings, url: &str) -> std::io::Result<()> {
    if s.browser.is_empty() {
        return system_open(url);
    }
    let mut c = crate::platform::bg(&s.browser);
    c.arg(url);
    spawn(c)
}

/// GitHub web URL of a repo's origin remote, if any.
pub fn github_url(root: &str) -> Option<String> {
    let cfg = std::fs::read_to_string(Path::new(root).join(".git/config")).ok()?;
    for line in cfg.lines() {
        let l = line.trim();
        if let Some(u) = l.strip_prefix("url = ").or_else(|| l.strip_prefix("url=")) {
            let u = u.trim();
            let rest = u.strip_prefix("git@github.com:").or_else(|| u.strip_prefix("https://github.com/"))?;
            return Some(format!("https://github.com/{}", rest.trim_end_matches(".git")));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(unix)]
    fn quoting_survives_single_quotes() {
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
    }
    #[test]
    fn title_bar_takes_the_terminal_colours() {
        let d = std::env::temp_dir().join(format!("cove-foot-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let ini = d.join("foot.ini");
        std::fs::write(&ini, format!("[main]\ninclude={}\n[colors-dark]\nalpha=0.78\n", d.join("theme").display())).unwrap();
        let colors = "[colors-dark]\nbackground=000000\nforeground=f2f2f3\n[colors-light]\nbackground=e1e5ea\n";
        std::fs::write(d.join("theme"), format!("[main]\ninitial-color-theme=dark\n{colors}")).unwrap();
        assert_eq!(foot_colors(&ini), ["000000", "f2f2f3", "0.78"]);
        assert!(foot_bar(&foot_colors(&ini)).contains(&"csd.color=c7000000".to_string()));
        std::fs::write(d.join("theme"), format!("[main]\ninitial-color-theme=light\n{colors}")).unwrap();
        assert_eq!(foot_colors(&ini), ["e1e5ea", "ffffff", "1"]);
        std::fs::remove_dir_all(&d).unwrap();
    }
    #[test]
    fn agent_modes() {
        assert!(agent_cmd("claude", &Mode::Resume("abc")).ends_with(" --resume 'abc'"));
        assert!(agent_cmd("codex", &Mode::Resume("abc")).ends_with(" resume 'abc'"));
        assert!(agent_cmd("opencode", &Mode::Resume("ses_1")).ends_with(" --session 'ses_1'"));
        assert!(agent_cmd("gemini", &Mode::New(Some("hi"))).ends_with(" -i 'hi'"));
        assert!(agent_cmd("aider", &Mode::New(Some("hi"))).ends_with("aider'"));
        assert!(agent_cmd_with("codex", &Mode::Continue, &["--oss".into()]).ends_with(" '--oss' resume --last"));
        assert!(agent_cmd("codex", &Mode::Continue).ends_with(" resume --last"));
        assert!(agent_cmd("opencode", &Mode::New(Some("hi"))).ends_with(" --prompt 'hi'"));
        assert!(!agent_cmd("claude", &Mode::New(None)).contains("--"));
        assert!(agent_cmd("claude", &Mode::ContinueWith("go on")).ends_with(" --continue 'go on'"));
    }
    #[test]
    fn windows_are_named_after_the_folder() {
        assert_eq!(window_title("/data/Projects/social_videos"), "social videos");
        assert_eq!(window_title("/"), "Cove");
    }
}
