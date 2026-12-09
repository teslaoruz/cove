//! What Ctrl+K searches besides project names: everything typed in past Claude Code sessions.
//! The index holds the user's own prompts (not the replies), read once per session file and again only when
//! the file changes.
use crate::scan::{self, Project};
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::sync::Mutex;

#[derive(Clone, Debug)]
pub struct Doc {
    pub root: String,
    pub id: String,
    pub mtime: f64,
    pub prompts: Vec<String>,
    lower: String, // all prompts, lowercased, for matching
}

static INDEX: Mutex<Option<HashMap<PathBuf, Doc>>> = Mutex::new(None);
static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None); // when the index was last brought up to date

/// Most text kept per session: enough to find it, without holding whole transcripts.
const KEEP: usize = 40_000;

fn read(path: &PathBuf, root: &str, mtime: f64) -> Doc {
    let mut prompts = vec![];
    let mut kept = 0;
    if let Ok(f) = std::fs::File::open(path) {
        for line in BufReader::new(f).lines().map_while(Result::ok) {
            if kept >= KEEP {
                break;
            }
            if !line.contains("\"type\":\"user\"") {
                continue; // most lines are replies and tool output: skip them before parsing
            }
            if let Some(t) = serde_json::from_str(&line).ok().and_then(|v| scan::user_text(&v)) {
                kept += t.len();
                prompts.push(t);
            }
        }
    }
    let lower = prompts.join("\n").to_lowercase();
    Doc { root: root.to_string(), id: path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(), mtime, prompts, lower }
}

/// Whether the index is over two minutes old (sessions written since then are not in it yet).
pub fn stale() -> bool {
    LAST.lock().unwrap().is_none_or(|t| t.elapsed().as_secs() > 120)
}

/// Bring the index up to date with the session files of `projects` (call off the UI thread).
pub fn refresh(projects: &[Project]) {
    *LAST.lock().unwrap() = Some(std::time::Instant::now());
    let files: Vec<(PathBuf, String, f64)> = projects.iter().flat_map(|p| p.dirs.iter().flat_map(|d| scan::jsonl_files(d)).map(|f| { let m = scan::mtime(&f); (f, p.root.clone(), m) })).collect();
    let old = INDEX.lock().unwrap().take().unwrap_or_default();
    let mut new = HashMap::new();
    for (f, root, m) in files {
        let doc = match old.get(&f) {
            Some(d) if d.mtime == m && d.root == root => d.clone(),
            _ => read(&f, &root, m),
        };
        new.insert(f, doc);
    }
    *INDEX.lock().unwrap() = Some(new);
}

/// Sessions where `q` was typed, newest first: (doc, the prompt around the match).
pub fn sessions(q: &str, n: usize) -> Vec<(Doc, String)> {
    let q = q.trim().to_lowercase();
    if q.chars().count() < 3 {
        return vec![];
    }
    let idx = INDEX.lock().unwrap();
    let mut hits: Vec<&Doc> = idx.iter().flat_map(|m| m.values()).filter(|d| d.lower.contains(&q)).collect();
    hits.sort_by(|a, b| b.mtime.total_cmp(&a.mtime));
    hits.into_iter().take(n).map(|d| (d.clone(), snippet(&d.prompts, &q))).collect()
}

/// The first prompt containing `q` (lowercase), cut to about 90 characters around the match.
fn snippet(prompts: &[String], q: &str) -> String {
    let Some(p) = prompts.iter().find(|p| p.to_lowercase().contains(q)) else { return String::new() };
    let chars: Vec<char> = p.chars().collect();
    let lower: Vec<char> = p.to_lowercase().chars().collect();
    let qc: Vec<char> = q.chars().collect();
    let at = if lower.len() == chars.len() { lower.windows(qc.len()).position(|w| w == qc.as_slice()).unwrap_or(0) } else { 0 };
    let start = at.saturating_sub(30);
    let end = (start + 90).min(chars.len());
    format!("{}{}{}", if start > 0 { "…" } else { "" }, chars[start..end].iter().collect::<String>(), if end < chars.len() { "…" } else { "" })
}

/// How well `name` matches `q` (both lowercase): 0 = not at all; a prefix beats a word start beats inside.
pub fn score(name: &str, q: &str) -> u32 {
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.len() > 1 && !name.contains(q) {
        // "what next" finds "what should I do next": every word, in any order
        return u32::from(words.iter().all(|w| name.contains(w)));
    }
    if q.is_empty() || !name.contains(q) {
        return initials_match(name, q);
    }
    if name.starts_with(q) {
        3
    } else if name.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(q)) {
        2
    } else {
        1
    }
}

/// "dl" finds "deep learning": the query as the words' first letters.
fn initials_match(name: &str, q: &str) -> u32 {
    let ini: String = name.split(|c: char| !c.is_alphanumeric()).filter_map(|w| w.chars().next()).collect();
    u32::from(q.len() >= 2 && ini.starts_with(q))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_rank_prefix_then_word_then_inside() {
        assert_eq!(score("geoai", "geo"), 3);
        assert_eq!(score("deep learning", "lea"), 2);
        assert_eq!(score("mzn.af", "n.a"), 1);
        assert_eq!(score("deep learning", "dl"), 1);
        assert_eq!(score("cove", "xyz"), 0);
        assert_eq!(score("what should i do next?", "what next"), 1);
        assert_eq!(score("what should i do next?", "what later"), 0);
    }
    #[test]
    fn snippet_centres_the_match() {
        let p = vec![format!("{} needle {}", "a".repeat(100), "b".repeat(100))];
        let s = snippet(&p, "needle");
        assert!(s.starts_with('…') && s.ends_with('…') && s.contains("needle"));
    }
}
