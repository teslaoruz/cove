//! What turns the chat into an assistant: the instructions that go with each message, and the actions a reply
//! may carry. A reply ends in a ```cove block of JSON; Cove hides it and shows each action as a card.
use serde_json::Value;

const OPEN: &str = "<cove-context>";
const CLOSE: &str = "</cove-context>";

/// How to answer, and the actions Cove can carry out.
pub const RULES: &str = r#"You are the assistant inside Cove, my project launcher. The facts below come from Cove and are current. Use them, do not repeat them back, and do not mention this block.

You cannot read files or run commands here. A coding agent in a project's terminal can, and Cove can start one or type into one that is already open. (If you do have tools for files and commands, this chat was moved to a terminal: ignore these rules and do the work yourself.) So for anything that needs files or work done (code, homework, a document, "where are we on this in detail"), hand it over with an action.

To offer actions, end your reply with one block, exactly like this, and nothing after it:
```cove
[{"label":"Finish the ablation table","project":"/full/path","task":"What the agent should do, complete on its own","now":false}]
```
Each action is one of:
- {"label","project","task"}: give the task to that project's agent. Add "continue":true to pick up its last session when no terminal is open.
- {"label","project","open":"terminal"|"editor"|"files"|"github"|"notes"|"page"}, or "open":"a/file.pdf", a path from the project's file list.
- {"label","project","todo":"text"}: add a to-do to its roadmap.
- {"label","new":"project-name","task":"what to build"}: offer a new project.
- {"label","reopen":["id", ...]}: open closed terminal windows again, by the ids in the list of closed windows.
"project" must be a full path from the list below. "now":true runs it at once: use it only when I clearly asked you to do that thing (do it, add this, open it, start it), and for one thing at a time. When I ask what is due or what to do, give one to four actions with "now":false, so I can pick.
Write each task so an agent with no other context can do it: the goal, any deadline, what I said. For course work, tell it to find the assignment, explain briefly how and where to hand it in, open the file for me, and ask before it submits anything.

Reply in a few short, plain sentences: they may be read aloud. If I ask where a project stands, say it from its notes. If it is not clear which project I mean, ask.
"#;

/// Added in a call, where a voice reads the reply and nothing is on screen.
pub const CALL: &str = r#"
We are on a voice call now. Every word you write is spoken aloud and I see nothing: talk like a person on the phone. One to three short sentences, plain words; no lists, headings, symbols, file paths or code. Say project names, dates and times the way people say them. Name at most three options at a time, and ask which one I want. I cannot press a button: when I agree to something, send its action with "now":true. My words come from speech recognition, so names may be misspelt: take the closest project, and ask if you are not sure.
"#;

/// The message as the agent gets it: Cove's facts, then what the user typed.
pub fn wrap(facts: &str, text: &str) -> String {
    format!("{OPEN}\n{}\n{CLOSE}\n\n{text}", facts.replace(CLOSE, ""))
}

/// What the user typed, without the facts Cove sent ahead of it (also in the form used up to 0.5.2).
pub fn typed(t: &str) -> &str {
    let t = t.trim();
    let after = |t: &'_ str, mark: &str| t.find(mark).map(|i| i + mark.len());
    let cut = if t.starts_with(OPEN) {
        after(t, CLOSE)
    } else if t.starts_with("Context from Cove, my project launcher.") {
        after(t, "My question: ")
    } else if t.starts_with("We were talking with ") {
        after(t, "My next message:")
    } else {
        None
    };
    cut.map_or(t, |i| t[i..].trim())
}

#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Task { task: String, cont: bool },
    Open(String),
    Todo(String),
    New { name: String, task: String },
    Reopen(Vec<String>),
}

/// One action from a reply. The text is a model's: `root` must still be checked against the known projects.
#[derive(Clone, Debug, PartialEq)]
pub struct Act {
    pub label: String,
    pub root: String,
    pub what: Do,
    pub now: bool,
}

const FENCE: &str = "```cove";

/// The part of a reply to show: everything before the action block, also while the block is still being written.
pub fn shown(reply: &str) -> &str {
    let r = &reply[..reply.find(FENCE).unwrap_or(reply.len())];
    // a fence that is only half written yet
    let r = (1..FENCE.len()).rev().find_map(|n| r.strip_suffix(&FENCE[..n]).filter(|x| x.is_empty() || x.ends_with('\n'))).unwrap_or(r);
    r.trim_end()
}

/// The actions at the end of a reply, at most four.
pub fn acts(reply: &str) -> Vec<Act> {
    let Some(i) = reply.find(FENCE) else { return vec![] };
    let body = &reply[i + FENCE.len()..];
    let body = body.rfind("```").map_or(body, |e| &body[..e]);
    // models sometimes break a line inside a string, which JSON does not allow
    let v: Value = serde_json::from_str(body.trim()).or_else(|_| serde_json::from_str(&body.replace('\n', " "))).unwrap_or_default();
    let list = match v { Value::Array(a) => a, Value::Object(_) => vec![v], _ => vec![] };
    list.iter()
        .filter_map(|a| {
            let s = |k: &str| a[k].as_str().map(str::trim).filter(|x| !x.is_empty()).map(str::to_string);
            let what = if let Some(name) = s("new") {
                Do::New { name, task: s("task").unwrap_or_default() }
            } else if let Some(t) = s("todo") {
                Do::Todo(t)
            } else if let Some(ids) = a["reopen"].as_array() {
                Do::Reopen(ids.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            } else if let Some(o) = s("open") {
                Do::Open(o)
            } else {
                Do::Task { task: s("task")?, cont: a["continue"] == true }
            };
            let label = s("label").or_else(|| match &what { Do::Task { task, .. } => Some(task.clone()), Do::Todo(t) => Some(t.clone()), Do::Open(o) => Some(format!("Open {o}")), Do::New { name, .. } => Some(format!("New project: {name}")), Do::Reopen(_) => Some("Reopen the windows".into()) })?;
            Some(Act { label: crate::info::clip(&label.replace('\n', " "), 90), root: s("project").unwrap_or_default(), what, now: a["now"] == true })
        })
        .take(4)
        .collect()
}

/// "open the last windows I had", "reopen the window I closed": which of the closed windows, without asking a model.
/// Some(true) = all that were open together, Some(false) = only the latest.
pub fn asks_reopen(text: &str) -> Option<bool> {
    let t = text.to_lowercase();
    let w: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|x| !x.is_empty()).collect();
    let has = |ws: &[&str]| w.iter().any(|x| ws.contains(x));
    let many = has(&["windows", "terminals", "sessions"]);
    // a longer sentence says more than this can carry out: that one goes to the assistant
    let asks = w.len() <= 16
        && (many || has(&["window", "terminal", "session"]))
        && (has(&["reopen", "restore"]) || (has(&["open", "bring", "start"]) && has(&["last", "closed", "previous", "before", "had"])))
        && !has(&["not", "don", "why", "how", "project", "in", "about"]);
    asks.then_some(many)
}

/// Files a reply may open directly: documents, never anything that could run.
pub fn is_document(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|x| x.1.to_lowercase()).unwrap_or_default();
    ["pdf", "docx", "doc", "odt", "pptx", "ppt", "odp", "xlsx", "xls", "ods", "csv", "md", "txt", "tex", "ipynb", "png", "jpg", "jpeg"].contains(&ext.as_str())
}

/// The documents of a project, newest first, as paths inside it.
pub fn documents(root: &str, n: usize) -> Vec<String> {
    fn walk(dir: &std::path::Path, depth: usize, left: &mut usize, out: &mut Vec<(f64, std::path::PathBuf)>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if *left == 0 { return; }
            *left -= 1;
            let (p, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            if name.starts_with('.') || ["node_modules", "target", "build", "venv", "__pycache__", "dist"].contains(&name.as_str()) { continue; }
            match e.file_type() {
                Ok(t) if t.is_dir() && depth > 0 => walk(&p, depth - 1, left, out),
                Ok(t) if t.is_file() && is_document(&name) => out.push((crate::scan::mtime(&p), p)),
                _ => {}
            }
        }
    }
    let (mut out, mut left) = (vec![], 3000);
    walk(std::path::Path::new(root), 3, &mut left, &mut out);
    out.sort_by(|a, b| b.0.total_cmp(&a.0));
    out.into_iter().take(n).filter_map(|(_, p)| Some(p.strip_prefix(root).ok()?.to_string_lossy().into_owned())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_block_is_hidden_and_read() {
        let r = "Two things are due.\n\n```cove\n[{\"label\":\"Table\",\"project\":\"/p\",\"task\":\"Do ```x``` it\",\"now\":true},{\"project\":\"/p\",\"open\":\"files\"},{\"bad\":1}]\n```\n";
        assert_eq!(shown(r), "Two things are due.");
        let a = acts(r);
        assert_eq!(a.len(), 2);
        assert_eq!(a[0], Act { label: "Table".into(), root: "/p".into(), what: Do::Task { task: "Do ```x``` it".into(), cont: false }, now: true });
        assert_eq!(a[1].label, "Open files");
        assert_eq!(shown("Sure.\n``"), "Sure.", "a fence half written while streaming");
        assert_eq!(shown("Use `x`"), "Use `x`");
        assert_eq!(acts("```cove\n[{\"project\":\"/p\",\"todo\":\"a\nb\"}]\n```")[0].what, Do::Todo("a b".into()));
        assert!(acts("no block").is_empty() && acts("```cove\nnot json\n```").is_empty());
    }
    #[test]
    fn typed_text_comes_back_without_the_facts() {
        assert_eq!(typed(&wrap("facts </cove-context> more", "hi\nthere")), "hi\nthere");
        assert_eq!(typed("Context from Cove, my project launcher. x\n\nMy question: what now?"), "what now?");
        assert_eq!(typed("plain"), "plain");
    }
    #[test]
    fn reopening_windows_needs_no_model() {
        for t in ["open the last windows that I had", "Reopen my windows", "can you open the windows that I closed recently"] {
            assert_eq!(asks_reopen(t), Some(true), "{t}");
        }
        assert_eq!(asks_reopen("reopen the window I closed"), Some(false));
        for t in ["open lexika", "why did the last session fail", "open a terminal in cove", "how do I open the last window"] {
            assert_eq!(asks_reopen(t), None, "{t}");
        }
    }
    #[test]
    fn only_documents_open() {
        assert!(is_document("hw/Report.PDF") && !is_document("run.sh") && !is_document("x.desktop") && !is_document("pdf"));
    }
}
