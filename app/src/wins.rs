//! The agent windows that were open, kept on disk, so a restart (or a window closed by mistake) loses nothing.
use crate::live::Agent;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Win {
    pub root: String,
    pub cwd: String, // where the agent runs: a session resumes only from its own folder
    pub tool: String,
    pub id: String,  // the session, "" when the agent does not tell
    pub pid: u32,
    pub closed: f64, // unix seconds, 0 while open
    pub lost: bool,  // it went away while Cove was not there to see it: a shutdown, usually
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wins {
    pub beat: f64, // when the list was last known to be right
    pub list: Vec<Win>,
}

const KEEP: f64 = 14.0 * 86400.0;
/// Windows that closed within this many seconds of each other were open together.
const TOGETHER: f64 = 90.0;

fn file() -> std::path::PathBuf {
    crate::settings::config_dir().join("windows.json")
}

impl Wins {
    pub fn load() -> Wins {
        let mut w: Wins = std::fs::read_to_string(file()).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        for x in &mut w.list { x.pid = 0; } // process ids mean nothing after a restart: match by session
        w
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(crate::settings::config_dir());
        if let Err(e) = crate::settings::write_whole(&file(), &serde_json::to_string(self).unwrap_or_default()) { eprintln!("open windows not saved: {e}"); }
    }

    /// Take in the agents running now; true when a window opened, closed or changed its session.
    pub fn update(&mut self, now: f64, agents: &[Agent]) -> bool {
        let before = self.list.clone();
        let live: Vec<&Agent> = agents.iter().filter(|a| a.window.is_some() || a.term.is_some()).collect();
        for a in &live {
            let new = Win { root: a.root.clone(), cwd: a.cwd.clone(), tool: a.tool.clone(), id: a.session.clone(), pid: a.pid, closed: 0.0, lost: false };
            let same = |w: &Win| w.pid == a.pid || (w.tool == a.tool && w.cwd == a.cwd && w.id == a.session && (!w.id.is_empty() || w.closed > 0.0 || w.pid == 0));
            // the same process with another session (/clear, /resume) is still the same window
            match self.list.iter().position(|w| w.pid == a.pid).or_else(|| self.list.iter().position(same)) {
                Some(i) => self.list[i] = new,
                None => self.list.push(new),
            }
        }
        let beat = self.beat;
        for w in self.list.iter_mut().filter(|w| w.closed == 0.0 && !live.iter().any(|a| a.pid == w.pid)) {
            w.lost = w.pid == 0; // open when Cove last ran, gone now
            w.closed = if w.lost && beat > 0.0 { beat } else { now };
        }
        self.list.retain(|w| w.closed == 0.0 || now - w.closed < KEEP);
        self.beat = now;
        self.list != before
    }

    /// Closed windows, latest first.
    pub fn closed(&self) -> Vec<Win> {
        let mut v: Vec<Win> = self.list.iter().filter(|w| w.closed > 0.0).cloned().collect();
        v.sort_by(|a, b| b.closed.total_cmp(&a.closed));
        v
    }

    /// The closed windows that were last open together.
    pub fn last(&self) -> Vec<Win> {
        let v = self.closed();
        let t = v.first().map_or(0.0, |w| w.closed);
        v.into_iter().filter(|w| t - w.closed <= TOGETHER).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn a(pid: u32, id: &str) -> Agent {
        Agent { root: format!("/p{id}"), cwd: format!("/p{id}"), tool: "claude".into(), pid, session: id.into(), window: Some("w".into()), ..Agent::default() }
    }
    fn ids(v: Vec<Win>) -> Vec<String> {
        v.into_iter().map(|w| w.id).collect()
    }
    #[test]
    fn windows_open_at_shutdown_come_back_together() {
        let mut w = Wins::default();
        assert!(w.update(1000.0, &[a(1, "x"), a(2, "y"), a(3, "z")]));
        assert!(w.update(2000.0, &[a(1, "x"), a(2, "y")])); // z closed by hand
        assert!(!w.update(9000.0, &[a(1, "x"), a(2, "y")]));
        for x in &mut w.list { x.pid = 0; } // restart
        assert!(w.update(50_000.0, &[a(1, "other")]));
        let mut last = ids(w.last());
        last.sort();
        assert_eq!(last, ["x", "y"]);
        assert!(w.last().iter().all(|x| x.lost));
        assert_eq!(ids(w.closed())[2], "z");
        w.update(50_100.0, &[a(1, "other"), a(8, "x")]); // reopened
        assert_eq!(ids(w.last()), ["y"]);
    }
    #[test]
    fn a_new_session_in_the_same_window_is_not_a_closed_one() {
        let mut w = Wins::default();
        w.update(1.0, &[a(1, "x")]);
        w.update(2.0, &[a(1, "y")]);
        assert!(w.closed().is_empty() && w.list.len() == 1);
    }
}
