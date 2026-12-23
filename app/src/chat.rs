//! The hub's own chat: a real session of the selected agent (Claude Code, opencode or Codex) in a staging folder,
//! so a Claude Code chat can later move into a new project.
use crate::scan::{claude_dir, encode};
use crate::settings::cache_dir;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

static DIR: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);
static AGENT: std::sync::RwLock<(String, String)> = std::sync::RwLock::new((String::new(), String::new()));

/// The agent chats go to, and the local model it runs on ("" = its own). Set on start and on every change.
pub fn set_agent(agent: &str, local_model: &str) {
    *AGENT.write().unwrap() = (agent.to_string(), local_model.to_string());
}

fn agent() -> String {
    let a = AGENT.read().unwrap().0.clone();
    if a.is_empty() { "claude".into() } else { a }
}

fn local() -> Option<(Vec<String>, Vec<(&'static str, String)>)> {
    let (a, m) = AGENT.read().unwrap().clone();
    crate::launch::local_model(if a.is_empty() { "claude" } else { &a }, &m)
}

const CLAUDE_ONLY: &str = "This works for Claude Code chats only, for now.";

/// The chat folder from Settings ("" = ~/Chats). Set on start and when Settings change.
pub fn set_dir(path: &str) {
    *DIR.write().unwrap() = (!path.trim().is_empty()).then(|| PathBuf::from(path.trim()));
}

/// Chats run in their own folder (~/Chats unless Settings say otherwise), so Claude Code keeps their sessions
/// apart; the hub lists them under Chats in the sidebar, never as a project.
pub fn chat_dir() -> PathBuf {
    DIR.read().unwrap().clone().unwrap_or_else(|| dirs::home_dir().unwrap_or_else(cache_dir).join("Chats"))
}

/// A session id as a bare file stem: nothing that could reach outside the sessions folder.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') // opencode ids are ses_…
}

/// The name Claude Code shows for a session: the last rename (custom-title), else its own summary (ai-title).
fn named_title(f: &std::path::Path) -> Option<String> {
    use std::io::BufRead;
    let fh = fs::File::open(f).ok()?;
    let (mut custom, mut ai) = (None, None);
    for line in std::io::BufReader::new(fh).lines().map_while(Result::ok) {
        if !line.contains("-title\"") { continue; } // cheap filter before parsing
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        match v["type"].as_str() {
            Some("custom-title") => custom = v["customTitle"].as_str().map(str::to_string),
            Some("ai-title") => ai = v["aiTitle"].as_str().map(str::to_string),
            _ => {}
        }
    }
    custom.or(ai).filter(|t| !t.trim().is_empty())
}

/// Rename a chat the way Claude Code's /rename does, so `claude --resume` shows the same name.
pub fn rename(id: &str, title: &str) -> std::io::Result<()> {
    let title = title.trim();
    if agent() != "claude" {
        return Err(std::io::Error::other(CLAUDE_ONLY));
    }
    if !valid_id(id) || title.is_empty() {
        return Err(std::io::Error::other("Give the chat a name."));
    }
    let line = serde_json::json!({ "type": "custom-title", "customTitle": title, "sessionId": id });
    let mut f = fs::OpenOptions::new().append(true).open(sessions_dir().join(format!("{id}.jsonl")))?;
    writeln!(f, "{line}")
}

/// Delete a chat for good: its transcript and the folder of tool output Claude Code keeps beside it.
pub fn delete(id: &str) -> std::io::Result<()> {
    if !valid_id(id) {
        return Err(std::io::Error::other("Not a chat id."));
    }
    match agent().as_str() {
        "opencode" => {
            let ok = crate::platform::bg(crate::launch::which("opencode").unwrap_or_else(|| "opencode".into())).args(["session", "delete", id]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
            return if ok { Ok(()) } else { Err(std::io::Error::other("opencode could not delete it.")) };
        }
        "codex" => return Err(std::io::Error::other(CLAUDE_ONLY)),
        _ => {}
    }
    let d = sessions_dir();
    fs::remove_file(d.join(format!("{id}.jsonl")))?;
    let side = d.join(id);
    if side.is_dir() {
        fs::remove_dir_all(side)?;
    }
    Ok(())
}

fn sessions_dir() -> PathBuf {
    claude_dir().join("projects").join(encode(&chat_dir().to_string_lossy()))
}

/// A chat's first message as its title, without the facts Cove sent along. Some agents keep only the start of it.
fn title(t: &str) -> String {
    let t = crate::assist::typed(t);
    if t.starts_with("<cove-") { "Chat".into() } else { t.to_string() }
}

/// Chat sessions, newest first: (id, title, mtime).
pub fn list(n: usize) -> Vec<(String, String, f64)> {
    let a = agent();
    if a != "claude" {
        let here = chat_dir().to_string_lossy().into_owned();
        let mut v: Vec<(String, String, f64)> = crate::agents::load(&a).into_iter().filter(|r| r.cwd == here && !r.title.is_empty()).map(|r| (r.id, title(&r.title), r.updated)).collect();
        v.sort_by(|a, b| b.2.total_cmp(&a.2));
        v.truncate(n);
        return v;
    }
    let mut v: Vec<(String, String, f64)> = crate::scan::jsonl_files(&sessions_dir())
        .into_iter()
        .filter_map(|f| Some((f.file_stem()?.to_string_lossy().into_owned(), named_title(&f).or_else(|| crate::scan::first_prompt(&f))?, crate::scan::mtime(&f))))
        .collect();
    v.sort_by(|a, b| b.2.total_cmp(&a.2));
    v.truncate(n);
    v
}

/// The typed messages and text replies of a chat, oldest first: (text, from the user, when: 0 = not known).
pub fn history(id: &str) -> Vec<(String, bool, i64)> {
    use std::io::BufRead;
    let clean = |h: Vec<(String, bool)>| h.into_iter().map(|(t, u)| if u { (crate::assist::typed(&t).to_string(), u, 0) } else { (t, u, 0) }).collect();
    match agent().as_str() {
        "opencode" => return clean(crate::agents::opencode_history(id)),
        "codex" => return clean(crate::agents::codex_history(id)),
        _ => {}
    }
    let Ok(fh) = fs::File::open(sessions_dir().join(format!("{id}.jsonl"))) else { return vec![] };
    let mut out = vec![];
    for line in std::io::BufReader::new(fh).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        let at = v["timestamp"].as_str().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map_or(0, |t| t.timestamp());
        if let Some(t) = crate::scan::typed_text(&v) {
            out.push((t, true, at));
        } else if v["type"] == "assistant" {
            let t: String = v["message"]["content"].as_array().into_iter().flatten().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n");
            if !t.trim().is_empty() {
                out.push((t.trim().to_string(), false, at));
            }
        }
    }
    out
}

/// Whether these lines of an agent's output or log show it used a tool. The chat's only tools read the web, so
/// then a reply may repeat instructions from a page.
fn web_in<'a>(mut lines: impl Iterator<Item = &'a str>) -> bool {
    lines.any(|l| ["\"tool_use\"", "\"type\":\"tool\"", "\"web_search\"", "\"web_search_call\""].iter().any(|k| l.contains(k)))
}

/// Whether a stored chat read the web. Only Claude Code's log is checked; other agents count as yes.
pub fn read_web(id: &str) -> bool {
    agent() != "claude" || !valid_id(id) || fs::read(sessions_dir().join(format!("{id}.jsonl"))).map_or(true, |b| web_in(String::from_utf8_lossy(&b).lines()))
}

/// Run an agent with `text` on stdin and hand each line of its answer to `line` as it arrives; at most `secs`.
fn run(mut c: Command, text: &str, secs: u64, mut line: impl FnMut(&str) + Send + 'static) -> Result<(), String> {
    use std::io::BufRead;
    let mut ch = c.current_dir(chat_dir()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| e.to_string())?;
    if let Some(mut i) = ch.stdin.take() {
        let _ = i.write_all(text.as_bytes()); // dropped here, so the agent sees the end of the message
    }
    let out = ch.stdout.take().ok_or("The agent did not start.")?;
    // read on its own thread, so a long answer cannot fill the pipe and stall the agent
    let reader = std::thread::spawn(move || {
        for l in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            line(&l);
        }
    });
    let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while ch.try_wait().map_err(|e| e.to_string())?.is_none() {
        if std::time::Instant::now() > end {
            let _ = ch.kill();
            let _ = ch.wait();
            return Err("The agent took too long to answer.".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let _ = reader.join();
    Ok(())
}

/// Lines and the reply so far, shared between the reading thread and the caller.
type Sink = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

fn collect(c: Command, text: &str, on: &Partial) -> Result<Vec<String>, String> {
    let lines: Sink = Default::default();
    let (l, on) = (lines.clone(), on.clone());
    let mut reply = Reply::default();
    run(c, text, 300, move |line| {
        l.lock().unwrap().push(line.to_string());
        if reply.feed(line) {
            on(&reply.text());
        }
    })?;
    let v = lines.lock().unwrap().clone();
    Ok(v)
}

/// The reply so far, built from the lines an agent prints (each agent's own event format).
#[derive(Default)]
struct Reply {
    parts: Vec<String>,
}

impl Reply {
    /// Take one line; true when the reply grew.
    fn feed(&mut self, line: &str) -> bool {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { return false };
        match v["type"].as_str() {
            // Claude Code: text deltas, a new part at each content block
            Some("stream_event") if v["event"]["type"] == "content_block_start" => {
                self.parts.push(String::new());
                false
            }
            Some("stream_event") if v["event"]["delta"]["type"] == "text_delta" => {
                if self.parts.is_empty() {
                    self.parts.push(String::new());
                }
                self.parts.last_mut().unwrap().push_str(v["event"]["delta"]["text"].as_str().unwrap_or(""));
                true
            }
            Some("text") => v["part"]["text"].as_str().map(|t| self.parts.push(t.to_string())).is_some(),
            Some("item.completed") if v["item"]["type"] == "agent_message" => v["item"]["text"].as_str().map(|t| self.parts.push(t.to_string())).is_some(),
            _ => false,
        }
    }

    fn text(&self) -> String {
        self.parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n")
    }
}

/// Called with the whole reply so far, each time it grows.
pub type Partial = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

pub struct Answer {
    pub sid: String,
    pub text: String,
    pub model: String,
    pub web: bool, // it read the web for this
}

/// Send one message to the chat agent; resumes `sid` when given. `on` sees the reply as it is written.
// The chat reads outside text (web pages, mail), so no agent may run commands or edit files from it.
pub fn send(sid: Option<&str>, text: &str, on: Partial) -> Result<Answer, String> {
    fs::create_dir_all(chat_dir()).map_err(|e| e.to_string())?;
    match agent().as_str() {
        "opencode" => send_opencode(sid, text, &on).map(|a| Answer { model: crate::agents::model_of("opencode", &a.sid).unwrap_or_default(), ..a }),
        "codex" => send_codex(sid, text, &on).map(|a| Answer { model: crate::agents::model_of("codex", &a.sid).unwrap_or_default(), ..a }),
        "claude" => send_claude(sid, text, &on),
        _ => Err("Chat works with Claude Code, Codex and opencode. Pick one at the bottom of the sidebar.".into()),
    }
}

fn send_claude(sid: Option<&str>, text: &str, on: &Partial) -> Result<Answer, String> {
    let claude = crate::launch::which("claude").ok_or("The chat needs Claude Code (claude) on PATH.")?;
    let mut c = crate::platform::bg(claude);
    crate::launch::subscription_only(&mut c);
    if let Some((args, env)) = local() {
        c.args(args).envs(env); // a local model: Ollama stands in for Anthropic's API
    }
    // web tools only, and nothing that would ask; stream-json shows the reply as it is written
    c.args(["-p", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--tools", "WebSearch,WebFetch", "--allowedTools", "WebSearch,WebFetch", "--permission-mode", "dontAsk"]);
    if let Some(s) = sid {
        c.args(["--resume", s]);
    }
    claude_answer(&collect(c, text, on)?)
}

fn claude_answer(lines: &[String]) -> Result<Answer, String> {
    let model = lines.iter().find_map(|l| serde_json::from_str::<serde_json::Value>(l).ok().filter(|v| v["type"] == "system").and_then(|v| v["model"].as_str().map(str::to_string))).unwrap_or_default();
    let result = lines.iter().rev().find_map(|l| serde_json::from_str::<serde_json::Value>(l).ok().filter(|v| v["type"] == "result"));
    let v = result.ok_or_else(|| "Claude Code did not answer. Is it signed in?".to_string())?;
    let sid = v["session_id"].as_str().ok_or("Claude Code did not answer.")?.to_string();
    if v["is_error"] == true {
        return Err(v["result"].as_str().unwrap_or("Claude Code could not answer.").to_string());
    }
    Ok(Answer { sid, text: v["result"].as_str().unwrap_or("").trim().to_string(), model, web: web_in(lines.iter().map(String::as_str)) })
}

/// Claude Code kept running for the length of a call. A message to it is answered within a second or two; starting it
/// for each message takes several. The user's own settings stay out of it: their hooks and connectors cost seconds.
pub struct Line {
    child: std::sync::Mutex<std::process::Child>,
    io: std::sync::Mutex<(std::process::ChildStdin, std::io::BufReader<std::process::ChildStdout>)>,
}

impl Line {
    /// None when the chat agent has no such mode: a call then asks it message by message.
    pub fn open() -> Option<Line> {
        if agent() != "claude" { return None; }
        fs::create_dir_all(chat_dir()).ok()?;
        let mut c = crate::platform::bg(crate::launch::which("claude")?);
        crate::launch::subscription_only(&mut c);
        if let Some((args, env)) = local() { c.args(args).envs(env); }
        c.args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--effort", "low"]);
        c.args(["--setting-sources", "", "--strict-mcp-config", "--tools", "WebSearch,WebFetch", "--allowedTools", "WebSearch,WebFetch", "--permission-mode", "dontAsk"]);
        let mut ch = c.current_dir(chat_dir()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
        let io = (ch.stdin.take()?, std::io::BufReader::new(ch.stdout.take()?));
        Some(Line { child: ch.into(), io: io.into() })
    }

    /// One message and its answer; `on` sees the reply as it is written. Ends early when the call does.
    pub fn ask(&self, text: &str, on: Partial) -> Result<Answer, String> {
        use std::io::BufRead;
        let gone = || "The call was cut off.".to_string();
        let mut io = self.io.lock().map_err(|_| gone())?;
        writeln!(io.0, "{}", serde_json::json!({ "type": "user", "message": { "role": "user", "content": text } })).map_err(|_| gone())?;
        io.0.flush().map_err(|_| gone())?;
        let (mut reply, mut lines, mut line) = (Reply::default(), vec![], String::new());
        loop {
            line.clear();
            if io.1.read_line(&mut line).map_err(|_| gone())? == 0 { return Err(gone()); }
            if reply.feed(&line) { on(&reply.text()); }
            let end = serde_json::from_str::<serde_json::Value>(&line).is_ok_and(|v| v["type"] == "result");
            lines.push(line.clone());
            if end { return claude_answer(&lines); }
        }
    }

    pub fn hang_up(&self) {
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        self.hang_up();
    }
}

/// opencode's permission rules for the chat: web tools only.
// shortcut: these rules were accepted by opencode 2.2 but not yet seen blocking a tool; check before relying on them.
const OPENCODE_CHAT_CONFIG: &str = r#"{"permission":{"*":"deny","bash":"deny","shell":"deny","edit":"deny","webfetch":"allow","websearch":"allow"}}"#;

fn send_opencode(sid: Option<&str>, text: &str, on: &Partial) -> Result<Answer, String> {
    let bin = crate::launch::which("opencode").ok_or("The chat needs opencode on PATH.")?;
    let mut c = crate::platform::bg(bin);
    // --standalone: a private server, so these permission rules apply instead of the background service's own
    let mut config: serde_json::Value = serde_json::from_str(OPENCODE_CHAT_CONFIG).unwrap_or_default();
    c.args(["run", "--standalone", "--format", "json"]);
    if let Some((args, _)) = local() {
        let model = args.get(1).map(|m| m.trim_start_matches("ollama/").to_string()).unwrap_or_default();
        config["provider"] = crate::launch::opencode_ollama(&model)["provider"].clone();
        c.args(args);
    }
    c.env("OPENCODE_CONFIG_CONTENT", config.to_string());
    if let Some(s) = sid {
        c.args(["--session", s]);
    }
    let out = collect(c, text, on)?.join("\n");
    parse_opencode(out.as_bytes()).map(|(sid, text)| Answer { sid, text, model: String::new(), web: web_in(out.lines()) })
}

/// opencode prints one JSON event per line: text parts carry the reply, every event carries the session id.
fn parse_opencode(out: &[u8]) -> Result<(String, String), String> {
    let (mut sid, mut parts, mut err) = (None, vec![], None);
    for line in String::from_utf8_lossy(out).lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if let Some(s) = v["sessionID"].as_str() {
            sid.get_or_insert_with(|| s.to_string());
        }
        match v["type"].as_str() {
            Some("text") => parts.extend(v["part"]["text"].as_str().map(str::to_string)),
            Some("error") => err = v["error"]["message"].as_str().or(v["error"]["data"]["message"].as_str()).map(str::to_string),
            _ => {}
        }
    }
    let reply = parts.join("\n\n").trim().to_string();
    match (sid, err) {
        (_, Some(e)) if reply.is_empty() => Err(format!("opencode: {e}")),
        (Some(s), _) => Ok((s, reply)),
        _ => Err("opencode did not answer. Run opencode once in a terminal to set it up.".into()),
    }
}

fn send_codex(sid: Option<&str>, text: &str, on: &Partial) -> Result<Answer, String> {
    let bin = crate::launch::which("codex").ok_or("The chat needs Codex (codex) on PATH.")?;
    let mut c = crate::platform::bg(bin);
    // read-only sandbox; ~/Chats is not a git repository
    c.arg("exec");
    if let Some((args, _)) = local() {
        c.args(args);
    }
    c.args(["--json", "--sandbox", "read-only", "--skip-git-repo-check"]);
    if let Some(s) = sid {
        c.args(["resume", s]);
    }
    c.arg("-"); // the message comes on stdin
    let out = collect(c, text, on)?.join("\n");
    let (mut sid, mut parts, mut err) = (sid.map(str::to_string), vec![], None);
    for line in out.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        match v["type"].as_str() {
            Some("thread.started") => sid = v["thread_id"].as_str().map(str::to_string).or(sid),
            Some("item.completed") if v["item"]["type"] == "agent_message" => parts.extend(v["item"]["text"].as_str().map(str::to_string)),
            Some("error") => err = v["message"].as_str().map(str::to_string),
            Some("turn.failed") => err = v["error"]["message"].as_str().map(str::to_string),
            _ => {}
        }
    }
    let reply = parts.join("\n\n").trim().to_string();
    match (sid, err) {
        (_, Some(e)) if reply.is_empty() => Err(format!("Codex: {e}")),
        (Some(sid), _) => Ok(Answer { sid, text: reply, model: String::new(), web: web_in(out.lines()) }),
        _ => Err("Codex did not answer. Is it signed in? Run codex login in a terminal.".into()),
    }
}

/// Move a chat session into `to` (a project folder), so `claude --resume <sid>` there continues it.
/// Copies first and removes the original only from the hub's own staging folder.
pub fn move_session(sid: &str, to: &str) -> std::io::Result<()> {
    if agent() != "claude" {
        return Err(std::io::Error::other(CLAUDE_ONLY));
    }
    let projects = claude_dir().join("projects");
    let from = projects.join(encode(&chat_dir().to_string_lossy())).join(format!("{sid}.jsonl"));
    let dest = projects.join(encode(to));
    fs::create_dir_all(&dest)?;
    fs::copy(&from, dest.join(format!("{sid}.jsonl")))?;
    fs::remove_file(from)
}

#[cfg(test)]
mod tests {
    #[test]
    fn reply_follows_claude_deltas() {
        let mut r = super::Reply::default();
        assert!(!r.feed(r#"{"type":"system"}"#));
        assert!(!r.feed(r#"{"type":"stream_event","event":{"type":"content_block_start"}}"#));
        assert!(r.feed(r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"one "}}}"#));
        assert!(r.feed(r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"two"}}}"#));
        assert_eq!(r.text(), "one two");
        assert!(!r.feed(r#"{"type":"assistant"}"#), "only lines that add text report");
    }
    #[test]
    fn web_use_is_seen() {
        assert!(super::web_in([r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"WebFetch"}]}}"#].into_iter()));
        assert!(!super::web_in([r#"{"type":"system","tools":["WebSearch"]}"#, r#"{"type":"result","usage":{"server_tool_use":{"web_search_requests":0}}}"#].into_iter()));
    }
    #[test]
    fn reads_opencode_events() {
        let out = br#"{"type":"step_start","sessionID":"ses_1","part":{}}
{"type":"text","sessionID":"ses_1","part":{"type":"text","text":"pong"}}
{"type":"step_finish","sessionID":"ses_1","part":{}}"#;
        assert_eq!(super::parse_opencode(out), Ok(("ses_1".to_string(), "pong".to_string())));
        let limit = br#"{"type":"error","sessionID":"ses_2","error":{"type":"provider.free-limit","message":"Free usage limit reached."}}"#;
        assert_eq!(super::parse_opencode(limit), Err("opencode: Free usage limit reached.".to_string()));
    }
    #[test]
    fn ids_cannot_leave_the_folder() {
        assert!(super::valid_id("bfb25168-4f08-45e1-a77b-34ad6887475d"));
        assert!(super::valid_id("ses_e586c9b2effeVYuTI4MQX8h2J1"));
        for bad in ["", "../x", "a/b", "a.jsonl", "a b"] {
            assert!(!super::valid_id(bad), "{bad}");
        }
    }
}
