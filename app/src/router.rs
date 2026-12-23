//! Requests plain enough to carry out at once ("open lexika", "new project called x"). The rest goes to the assistant.
use crate::scan::Project;

#[derive(Debug, PartialEq)]
pub enum Order {
    Open,
    Run,
    Continue,
}

fn alnum(s: &str) -> String {
    s.to_lowercase().chars().filter(|c| c.is_ascii_alphanumeric()).collect()
}

/// Similarity 0..1 (1 - normalised Levenshtein distance).
fn ratio(a: &str, b: &str) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + usize::from(a[i - 1] != b[j - 1]));
        }
        prev = cur;
    }
    1.0 - prev[b.len()] as f64 / a.len().max(b.len()) as f64
}

/// Fuzzy-find a project name in a possibly mis-heard request: "goai" -> geoai.
pub fn find_project(text: &str, projects: &[Project]) -> Option<usize> {
    let toks: Vec<String> = text.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty()).map(String::from).collect();
    let mut grams = vec![];
    for n in 1..=3 {
        for w in toks.windows(n) {
            grams.push(w.concat());
        }
    }
    let mut best = (None, 0.0);
    for (i, p) in projects.iter().enumerate() {
        let base = std::path::Path::new(&p.root).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut aliases = vec![alnum(&base)];
        aliases.extend(base.to_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| w.len() >= 4).map(String::from));
        for al in &aliases {
            for g in grams.iter().filter(|g| g.len() >= 3) {
                let r = ratio(al, g);
                if r > best.1 {
                    best = (Some(i), r);
                }
            }
        }
    }
    if best.1 >= 0.8 { best.0 } else { None }
}

const KINDS: &[&str] = &["project", "app", "website", "tool", "bot", "game"];

fn is_new(t: &str) -> bool {
    let w: Vec<&str> = t.split_whitespace().collect();
    // "new app" anywhere, or an order that makes one: "build me a website", but not "make the app faster"
    w.windows(2).any(|p| p[0] == "new" && KINDS.contains(&p[1]))
        || w.iter().take(4).position(|x| ["start", "create", "make", "build"].contains(x)).is_some_and(|i| {
            let r = &w[i + 1..w.len().min(i + 6)];
            r.iter().position(|y| ["a", "an"].contains(y)).is_some_and(|a| r[a..].iter().any(|y| KINDS.contains(y)))
        })
}

/// "start a new project called x": the name, "" when none was given. Naming a project that exists is not that,
/// unless the sentence says "new".
pub fn new_project(text: &str, projects: &[Project]) -> Option<String> {
    let t = text.to_lowercase();
    if !is_new(&t) || (!t.contains("new ") && find_project(text, projects).is_some()) {
        return None;
    }
    let w: Vec<&str> = text.split_whitespace().collect();
    Some(w.iter().position(|x| ["called", "named"].contains(&x.to_lowercase().as_str())).and_then(|i| w.get(i + 1)).map(|s| s.to_string()).unwrap_or_default())
}

/// A short order that needs no assistant ("open lexika", "run the geoai app"): (project, what to do).
pub fn order(text: &str, projects: &[Project]) -> Option<(usize, Order)> {
    let t = text.to_lowercase();
    let w: Vec<&str> = t.split(|c: char| !c.is_alphanumeric()).filter(|x| !x.is_empty()).collect();
    if w.len() > 5 {
        return None;
    }
    let o = match *w.first()? {
        "open" | "switch" | "show" => Order::Open,
        "go" if w.get(1) == Some(&"to") => Order::Open,
        "run" | "launch" | "start" | "serve" => Order::Run,
        "continue" | "resume" => Order::Continue,
        _ => return None,
    };
    let i = find_project(text, projects)?;
    // words left over beyond the project's name say what else is wanted: that is for the assistant
    let known = alnum(&std::path::Path::new(&projects[i].root).file_name().unwrap_or_default().to_string_lossy());
    let extra = w[1..].iter().filter(|x| !["the", "my", "to", "project", "app", "please", "session", "terminal", "on", "with", "working"].contains(x) && !known.contains(&alnum(x)) && ratio(&alnum(x), &known) < 0.7).count();
    (extra == 0).then_some((i, o))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn p(root: &str) -> Project {
        Project { root: root.into(), name: String::new(), collection: String::new(), dirs: vec![], recs: vec![], sessions: 0, last: 0.0 }
    }
    #[test]
    fn orders() {
        let ps = vec![p("/data/Projects/geoai"), p("/data/Projects/trading-bot")];
        assert_eq!(order("run goai", &ps), Some((0, Order::Run)));
        assert_eq!(order("start the trading bot", &ps), Some((1, Order::Run)));
        assert_eq!(order("Open geoai.", &ps), Some((0, Order::Open)));
        assert_eq!(order("continue working on geoai", &ps), Some((0, Order::Continue)));
        for t in ["open geoai in the editor", "progress on geoai", "how does this compare to geoai?", "start fixing the login in geoai", "open the door"] {
            assert_eq!(order(t, &ps), None, "{t}");
        }
    }
    #[test]
    fn new_projects() {
        let ps = vec![p("/data/Projects/geoai"), p("/data/Projects/trading-bot")];
        assert_eq!(new_project("start a new project called birdwatch", &ps).as_deref(), Some("birdwatch"));
        assert_eq!(new_project("build me a small website", &ps).as_deref(), Some(""));
        for t in ["start the trading bot", "make the app faster", "what can I do to build a better tool"] {
            assert_eq!(new_project(t, &ps), None, "{t}");
        }
    }
}
