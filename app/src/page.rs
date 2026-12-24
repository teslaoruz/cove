//! What stands on today's page: the desk (cards with what is due, open, not pushed), then the day's entries by time.
//! Built whole each time; only what changed is drawn again.
use crate::day::{Run, Said};
use crate::{assist, day_tag, info, launch, md, model, plural, safe_url, ss, when, Block, Entry, Line, State};
use slint::Model;
use std::path::PathBuf;

/// One entry, before it becomes the UI's `Entry`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct E {
    pub time: String,
    pub tone: &'static str,
    pub text: String,
    pub sub: String,
    pub note: String,
    pub me: bool,
    pub busy: bool,
    pub md: bool, // `text` is markdown
    pub lines: Vec<Line>,
    pub act: &'static str,
    pub key: i32,
    pub meta: String,
}

/// What a row on the desk is about.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Due { i: usize, text: String, when: String },
    Ask(String),
    Url(String),
    Todo { file: PathBuf, raw: String, of: Option<(usize, String)> }, // of: project and the to-do's words
    Look(usize),
    Window(usize),
    Reopen,
    Nothing,
}

pub const ROWS: i32 = 1_000_000;
pub const RUNS: i32 = 2_000_000;

pub fn clock(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0).map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string()).unwrap_or_default()
}

/// How long something has gone on, in words.
fn span(secs: i64) -> String {
    match secs / 60 {
        0 => String::new(),
        m @ 1..=59 => plural(m as usize, "minute"),
        m => format!("{} h {:02} min", m / 60, m % 60),
    }
}

/// What came of a run, from the state of the project's repository.
pub fn result(g: Option<&info::Git>) -> String {
    let Some(g) = g else { return String::new() };
    let mut v = vec![];
    if g.changed > 0 { v.push(format!("{} changed", plural(g.changed, "file"))); }
    if g.ahead > 0 { v.push(plural(g.ahead, "commit")); }
    if v.is_empty() { "Nothing left to commit or push".into() } else { format!("{}, not pushed yet", v.join(" and ")) }
}

fn line(rows: &mut Vec<Row>, text: &str, sub: &str, act: &str, row: Row) -> Line {
    rows.push(row);
    let tick = matches!(rows.last(), Some(Row::Todo { .. }));
    Line { key: ROWS + rows.len() as i32 - 1, text: ss(text), sub: ss(sub), act: ss(act), tick, ..Line::default() }
}

/// A card on today's desk. `kind` picks its icon and colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub kind: &'static str,
    pub title: String,
    pub lines: Vec<Line>,
}

/// Every desk action-card kind, with the label shown in the arrange editor, in natural order.
pub const CARD_KINDS: &[(&str, &str)] = &[
    ("agents", "Agents"), ("soon", "Coming up"), ("todo", "To do"),
    ("git", "Not pushed"), ("mail", "Unread mail"), ("notices", "Notifications"),
    ("windows", "Your last windows"),
];

/// Today's desk: only facts from notes, git, the calendar and this computer, so it costs no quota.
pub fn desk(st: &mut State) -> Vec<Card> {
    let today = chrono::Local::now().date_naive();
    let mut rows = vec![];
    let mut out = vec![];
    let mut card = |kind: &'static str, title: &str, lines: Vec<Line>| if !lines.is_empty() { out.push(Card { kind, title: title.into(), lines }) };
    let start = |st: &State, i: usize, text: &str| {
        let on = st.day.runs.iter().any(|r| r.end == 0 && r.root == st.projects[i].root && r.text == text);
        if on { "Go to it" } else { "Start" }
    };
    // what was open before the computer went off
    let lost: Vec<String> = st.wins.last().iter().filter(|w| w.lost).map(|w| launch::window_title(&w.root)).collect();
    if !lost.is_empty() {
        let names = match lost.len() { 1..=4 => lost.join(", "), n => format!("{} and {} more", lost[..3].join(", "), n - 3) };
        let l = line(&mut rows, &names, "Open when the computer went off", "Reopen", Row::Reopen);
        card("windows", "Your last windows", vec![Line { primary: true, other: ss("Not now"), ..l }]);
    }
    // open agents, those that need an answer first
    let mut seen = std::collections::HashSet::new();
    let open: Vec<(usize, String, String)> = st.agents.iter().filter(|a| a.window.is_some() || a.term.is_some()).filter_map(|a| Some((st.find(&a.root)?, a.tool.clone(), a.state.clone()))).filter(|a| seen.insert(a.0)).collect();
    let lines = open.into_iter().take(5).map(|(i, tool, state)| {
        let (tag, tone) = match state.as_str() { "waiting" => ("Needs you", "need"), "working" => ("Working", "work"), _ => ("Your turn", "") };
        let l = line(&mut rows, &st.projects[i].name.clone(), launch::label(&tool), if state == "waiting" { "Answer" } else { "Go to it" }, Row::Window(i));
        Line { tag: ss(tag), tone: ss(tone), primary: state == "waiting", tile: st.tile(i), ..l }
    }).collect();
    card("agents", "Agents", lines);
    if let Some(d) = st.desk.take() {
        // dated tasks and events of the coming week, soonest first
        let mut due: Vec<(chrono::NaiveDate, String, Line)> = vec![];
        for x in d.deadlines.iter().filter(|x| (x.date - today).num_days() < 7) {
            let (text, when) = (info::clip(&x.text, 160), day_tag(x.date, today));
            let l = match st.of_note(&x.source) {
                Some(i) => { let act = start(st, i, &text); Line { tile: st.tile(i), ..line(&mut rows, &text, &st.projects[i].name.clone(), act, Row::Due { i, text: text.clone(), when }) } }
                None => line(&mut rows, &text, &x.source, "Ask", Row::Ask(format!("Help me with this task from my notes: \"{text}\" (date: {when})."))),
            };
            due.push((x.date, String::new(), l));
        }
        for e in st.brief.as_ref().filter(|_| st.s.mail).map(|b| b.events.clone()).unwrap_or_default() {
            let t = chrono::DateTime::parse_from_rfc3339(&e.start).map(|t| t.with_timezone(&chrono::Local)).ok();
            let Some(date) = t.map(|t| t.date_naive()).or_else(|| chrono::NaiveDate::parse_from_str(e.start.get(..10).unwrap_or(""), "%Y-%m-%d").ok()) else { continue };
            if !(0..7).contains(&(date - today).num_days()) { continue; }
            let at = t.map(|t| format!("Calendar, {}", t.format("%H:%M"))).unwrap_or("Calendar".into());
            due.push((date, e.start.clone(), line(&mut rows, &e.title, &at, if safe_url(&e.url) { "Open" } else { "" }, Row::Url(e.url.clone()))));
        }
        due.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        let lines = due.into_iter().take(6).enumerate().map(|(k, (date, _, l))| {
            let tag = match (date - today).num_days() { ..=-1 => format!("Late, {}", day_tag(date, today).to_lowercase()), 0 => "Due today".into(), _ => day_tag(date, today) };
            Line { primary: k == 0 && l.act == "Start", tag: ss(tag), tone: ss(if date <= today { "need" } else { "" }), ..l } // one clear first step
        }).collect();
        card("soon", "Coming up", lines);
        // today's list from the notes, then the next to-do of the projects used last, unless it stands above with a date
        let mut todo: Vec<Line> = d.daily.iter().take(4).map(|(f, raw)| line(&mut rows, &info::clean_md(raw.trim()), "Today's note", "", Row::Todo { file: f.clone(), raw: raw.clone(), of: None })).collect();
        let mut order: Vec<usize> = st.order.iter().copied().filter(|i| st.projects[*i].sessions > 0).collect();
        order.sort_by(|a, b| st.projects[*b].last.total_cmp(&st.projects[*a].last));
        let most = todo.len() + 3;
        for i in order.into_iter().take(12) {
            if todo.len() >= most { break; }
            let root = st.projects[i].root.clone();
            let n = st.notes(&root);
            let (Some(t), Some(raw), Some(f)) = (n.todo.first(), n.raw.first(), n.roadmap()) else { continue };
            let t = info::clip(t, 160);
            if d.deadlines.iter().any(|x| raw.contains(x.text.as_str())) { continue; }
            let act = start(st, i, &t);
            todo.push(line(&mut rows, &t, &st.projects[i].name.clone(), act, Row::Todo { file: f, raw: raw.clone(), of: Some((i, t.clone())) }));
        }
        card("todo", "To do", todo);
        st.desk = Some(d);
    }
    // work not saved to git yet, most recently used first
    let mut v: Vec<(usize, info::Git)> = st.order.iter().copied().filter_map(|i| st.health.get(&st.projects[i].root).and_then(|h| h.git.clone()).filter(|g| g.changed + g.ahead > 0).map(|g| (i, g))).collect();
    v.sort_by(|a, b| st.projects[b.0].last.total_cmp(&st.projects[a.0].last));
    let more = v.len().saturating_sub(4);
    let lines = v.iter().take(4).map(|(i, g)| {
        let sub = [(g.changed, "changed"), (g.ahead, "to push")].iter().filter(|x| x.0 > 0).map(|x| format!("{} {}", x.0, x.1)).collect::<Vec<_>>().join(", ");
        Line { tile: st.tile(*i), ..line(&mut rows, &st.projects[*i].name.clone(), &sub, "Look", Row::Look(*i)) }
    }).collect();
    card("git", &if more > 0 { format!("Not pushed, and {more} more") } else { "Not pushed".into() }, lines);
    if let Some(b) = st.brief.clone().filter(|_| st.s.mail) {
        let lines = b.mail.iter().take(4).map(|m| line(&mut rows, &m.subject, &m.from, if safe_url(&m.url) { "Open" } else { "" }, Row::Url(m.url.clone()))).collect();
        card("mail", "Unread mail", lines);
    }
    let notes: Vec<Line> = st.desk.iter().flat_map(|d| &d.notices).map(|n| Line { tag: ss(when(n.ms as f64 / 1000.0)), ..line(&mut rows, &info::clip(&n.summary, 90), &n.app, "", Row::Nothing) }).collect();
    card("notices", "Notifications", notes);
    out.retain(|c| !st.s.card_hidden.iter().any(|h| h == c.kind));
    if !st.s.card_order.is_empty() {
        out.sort_by_key(|c| st.s.card_order.iter().position(|k| k == c.kind).unwrap_or(usize::MAX)); // stable: unlisted kinds keep natural order at the end
    }
    st.rows = rows;
    out
}

/// The conversation from message `from` on. `live`: its suggestions can still be started.
fn said(st: &mut State, list: &[Said], from: usize, live: bool) -> Vec<(i64, E)> {
    let pending = if live { st.conv.pending } else { None };
    let mut at = 0;
    list.iter().enumerate().skip(from).map(|(k, m)| {
        at = if m.at > 0 { m.at } else { at };
        let busy = pending == Some(k);
        let e = E {
            time: if at == 0 { String::new() } else if busy { format!("{} –", clock(at)) } else { clock(at) },
            tone: if busy { "work" } else { "" },
            text: if m.user { m.text.clone() } else { assist::shown(&m.text).to_string() },
            me: m.user,
            busy,
            md: !m.user && (busy || !m.meta.is_empty()),
            lines: if live && !m.user && !busy { cards(st, k, &m.text) } else { vec![] },
            meta: m.meta.clone(),
            ..E::default()
        };
        (at, e)
    }).collect()
}

/// The actions in reply `k`, as rows to start.
fn cards(st: &mut State, k: usize, reply: &str) -> Vec<Line> {
    assist::acts(reply).into_iter().enumerate().filter_map(|(n, a)| {
        use assist::Do;
        let i = st.find(a.root.trim_end_matches('/'));
        if i.is_none() && !matches!(a.what, Do::New { .. } | Do::Reopen(_)) { return None; } // not a project of mine
        // a task that has its line on the page was used, also before a restart
        let done = st.acted.contains(&(reply.to_string(), n)) || matches!(&a.what, Do::Task { task, .. } if st.day.runs.iter().any(|r| r.root == a.root.trim_end_matches('/') && r.task == *task));
        let act = match &a.what {
            Do::Task { .. } if done => "Go to it",
            _ if done => "",
            Do::Task { .. } => "Start",
            Do::Todo(_) => "Add",
            Do::New { .. } => "Create",
            Do::Reopen(_) => "Reopen",
            Do::Open(_) => "Open",
        };
        let sub = i.map(|i| st.projects[i].name.clone()).unwrap_or_default();
        let sub = match &a.what { Do::Todo(_) if done => format!("{sub}, added"), _ if done && act.is_empty() => format!("{sub}, done"), _ => sub };
        Some(Line { key: (k * 16 + n) as i32, text: ss(a.label), sub: ss(sub.trim_start_matches(", ")), act: ss(act), done, ..Line::default() })
    }).collect()
}

/// What the agents did. `root`: only that project's.
fn runs(st: &State, list: &[Run], root: Option<&str>, live: bool) -> Vec<(i64, E)> {
    let now = chrono::Local::now().timestamp();
    list.iter().enumerate().filter(|(_, r)| root.is_none_or(|x| x == r.root)).map(|(k, r)| {
        let what = if r.text.is_empty() { format!("{} at work", launch::label(&r.tool)) } else { r.text.clone() };
        let (from, to) = (clock(r.start), clock(r.end));
        let name = if root.is_some() { String::new() } else { st.find(&r.root).map_or_else(|| launch::window_title(&r.root), |i| st.projects[i].name.clone()) };
        let e = if r.end > 0 || !live {
            E { time: if r.end == 0 || from == to { from } else { format!("{from} – {to}") }, text: what, note: r.note.clone(), ..E::default() }
        } else if r.state == "waiting" {
            // the question is the line; what it is about stands under it
            let (text, note) = if r.note.is_empty() { (what, "Waits for your answer".into()) } else { (r.note.clone(), what) };
            E { time: format!("{from} –"), tone: "need", text, note, act: "Answer", ..E::default() }
        } else {
            let t = span(now - r.start);
            E { time: format!("{from} –"), tone: "work", text: what, note: if t.is_empty() { "Working".into() } else { format!("Working, {t}") }, act: if r.pid > 0 { "Go to it" } else { "" }, ..E::default() }
        };
        (r.start, E { sub: name, key: RUNS + k as i32, ..e })
    }).collect()
}

/// By time; what was said before what was done in the same second. A time that repeats the line above stays blank.
fn by_time(mut v: Vec<(i64, E)>) -> Vec<E> {
    v.sort_by_key(|x| x.0);
    let mut last = String::new();
    v.into_iter().map(|(at, mut e)| {
        let t = clock(at);
        if e.time == last && e.key < RUNS { e.time = String::new(); }
        last = t;
        e
    }).collect()
}

/// The entries of the page on screen.
pub fn view(st: &mut State, page: &str) -> Vec<E> {
    if let Some(d) = st.past.clone() {
        let mut v = said(st, &d.said, 0, false);
        v.extend(runs(st, &d.runs, None, false));
        return by_time(v);
    }
    let list = st.conv.msgs.clone();
    match page {
        "today" => {
            let mut v = said(st, &list, 0, true);
            v.extend(runs(st, &st.day.runs, None, true));
            by_time(v)
        }
        "chat" => by_time(said(st, &list, 0, true)),
        "project" => by_time(said(st, &list, st.proj_from, true)),
        _ => vec![],
    }
}

/// A project's own runs today, for its page.
pub fn runs_of(st: &State, root: &str) -> Vec<Entry> {
    by_time(runs(st, &st.day.runs, Some(root), true)).iter().map(entry).collect()
}

fn entry(e: &E) -> Entry {
    let block = |kind: &str, text: &str, rich: slint::StyledText| Block { kind: ss(kind), text: ss(text), rich };
    let blocks: Vec<Block> = if e.me {
        e.text.lines().map(|l| block("p", l, slint::StyledText::from_plain_text(l))).collect() // StyledText draws no \n in plain text
    } else if e.md {
        md::blocks(if e.text.is_empty() { "Thinking" } else { &e.text }).into_iter().map(|(k, t)| {
            let rich = match k {
                md::Kind::Prose | md::Kind::Quote => md::rich(&t),
                md::Kind::Heading => md::rich(&format!("**{t}**")),
                _ => slint::StyledText::default(),
            };
            block(k.name(), &t, rich)
        }).collect()
    } else {
        vec![]
    };
    Entry { time: ss(&e.time), tone: ss(e.tone), text: ss(&e.text), sub: ss(&e.sub), note: ss(&e.note), me: e.me, busy: e.busy, blocks: model(blocks), lines: model(e.lines.clone()), act: ss(e.act), key: e.key, meta: ss(&e.meta) }
}

/// Put `new` on screen, touching only what differs from before.
pub fn sync(st: &mut State, new: Vec<E>) {
    let m = st.model.clone();
    for (k, e) in new.iter().enumerate() {
        if k >= st.shown.len() { m.push(entry(e)); } else if st.shown[k] != *e { m.set_row_data(k, entry(e)); }
    }
    while m.row_count() > new.len() { m.remove(m.row_count() - 1); }
    st.shown = new;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn times_stand_once() {
        let e = |t: &str| E { text: t.into(), ..E::default() };
        let at = |s: i64, t: &str| (s, E { time: clock(s), ..e(t) });
        let v = by_time(vec![at(6000, "ask"), at(6010, "reply"), at(9000, "later"), (5000, E { time: "x –".into(), key: RUNS, ..e("run") })]);
        assert_eq!(v.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(), ["run", "ask", "reply", "later"]);
        assert!(!v[1].time.is_empty() && v[2].time.is_empty() && !v[3].time.is_empty());
    }
    #[test]
    fn results_in_words() {
        let g = |changed, ahead| info::Git { branch: "main".into(), changed, ahead, behind: 0, last: None };
        assert_eq!(result(Some(&g(3, 0))), "3 files changed, not pushed yet");
        assert_eq!(result(Some(&g(1, 2))), "1 file changed and 2 commits, not pushed yet");
        assert_eq!(result(Some(&g(0, 0))), "Nothing left to commit or push");
        assert_eq!((span(30).as_str(), span(60).as_str(), span(3900).as_str()), ("", "1 minute", "1 h 05 min"));
    }
}
