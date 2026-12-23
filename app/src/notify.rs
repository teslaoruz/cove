//! Desktop notifications when a coding agent finishes or needs you.
use std::collections::HashMap;
use std::process::Stdio;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Finished,
    NeedsYou,
}

/// How long an agent must have worked before its stop is news, and how long it must stay idle to count as
/// stopped. Without Bloom the state comes from CPU use, which flickers; these keep that quiet.
const WORK_S: f64 = 30.0;
const IDLE_S: f64 = 9.0;

#[derive(Default)]
struct Track {
    state: String,
    seen: f64,             // time of the last poll
    work: f64,             // seconds of work in the current stretch
    idle_since: Option<f64>,
}

/// Turns the agent list of each poll into events.
#[derive(Default)]
pub struct Tracker {
    by_pid: HashMap<u32, Track>,
}

impl Tracker {
    /// `agents` as (pid, state) at time `now` (seconds). Returns the agents that just finished or need you.
    pub fn update(&mut self, now: f64, agents: &[(u32, &str)]) -> Vec<(u32, Event)> {
        let mut out = vec![];
        self.by_pid.retain(|pid, _| agents.iter().any(|a| a.0 == *pid)); // gone: closed, not finished
        for &(pid, state) in agents {
            let new = !self.by_pid.contains_key(&pid);
            let t = self.by_pid.entry(pid).or_default();
            let dt = if new { 0.0 } else { (now - t.seen).max(0.0) };
            match state {
                "working" => {
                    if t.state == "working" || t.idle_since.is_some() { t.work += dt; }
                    t.idle_since = None;
                }
                "waiting" => {
                    if !new && t.state != "waiting" { out.push((pid, Event::NeedsYou)); }
                    t.work = 0.0;
                    t.idle_since = None;
                }
                _ => {
                    let since = *t.idle_since.get_or_insert(now);
                    if now - since >= IDLE_S {
                        if t.work >= WORK_S { out.push((pid, Event::Finished)); }
                        t.work = 0.0;
                    }
                }
            }
            t.state = state.to_string();
            t.seen = now;
        }
        out
    }
}

/// Show a notification. `click` runs (on a background thread) if the user clicks it, where the desktop
/// reports clicks (Linux).
pub fn send(title: &str, body: &str, click: impl FnOnce() + Send + 'static) {
    let (title, body) = (title.to_string(), body.to_string());
    std::thread::spawn(move || {
        if cfg!(windows) {
            // a toast through Windows PowerShell; it shows under PowerShell's name, which needs no registration
            let q = |s: &str| s.replace('\'', "''");
            let ps = format!(
                "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null; \
                 $x = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); \
                 $t = $x.GetElementsByTagName('text'); $t.Item(0).AppendChild($x.CreateTextNode('{}')) | Out-Null; $t.Item(1).AppendChild($x.CreateTextNode('{}')) | Out-Null; \
                 [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}}\\WindowsPowerShell\\v1.0\\powershell.exe').Show([Windows.UI.Notifications.ToastNotification]::new($x))",
                q(&title),
                q(&body)
            );
            let _ = crate::platform::bg("powershell").args(["-NoProfile", "-Command", &ps]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
        } else if cfg!(target_os = "macos") {
            let q = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
            let _ = crate::platform::bg("osascript").args(["-e", &format!("display notification \"{}\" with title \"{}\"", q(&body), q(&title))]).status();
        } else {
            // -A waits for the notification to close and prints the action picked
            let ch = crate::platform::bg("notify-send")
                .args(["-a", "Cove", "-i", "cove", "-A", "open=Show", "--", &title, &body])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn();
            let Ok(mut ch) = ch else { return };
            // it runs until the notification is clicked or closed, which some desktops never report: ten minutes at most
            for _ in 0..1200 {
                if !matches!(ch.try_wait(), Ok(None)) { break; }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            let _ = ch.kill();
            if ch.wait_with_output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "open") {
                click();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn long_work_then_rest_is_finished_once() {
        let mut t = Tracker::default();
        let mut ev = vec![];
        for s in 0..8 { ev.extend(t.update(s as f64 * 5.0, &[(1, "working")])); } // 35 s of work
        ev.extend(t.update(40.0, &[(1, "idle")]));
        assert!(ev.is_empty(), "one idle poll is not a stop");
        ev.extend(t.update(45.0, &[(1, "working")])); // CPU blip: still the same stretch
        ev.extend(t.update(50.0, &[(1, "idle")]));
        ev.extend(t.update(55.0, &[(1, "idle")]));
        ev.extend(t.update(60.0, &[(1, "idle")]));
        ev.extend(t.update(65.0, &[(1, "idle")]));
        assert_eq!(ev, vec![(1, Event::Finished)]);
    }
    #[test]
    fn short_work_and_new_agents_are_quiet() {
        let mut t = Tracker::default();
        assert!(t.update(0.0, &[(1, "waiting"), (2, "idle")]).is_empty()); // already waiting when first seen
        assert!(t.update(5.0, &[(2, "working")]).is_empty());
        assert!(t.update(10.0, &[(2, "idle")]).is_empty());
        assert!(t.update(20.0, &[(2, "idle")]).is_empty()); // 5 s of work is not news
        assert_eq!(t.update(25.0, &[(2, "waiting")]), vec![(2, Event::NeedsYou)]);
    }
}
