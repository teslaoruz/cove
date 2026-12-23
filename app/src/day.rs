//! The page of a day: what was said on it and what the agents did, kept in <config>/days/<date>.json.
//! An agent's run is one line that stays open until there is a result.
use crate::live::Agent;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Said {
    pub text: String,
    pub user: bool,
    pub meta: String, // who answered, with which model, how long it took; "" for a line Cove wrote
    pub at: i64,      // unix seconds, 0 = unknown
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Run {
    pub root: String,
    pub tool: String,
    pub pid: u32,        // 0 until the agent Cove started shows up
    pub session: String,
    pub text: String,    // what it is about
    pub task: String,    // what Cove gave it, word for word: `text` is its short name
    pub note: String,    // what it asks, or what came of it
    pub state: String,   // working | waiting | done
    pub start: i64,
    pub end: i64,        // 0 while open
    pub seen: i64,       // when it was last known to be there
    #[serde(skip)]
    pub idle: i64,       // resting since, 0 = not
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Day {
    pub date: String, // YYYY-MM-DD
    pub chat: String, // the agent session behind the conversation
    pub said: Vec<Said>,
    pub runs: Vec<Run>,
    #[serde(skip)]
    pub busy: std::collections::HashMap<u32, i64>, // agents at work since, not on the page yet
}

/// Work shorter than this is not worth a line; without Bloom, typing in a terminal looks like it. Also how long an
/// agent must rest before its line is closed.
const SHORT: i64 = 9;
/// The same agent going on within this time continues its last line instead of starting another.
const SAME: i64 = 15 * 60;
/// How long a started agent may take to show up.
const LATE: i64 = 120;

fn dir() -> PathBuf {
    crate::settings::config_dir().join("days")
}

impl Day {
    pub fn load(date: &str) -> Option<Day> {
        std::fs::read(dir().join(format!("{date}.json"))).ok().and_then(|b| serde_json::from_slice(&b).ok())
    }

    pub fn save(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(dir())?;
        crate::settings::write_whole(&dir().join(format!("{}.json", self.date)), &serde_json::to_string(self)?)
    }

    /// The latest day before `date` that has a page.
    pub fn before(date: &str) -> Option<String> {
        std::fs::read_dir(dir()).ok()?.flatten()
            .filter_map(|e| e.file_name().to_string_lossy().strip_suffix(".json").map(str::to_string))
            .filter(|d| d.len() == 10 && d.as_str() < date)
            .max()
    }

    /// The agent sessions behind the days' conversations.
    pub fn chats() -> Vec<String> {
        std::fs::read_dir(dir()).into_iter().flatten().flatten().filter_map(|e| Day::load(e.file_name().to_str()?.strip_suffix(".json")?)).map(|d| d.chat).filter(|c| !c.is_empty()).collect()
    }

    /// The page of the next day: runs that are still open go on there.
    pub fn next(&mut self, date: &str) -> Day {
        let (open, done) = std::mem::take(&mut self.runs).into_iter().partition(|r| r.end == 0);
        self.runs = done;
        Day { date: date.into(), runs: open, busy: std::mem::take(&mut self.busy), ..Day::default() }
    }

    /// Cove gave an agent a task: its line starts now. `pid` 0 = the agent is still starting.
    pub fn begin(&mut self, now: i64, root: &str, tool: &str, pid: u32, text: &str, task: &str) {
        let new = Run { root: root.into(), tool: tool.into(), pid, text: text.into(), task: task.into(), state: "working".into(), start: now, seen: now, ..Run::default() };
        match self.runs.iter_mut().find(|r| pid != 0 && r.end == 0 && r.pid == pid) {
            Some(r) => { r.text = new.text; r.task = new.task; r.note.clear(); r.state = new.state; }
            None => self.runs.push(new),
        }
    }

    /// Take in the agents there are now. `about` tells what an agent was last asked, `asks` what it wants to know.
    /// Returns whether anything changed, and the starts of the runs that just ended (each with its project).
    pub fn track(&mut self, now: i64, agents: &[Agent], about: impl Fn(&Agent) -> String, asks: impl Fn(&Agent) -> String) -> (bool, Vec<(i64, String)>) {
        let before = self.runs.clone();
        let live: Vec<&Agent> = agents.iter().filter(|a| a.window.is_some() || a.term.is_some()).collect();
        let mut ended = vec![];
        for a in &live {
            let same = |r: &Run| r.root == a.root && r.tool == a.tool && (r.pid == a.pid || (!r.session.is_empty() && r.session == a.session));
            let mut at = self.runs.iter().rposition(|r| same(r) && r.end == 0)
                .or_else(|| self.runs.iter().rposition(|r| r.end == 0 && r.pid == 0 && r.root == a.root && r.tool == a.tool));
            if !matches!(a.state.as_str(), "working" | "waiting") {
                self.busy.remove(&a.pid);
                let Some(r) = at.map(|i| &mut self.runs[i]) else { continue };
                if r.pid == 0 { (r.pid, r.session) = (a.pid, a.session.clone()); } // up, and about to read its task
                r.seen = now;
                if r.idle == 0 { r.idle = now; }
                // one that was just given work may still look at rest for a moment
                if now - r.idle >= SHORT && now - r.start >= 2 * SHORT {
                    (r.end, r.state) = (r.idle.max(r.start), "done".into());
                    r.note.clear();
                    ended.push((r.start, r.root.clone()));
                }
                continue;
            }
            let since = *self.busy.entry(a.pid).or_insert(now);
            if at.is_none() {
                at = self.runs.iter().rposition(|r| same(r) && now - r.end <= SAME);
                if at.is_none() && a.state == "working" && now - since < SHORT { continue; }
                let text = about(a);
                match at.map(|i| &mut self.runs[i]) {
                    Some(r) => { if !text.is_empty() && text != r.task { r.text = text; } }
                    None => {
                        self.runs.push(Run { root: a.root.clone(), tool: a.tool.clone(), text, start: since, ..Run::default() });
                        at = Some(self.runs.len() - 1);
                    }
                }
            }
            let r = &mut self.runs[at.unwrap()];
            (r.pid, r.session, r.seen, r.idle, r.end) = (a.pid, a.session.clone(), now, 0, 0);
            if a.state == "waiting" { if r.state != "waiting" || r.note.is_empty() { r.note = asks(a); } } else { r.note.clear(); }
            r.state = a.state.clone();
        }
        self.busy.retain(|pid, _| live.iter().any(|a| a.pid == *pid));
        for r in self.runs.iter_mut().filter(|r| r.end == 0) {
            let gone = if r.pid == 0 { now - r.start > LATE } else { !live.iter().any(|a| a.pid == r.pid) };
            if !gone { continue; }
            r.end = if now - r.seen > 60 { r.seen } else { now }.max(r.start); // it may have gone while Cove was closed
            r.state = "done".into();
            r.note = if r.pid == 0 { "It did not start. Is the terminal open?".into() } else { String::new() };
            if r.pid != 0 { ended.push((r.start, r.root.clone())); }
        }
        (still(&before) != still(&self.runs), ended)
    }

    /// The page without what moves at every look, to tell whether it changed.
    pub fn core(&self) -> Day {
        Day { runs: still(&self.runs), busy: Default::default(), ..self.clone() }
    }
}

fn still(v: &[Run]) -> Vec<Run> {
    v.iter().map(|r| Run { seen: 0, idle: 0, ..r.clone() }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn a(pid: u32, state: &str) -> Agent {
        Agent { root: "/p/x".into(), tool: "claude".into(), pid, state: state.into(), session: format!("s{pid}"), window: Some("w".into()), ..Agent::default() }
    }
    fn step(d: &mut Day, now: i64, v: &[Agent]) -> usize {
        d.track(now, v, |_| "fix it".into(), |_| "Which one?".into()).1.len()
    }
    #[test]
    fn a_run_stays_open_until_it_rests() {
        let mut d = Day::default();
        step(&mut d, 100, &[a(1, "working")]);
        assert!(d.runs.is_empty(), "a moment of work is no line");
        step(&mut d, 110, &[a(1, "working")]);
        assert_eq!((d.runs[0].start, d.runs[0].end, d.runs[0].text.as_str()), (100, 0, "fix it"));
        step(&mut d, 200, &[a(1, "waiting")]);
        assert_eq!((d.runs[0].state.as_str(), d.runs[0].note.as_str()), ("waiting", "Which one?"));
        step(&mut d, 210, &[a(1, "working")]);
        assert_eq!(d.runs[0].note, "");
        assert_eq!(step(&mut d, 300, &[a(1, "idle")]), 0);
        assert_eq!(step(&mut d, 310, &[a(1, "idle")]), 1);
        assert_eq!((d.runs[0].end, d.runs[0].state.as_str()), (300, "done"));
        // asked again soon: the same line goes on, later on it is a new one
        step(&mut d, 400, &[a(1, "working")]);
        assert_eq!((d.runs.len(), d.runs[0].start, d.runs[0].end), (1, 100, 0));
        step(&mut d, 405, &[]);
        assert_eq!(d.runs[0].end, 405);
        step(&mut d, 5000, &[a(1, "working")]);
        step(&mut d, 5010, &[a(1, "working")]);
        assert_eq!(d.runs.len(), 2);
    }
    #[test]
    fn a_task_from_cove_is_a_line_at_once() {
        let mut d = Day::default();
        d.begin(100, "/p/x", "claude", 0, "Lab 3", "Help me finish lab 3");
        step(&mut d, 105, &[]);
        assert_eq!(d.runs[0].end, 0);
        step(&mut d, 110, &[a(7, "idle")]); // up, not yet reading
        step(&mut d, 115, &[a(7, "working")]);
        assert_eq!((d.runs.len(), d.runs[0].pid, d.runs[0].text.as_str()), (1, 7, "Lab 3"));
        d.begin(300, "/p/y", "claude", 0, "Never", "x");
        step(&mut d, 500, &[a(7, "working")]);
        assert!(d.runs[1].end > 0 && d.runs[1].note.contains("did not start"));
    }
    #[test]
    fn open_runs_go_on_the_next_day() {
        let mut d = Day { date: "2026-12-22".into(), ..Day::default() };
        d.begin(100, "/p/x", "claude", 1, "a", "a");
        d.begin(100, "/p/y", "claude", 2, "b", "b");
        d.runs[0].end = 200;
        let n = d.next("2026-12-23");
        assert_eq!((d.runs.len(), n.runs.len(), n.runs[0].text.as_str(), n.date.as_str()), (1, 1, "b", "2026-12-23"));
    }
}
