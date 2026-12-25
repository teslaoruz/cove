// Release builds on Windows are GUI apps (no console window).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod activity;
mod agents;
mod assist;
mod asr;
mod update;
mod chat;
mod day;
mod desk;
mod find;
mod health;
mod info;
mod ipc;
mod mic;
mod notify;
mod orb;
mod page;
mod launch;
mod live;
mod md;
mod platform;
mod router;
mod say;
mod scan;
mod settings;
mod speech;
mod term;
mod wins;

use launch::Mode;
use scan::Project;
use settings::{ScanDir, Settings};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

slint::include_modules!();

const THEMES: [&str; 3] = ["system", "light", "dark"];
const GLASS: [&str; 4] = ["auto", "clear", "frosted", "solid"];

struct State {
    s: Settings,
    projects: Vec<Project>, // a project keeps its place for the whole run: pages and rows refer to it by index
    order: Vec<usize>,      // the projects to show, in display order
    scan_gen: u64,          // counts full scans, so a background one that started earlier is dropped
    scan_at: std::time::Instant,
    colls: Vec<String>,
    vault_idx: Vec<(String, PathBuf)>,
    notes: HashMap<String, info::Notes>,
    recent: Vec<scan::Session>,
    agents: Vec<live::Agent>, // of every tool, those that want an answer first
    wins: wins::Wins,
    wins_saved: std::time::Instant,
    status: Option<serde_json::Value>,
    slots: Vec<usize>, // the sidebar's Recent, for Alt+1..8
    cur: Option<usize>,
    cur_actions: Vec<info::Action>,
    notice: Option<Box<dyn Fn()>>,
    choices: HashMap<&'static str, Vec<(String, String)>>, // setting key -> [(value, label)]
    sys_dark: bool,
    roots: Arc<Mutex<Vec<String>>>,
    act_at: Option<std::time::Instant>, // when the Activity charts last read the logs
    usage: Option<HashMap<String, (u64, u64)>>, // root -> (prompts, output tokens) over 90 days, once the activity scan is in
    brief: Option<desk::Brief>,
    desk: Option<Desk>,
    mic: Option<mic::Mic>, // open only while listening
    speech: Option<speech::Speech>, // the piece of the reply being spoken
    clips: std::collections::VecDeque<speech::Clip>, // pieces synthesised and waiting their turn
    stopped: Option<std::time::Instant>, // when listening last stopped (Handy may still be transcribing)
    key: Option<(std::time::Instant, bool)>, // listen key: last message and whether it is being held
    live: Option<asr::Live>, // live speech to text, while listening (Handy is the fallback)
    live_base: String, // what the box held when listening started
    pressed: Option<std::time::Instant>, // the Talk button went down: letting go after a moment ends the talk
    send_after: bool, // Enter while the last words are still being read: send once they are in
    call: Option<Call>,
    voice_wait: bool, // a reply is about to be spoken: the voice is loading or the first piece is being made
    chats_all: bool, // the sidebar lists every chat, not just the latest
    conv: Conv,             // the conversation on hand: today's, or a side chat
    parked: Option<Conv>,   // today's, while a side chat is on hand
    gens: u64,
    queue: Vec<(u64, String)>, // sent while that conversation's reply was still being written: goes out after it
    unsent: HashMap<String, String>, // chat -> what was queued in it when another chat was on screen: back in the box there
    running: HashMap<String, u64>, // side chats whose agent is answering now -> their gen
    day: day::Day,          // today's page
    kept: day::Day,         // as last written to disk
    kept_at: std::time::Instant,
    past: Option<day::Day>, // an earlier day, while it is on screen: to read, not to write
    before: String,         // what the user said to the assistant the day before
    proj_from: usize,       // a project's page shows messages from here on
    acted: std::collections::HashSet<(String, usize)>, // suggestions already used: (reply, which)
    rows: Vec<page::Row>,   // what the rows on today's desk do
    cards: Vec<page::Card>, // today's desk as it is on screen
    images: HashMap<String, Option<slint::Image>>, // project icons
    art: serde_json::Value,
    load: Option<(f32, u64, u64)>, // CPU %, memory used and in all
    shown: Vec<page::E>,    // the entries on screen
    model: std::rc::Rc<VecModel<Entry>>,
    menu: Vec<String>,      // what the page menu's items do
    tabs: Vec<String>,      // the collections behind the tabs of All projects
    toast: slint::Timer,
    health: HashMap<String, Health>, // by project root
    remote: HashMap<String, (std::time::Instant, Result<health::Remote, String>)>, // GitHub, cached a few minutes
    pal_keys: Vec<String>, // what each Ctrl+K row does
    links: Vec<String>,    // the addresses behind the project page's links
    proj_raw: Vec<String>, // the project page's to-dos as written in roadmap.md
    proj_roadmap: Option<PathBuf>,
    sizes: HashMap<String, (u64, bool)>, // project size on disk, and whether counting stopped early
}

/// A conversation with the assistant. Today's lasts the day and every request joins it; a side chat is its own.
#[derive(Default)]
struct Conv {
    gen: u64, // a reply finds its conversation by this
    msgs: Vec<day::Said>,
    pending: Option<usize>,   // where in msgs the reply being written goes
    sid: Option<String>,      // the agent's session
    side: bool,
    web: bool,                // it read web pages: its actions wait for a click
    facts_at: Option<std::time::Instant>, // when it last got all of Cove's facts
    carry: Option<String>,    // handed over from another agent, sent with the next message
}

/// A voice call: Cove listens, and says its answers aloud, until it is ended. Its conversation is a side chat.
struct Call {
    line: Option<Arc<chat::Line>>,
    say: std::sync::mpsc::Sender<(u64, String)>,
    owed: usize,                // pieces given to the voice and not back yet
    muted: bool,
    heard: asr::Heard,          // at the last look
    since: std::time::Instant,  // when what is heard last changed
    spoke: std::time::Instant,  // when Cove last spoke
    sent: usize,                // sentences already sent
    back: String,               // the page to go back to
}

/// A project's state outside its sessions: git, what runs from it, whether it needs setting up.
#[derive(Clone, Default, PartialEq)]
struct Health {
    git: Option<info::Git>,
    servers: Vec<health::Server>,
    containers: Vec<String>,
    restore: bool, // a REINSTALL.md lists what was removed
}

/// What the notes hold for today, read off the UI thread.
struct Desk {
    deadlines: Vec<desk::Deadline>,
    daily: Vec<(PathBuf, String)>,
    notices: Vec<desk::Notice>,
    weather: Option<desk::Weather>,
    screen: Option<(u64, Vec<(String, u64)>)>,
    battery: Option<(u8, bool)>,
    disk: Option<(u64, u64)>, // free and all bytes of the disk with the projects
}

thread_local! {
    static ST: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    ST.with(|s| f(s.borrow_mut().as_mut().expect("state set before the UI runs")))
}

fn ss(s: impl Into<SharedString>) -> SharedString {
    s.into()
}

fn model<T: Clone + 'static>(v: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(v))
}

fn now() -> i64 {
    chrono::Local::now().timestamp()
}

// ---- building UI items ---------------------------------------------------

impl State {
    fn notes(&mut self, root: &str) -> info::Notes {
        if !self.notes.contains_key(root) {
            let n = info::notes(root, &self.vault_idx);
            self.notes.insert(root.to_string(), n);
        }
        self.notes[root].clone()
    }

    /// A project's tile: its own icon, else its initials on a colour that is always the same for it.
    fn tile(&mut self, i: usize) -> Tile {
        let (root, name) = (self.projects[i].root.clone(), self.projects[i].name.clone());
        if !self.images.contains_key(&root) {
            let img = info::icon(&root, &self.art).and_then(|p| slint::Image::load_from_path(&p).ok());
            self.images.insert(root.clone(), img);
        }
        let img = self.images[&root].clone();
        let hue = name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32)) % 7;
        Tile { hue: hue as i32, initials: ss(scan::initials(&name)), has_icon: img.is_some(), icon: img.unwrap_or_default() }
    }

    /// The state of a project's most urgent open agent, "" without one.
    fn state_of(&self, root: &str) -> String {
        self.agents.iter().find(|a| a.root == root && (a.window.is_some() || a.term.is_some())).map(|a| a.state.clone()).unwrap_or_default()
    }

    fn item(&mut self, i: usize) -> ProjectItem {
        let p = self.projects[i].clone();
        let h = self.health.get(&p.root).cloned().unwrap_or_default();
        let mut note = vec![];
        if let Some(s) = h.servers.first() { note.push(format!("runs on :{}", s.port)); } else if !h.containers.is_empty() { note.push("runs in Docker".into()); }
        if let Some(g) = &h.git {
            if g.changed > 0 { note.push(format!("{} changed", g.changed)); }
            if g.ahead > 0 { note.push(format!("{} to push", g.ahead)); }
        }
        ProjectItem {
            tile: self.tile(i),
            idx: i as i32,
            name: ss(&p.name),
            when: ss(if p.sessions > 0 { day_word(p.last) } else { String::new() }),
            used: p.sessions > 0,
            pinned: self.s.pinned.contains(&p.root),
            state: ss(self.state_of(&p.root)),
            next: ss(self.notes(&p.root).todo.first().map(|t| info::clip(t, 120)).unwrap_or_default()),
            note: ss(note.join(", ")),
        }
    }

    fn find(&self, root: &str) -> Option<usize> {
        self.order.iter().copied().find(|i| self.projects[*i].root == root)
    }

    /// The projects to show, in display order.
    fn visible(&self) -> Vec<Project> {
        self.order.iter().map(|i| self.projects[*i].clone()).collect()
    }

    /// Take in a scan: known projects are updated where they are, new ones added at the end.
    fn put_projects(&mut self, found: Vec<Project>, vault_idx: Vec<(String, PathBuf)>) {
        *self.roots.lock().unwrap() = found.iter().map(|p| p.root.clone()).collect();
        let mut order = vec![];
        for p in found {
            let i = self.projects.iter().position(|q| q.root == p.root).unwrap_or(self.projects.len());
            if i < self.projects.len() { self.projects[i] = p } else { self.projects.push(p) }
            order.push(i);
        }
        self.order = order;
        self.vault_idx = vault_idx;
        self.notes.clear();
        self.scan_at = std::time::Instant::now();
    }

    /// The project a vault folder (`02-Projects/<slug>`) is about: by the path in its note, else by name.
    fn of_note(&self, slug: &str) -> Option<usize> {
        let path = self.vault_idx.iter().find(|(_, f)| f.parent().and_then(|p| p.file_name()).is_some_and(|n| n.to_string_lossy() == slug)).map(|x| &x.0);
        path.and_then(|p| self.find(p)).or_else(|| self.order.iter().copied().find(|i| scan::encode(&self.projects[*i].name.to_lowercase()) == scan::encode(&slug.to_lowercase())))
    }

    /// The open terminals of a project, those that want an answer last.
    fn open_in(&self, root: &str) -> Vec<live::Agent> {
        let mut v: Vec<live::Agent> = self.agents.iter().filter(|a| a.root == root && (a.window.is_some() || a.term.is_some())).cloned().collect();
        v.sort_by_key(|a| (a.state == "waiting", a.term.is_none()));
        v
    }

    fn new_conv(&mut self, side: bool) -> Conv {
        self.gens += 1;
        Conv { gen: self.gens, side, ..Conv::default() }
    }

    /// The conversation a reply belongs to, if it is still at hand.
    fn conv_of(&mut self, gen: u64) -> Option<&mut Conv> {
        if self.conv.gen == gen { Some(&mut self.conv) } else { self.parked.as_mut().filter(|c| c.gen == gen) }
    }

    /// Today's conversation, on screen or not.
    fn general(&mut self) -> &mut Conv {
        if self.conv.side { self.parked.as_mut().expect("today's conversation is parked while a side chat is open") } else { &mut self.conv }
    }

    /// Back from a side chat or an earlier day to today's page.
    fn leave(&mut self) {
        self.past = None;
        if let Some(c) = self.parked.take() { self.conv = c; }
    }
}

fn plural(n: usize, w: &str) -> String {
    format!("{n} {w}{}", if n == 1 { "" } else { "s" })
}

fn when(ts: f64) -> String {
    let t = chrono::DateTime::from_timestamp(ts as i64, 0).map(|t| t.with_timezone(&chrono::Local));
    let today = chrono::Local::now().date_naive();
    match t {
        Some(t) if t.date_naive() == today => t.format("%H:%M").to_string(),
        Some(t) => t.format("%a %H:%M").to_string(),
        None => String::new(),
    }
}

/// A day the way people say it: Today, Yesterday, Sunday, 18 Dec, Mar 2025.
fn date_word(d: chrono::NaiveDate) -> String {
    use chrono::Datelike;
    let today = chrono::Local::now().date_naive();
    match (today - d).num_days() {
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=6 => d.format("%A").to_string(),
        _ if d.year() == today.year() => d.format("%-d %b").to_string(),
        _ => d.format("%b %Y").to_string(),
    }
}

fn day_word(ts: f64) -> String {
    chrono::DateTime::from_timestamp(ts as i64, 0).map(|t| date_word(t.with_timezone(&chrono::Local).date_naive())).unwrap_or_default()
}

/// Everything that depends on the projects: the sidebar, the page on screen.
fn refresh(ui: &AppWindow) {
    sidebar(ui);
    if ui.get_page() == "list" { show_list(ui); }
    show(ui);
}

fn sidebar(ui: &AppWindow) {
    with(|st| {
        // open work: one line a project, the most urgent agent speaks for it
        let mut seen = std::collections::HashSet::new();
        let mut open = vec![];
        for a in st.agents.iter().filter(|a| a.window.is_some() || a.term.is_some()) {
            let Some(i) = st.find(&a.root).filter(|i| seen.insert(*i)) else { continue };
            let (note, tone) = match a.state.as_str() { "waiting" => ("Needs you", "need"), "working" => ("Working", "work"), _ => ("Your turn", "") };
            open.push((i, note, tone));
        }
        // pinned first, then the ones used last; what is open stands above already
        let mut order: Vec<usize> = st.s.pinned.iter().filter_map(|r| st.find(r)).filter(|i| !seen.contains(i)).collect();
        let mut used: Vec<usize> = st.order.iter().copied().filter(|i| st.projects[*i].sessions > 0 && !order.contains(i) && !seen.contains(i)).collect();
        used.sort_by(|a, b| st.projects[*b].last.total_cmp(&st.projects[*a].last));
        let pins = order.len();
        order.extend(used.into_iter().take(6usize.saturating_sub(pins)));
        order.truncate(8);
        let open = open.into_iter().map(|(i, note, tone)| NavRow { idx: i as i32, tile: st.tile(i), name: ss(&st.projects[i].name), note: ss(note), tone: ss(tone) }).collect();
        // where each project was left: its latest session
        let mut left: Vec<(usize, String, String, f64)> = vec![];
        for s in &st.recent {
            if left.len() >= 4 { break; }
            if let Some(i) = st.find(&s.root).filter(|i| !left.iter().any(|c| c.0 == *i)) { left.push((i, s.id.clone(), info::clip(&s.title, 60), s.mtime)); }
        }
        let left = left.into_iter().map(|(i, id, title, t)| Chip { idx: i as i32, tile: st.tile(i), name: ss(&st.projects[i].name), title: ss(format!("{}, {title}", day_word(t))), id: ss(id) }).collect();
        ui.set_chips(model(left));
        let recent = order.iter().map(|i| NavRow { idx: *i as i32, tile: st.tile(*i), name: ss(&st.projects[*i].name), note: ss(if st.projects[*i].sessions > 0 { day_word(st.projects[*i].last) } else { String::new() }), tone: ss("") }).collect();
        st.slots = order;
        ui.set_open_work(model(open));
        ui.set_recent(model(recent));
        ui.set_project_count(st.order.len() as i32);
        ui.set_agent_label(ss(launch::label(&st.s.agent)));
        let ca = launch::chat_agent(&st.s);
        let list: Vec<&str> = launch::CHAT_AGENTS.iter().copied().filter(|a| *a == ca || launch::which(a).is_some()).collect();
        ui.set_chat_agent_names(model(list.iter().map(|a| ss(launch::label(a))).collect()));
        ui.set_chat_agent_index(list.iter().position(|a| *a == ca).unwrap_or(0) as i32);
    });
    usage(ui);
}

/// All projects, used last first, through the filter and the tab. A date that repeats the row above stays blank.
fn show_list(ui: &AppWindow) {
    let q = ui.get_filter().trim().to_lowercase();
    let k = ui.get_tab().max(0) as usize;
    let (items, tabs) = with(|st| {
        let mut colls: Vec<String> = st.colls.iter().filter(|c| st.order.iter().any(|i| st.projects[*i].collection == **c)).cloned().collect();
        colls.insert(0, String::new());
        let coll = colls.get(k).cloned().unwrap_or_default();
        let mut idx: Vec<usize> = st.order.iter().copied().filter(|i| {
            let p = &st.projects[*i];
            (coll.is_empty() || p.collection == coll) && (q.is_empty() || p.name.to_lowercase().contains(&q) || p.root.to_lowercase().contains(&q))
        }).collect();
        idx.sort_by(|a, b| st.projects[*b].last.total_cmp(&st.projects[*a].last));
        let mut last = SharedString::new();
        let items: Vec<ProjectItem> = idx.into_iter().map(|i| {
            let mut it = st.item(i);
            if !it.used { it.when = ss("Not started"); }
            if it.when == last { it.when = ss(""); } else { last = it.when.clone(); }
            it
        }).collect();
        let same = st.tabs == colls;
        st.tabs = colls.clone();
        (items, (!same).then_some(colls))
    });
    ui.set_projects(model(items));
    if let Some(t) = tabs { ui.set_tabs(model(t.iter().map(|c| ss(match c.as_str() { "" => "All", "Home" => "Home folder", c => c })).collect())); }
}

fn go(ui: &AppWindow, page: &str) {
    with(State::leave);
    ui.set_chat_id(ss(""));
    match page {
        "list" => {
            if ui.get_page() != "list" { ui.set_filter(ss("")); ui.set_tab(0); }
            show_list(ui);
            ui.set_page(ss("list"));
        }
        "activity" => { load_activity(ui); ui.set_page(ss("activity")); }
        "settings" => { refresh_settings(ui); ui.set_page(ss("settings")); }
        _ => {
            let there = ui.get_page() == "today";
            ui.set_page(ss("today"));
            show(ui);
            if !there { ui.invoke_scroll_top(); } // the desk first; what was said today stands below it
        }
    }
    if page != "today" { show(ui); }
}

/// The page's entries, its title and its menu, from what is known now. Cheap: only what changed is drawn again.
fn show(ui: &AppWindow) {
    let page = ui.get_page().to_string();
    let (heading, before, elsewhere, menu) = with(|st| {
        if matches!(page.as_str(), "today" | "chat" | "project") {
            let v = page::view(st, &page);
            page::sync(st, v);
        }
        if page == "today" {
            let cards = page::desk(st);
            if cards != st.cards || !ui.get_desk_ready() {
                let ui_card = |c: &page::Card| Card { kind: ss(c.kind), title: ss(&c.title), lines: model(c.lines.clone()) };
                ui.set_cards_a(model(cards.iter().step_by(2).map(ui_card).collect()));
                ui.set_cards_b(model(cards.iter().skip(1).step_by(2).map(ui_card).collect()));
                ui.set_desk_ready(st.desk.is_some());
                st.cards = cards;
            }
        }
        keep_day(st);
        let date = |d: &str| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").unwrap_or_default();
        let on = st.past.as_ref().map_or(st.day.date.clone(), |d| d.date.clone());
        let heading = if page == "chat" && st.past.is_none() {
            let id = st.conv.sid.clone().unwrap_or_default();
            slint::Model::iter(&ui.get_chats()).find(|c| c.id == id.as_str()).map(|c| c.title.to_string()).unwrap_or("Side chat".into())
        } else {
            date(&on).format("%A %-d %B").to_string()
        };
        let before = if page == "chat" && st.past.is_none() { String::new() } else if page == "project" { ui.get_before().to_string() } else { day::Day::before(&on).map(|d| date_word(date(&d))).unwrap_or_default() };
        // the page menu
        let mut m: Vec<(String, String)> = vec![];
        if st.past.is_none() {
            if st.conv.sid.is_some() { m.extend([("terminal", "Open in a terminal"), ("project", "Make it a project")].map(|(a, b)| (a.to_string(), b.to_string()))); }
            m.push(("new".into(), "New side chat".into()));
            if page == "chat" && st.conv.sid.is_some() { m.extend([("rename", "Rename"), ("delete", "Delete")].map(|(a, b)| (a.to_string(), b.to_string()))); }
            let ca = launch::chat_agent(&st.s);
            m.extend(launch::CHAT_AGENTS.iter().filter(|a| **a != ca && launch::which(a).is_some()).map(|a| (format!("agent:{a}"), format!("Ask {} instead", launch::label(a)))));
        }
        if page == "today" { m.push(("arrange".into(), "Arrange cards".into())); }
        st.menu = m.iter().map(|x| x.0.clone()).collect();
        (heading, before, page == "chat", m.into_iter().map(|x| ss(x.1)).collect::<Vec<_>>())
    });
    ui.set_heading(ss(heading));
    ui.set_before(ss(before));
    ui.set_elsewhere(elsewhere);
    if slint::Model::iter(&ui.get_page_menu()).ne(menu.iter().cloned()) { ui.set_page_menu(model(menu)); }
    ui.set_clock(ss(chrono::Local::now().format("%H:%M").to_string()));
    if page == "today" { gauges(ui); }
    if page == "project" {
        if let Some(i) = with(|st| st.cur) {
            let (item, runs) = with(|st| { let r = st.projects[i].root.clone(); (st.item(i), page::runs_of(st, &r)) });
            if ui.get_proj() != item { ui.set_proj(item); }
            if !same_runs(&ui.get_proj_runs(), &runs) { ui.set_proj_runs(model(runs)); }
        }
    }
}

/// Today's cards that need no action: how the computer does, the weather, time at the screen.
fn gauges(ui: &AppWindow) {
    with(|st| {
        let gb = |b: u64| format!("{:.0} GB", b as f64 / 1e9);
        let stat = |label: &str, value: String, frac: f32, warn: bool| Stat { label: ss(label), value: ss(value), frac, warn };
        let mut v = vec![];
        if let Some((cpu, used, total)) = st.load {
            v.push(stat("CPU", format!("{cpu:.0}%"), cpu / 100.0, cpu > 85.0));
            let f = used as f32 / total.max(1) as f32;
            v.push(stat("Memory", format!("{:.1} of {}", used as f64 / 1e9, gb(total)), f, f > 0.9));
        }
        let Some(d) = &st.desk else { return };
        if let Some((free, total)) = d.disk {
            let f = 1.0 - free as f32 / total.max(1) as f32;
            v.push(stat("Disk", format!("{} free", gb(free)), f, f > 0.92));
        }
        if let Some((pct, charging)) = d.battery { v.push(stat(if charging { "Battery, charging" } else { "Battery" }, format!("{pct}%"), pct as f32 / 100.0, pct < 15 && !charging)); }
        ui.set_stats(model(v));
        let dur = |s: u64| if s >= 3600 { format!("{} h {:02} min", s / 3600, s % 3600 / 60) } else { format!("{} min", s / 60) };
        let (total, apps) = d.screen.clone().unwrap_or_default();
        ui.set_screen_total(ss(if total >= 60 { dur(total) } else { String::new() }));
        let top = apps.first().map_or(1, |a| a.1.max(1)) as f32;
        ui.set_screen_apps(model(apps.iter().filter(|a| a.1 >= 60).map(|(n, s)| stat(n, dur(*s), *s as f32 / top, false)).collect()));
        ui.set_wx(d.weather.as_ref().map(|w| WeatherView {
            has: true,
            temp: ss(format!("{:.0}°", w.temp)),
            text: ss(w.text),
            place: ss(&w.place),
            hilo: ss(if w.hi.is_nan() { String::new() } else { format!("{:.0}° to {:.0}°, wind {:.0} km/h", w.lo, w.hi, w.wind) }),
            sun: ss(if w.sunrise.is_empty() { String::new() } else { format!("Sunrise {}, sunset {}", w.sunrise, w.sunset) }),
            kind: ss(w.kind),
            day: w.day,
            windy: w.wind >= 25.0,
            hours: model(w.hours.iter().map(|(t, k, c, _)| Hour { time: ss(t), kind: ss(*k), temp: ss(format!("{c:.0}°")) }).collect()),
        }).unwrap_or_default());
    });
}

fn same_runs(a: &ModelRc<Entry>, b: &[Entry]) -> bool {
    use slint::Model;
    a.row_count() == b.len() && a.iter().zip(b).all(|(x, y)| (x.time, x.text, x.note, x.act) == (y.time.clone(), y.text.clone(), y.note.clone(), y.act.clone()))
}

/// Scroll to the newest line, once the layout knows how long the page is.
fn to_end(ui: &AppWindow) {
    let w = ui.as_weak();
    slint::Timer::single_shot(Duration::from_millis(40), move || { if let Some(ui) = w.upgrade() { ui.invoke_scroll_end() } });
}

fn show_end(ui: &AppWindow) {
    show(ui);
    to_end(ui);
}

/// Write today's page to disk when something on it changed.
fn keep_day(st: &mut State) {
    let c = st.general();
    let wait = c.pending;
    let said: Vec<day::Said> = c.msgs.iter().enumerate().filter(|(k, _)| Some(*k) != wait).map(|(_, m)| m.clone()).collect();
    let sid = c.sid.clone().unwrap_or_default();
    st.day.said = said;
    st.day.chat = sid;
    let open = st.day.runs.iter().any(|r| r.end == 0);
    if st.day.core() == st.kept && !(open && st.kept_at.elapsed() > Duration::from_secs(60)) { return; }
    if let Err(e) = st.day.save() { eprintln!("today's page not saved: {e}"); }
    st.kept = st.day.core();
    st.kept_at = std::time::Instant::now();
}

/// Today's page from disk, or a new one. A new day knows what the user said the day before.
fn open_day(st: &mut State) {
    let date = today();
    let mut c = st.new_conv(false);
    if let Some(d) = day::Day::load(&date) {
        c.msgs = d.said.clone();
        // the session is still there, and belongs to the agent in use
        if chat::list(usize::MAX).iter().any(|x| x.0 == d.chat) { c.web = chat::read_web(&d.chat); c.sid = Some(d.chat.clone()); }
        else if !c.msgs.is_empty() { c.carry = Some(handover(&c.msgs, "you")); }
        st.kept = d.core();
        st.day = d;
    } else {
        st.day = day::Day { date: date.clone(), ..day::Day::default() };
        // the page of today as version 0.5 kept it
        if st.s.general_day == date && !st.s.general.is_empty() {
            c.msgs = said_in(&st.s.general, launch::label(launch::chat_agent(&st.s)));
            if !c.msgs.is_empty() { c.web = chat::read_web(&st.s.general); c.sid = Some(st.s.general.clone()); }
        }
    }
    st.before = said_before(&date);
    st.conv = c;
    st.parked = None;
}

fn said_before(date: &str) -> String {
    let Some(d) = day::Day::before(date).and_then(|d| day::Day::load(&d)) else { return String::new() };
    let said: Vec<String> = d.said.iter().filter(|m| m.user).map(|m| format!("- {}\n", info::clip(&m.text.replace('\n', " "), 200))).collect();
    if said.is_empty() { return String::new(); }
    format!("What I said to you in our last conversation, on {}:\n{}", d.date, said[said.len().saturating_sub(8)..].concat())
}

/// A stored chat's messages.
fn said_in(id: &str, who: &str) -> Vec<day::Said> {
    chat::history(id).into_iter().map(|(text, user, at)| day::Said { text, user, meta: if user { String::new() } else { who.to_string() }, at }).collect()
}

/// Past midnight: a new page. Runs that are still open go on there.
fn turn_page(ui: &AppWindow) {
    let turned = with(|st| {
        let date = today();
        if st.day.date == date || st.general().pending.is_some() { return false; }
        keep_day(st);
        let next = st.day.next(&date);
        let _ = st.day.save();
        st.day = next;
        let c = st.new_conv(false);
        *st.general() = c;
        st.proj_from = 0;
        st.before = said_before(&date);
        true
    });
    if turned { refresh_desk(ui); refresh_chats(ui); }
}

/// Still on this project's page? (the user may have moved on while a fact loaded)
fn here(ui: &AppWindow, i: usize) -> bool {
    ui.get_page() == "project" && with(|st| st.cur == Some(i))
}

/// Read a project's sessions and git state, and show them if its page is still open.
fn load_sessions(ui: &AppWindow, i: usize) {
    let p = with(|st| st.projects[i].clone());
    let w = ui.as_weak();
    std::thread::spawn(move || {
        let sessions = scan::project_sessions(&p, 60);
        let git = info::git(&p.root);
        let rows: Vec<(String, String, String)> = sessions.iter().map(|s| (s.id.clone(), info::clip(&s.title, 160), day_word(s.mtime))).collect();
        let _ = w.upgrade_in_event_loop(move |ui| {
            with(|st| st.health.entry(p.root.clone()).or_default().git = git);
            if !here(&ui, i) { return; }
            ui.set_proj_sessions(model(rows.into_iter().map(|(id, t, w)| SessionItem { id: ss(id), title: ss(t), when: ss(w) }).collect()));
            ui.set_proj_loading(false);
            show_health(&ui);
        });
    });
}

/// Bring the open project page up to date after a scan.
fn refresh_project(ui: &AppWindow) {
    let Some(i) = with(|st| st.cur).filter(|i| here(ui, *i)) else { return };
    let (notes, same) = with(|st| {
        let root = st.projects[i].root.clone();
        let n = st.notes(&root);
        let same = n.raw == st.proj_raw && n.roadmap() == st.proj_roadmap;
        (n, same)
    });
    if !same { show_todos(ui, &notes); }
    show(ui);
    load_sessions(ui, i);
}

fn show_project(ui: &AppWindow, i: usize) {
    let (root, item, notes, actions) = with(|st| {
        st.leave();
        let p = st.projects[i].clone();
        st.cur = Some(i);
        st.cur_actions = info::actions(&p.root);
        st.proj_from = st.conv.msgs.len(); // what was said before is not about this page
        (p.root.clone(), st.item(i), st.notes(&p.root), st.cur_actions.iter().map(|a| ss(&a.label)).collect::<Vec<_>>())
    });
    ui.set_chat_id(ss(""));
    ui.set_cur(i as i32);
    ui.set_proj(item);
    ui.set_proj_desc(ss(&notes.desc));
    ui.set_proj_actions(model(actions));
    show_todos(ui, &notes);
    ui.set_proj_github(launch::github_url(&root).is_some());
    ui.set_proj_notes(notes.dir.is_some());
    ui.set_proj_sessions(model(vec![]));
    ui.set_proj_loading(true);
    ui.set_page(ss("project"));
    show(ui);
    show_health(ui);
    load_sessions(ui, i);
    let weak = ui.as_weak();
    // GitHub (cached 5 min) and the size on disk come slower, each on its own
    let fresh = with(|st| st.remote.get(&root).is_some_and(|(t, _)| t.elapsed() < Duration::from_secs(300)));
    if launch::github_url(&root).is_some() && !fresh {
        let (w, r) = (weak.clone(), root.clone());
        std::thread::spawn(move || {
            let remote = health::remote(&r);
            let _ = w.upgrade_in_event_loop(move |ui| {
                with(|st| st.remote.insert(r.clone(), (std::time::Instant::now(), remote)));
                if here(&ui, i) { show_health(&ui); }
            });
        });
    }
    if with(|st| !st.sizes.contains_key(&root)) {
        let (w, r) = (weak, root);
        std::thread::spawn(move || {
            let size = health::size(Path::new(&r), 400_000);
            let _ = w.upgrade_in_event_loop(move |ui| {
                with(|st| st.sizes.insert(r.clone(), size));
                if here(&ui, i) { show_health(&ui); }
            });
        });
    }
}

/// The project page's to-dos, from its roadmap note.
fn show_todos(ui: &AppWindow, notes: &info::Notes) {
    ui.set_proj_todos(model(notes.todo.iter().take(12).map(ss).collect()));
    ui.set_proj_todo_more(notes.todo.len().saturating_sub(12) as i32);
    ui.set_proj_can_add(notes.dir.is_some());
    with(|st| { st.proj_raw = notes.raw.clone(); st.proj_roadmap = notes.roadmap(); });
}

/// Read the open project's to-dos again after Cove changed its roadmap.
fn reload_todos(ui: &AppWindow) {
    let Some(i) = with(|st| st.cur) else { return };
    let notes = with(|st| { let root = st.projects[i].root.clone(); st.notes.remove(&root); st.notes(&root) });
    show_todos(ui, &notes);
}

/// What is known about a project beyond its sessions: git, last commit, what runs, GitHub, size.
fn show_health(ui: &AppWindow) {
    let Some(i) = with(|st| st.cur) else { return };
    let fact = |t: &str, v: String, sub: String, warn: bool| Fact { title: ss(t), value: ss(v), sub: ss(sub), warn };
    let (facts, links, restore) = with(|st| {
        let root = st.projects[i].root.clone();
        let h = st.health.get(&root).cloned().unwrap_or_default();
        let mut f = vec![];
        let mut links: Vec<(String, String, String)> = h.servers.iter().map(|s| (format!("{} on :{}", s.name, s.port), "dev server".to_string(), format!("http://localhost:{}", s.port))).collect();
        match &h.git {
            Some(g) => {
                let mut parts = vec![];
                if g.changed > 0 { parts.push(format!("{} changed", plural(g.changed, "file"))); }
                if g.ahead > 0 { parts.push(format!("{} to push", plural(g.ahead, "commit"))); }
                if g.behind > 0 { parts.push(format!("{} to pull", plural(g.behind, "commit"))); }
                f.push(fact("Branch", g.branch.clone(), if parts.is_empty() { "nothing to commit or push".into() } else { parts.join(", ") }, false));
                if let Some((t, subject)) = &g.last { f.push(fact("Last commit", day_word(*t), subject.clone(), false)); }
            }
            None => f.push(fact("Git", "No repository".into(), String::new(), false)),
        }
        if !h.containers.is_empty() { f.push(fact("Running", h.containers.join(", "), "in Docker".into(), false)); }
        if launch::github_url(&root).is_some() {
            f.push(match st.remote.get(&root).map(|r| &r.1) {
                None => fact("GitHub", "Checking".into(), String::new(), false),
                Some(Err(e)) => fact("GitHub", "Not reached".into(), e.clone(), false),
                Some(Ok(r)) => {
                    links.extend(r.prs.iter().map(|(n, t, u)| (format!("#{n} {t}"), "pull request".to_string(), u.clone())));
                    let ci = r.ci.as_ref().map(|(state, name, _)| format!("CI {state}{}", if name.is_empty() { String::new() } else { format!(", {name}") })).unwrap_or_else(|| "no CI runs".into());
                    fact("GitHub", if r.prs.is_empty() { "No open pull requests".into() } else { plural(r.prs.len(), "open pull request") }, ci, r.ci.as_ref().is_some_and(|c| c.0 == "failing"))
                }
            });
        }
        if let Some(Some((p, t))) = st.usage.as_ref().map(|u| u.get(&root)) { f.push(fact("Last 90 days", plural(*p as usize, "prompt"), format!("{} output tokens", short(*t)), false)); }
        if let Some((b, capped)) = st.sizes.get(&root) { f.push(fact("Size", format!("{}{}", if *capped { "over " } else { "" }, health::bytes(*b)), String::new(), false)); }
        st.links = links.iter().map(|l| l.2.clone()).collect();
        let links: Vec<Line> = links.into_iter().enumerate().map(|(k, (t, sub, _))| Line { key: k as i32, text: ss(t), sub: ss(sub), act: ss("Open"), ..Line::default() }).collect();
        (f, links, h.restore)
    });
    ui.set_proj_health(model(facts));
    ui.set_proj_links(model(links));
    ui.set_proj_restore(restore);
}

/// An agent finished or needs you: a desktop notification; clicking it brings up the agent's window.
fn agent_event(a: &live::Agent, e: notify::Event) {
    let (on, name) = with(|st| (st.s.notify, st.find(&a.root).map(|i| st.projects[i].name.clone())));
    let Some(name) = name.filter(|_| on) else { return };
    let tool = launch::label(&a.tool);
    let (title, body) = match e {
        notify::Event::Finished => (format!("{name} is done"), format!("{tool} finished. Your turn.")),
        notify::Event::NeedsYou => {
            let q = if a.tool == "claude" { scan::last_question(&a.cwd, &a.session) } else { String::new() };
            (format!("{name} needs you"), if q.is_empty() { format!("{tool} is waiting for an answer.") } else { q })
        }
    };
    let win = a.window.clone();
    notify::send(&title, &body, move || { if let Some(w) = win { live::focus(&w); } });
}

/// What an agent was last asked, for its line on the page.
fn asked(recent: &[scan::Session], a: &live::Agent) -> String {
    let t = if a.tool == "claude" { scan::last_prompt(&a.cwd, &a.session) } else { String::new() };
    let t = if t.is_empty() { recent.iter().find(|s| s.id == a.session).map(|s| s.title.clone()).unwrap_or_default() } else { t };
    info::clip(&t, 140)
}

/// Take in the agents running now: their lines on today's page open, change and close.
fn track(ui: &AppWindow, agents: &[live::Agent]) {
    let ended = with(|st| {
        let recent = &st.recent;
        st.day.track(now(), agents, |a| asked(recent, a), |a| if a.tool == "claude" { scan::last_question(&a.cwd, &a.session) } else { String::new() }).1
    });
    for (start, root) in ended {
        let w = ui.as_weak();
        std::thread::spawn(move || {
            let git = info::git(&root);
            let _ = w.upgrade_in_event_loop(move |ui| {
                with(|st| {
                    if let Some(r) = st.day.runs.iter_mut().find(|r| r.start == start && r.root == root && r.end > 0) { r.note = page::result(git.as_ref()); }
                    st.health.entry(root).or_default().git = git;
                });
                show(&ui);
            });
        });
    }
}

/// Links Cove itself found (GitHub pull requests, a local dev server), as opposed to links in replies.
fn trusted_url(u: &str) -> bool {
    u.starts_with("https://github.com/") || u.starts_with("http://localhost:")
}

fn refresh_settings(ui: &AppWindow) {
    // Build everything inside the state borrow, set widgets after it: a widget callback must never find the state borrowed.
    let own = |v: &[(&str, &str)]| v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect::<Vec<_>>();
    let s = with(|st| st.s.clone());
    let terms = launch::installed_terminals();
    let term_cur = if s.terminal.is_empty() { terms.first().map(|t| t.0).unwrap_or("").to_string() } else { s.terminal.clone() };
    let lists: Vec<(&'static str, Vec<(String, String)>, String)> = vec![
        // installed agents, plus the chosen one even when it is not
        ("agent", own(&launch::AGENTS.iter().copied().filter(|a| a.0 == s.agent || launch::which(a.0).is_some()).collect::<Vec<_>>()), s.agent.clone()),
        ("terminal", own(&terms), term_cur),
        ("editor", own(&launch::installed(launch::EDITORS)), s.editor.clone()),
        ("browser", own(&launch::installed(launch::BROWSERS)), s.browser.clone()),
        ("files", own(&launch::installed(launch::FILE_MANAGERS)), s.files.clone()),
        ("engine", engines(), s.voice_engine.clone()),
        ("voice", own(speech::KOKORO_VOICES), s.voice.clone()),
        ("speed", own(SPEEDS), SPEEDS.iter().min_by(|a, b| (a.0.parse::<f32>().unwrap_or(1.0) - s.voice_speed).abs().total_cmp(&(b.0.parse::<f32>().unwrap_or(1.0) - s.voice_speed).abs())).map(|x| x.0.to_string()).unwrap_or_default()),
    ];
    let mut out: Vec<(ModelRc<SharedString>, i32)> = vec![];
    with(|st| {
        for (key, mut list, cur) in lists {
            if !list.iter().any(|(v, _)| *v == cur) {
                list.push((cur.clone(), if cur.is_empty() { "System default".into() } else { cur.clone() }));
            }
            let idx = list.iter().position(|(v, _)| *v == cur).unwrap_or(0) as i32;
            out.push((model(list.iter().map(|(_, l)| ss(l)).collect()), idx));
            st.choices.insert(key, list);
        }
    });
    let mut it = out.into_iter();
    let (m, i) = it.next().unwrap(); ui.set_agent_names(m); ui.set_agent_index(i);
    ui.set_local_model(ss(&s.local_model));
    let (m, i) = it.next().unwrap(); ui.set_term_names(m); ui.set_term_index(i);
    let (m, i) = it.next().unwrap(); ui.set_editor_names(m); ui.set_editor_index(i);
    let (m, i) = it.next().unwrap(); ui.set_browser_names(m); ui.set_browser_index(i);
    let (m, i) = it.next().unwrap(); ui.set_files_names(m); ui.set_files_index(i);
    let (m, i) = it.next().unwrap(); ui.set_engine_names(m); ui.set_engine_index(i);
    let (m, i) = it.next().unwrap(); ui.set_voice_names(m); ui.set_voice_index(i);
    let (m, i) = it.next().unwrap(); ui.set_speed_names(m); ui.set_speed_index(i);
    let kokoro = speech::kokoro().is_some();
    ui.set_voice_enabled(kokoro && (s.voice_engine == "kokoro" || s.voice_engine == "auto"));
    ui.set_auto_update(s.auto_update);
    ui.set_mail_on(s.mail);
    ui.set_titles_on(s.window_titles);
    ui.set_notify_on(s.notify);
    ui.set_os_keys(ss(if cfg!(windows) {
        "Anywhere in Windows: Ctrl+Alt+F9 opens Cove, Ctrl+Alt+F10 starts listening. To change them, open the Cove shortcut in the Start menu folder, then Properties, Shortcut key."
    } else {
        "Anywhere on your desktop: bind a key to “cove --listen” in your desktop's keyboard settings (the README shows niri, Hyprland, sway, GNOME and KDE)."
    }));
    ui.set_update_note(ss(&if update::managed() {
        format!("Version {}. New versions come from GitHub; Cove asks before it installs one.", update::VERSION)
    } else {
        format!("Version {}. This copy was not installed with the installer, so it does not update itself.", update::VERSION)
    }));
    ui.set_chat_folder(ss(&s.chat_dir));
    ui.set_voice_note(ss(voice_note(kokoro)));
    ui.set_theme_index(THEMES.iter().position(|t| *t == s.theme).unwrap_or(0) as i32);
    ui.set_glass_index(GLASS.iter().position(|t| *t == s.glass).unwrap_or(0) as i32);
    ui.set_vault(ss(&s.vault));
    ui.set_scan_dirs(model(s.scan_dirs.iter().map(|d| ScanItem { path: ss(&d.path), collection: ss(&d.collection) }).collect()));
    ui.set_hidden(model(s.hidden.iter().map(ss).collect()));
    ui.set_platform_note(ss(platform::glass_note()));
}

const SPEEDS: &[(&str, &str)] = &[("0.85", "Slower"), ("1", "Normal"), ("1.15", "Faster"), ("1.3", "Fastest")];

/// Voice engines for Settings, each marked when it is not installed (the choice then falls back to espeak-ng).
fn engines() -> Vec<(String, String)> {
    let mark = |ok: bool, l: &str| if ok { l.to_string() } else { format!("{l} (not installed)") };
    let piper = (launch::which("piper-tts").is_some() || launch::which("piper").is_some()) && speech::piper_voice().is_some();
    vec![
        ("auto".into(), "Best installed".into()),
        ("kokoro".into(), mark(speech::kokoro().is_some(), "Kokoro (natural)")),
        ("piper".into(), mark(piper, "Piper")),
        ("espeak".into(), mark(launch::which("espeak-ng").is_some(), "espeak-ng (robotic)")),
    ]
}

/// Which voice input and output this machine has, for the Settings caption.
fn voice_note(kokoro: bool) -> String {
    let model = dirs::data_dir()
        .and_then(|d| std::fs::read_to_string(d.join("com.pais.handy/settings_store.json")).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v["settings"]["selected_model"].as_str().map(str::to_string));
    let input = match (launch::which("handy").is_some(), model) {
        _ if asr::installed().is_some() => "Hold Talk, or the Copilot key with Cove in front, and speak: your words appear in the box, and you send them. A short press keeps listening until the next one. Call is for talking back and forth: Cove answers aloud and nothing is written. Speech to text: Parakeet in ~/.local/share/asr.".to_string(),
        (false, _) => "Voice input needs Handy (handy.computer).".to_string(),
        (true, m) => format!("Voice input: Handy{}. Hold Talk or the Copilot key and speak; Handy writes your words into the box. A call needs the speech model from the README.", m.map(|m| format!(" with {m}")).unwrap_or_default()),
    };
    let output = if kokoro { " Kokoro lives in ~/.local/share/kokoro." } else { " For a natural voice, put a Kokoro model in ~/.local/share/kokoro (see the README)." };
    format!("{input}{output} Changing the chat folder starts a fresh chat list; older chats stay in the old folder.")
}

fn save(st: &State) {
    if let Err(e) = st.s.save() {
        eprintln!("settings not saved: {e}");
    }
}

// ---- theme -----------------------------------------------------------------

fn apply_theme(ui: &AppWindow) {
    let (pref, glass, sys_dark) = with(|st| (st.s.theme.clone(), st.s.glass.clone(), st.sys_dark));
    let dark = match pref.as_str() { "light" => false, "dark" => true, _ => sys_dark };
    let t = ui.global::<Theme>();
    t.set_dark(dark);
    t.set_alpha(platform::glass_alpha(&glass));
    #[cfg(any(windows, target_os = "macos"))]
    apply_vibrancy(ui, dark, &glass);
}

#[cfg(any(windows, target_os = "macos"))]
fn apply_vibrancy(ui: &AppWindow, dark: bool, glass: &str) {
    use slint::winit_030::WinitWindowAccessor;
    if glass == "solid" {
        return;
    }
    ui.window().with_winit_window(|w| {
        #[cfg(windows)]
        let _ = window_vibrancy::apply_mica(w, Some(dark));
        #[cfg(target_os = "macos")]
        let _ = window_vibrancy::apply_vibrancy(w, window_vibrancy::NSVisualEffectMaterial::UnderWindowBackground, None, None);
        let _ = dark;
    });
}

// ---- actions ---------------------------------------------------------------

fn report(ui: &AppWindow, r: std::io::Result<()>, what: &str) {
    if let Err(e) = r {
        say(ui, &format!("Could not open {what}: {e}. Check Settings."));
    }
}

/// A line from Cove: on the page where there is a conversation, else for a moment at the foot of the page.
fn say(ui: &AppWindow, text: &str) {
    if !matches!(ui.get_page().as_str(), "today" | "chat" | "project") {
        ui.set_toast(ss(text));
        let w = ui.as_weak();
        return with(|st| st.toast.start(slint::TimerMode::SingleShot, Duration::from_secs(8), move || { if let Some(ui) = w.upgrade() { ui.set_toast(ss("")) } }));
    }
    with(|st| {
        tell(&mut st.conv, text, false);
        if let Some(c) = &mut st.call { c.owed += 1; let _ = c.say.send((speech::generation(), text.to_string())); }
    });
    show_end(ui);
}

fn tell(c: &mut Conv, text: &str, user: bool) {
    c.msgs.push(day::Said { text: text.to_string(), user, meta: String::new(), at: now() });
}

/// Handy's remote commands, in order, off the UI thread (each hands its message to the running Handy).
/// A command run while Handy is not running becomes Handy itself and never exits, so Handy is started
/// first, and no command is waited on for more than 5 s.
fn handy(cmds: &[&'static str]) {
    use std::process::Stdio;
    let cmds = cmds.to_vec();
    std::thread::spawn(move || {
        let running = sysinfo::System::new().ok().is_none_or(|mut sys| {
            sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
            sys.processes().values().any(|p| p.name() == "handy")
        });
        if !running {
            let _ = crate::platform::bg("handy").arg("--start-hidden").stdout(Stdio::null()).stderr(Stdio::null()).spawn();
            std::thread::sleep(Duration::from_secs(3));
        }
        for c in cmds {
            let Ok(mut ch) = crate::platform::bg("handy").arg(c).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return };
            for _ in 0..50 {
                if !matches!(ch.try_wait(), Ok(None)) { break; }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    });
}

fn voice(st: &State) -> speech::Voice {
    speech::Voice { engine: st.s.voice_engine.clone(), voice: st.s.voice.clone(), speed: st.s.voice_speed }
}

fn say_user(text: &str) {
    with(|st| tell(&mut st.conv, text, true));
}

/// Go to the project's open terminal, or continue where it was left, or start.
fn start_project(ui: &AppWindow, i: usize) {
    let (used, open) = with(|st| { let p = st.projects[i].clone(); (p.sessions > 0, st.open_in(&p.root)) });
    if open.iter().any(|a| a.window.as_deref().is_some_and(live::focus)) { return; }
    launch_project(ui, i, if used { Mode::Continue } else { Mode::New(None) });
}

fn launch_project(ui: &AppWindow, i: usize, mode: Mode) {
    let (s, root) = with(|st| (st.s.clone(), st.projects[i].root.clone()));
    report(ui, launch::agent(&s, &root, mode), "the terminal");
}

fn run_action(ui: &AppWindow, root: &str, a: &info::Action) {
    let s = with(|st| st.s.clone());
    let cwd = Path::new(root).join(&a.cwd);
    if let Some(f) = &a.file {
        return report(ui, launch::system_open(&cwd.join(f).to_string_lossy()), &a.label);
    }
    let missing: Vec<&String> = a.needs.iter().filter(|n| !Path::new(root).join(n).exists()).collect();
    if !missing.is_empty() {
        let prompt = format!("Restore what '{}' needs in this project (read REINSTALL.md; tell me the download size before downloading), then start it.", a.label);
        let root = root.to_string();
        ui.set_notice_title(ss(format!("{} isn't set up here", a.label)));
        ui.set_notice_text(ss("Your coding agent can install what it needs. It tells you the download size first."));
        ui.set_notice_action(ss("Set it up"));
        let weak = ui.as_weak();
        with(|st| st.notice = Some(Box::new(move || {
            if let Some(ui) = weak.upgrade() {
                let s = with(|st| st.s.clone());
                report(&ui, launch::agent(&s, &root, Mode::New(Some(&prompt))), "the terminal");
            }
        })));
        ui.set_notice_open(true);
        return;
    }
    let Some(cmd) = &a.cmd else { return };
    report(ui, launch::terminal(&s, &cwd.to_string_lossy(), Some(cmd)), &a.label);
    if let Some(url) = a.url.clone() {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(5));
            let _ = launch::browser(&s, &url);
        });
    }
}

fn ask(ui: &AppWindow, text: &str) {
    let text = text.trim();
    // quick capture into the vault inbox: "note: …", "todo: …"
    let lower = text.to_lowercase();
    for (pre, todo) in [("note:", false), ("todo:", true), ("idea:", false)] {
        if let Some(rest) = lower.strip_prefix(pre).map(|_| text[pre.len()..].trim()) {
            let vault = with(|st| st.s.vault.clone());
            if rest.is_empty() {
                return say(ui, &format!("Write it after “{pre}”."));
            }
            if vault.is_empty() {
                return say(ui, "Set a notes vault in Settings to keep notes.");
            }
            match desk::capture(&vault, rest, todo) {
                Ok(_) => { say(ui, &format!("Saved to the vault inbox{}.", if todo { " as a to-do" } else { "" })); refresh_desk(ui); }
                Err(e) => say(ui, &format!("Could not save it: {e}")),
            }
            return;
        }
    }
    say_user(text);
    if let Some(all) = assist::asks_reopen(text) {
        let mut w = with(|st| st.wins.last());
        if !all { w.truncate(1); }
        return reopen(ui, w);
    }
    let (projects, chatting) = with(|st| (st.visible(), st.conv.side && st.conv.sid.is_some()));
    let calling = with(|st| st.call.is_some());
    if let Some(name) = router::new_project(text, &projects).filter(|_| !calling) {
        say(ui, "Where should it live?");
        open_new(ui, &name, if chatting { "" } else { text });
        return ui.set_new_from_chat(chatting); // mid-chat, "make this a project" takes the chat with it
    }
    if let Some((k, order)) = router::order(text, &projects) {
        let i = with(|st| st.order[k]);
        return carry_out(ui, i, order, text);
    }
    // a project's name and nothing else: its page
    if let Some(k) = projects.iter().position(|p| p.name.eq_ignore_ascii_case(text)).filter(|_| !calling) {
        with(|st| { st.conv.msgs.pop(); });
        let i = with(|st| st.order[k]);
        return show_project(ui, i);
    }
    chat_send(ui, text)
}

/// A short order on one project: "open lexika", "run the geoai app", "continue quill".
fn carry_out(ui: &AppWindow, i: usize, order: router::Order, text: &str) {
    let p = with(|st| st.projects[i].clone());
    if order == router::Order::Run {
        let t = text.to_lowercase();
        let acts = info::actions(&p.root);
        if let Some(a) = acts.iter().find(|a| a.label.to_lowercase().split_whitespace().any(|w| w.len() > 3 && t.contains(w))).or(acts.first()) {
            say(ui, &format!("Starting {}…", a.label));
            return run_action(ui, &p.root, a);
        }
    }
    let cont = order == router::Order::Continue && p.sessions > 0;
    open_session(ui, i, if cont { Mode::Continue } else { Mode::New(None) });
}

/// Go to the project's open terminal, or open one.
fn open_session(ui: &AppWindow, i: usize, mode: Mode) {
    let (name, open) = with(|st| { let p = st.projects[i].clone(); (p.name, st.open_in(&p.root)) });
    if open.iter().any(|a| a.window.as_deref().is_some_and(live::focus)) {
        return say(ui, &format!("{name} is already open: here is its window."));
    }
    say(ui, &format!("{} {name}.", if matches!(mode, Mode::New(_)) { "Opening" } else { "Continuing" }));
    launch_project(ui, i, mode);
}

/// Give `task` to the project's agent: typed into its open terminal, or in a new one. Its line on today's page,
/// named `label`, opens at once and stays open until there is a result.
fn deliver(ui: &AppWindow, i: usize, label: &str, task: &str, cont: bool) {
    let (s, p, mut open) = with(|st| { let p = st.projects[i].clone(); let o = st.open_in(&p.root); (st.s.clone(), p, o) });
    let begin = |tool: &str, pid: u32| {
        with(|st| st.day.begin(now(), &p.root, tool, pid, label, task));
        if with(|st| st.call.is_some()) { show(ui); } // the reply said so
        else if ui.get_page() == "chat" { say(ui, &format!("{} works on it in {}. You can follow it on today's page.", launch::label(tool), p.name)); } else { show_end(ui); }
    };
    // one opened seconds ago is not in the list of agents yet
    for t in term::open(&p.root) {
        if !open.iter().any(|a| a.term == Some(t)) { open.push(live::Agent { root: p.root.clone(), tool: s.agent.clone(), term: Some(t), ..Default::default() }) }
    }
    let mut why = None;
    for a in &open {
        let r = match a.term { _ if a.state == "waiting" => Err(term::No::Asks), Some(t) => term::send(t, task), None => Err(term::No::Gone) };
        match r {
            Ok(()) => {
                if let Some(w) = &a.window { live::focus(w); }
                return begin(&a.tool, a.pid);
            }
            Err(term::No::Gone) if a.term.is_some() => {} // it closed a moment ago
            Err(e) => { why.get_or_insert((a.window.clone(), e)); }
        }
    }
    if let Some((window, e)) = why {
        let copied = platform::copy(task);
        if let Some(w) = window { live::focus(&w); }
        let e = match e {
            term::No::Asks => "is waiting for your answer, so I did not type into it. Answer it first",
            term::No::Typing => "has text you have not sent yet, so I did not type into it",
            term::No::Gone => "was not opened by this version of Cove, so I cannot type into it",
        };
        return say(ui, &format!("The open {} terminal {e}. {}", p.name, if copied { "The task is copied: paste it there.".to_string() } else { format!("The task: {task}") }));
    }
    let mode = if cont && p.sessions > 0 { Mode::ContinueWith(task) } else { Mode::New(Some(task)) };
    match launch::agent(&s, &p.root, mode) {
        Ok(()) => begin(&s.agent, 0),
        e => report(ui, e, "the terminal"),
    }
}

/// Carry out one action of a reply. The reply is a model's text: only projects Cove knows, only documents inside them.
fn perform(ui: &AppWindow, a: &assist::Act) {
    use assist::Do;
    match &a.what {
        Do::New { name, task } => { end_call(ui); return open_new(ui, &name.chars().take(60).collect::<String>(), task); }
        Do::Reopen(ids) => {
            let w = with(|st| st.wins.closed()).into_iter().filter(|w| ids.contains(if w.id.is_empty() { &w.root } else { &w.id })).collect();
            return reopen(ui, w);
        }
        _ => {}
    }
    let Some(i) = with(|st| st.find(a.root.trim_end_matches('/'))) else { return say(ui, "I could not tell which project that is. Try its name.") };
    match &a.what {
        Do::Task { task, cont } => deliver(ui, i, &a.label, task, *cont),
        Do::Todo(t) => {
            let (name, file) = with(|st| { let p = st.projects[i].clone(); (p.name, st.notes(&p.root).roadmap()) });
            let Some(file) = file else { return say(ui, &format!("{name} has no notes in the vault to keep to-dos in.")) };
            match info::add_todo(&file, t) {
                Ok(()) => { with(|st| st.notes.clear()); refresh_project(ui); say(ui, &format!("Added to the to-dos of {name}.")); }
                Err(e) => say(ui, &format!("Could not add it: {e}")),
            }
        }
        Do::Open(o) => match o.as_str() {
            "terminal" => open_session(ui, i, Mode::New(None)),
            "page" => show_project(ui, i),
            "editor" | "files" | "github" | "notes" => tool(ui, o, i),
            file => {
                let root = with(|st| st.projects[i].root.clone());
                // links resolved first, so neither ../ nor a symlink leads out of the project
                let f = Path::new(&root).join(file).canonicalize().ok().filter(|f| f.is_file() && assist::is_document(&f.to_string_lossy()) && Path::new(&root).canonicalize().is_ok_and(|r| f.starts_with(r)));
                match f {
                    Some(f) => report(ui, launch::system_open(&f.to_string_lossy()), file),
                    None => say(ui, &format!("I could not find {file} in that project.")),
                }
            }
        },
        Do::New { .. } | Do::Reopen(_) => {}
    }
}

/// A suggestion under a reply was picked, or its reply asked to run it at once.
fn run_card(ui: &AppWindow, k: usize, n: usize) {
    let Some((reply, a)) = with(|st| st.conv.msgs.get(k).map(|m| m.text.clone())).and_then(|r| assist::acts(&r).into_iter().nth(n).map(|a| (r, a))) else { return };
    // used before: go to where the work is instead of sending it twice
    if !with(|st| st.acted.insert((reply, n))) && matches!(a.what, assist::Do::Task { .. }) {
        let open = with(|st| st.open_in(a.root.trim_end_matches('/')));
        if open.iter().any(|x| x.window.as_deref().is_some_and(live::focus)) { return; }
    }
    perform(ui, &a);
    show(ui);
}

/// A row's button: at the head of today's page, or a suggestion under a reply.
fn row_act(ui: &AppWindow, key: i32) {
    if key < page::ROWS { return run_card(ui, key as usize / 16, key as usize % 16); }
    let Some(row) = with(|st| st.rows.get((key - page::ROWS) as usize).cloned()) else { return };
    let start = |i: usize, text: &str, when: &str| {
        let on = with(|st| { let root = st.projects[i].root.clone(); st.day.runs.iter().any(|r| r.end == 0 && r.root == root && r.text == text) });
        if on { return tool(ui, "window", i); }
        let when = if when.is_empty() { String::new() } else { format!(" (date: {when})") };
        deliver(ui, i, text, &format!("Help me finish this task from my notes: \"{text}\"{when}. First read the project's notes, tell me briefly where it stands and what you suggest, and ask me before you start anything large or submit anything."), true)
    };
    match row {
        page::Row::Due { i, text, when } => start(i, &text, &when),
        page::Row::Todo { of: Some((i, text)), .. } => start(i, &text, ""),
        page::Row::Ask(t) => { say_user(&t); chat_send(ui, &t); }
        page::Row::Url(u) => if safe_url(&u) { let s = with(|st| st.s.clone()); report(ui, launch::browser(&s, &u), "the browser") },
        page::Row::Look(i) => show_project(ui, i),
        page::Row::Window(i) => tool(ui, "window", i),
        page::Row::Reopen => { let w = with(|st| st.wins.last()); reopen(ui, w) }
        page::Row::Todo { of: None, .. } | page::Row::Nothing => {}
    }
}

/// The button of an agent's own line: to its terminal.
fn run_act(ui: &AppWindow, key: i32) {
    let Some(r) = with(|st| st.day.runs.get((key - page::RUNS).max(0) as usize).cloned()) else { return };
    let win = with(|st| st.agents.iter().find(|a| a.pid == r.pid).and_then(|a| a.window.clone()));
    if win.as_deref().is_some_and(live::focus) { return; }
    match with(|st| st.find(&r.root)) { Some(i) => tool(ui, "window", i), None => say(ui, "I could not find its window.") }
}

/// The arrange editor's rows: every card kind in the user's saved order, with its on/off state.
fn arrange_rows(ui: &AppWindow) {
    let rows = with(|st| {
        let mut kinds: Vec<(&str, &str)> = page::CARD_KINDS.to_vec();
        kinds.sort_by_key(|(k, _)| st.s.card_order.iter().position(|o| o == k).unwrap_or(usize::MAX));
        kinds.into_iter().map(|(k, label)| CardMeta { kind: ss(k), title: ss(label), hidden: st.s.card_hidden.iter().any(|h| h == k) }).collect::<Vec<_>>()
    });
    ui.set_arrange_rows(model(rows));
}

fn open_arrange(ui: &AppWindow) {
    arrange_rows(ui);
    ui.set_arrange_open(true);
}

fn arrange_move(ui: &AppWindow, from: usize, to: usize) {
    with(|st| {
        let mut ord: Vec<String> = if st.s.card_order.is_empty() { page::CARD_KINDS.iter().map(|(k, _)| k.to_string()).collect() } else { st.s.card_order.clone() };
        for (k, _) in page::CARD_KINDS { if !ord.iter().any(|o| o == k) { ord.push(k.to_string()); } }
        if from < ord.len() && to < ord.len() { let x = ord.remove(from); ord.insert(to, x); }
        st.s.card_order = ord;
        let _ = st.s.save();
    });
    arrange_rows(ui);
}

fn arrange_hide(ui: &AppWindow, kind: &str, hidden: bool) {
    with(|st| {
        st.s.card_hidden.retain(|h| h != kind);
        if hidden { st.s.card_hidden.push(kind.to_string()); }
        let _ = st.s.save();
    });
    arrange_rows(ui);
}

fn page_menu(ui: &AppWindow, k: usize) {
    let Some(key) = with(|st| st.menu.get(k).cloned()) else { return };
    match key.as_str() {
        "terminal" => chat_in_terminal(ui),
        "project" => {
            let first = with(|st| st.conv.msgs.iter().find(|m| m.user).map(|m| m.text.clone()).unwrap_or_default());
            open_new(ui, "", &first);
            ui.set_new_from_chat(true);
        }
        "new" => new_chat(ui),
        "arrange" => open_arrange(ui),
        "rename" | "delete" => {
            ui.set_cm_id(ss(with(|st| st.conv.sid.clone()).unwrap_or_default()));
            ui.set_cm_title(ui.get_heading());
            ui.set_chat_dialog(ss(key));
        }
        a => if let Some(a) = a.strip_prefix("agent:") { ask_agent(ui, a) },
    }
}

/// The same conversation, as a full session of its agent.
fn chat_in_terminal(ui: &AppWindow) {
    let Some(sid) = with(|st| st.conv.sid.clone()) else { return say(ui, "Ask something first, then open it in a terminal.") };
    if with(|st| st.conv.pending.is_some()) { return say(ui, "Wait for the reply first."); }
    let mut s = with(|st| st.s.clone());
    s.agent = launch::chat_agent(&s).to_string();
    report(ui, launch::agent(&s, &chat::chat_dir().to_string_lossy(), Mode::Resume(&sid)), "the terminal");
}

/// Another agent answers from here on, with the conversation so far.
fn ask_agent(ui: &AppWindow, to: &str) {
    let from = with(|st| launch::chat_agent(&st.s).to_string());
    if to == from { return; }
    if with(|st| st.conv.pending.is_some()) { return say(ui, "Wait for the reply first."); }
    with(|st| { st.s.chat_agent = to.to_string(); save(st); });
    agent_changed(&from);
    refresh_settings(ui);
    refresh_chats(ui);
    sidebar(ui);
    say(ui, &format!("{} answers from here on.", launch::label(to)));
}

/// The chat agent may have changed: its sessions are its own, so conversations are handed over with the next message.
fn agent_changed(from: &str) {
    with(|st| {
        let to = launch::chat_agent(&st.s).to_string();
        chat::set_agent(&to, &st.s.local_model);
        if to == from { return; }
        let from = launch::label(from);
        for c in std::iter::once(&mut st.conv).chain(st.parked.as_mut()) {
            if c.sid.take().is_some() { c.carry = Some(handover(&c.msgs, from)); }
            c.facts_at = None;
        }
    });
}

/// Open closed agent windows again, each on the session it had.
fn reopen(ui: &AppWindow, list: Vec<wins::Win>) {
    let mut s = with(|st| st.s.clone());
    let (mut done, mut gone) = (vec![], vec![]);
    for w in list.into_iter().take(10) {
        let name = launch::window_title(&w.root);
        let dir = if Path::new(&w.cwd).is_dir() { &w.cwd } else { &w.root };
        // Claude Code keeps no file for a session nothing was typed in: that one starts fresh
        let kept = w.tool != "claude" || scan::claude_dir().join("projects").join(scan::encode(dir)).join(format!("{}.jsonl", w.id)).is_file();
        let mode = if w.id.is_empty() { Mode::Continue } else if kept { Mode::Resume(&w.id) } else { Mode::New(None) };
        s.agent = w.tool.clone();
        if Path::new(dir).is_dir() && launch::agent(&s, dir, mode).is_ok() {
            with(|st| st.wins.list.retain(|x| *x != w)); // it is listed again once it runs
            done.push(name);
        } else {
            gone.push(name);
        }
    }
    say(ui, &match (done.len(), gone.len()) {
        (0, 0) => "No closed windows to reopen. I remember the agent terminals that were open while Cove was running.".to_string(),
        (_, 0) => format!("Reopened {}.", done.join(", ")),
        (0, _) => format!("Could not reopen {}.", gone.join(", ")),
        _ => format!("Reopened {}. Could not reopen {}.", done.join(", "), gone.join(", ")),
    });
}

fn open_new(ui: &AppWindow, name: &str, prompt: &str) {
    ui.set_new_from_chat(false); // only "Make it a project" moves the chat; it sets this after
    let loc = with(|st| st.s.scan_dirs.first().map(|d| d.path.clone()).unwrap_or_else(scan::home));
    ui.set_new_name(ss(name.split_whitespace().collect::<Vec<_>>().join("-")));
    ui.set_new_location(ss(loc));
    ui.set_new_prompt(ss(prompt));
    ui.set_new_error(ss(""));
    ui.set_new_open(true);
}

fn create_project(ui: &AppWindow, name: &str, base: &str, prompt: &str) {
    if let Some((url, folder)) = clone_target(name) {
        return clone_project(ui, url, folder, base, prompt);
    }
    let name = name.trim();
    if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
        return ui.set_new_error(ss("The name is empty or contains a slash."));
    }
    if !Path::new(base.trim()).is_absolute() {
        return ui.set_new_error(ss("The location must be a full path."));
    }
    let path = Path::new(base.trim()).join(name);
    if let Err(e) = std::fs::create_dir_all(&path) {
        return ui.set_new_error(ss(format!("Could not create it: {e}")));
    }
    let path = path.to_string_lossy().into_owned();
    if scan::place(&path, &with(|st| st.s.clone())).is_none() {
        let _ = scan::add_extra(&path);
    }
    ui.set_new_open(false);
    let s = with(|st| st.s.clone());
    if ui.get_new_from_chat() {
        if with(|st| st.conv.pending.is_some()) { ui.set_new_open(true); return ui.set_new_error(ss("Wait for the reply, then try again.")); }
        if let Some(sid) = with(|st| st.conv.sid.take()) {
            // the idea chat moves into the new folder and continues there
            match chat::move_session(&sid, &path) {
                Ok(()) => {
                    report(ui, launch::terminal(&s, &path, Some(&launch::agent_cmd_in("claude", &Mode::Resume(&sid), &[]))), "the terminal");
                    if with(|st| st.conv.side) { go(ui, "today"); }
                    refresh_chats(ui);
                    say(ui, &format!("Moved the chat into {name} and opened it there."));
                }
                Err(e) => { with(|st| st.conv.sid = Some(sid)); say(ui, &format!("Created {name}, but could not move the chat: {e}")); }
            }
            return rescan(ui);
        }
    }
    let p = prompt.trim();
    report(ui, launch::agent(&s, &path, Mode::New(if p.is_empty() { None } else { Some(p) })), "the terminal");
    rescan(ui);
}

/// A repository URL typed as the new project's name: (url, folder it clones into).
fn clone_target(s: &str) -> Option<(String, String)> {
    let s = s.trim().trim_end_matches('/');
    let web = s.starts_with("https://") || s.starts_with("ssh://");
    if !(web && s.matches('/').count() >= 4 || s.starts_with("git@") && s.contains(':')) || s.contains(char::is_whitespace) {
        return None;
    }
    let last = s.rsplit(['/', ':']).next()?;
    let folder = last.strip_suffix(".git").unwrap_or(last);
    if folder.is_empty() || folder.starts_with(['.', '-']) {
        return None;
    }
    Some((s.to_string(), folder.to_string()))
}

/// git clone on a thread; then the new project's page opens, and the agent starts if a prompt was given.
fn clone_project(ui: &AppWindow, url: String, folder: String, base: &str, prompt: &str) {
    if !Path::new(base.trim()).is_absolute() {
        return ui.set_new_error(ss("The location must be a full path."));
    }
    let path = Path::new(base.trim()).join(&folder);
    if path.exists() {
        return ui.set_new_error(ss(format!("{} already exists.", path.display())));
    }
    ui.set_new_open(false);
    say(ui, &format!("Cloning {folder}…"));
    let (path, prompt) = (path.to_string_lossy().into_owned(), prompt.trim().to_string());
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        // no terminal to ask for a password: fail with git's message instead of hanging
        let out = platform::bg("git").args(["clone", "--", &url, &path]).env("GIT_TERMINAL_PROMPT", "0").stdin(std::process::Stdio::null()).output();
        let err = match out {
            Ok(o) if o.status.success() => None,
            Ok(o) => {
                let e = String::from_utf8_lossy(&o.stderr);
                // GitHub answers a missing and a private repo alike: git then wants a password it may not ask for
                Some(if e.contains("terminal prompts disabled") {
                    "it was not found, or it is private and git has no sign-in for it (run gh auth setup-git once).".into()
                } else {
                    e.lines().rfind(|l| !l.trim().is_empty()).unwrap_or("git clone failed").trim_start_matches("fatal: ").to_string()
                })
            }
            Err(e) => Some(format!("Git did not start ({e}).")),
        };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if let Some(e) = err {
                return say(&ui, &format!("Could not clone {folder}: {e}"));
            }
            let s = with(|st| st.s.clone());
            if scan::place(&path, &s).is_none() {
                let _ = scan::add_extra(&path);
            }
            rescan(&ui);
            say(&ui, &format!("Cloned {folder} into {path}."));
            if let Some(i) = with(|st| st.find(&path)) {
                show_project(&ui, i);
            }
            if !prompt.is_empty() {
                report(&ui, launch::agent(&s, &path, Mode::New(Some(&prompt))), "the terminal");
            }
        });
    });
}

fn tool(ui: &AppWindow, kind: &str, i: usize) {
    let (s, p, notes) = with(|st| { let p = st.projects[i].clone(); let n = st.notes(&p.root); (st.s.clone(), p, n) });
    match kind {
        "editor" => report(ui, launch::editor(&s, &p.root), "the editor"),
        "terminal" => report(ui, launch::terminal(&s, &p.root, None), "the terminal"),
        "files" => report(ui, launch::files(&s, &p.root), "the file manager"),
        "github" => match launch::github_url(&p.root) {
            Some(u) => report(ui, launch::browser(&s, &u), "the browser"),
            None => say(ui, &format!("{} has no GitHub remote.", p.name)),
        },
        "notes" => if let Some(d) = notes.dir { report(ui, launch::editor(&s, &d.to_string_lossy()), "the notes") },
        "window" => { if !with(|st| st.open_in(&p.root)).iter().any(|a| a.window.as_deref().is_some_and(live::focus)) { say(ui, "I could not find its window."); } }
        "copy" => if !platform::copy(&p.root) { say(ui, "Could not reach the clipboard (install wl-clipboard or xclip).") },
        "pin" => {
            with(|st| {
                if let Some(k) = st.s.pinned.iter().position(|r| *r == p.root) { st.s.pinned.remove(k); } else { st.s.pinned.insert(0, p.root.clone()); }
                save(st);
            });
            refresh(ui);
        }
        "hide" => {
            with(|st| { st.s.hidden.push(p.root.clone()); save(st); });
            rescan(ui);
            if ui.get_page() == "project" { go(ui, "list"); }
            say(ui, &format!("Hid {}. Show it again in Settings.", p.name));
        }
        _ => {}
    }
}

// ---- Ctrl+K ------------------------------------------------------------------------

/// Commands the palette offers: (title, words it also answers to, key).
const COMMANDS: &[(&str, &str, &str)] = &[
    ("What should I do next?", "plan suggest", "next"),
    ("Reopen last windows", "restore closed terminals sessions", "reopen"),
    ("New project", "create make", "new"),
    ("New side chat", "ask", "chat"),
    ("Call Cove", "talk voice speak conversation", "call"),
    ("Today", "home general", "today"),
    ("All projects", "list grid", "list"),
    ("Activity", "stats heatmap", "activity"),
    ("Settings", "preferences options", "settings"),
    ("Dark theme", "night", "theme:2"),
    ("Light theme", "day", "theme:1"),
    ("Same theme as the system", "auto", "theme:0"),
    ("Show or hide the sidebar", "collapse expand", "side"),
    ("Check for updates", "version upgrade", "update"),
    ("Start a 25-minute focus timer", "pomodoro countdown block", "focus25"),
    ("Start a 50-minute focus timer", "pomodoro countdown block", "focus50"),
    ("Stop the focus timer", "pomodoro countdown cancel", "focusoff"),
];

/// Fill the palette for `q`: projects, then actions on the best one, commands, sessions where `q` was typed, chats.
fn palette(ui: &AppWindow, q: &str) {
    let ql = q.trim().to_lowercase();
    if ql.is_empty() && find::stale() {
        let ps = with(|st| st.visible());
        std::thread::spawn(move || find::refresh(&ps)); // sessions written since the last look
    }
    let mut rows: Vec<(PalRow, String)> = vec![];
    let pal = |kind: &str, title: String, sub: String| PalRow { kind: ss(kind), title: ss(title), sub: ss(sub) };
    with(|st| {
        let mut ps: Vec<(u32, f64, usize)> = st.order.iter().copied()
            .filter_map(|i| {
                let p = &st.projects[i];
                let sc = if ql.is_empty() { u32::from(p.sessions > 0) } else { find::score(&p.name.to_lowercase(), &ql) };
                (sc > 0).then_some((sc, p.last, i))
            })
            .collect();
        ps.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.total_cmp(&a.1)));
        for (_, _, i) in ps.iter().take(if ql.is_empty() { 4 } else { 6 }) {
            let it = st.item(*i);
            let sub = [if it.used { it.when.to_string() } else { "Not started".into() }, it.note.to_string()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", ");
            rows.push((pal("Project", it.name.to_string(), sub), format!("p:{i}")));
        }
        if let (false, Some(&(_, _, i))) = (ql.is_empty(), ps.first()) {
            let name = st.projects[i].name.clone();
            let agent = launch::label(&st.s.agent).to_string();
            if st.projects[i].sessions > 0 { rows.push((pal("Action", format!("Continue {name}"), format!("The last session, in {agent}")), format!("c:{i}"))); }
            rows.push((pal("Action", format!("New session in {name}"), agent.clone()), format!("n:{i}")));
            rows.push((pal("Action", format!("Terminal in {name}"), String::new()), format!("t:{i}")));
            rows.push((pal("Action", format!("Open {name} in the editor"), String::new()), format!("e:{i}")));
        }
        for (title, words, key) in COMMANDS {
            let hay = format!("{} {words}", title.to_lowercase());
            if ql.is_empty() && !matches!(*key, "next" | "new" | "chat" | "settings") { continue; }
            if !ql.is_empty() && find::score(&hay, &ql) == 0 { continue; }
            rows.push((pal("Command", title.to_string(), String::new()), format!("a:{key}")));
        }
        if !ql.is_empty() {
            for (bin, label) in launch::AGENTS.iter().filter(|a| a.0 != st.s.agent && launch::which(a.0).is_some()) {
                if find::score(&format!("use {} agent", label.to_lowercase()), &ql) > 0 {
                    rows.push((pal("Command", format!("Use {label}"), "Coding agent".into()), format!("a:agent:{bin}")));
                }
            }
        }
    });
    for (doc, snip) in find::sessions(&ql, 6) {
        let Some(i) = with(|st| st.find(&doc.root)) else { continue };
        let name = with(|st| st.projects[i].name.clone());
        rows.push((pal("Session", format!("{name}, {}", day_word(doc.mtime)), snip), format!("s:{i}:{}", doc.id)));
    }
    if ql.chars().count() >= 2 {
        for (id, title, mt) in chat::list(200).into_iter().filter(|c| c.1.to_lowercase().contains(&ql)).take(4) {
            rows.push((pal("Chat", title, day_word(mt)), format!("h:{id}")));
        }
    }
    if !ql.is_empty() {
        let hits: Vec<wins::Win> = with(|st| st.wins.closed()).into_iter().filter(|w| find::score(&format!("reopen closed window {}", launch::window_title(&w.root).to_lowercase()), &ql) > 0).take(3).collect();
        for w in hits {
            let title = with(|st| st.recent.iter().find(|s| s.id == w.id).map(|s| info::clip(&s.title, 80))).unwrap_or_default();
            let sub = [format!("Closed {}", day_word(w.closed)), title].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(", ");
            rows.push((pal("Window", format!("Reopen {}", launch::window_title(&w.root)), sub), format!("w:{}", if w.id.is_empty() { &w.root } else { &w.id })));
        }
    }
    rows.truncate(15);
    if !ql.is_empty() {
        // anything else is a question for the assistant
        rows.push((pal("Ask", format!("Ask: {}", q.trim()), "Sends it to the assistant".into()), format!("q:{}", q.trim())));
    }
    with(|st| st.pal_keys = rows.iter().map(|r| r.1.clone()).collect());
    ui.set_pal_rows(model(rows.into_iter().map(|r| r.0).collect()));
    ui.set_pal_sel(0);
}

fn open_palette(ui: &AppWindow) {
    ui.set_pal_query(ss(""));
    palette(ui, "");
    ui.set_pal_open(true);
}

/// Run palette row `k`.
fn palette_run(ui: &AppWindow, k: usize) {
    let Some(key) = with(|st| st.pal_keys.get(k).cloned()) else { return };
    ui.set_pal_open(false);
    let (kind, rest) = key.split_once(':').unwrap_or((&key, ""));
    let idx = |r: &str| r.parse::<usize>().ok().filter(|i| with(|st| *i < st.projects.len()));
    match kind {
        "p" => if let Some(i) = idx(rest) { show_project(ui, i) },
        "c" => if let Some(i) = idx(rest) { start_project(ui, i) },
        "n" => if let Some(i) = idx(rest) { launch_project(ui, i, Mode::New(None)) },
        "t" => if let Some(i) = idx(rest) { tool(ui, "terminal", i) },
        "e" => if let Some(i) = idx(rest) { tool(ui, "editor", i) },
        "s" => if let Some((i, id)) = rest.split_once(':').and_then(|(i, id)| Some((idx(i)?, id))) { launch_project(ui, i, Mode::Resume(id)) },
        "h" => open_chat(ui, rest),
        "w" => { let w = with(|st| st.wins.closed()).into_iter().filter(|w| w.id == rest || (w.id.is_empty() && w.root == rest)).take(1).collect(); reopen(ui, w) }
        "q" => submit(ui, rest),
        "a" => match rest {
            "next" => what_next(ui, "What should I do next?"),
            "reopen" => { let w = with(|st| st.wins.last()); reopen(ui, w) }
            "new" => { open_new(ui, "", ""); }
            "chat" => new_chat(ui),
            "call" => start_call(ui),
            "list" => go(ui, "list"),
            "activity" => go(ui, "activity"),
            "settings" => go(ui, "settings"),
            "today" => go(ui, "today"),
            "side" => ui.invoke_toggle_side(),
            "focus25" | "focus50" => { let secs = if rest == "focus25" { 25 * 60 } else { 50 * 60 }; ui.set_focus_total(secs); ui.set_focus_left(secs); ui.set_focus_running(true); go(ui, "today"); }
            "focusoff" => { ui.set_focus_running(false); ui.set_focus_left(0); }
            "update" => { go(ui, "settings"); ui.invoke_check_updates(); }
            r if r.starts_with("theme:") => ui.invoke_set_choice(ss("theme"), r[6..].parse().unwrap_or(0)),
            r if r.starts_with("agent:") => {
                if with(|st| !st.choices.contains_key("agent")) { refresh_settings(ui); }
                if let Some(k) = with(|st| st.choices.get("agent").and_then(|l| l.iter().position(|(b, _)| b == &r[6..]))) { ui.invoke_set_choice(ss("agent"), k as i32) }
            }
            _ => {}
        },
        _ => {}
    }
}

// ---- what next ---------------------------------------------------------------------

/// `question`, asked on today's page.
fn what_next(ui: &AppWindow, question: &str) {
    go(ui, "today");
    say_user(question);
    chat_send(ui, question);
}

/// What the assistant is told along with a message: all of it at first and every ten minutes, else what moves.
fn facts(st: &mut State, full: bool) -> String {
    let now = chrono::Local::now();
    let mut t = if full { assist::RULES.to_string() } else { "Current facts from Cove. The rules and the project list from before still hold.\n".into() };
    t += &format!("\nNow: {}.\n", now.format("%A %-d %B %Y, %H:%M"));
    let open: Vec<String> = st.agents.iter().filter(|a| a.window.is_some() || a.term.is_some()).map(|a| {
        let does = match a.state.as_str() { "working" => "working", "waiting" => "waiting for my answer", _ => "idle" };
        let title = st.recent.iter().find(|s| s.id == a.session).map(|s| format!(", \"{}\"", info::clip(&s.title, 80))).unwrap_or_default();
        format!("- {} ({}), {does}{title}\n", a.root, launch::label(&a.tool))
    }).collect();
    t += &if open.is_empty() { "No agent terminals are open.\n".to_string() } else { format!("Agent terminals open now (a task for one of these projects goes there):\n{}", open.concat()) };
    let closed: Vec<String> = st.wins.closed().iter().take(8).map(|w| {
        let title = st.recent.iter().find(|s| s.id == w.id).map(|s| format!(", \"{}\"", info::clip(&s.title, 60))).unwrap_or_default();
        format!("- id {}: {}, {}{title}\n", if w.id.is_empty() { &w.root } else { &w.id }, w.root, if w.lost { "open at the last shutdown".to_string() } else { format!("closed {} {}", scan::ago(w.closed), when(w.closed)) })
    }).collect();
    if !closed.is_empty() { t += &format!("Closed windows, latest first:\n{}", closed.concat()); }
    if !full { return t; }
    if !st.before.is_empty() { t += &st.before; }
    if let Some(d) = st.desk.take() {
        let today = now.date_naive();
        let due: Vec<String> = d.deadlines.iter().take(25).map(|x| {
            let path = st.of_note(&x.source).map(|i| st.projects[i].root.clone()).unwrap_or_else(|| x.source.clone());
            format!("- {} ({}): {} [{path}]\n", x.date.format("%a %-d %b"), day_tag(x.date, today), info::clip(&x.text, 200))
        }).collect();
        t += &if due.is_empty() { "No dated tasks in my notes.\n".to_string() } else { format!("Dated tasks from my notes, late and coming up:\n{}", due.concat()) };
        if !d.daily.is_empty() { t += &format!("Today's to-do list: {}.\n", d.daily.iter().map(|x| info::clean_md(&x.1)).collect::<Vec<_>>().join("; ")); }
        st.desk = Some(d);
    }
    t += "My projects, last used first:\n";
    let mut order = st.order.clone();
    order.sort_by(|a, b| st.projects[*b].last.total_cmp(&st.projects[*a].last));
    for (n, i) in order.into_iter().take(80).enumerate() {
        let p = st.projects[i].clone();
        let mut line = format!("- {} | {}", p.root, p.collection);
        if n < 40 {
            let notes = st.notes(&p.root);
            if p.sessions > 0 { line += &format!(" | last session {}", scan::ago(p.last)); }
            if let Some(s) = st.recent.iter().find(|s| s.root == p.root) { line += &format!(", \"{}\"", info::clip(&s.title, 80)); }
            if !notes.desc.is_empty() { line += &format!(" | {}", info::clip(&notes.desc, 90)); }
            if n < 12 {
                if let Some(g) = st.health.get(&p.root).and_then(|h| h.git.as_ref()).filter(|g| g.changed + g.ahead > 0) { line += &format!(" | git: {} uncommitted, {} unpushed", g.changed, g.ahead); }
                if !notes.todo.is_empty() { line += &format!(" | {} open to-dos, first: {}", notes.todo.len(), notes.todo.iter().take(2).map(|x| info::clip(x, 100)).collect::<Vec<_>>().join("; ")); }
            }
        }
        t += &line;
        t += "\n";
    }
    t
}

/// More on the project a message names: its to-dos, its session log and its documents. Reads files: off the UI thread.
fn about(p: &Project, n: &info::Notes) -> String {
    let mut t = format!("\nMore on {}, which I just named:\n", p.root);
    if !n.desc.is_empty() { t += &format!("{}\n", n.desc); }
    if !n.todo.is_empty() { t += &format!("Open to-dos ({} done): {}\n", n.done, n.todo.iter().take(15).cloned().collect::<Vec<_>>().join("; ")); }
    if let Some(log) = n.dir.as_ref().and_then(|d| std::fs::read_to_string(d.join("sessions.md")).ok()) {
        // the newest entry is at the top in some logs and at the end in others
        let c: Vec<char> = log.chars().collect();
        t += &if c.len() <= 4000 { format!("Session log:\n{log}\n") } else { format!("Session log, its start and its end:\n{}\n…\n{}\n", c[..2500].iter().collect::<String>(), c[c.len() - 1500..].iter().collect::<String>()) };
    }
    let docs = assist::documents(&p.root, 25);
    if !docs.is_empty() { t += &format!("Its documents, newest first: {}\n", docs.join(", ")); }
    t
}

// ---- data loading ---------------------------------------------------------------

fn rescan(ui: &AppWindow) {
    let s = with(|st| st.s.clone());
    let projects = scan::collect(&s);
    let vault_idx = info::vault_index(&s);
    with(|st| {
        st.scan_gen += 1;
        st.colls = scan::collections(&st.s);
        st.put_projects(projects, vault_idx);
    });
    if ui.get_page() == "settings" { refresh_settings(ui); }
    refresh(ui);
    refresh_project(ui);
    load_recent(ui);
}

/// Read the latest sessions, off the UI thread, then fill what depends on them.
fn load_recent(ui: &AppWindow) {
    let weak = ui.as_weak();
    let (projects, gen) = with(|st| (st.visible(), st.scan_gen));
    std::thread::spawn(move || {
        let recent = scan::recent_sessions(&projects, 30);
        std::thread::spawn(move || find::refresh(&projects)); // Ctrl+K's session search
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if with(|st| st.scan_gen != gen) { return; } // the agent or the folders changed meanwhile
            with(|st| st.recent = recent);
            refresh(&ui);
            ui.set_loaded(true);
            load_activity(&ui);
            refresh_desk(&ui);
            refresh_chats(&ui);
        });
    });
}

/// Look for new sessions, projects and notes in the background, and show them if there are any.
fn freshen(ui: &AppWindow) {
    let (s, gen, old) = with(|st| { st.scan_at = std::time::Instant::now(); (st.s.clone(), st.scan_gen, st.visible()) });
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let projects = scan::collect(&s);
        let vault_idx = info::vault_index(&s);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            if with(|st| st.scan_gen != gen) { return; }
            let changed = projects != old;
            with(|st| st.put_projects(projects, vault_idx));
            if !changed { return refresh_project(&ui); } // its notes may have changed
            refresh(&ui);
            refresh_project(&ui);
            load_recent(&ui);
        });
    });
}

fn window_focused(ui: &AppWindow) -> bool {
    use slint::winit_030::WinitWindowAccessor;
    ui.window().with_winit_window(|w| w.has_focus()).unwrap_or(true)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "--term") {
        std::process::exit(term::run(&args[2..])); // an agent in its terminal window, see term.rs
    }
    let listen_now = args.iter().any(|a| a == "--listen");
    let find_now = args.iter().any(|a| a == "--find"); // a desktop shortcut for Ctrl+K
    // a plain launch or a shortcut goes to the hub that is already open
    if (args.len() == 1 || ((listen_now || find_now) && args.len() == 2)) && ipc::send(if listen_now { "listen" } else if find_now { "find" } else { "show" }) {
        return;
    }
    if args.iter().any(|a| a == "--mic-test") {
        // print the microphone level for 4 s, to check the orb's voice input
        let Some(m) = mic::Mic::open() else { return eprintln!("no microphone") };
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(100));
            println!("{:.3}", m.level());
        }
        return;
    }
    if args.iter().any(|a| a == "--talk-test") {
        // print what talk mode hears for 20 s, to check the speech model and the microphone
        if asr::installed().is_none() { return eprintln!("talk mode is not installed (see the README)"); }
        let t = std::time::Instant::now();
        let Some(live) = asr::Live::start() else { return eprintln!("no microphone") };
        let mut last = asr::Heard::default();
        while t.elapsed() < Duration::from_secs(20) {
            let h = live.heard();
            if h.ready && !last.ready { println!("ready after {:.1} s", t.elapsed().as_secs_f32()); }
            if h.done.len() > last.done.len() { println!("heard: {}", h.done.last().unwrap()); }
            if h.ended { return eprintln!("listening stopped"); }
            last = h;
            std::thread::sleep(Duration::from_millis(50));
        }
        return;
    }
    let settings = Settings::load();
    chat::set_dir(&settings.chat_dir);
    chat::set_agent(launch::chat_agent(&settings), &settings.local_model);
    if std::env::args().any(|a| a == "--list") {
        // print the projects the app finds, for checking the scan settings
        for p in scan::collect(&settings) {
            println!("{}\t{}\t{}\t{}", p.collection, p.sessions, scan::ago(p.last), p.root);
        }
        return;
    }
    if std::env::args().any(|a| a == "--live") {
        // print running agents and the window each would jump to
        let roots: Vec<String> = scan::collect(&settings).into_iter().map(|p| p.root).collect();
        if let Some(mut w) = live::Watcher::new() {
            for a in w.scan(&roots, &scan::home()).0 {
                println!("{}\t{}\t{}\t{}\t{}", a.state, a.tool, a.pid, a.window.unwrap_or_default(), a.root);
            }
        }
        return;
    }
    // Draw on the integrated GPU (Mesa) when there is one: a launcher should not wake a discrete NVIDIA GPU
    // (battery) and the NVIDIA EGL driver costs ~35 MB more. Must be set before the window's EGL starts.
    #[cfg(all(unix, not(target_os = "macos")))]
    if std::env::var_os("__EGL_VENDOR_LIBRARY_FILENAMES").is_none() {
        let mesa = "/usr/share/glvnd/egl_vendor.d/50_mesa.json";
        if Path::new(mesa).exists() {
            unsafe { std::env::set_var("__EGL_VENDOR_LIBRARY_FILENAMES", mesa) }; // single-threaded here: no other thread reads env yet
        }
    }
    // app id = the .desktop file name, so launchers and docks match the window to its entry and icon
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use slint::winit_030::winit::platform::{wayland::WindowAttributesExtWayland, x11::WindowAttributesExtX11};
        let _ = slint::BackendSelector::new()
            .with_winit_window_attributes_hook(|a| {
                let a = WindowAttributesExtWayland::with_name(a, "cove", "");
                WindowAttributesExtX11::with_name(a, "cove", "cove")
            })
            .select();
    }
    let ui = AppWindow::new().expect("window");
    UI.with(|u| *u.borrow_mut() = Some(ui.as_weak()));
    let brief = if settings.mail { desk::cached_brief() } else { None };
    let roots = Arc::new(Mutex::new(vec![]));
    let entries = std::rc::Rc::new(VecModel::default());
    ui.set_entries(ModelRc::from(entries.clone()));
    let at = std::time::Instant::now();
    ST.with(|s| *s.borrow_mut() = Some(State {
        s: settings, projects: vec![], order: vec![], scan_gen: 0, scan_at: at, colls: vec![], vault_idx: vec![], notes: HashMap::new(), recent: vec![],
        agents: vec![], wins: wins::Wins::load(), wins_saved: at, status: None, slots: vec![], cur: None, cur_actions: vec![], notice: None, choices: HashMap::new(),
        sys_dark: platform::system_dark().unwrap_or(true), roots: roots.clone(), act_at: None, usage: None, brief, desk: None,
        mic: None, speech: None, clips: Default::default(), stopped: None, key: None, live: None,
        live_base: String::new(), pressed: None, send_after: false, call: None, voice_wait: false, chats_all: false,
        conv: Conv::default(), parked: None, gens: 0, queue: vec![], unsent: HashMap::new(), running: HashMap::new(),
        day: Default::default(), kept: Default::default(), kept_at: at, past: None, before: String::new(), proj_from: 0, acted: Default::default(),
        rows: vec![], cards: vec![], images: HashMap::new(), art: info::art(), load: None, shown: vec![], model: entries, menu: vec![], tabs: vec![], toast: slint::Timer::default(),
        health: HashMap::new(), remote: HashMap::new(), pal_keys: vec![], links: vec![], proj_raw: vec![], proj_roadmap: None, sizes: HashMap::new(),
    }));
    with(open_day);
    apply_theme(&ui);
    ui.global::<Theme>().set_mono(ss(platform::mono_font()));
    ui.set_side_collapsed(with(|st| st.s.sidebar_collapsed));
    ui.set_side_w(with(|st| st.s.sidebar_width).clamp(180.0, 420.0));
    if with(|st| st.brief.as_ref().is_none_or(|b| chrono::Local::now().timestamp() - b.fetched > 3 * 3600)) {
        fetch_mail(&ui);
    }
    rescan(&ui);
    update::clean_up();
    let w_up = ui.as_weak();
    update::watch(
        || Settings::load().auto_update,
        move |tag| { let _ = w_up.upgrade_in_event_loop(move |ui| { if !ui.get_update_open() { ui.set_update_tag(ss(&tag)); ui.set_update_open(true); } }); },
    );
    refresh_settings(&ui); // fills the sidebar's agent picker too
    let w_ipc = ui.as_weak();
    ipc::serve(move |msg| {
        let _ = w_ipc.upgrade_in_event_loop(move |ui| match msg.as_str() {
            "listen" => listen_key(&ui),
            "show" => focus_self(),
            "find" => { focus_self(); open_palette(&ui); }
            _ => {} // anything else (on Windows a local port, which a web page could also reach) is ignored
        });
    });

    // ---- callbacks
    let w = ui.as_weak();
    macro_rules! cb { ($name:ident, |$ui:ident $(, $a:ident : $t:ty)*| $body:expr) => {{ let w = w.clone(); ui.$name(move |$($a: $t),*| { if let Some($ui) = w.upgrade() { $body } }); }}; }
    cb!(on_new_session, |ui, i: i32| launch_project(&ui, i as usize, Mode::New(None)));
    cb!(on_start_project, |ui, i: i32| start_project(&ui, i as usize));
    cb!(on_show_project, |ui, i: i32| show_project(&ui, i as usize));
    cb!(on_resume, |ui, id: SharedString| if let Some(i) = with(|st| st.cur) { launch_project(&ui, i, Mode::Resume(&id)) });
    cb!(on_go, |ui, page: SharedString| go(&ui, &page));
    cb!(on_arrange_move, |ui, from: i32, to: i32| arrange_move(&ui, from.max(0) as usize, to.max(0) as usize));
    cb!(on_arrange_hide, |ui, kind: SharedString, hidden: bool| arrange_hide(&ui, &kind, hidden));
    cb!(on_arrange_done, |ui| show(&ui));
    cb!(on_focus_done, |ui| { let _ = &ui; notify::send("Focus done", "Your focus block is up — take a break.", || {}); });
    cb!(on_list_changed, |ui| show_list(&ui));
    cb!(on_entry_line, |ui, k: i32| row_act(&ui, k));
    cb!(on_entry_other, |ui, _k: i32| { with(|st| { for w in &mut st.wins.list { w.lost = false; } st.wins.save(); }); show(&ui); }); // only "Last windows" has a second button
    cb!(on_entry_act, |ui, k: i32| run_act(&ui, k));
    cb!(on_entry_tick, |ui, k: i32| {
        let Some(page::Row::Todo { file, raw, .. }) = with(|st| st.rows.get((k - page::ROWS).max(0) as usize).cloned()) else { return };
        match info::tick(&file, &raw) {
            Ok(()) => { with(|st| st.notes.clear()); refresh_desk(&ui); }
            Err(e) => say(&ui, &format!("Could not tick it off: {e}")),
        }
    });
    cb!(on_page_menu_pick, |ui, k: i32| page_menu(&ui, k.max(0) as usize));
    cb!(on_page_back, |ui| {
        let on = with(|st| st.past.as_ref().map_or(st.day.date.clone(), |d| d.date.clone()));
        let Some(d) = day::Day::before(&on).and_then(|d| day::Day::load(&d)) else { return };
        with(|st| { st.leave(); st.past = Some(d); });
        ui.set_chat_id(ss(""));
        ui.set_page(ss("chat"));
        show(&ui);
    });
    cb!(on_submit, |ui, q: SharedString| {
        // the last words are not in the box yet: it goes out when they are
        if with(|st| { let on = st.live.is_some() && st.call.is_none(); st.send_after |= on; on }) {
            if ui.get_listening() { talk_end(&ui); }
            return;
        }
        submit(&ui, &q);
    });
    cb!(on_resume_chip, |ui, i: i32, id: SharedString| launch_project(&ui, i as usize, Mode::Resume(&id)));
    cb!(on_open_slot, |ui, n: i32| {
        if let Some(i) = with(|st| st.slots.get(n as usize - 1).copied()) { show_project(&ui, i) }
    });
    cb!(on_tool, |ui, kind: SharedString, i: i32| tool(&ui, &kind, i as usize));
    cb!(on_run_action, |ui, k: i32| {
        let r = with(|st| Some((st.projects.get(st.cur?)?.root.clone(), st.cur_actions.get(k as usize)?.clone())));
        if let Some((root, a)) = r { run_action(&ui, &root, &a) }
    });
    cb!(on_set_choice, |ui, key: SharedString, k: i32| {
        let from = with(|st| launch::chat_agent(&st.s).to_string());
        let changed = with(|st| {
            let k = k as usize;
            match key.as_str() {
                "theme" => st.s.theme = THEMES.get(k).unwrap_or(&"system").to_string(),
                "glass" => st.s.glass = GLASS.get(k).unwrap_or(&"auto").to_string(),
                key => {
                    let Some(v) = st.choices.get(key).and_then(|l| l.get(k)).map(|x| x.0.clone()) else { return false };
                    match key {
                        "agent" => st.s.agent = v,
                        "terminal" => st.s.terminal = v,
                        "editor" => st.s.editor = v,
                        "browser" => st.s.browser = v,
                        "files" => st.s.files = v,
                        "engine" => st.s.voice_engine = v,
                        "voice" => st.s.voice = v,
                        "speed" => st.s.voice_speed = v.parse().unwrap_or(1.0),
                        _ => return false,
                    }
                }
            }
            save(st);
            true
        });
        if changed { apply_theme(&ui); refresh_settings(&ui); sidebar(&ui); }
        if changed && key == "agent" {
            // sessions, activity and chats all come from the selected agent
            with(|st| st.act_at = None);
            if with(|st| st.conv.side) { go(&ui, "today"); }
            agent_changed(&from);
            rescan(&ui);
        }
    });
    cb!(on_chat_switch, |ui, k: i32| {
        let list: Vec<&str> = with(|st| { let ca = launch::chat_agent(&st.s).to_string(); launch::CHAT_AGENTS.iter().copied().filter(|a| *a == ca || launch::which(a).is_some()).collect() });
        if let Some(to) = list.get(k as usize) { ask_agent(&ui, to) }
    });
    cb!(on_check_updates, |ui| {
        ui.set_update_note(ss("Checking…"));
        let w = ui.as_weak();
        update::check_now(move |msg| { let _ = w.upgrade_in_event_loop(move |ui| ui.set_update_note(ss(msg))); });
    });
    cb!(on_do_update, |ui| {
        let tag = ui.get_update_tag().to_string();
        ui.set_update_open(false);
        say(&ui, &format!("Installing Cove {tag}…"));
        let w = ui.as_weak();
        std::thread::spawn(move || {
            let msg = if update::install(&tag) { format!("Cove {tag} is installed. Restart Cove to use it.") } else { format!("Installing {tag} failed. Try again from Settings › Check for updates.") };
            let _ = w.upgrade_in_event_loop(move |ui| say(&ui, &msg));
        });
    });
    cb!(on_update_later, |ui| ui.set_update_open(false));
    cb!(on_open_config, |ui| { let s = with(|st| st.s.clone()); report(&ui, launch::files(&s, &settings::config_dir().to_string_lossy()), "the settings folder"); });
    cb!(on_report_issue, |ui| { let s = with(|st| st.s.clone()); report(&ui, launch::browser(&s, "https://github.com/teslaoruz/cove/issues/new"), "the browser"); });
    cb!(on_side_width, |_ui, w: f32| with(|st| { st.s.sidebar_width = w; save(st); }));
    cb!(on_zoom, |ui, dir: i32| { let z = zoom_step(with(|st| st.s.zoom), dir); set_zoom(&ui, z); });
    {
        // Ctrl+wheel (and a Windows touchpad pinch, which arrives as one) zooms; so does a macOS pinch
        use slint::winit_030::{winit::event::{MouseScrollDelta, WindowEvent as W}, EventResult, WinitWindowAccessor};
        let w = ui.as_weak();
        let ctrl = std::cell::Cell::new(false);
        let pinch = std::cell::Cell::new(0.0f64);
        ui.window().on_winit_window_event(move |_, e| {
            let Some(ui) = w.upgrade() else { return EventResult::Propagate };
            match e {
                W::ModifiersChanged(m) => ctrl.set(m.state().control_key()),
                W::MouseWheel { delta, .. } if ctrl.get() => {
                    let dy = match delta { MouseScrollDelta::LineDelta(_, y) => *y as f64, MouseScrollDelta::PixelDelta(p) => p.y };
                    if dy != 0.0 { let z = zoom_step(with(|st| st.s.zoom), if dy > 0.0 { 1 } else { -1 }); set_zoom(&ui, z); }
                    return EventResult::PreventDefault;
                }
                W::PinchGesture { delta, .. } => {
                    pinch.set(pinch.get() + delta);
                    if pinch.get().abs() > 0.1 { let z = zoom_step(with(|st| st.s.zoom), pinch.get().signum() as i32); pinch.set(0.0); set_zoom(&ui, z); }
                    return EventResult::PreventDefault;
                }
                W::ScaleFactorChanged { .. } => { let w = ui.as_weak(); slint::Timer::single_shot(Duration::from_millis(50), move || { if let Some(ui) = w.upgrade() { apply_zoom(&ui) } }); }
                _ => {}
            }
            EventResult::Propagate
        });
    }
    cb!(on_set_local_model, |ui, v: SharedString| {
        with(|st| { st.s.local_model = v.trim().to_string(); save(st); chat::set_agent(launch::chat_agent(&st.s), &st.s.local_model); });
        refresh_settings(&ui);
    });
    cb!(on_set_vault, |ui, v: SharedString| {
        let v = settings::expand(&v);
        if !v.is_empty() && !Path::new(&v).is_dir() { return say(&ui, &format!("{v} is not a folder.")); }
        with(|st| { st.s.vault = v.clone(); save(st); });
        rescan(&ui);
        say(&ui, &if v.is_empty() { "No notes vault now.".to_string() } else { format!("Notes come from {v}.") });
    });
    let w_scan = ui.as_weak();
    ui.on_add_scan(move |path, coll| {
        let Some(ui) = w_scan.upgrade() else { return false };
        let path = settings::expand(&path).trim_end_matches(['/', '\\']).to_string();
        if !Path::new(&path).is_dir() { say(&ui, &if path.is_empty() { "Type a folder's path first.".to_string() } else { format!("{path} is not a folder.") }); return false; }
        let coll = if coll.trim().is_empty() { Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or("Projects".into()) } else { coll.trim().to_string() };
        with(|st| { if !st.s.scan_dirs.iter().any(|d| d.path == path) { st.s.scan_dirs.push(ScanDir { path, collection: coll, all: true }); save(st); } });
        rescan(&ui);
        true
    });
    cb!(on_remove_scan, |ui, k: i32| { with(|st| { if (k as usize) < st.s.scan_dirs.len() { st.s.scan_dirs.remove(k as usize); save(st); } }); rescan(&ui); });
    cb!(on_unhide, |ui, k: i32| { with(|st| { if (k as usize) < st.s.hidden.len() { st.s.hidden.remove(k as usize); save(st); } }); rescan(&ui); });
    cb!(on_create_project, |ui, n: SharedString, l: SharedString, p: SharedString| create_project(&ui, &n, &l, &p));
    cb!(on_notice_go, |ui| { ui.set_notice_open(false); if let Some(f) = with(|st| st.notice.take()) { f() } });
    cb!(on_mic, |ui| if ui.get_listening() { talk_end(&ui) } else { talk(&ui) });
    cb!(on_mic_down, |ui| {
        if ui.get_listening() { return talk_end(&ui); }
        talk(&ui);
        with(|st| st.pressed = Some(std::time::Instant::now()));
    });
    // held: letting go ends it. A short press stays on, for free hands, until the next one.
    cb!(on_mic_up, |ui| if with(|st| st.pressed.take()).is_some_and(|t| t.elapsed() > Duration::from_millis(350)) && ui.get_listening() { talk_end(&ui) });
    cb!(on_call, |ui| start_call(&ui));
    cb!(on_hang_up, |ui| end_call(&ui));
    cb!(on_call_mute, |ui| ui.set_call_muted(with(|st| st.call.as_mut().is_some_and(|c| { c.muted = !c.muted; c.muted }))));
    cb!(on_call_break, |_ui| with(|st| { hush(st); if let Some(c) = &mut st.call { c.spoke = std::time::Instant::now(); } }));
    ui.on_printable(|t| { let mut c = t.chars(); matches!((c.next(), c.next()), (Some(ch), None) if !ch.is_control() && !('\u{e000}'..='\u{f8ff}').contains(&ch)) });
    ui.on_quit(|| { let _ = slint::quit_event_loop(); });
    // a reply's speaker button: read it aloud, or stop the reading
    cb!(on_read_aloud, |ui, t: SharedString| if with(|st| st.speech.is_some() || !st.clips.is_empty()) { with(hush) } else { speak(&ui, t.to_string()) });
    cb!(on_hush, |_ui| with(hush));
    cb!(on_toggle_chats, |ui| { with(|st| st.chats_all = !st.chats_all); refresh_chats(&ui); });
    cb!(on_copy_text, |ui, t: SharedString| if !platform::copy(&t) { say(&ui, "Could not reach the clipboard (install wl-clipboard or xclip).") });
    cb!(on_open_link, |ui, u: SharedString| if safe_url(&u) { let s = with(|st| st.s.clone()); report(&ui, launch::browser(&s, &u), "the browser"); });
    cb!(on_rename_chat, |ui, id: SharedString, name: SharedString| {
        match chat::rename(&id, &name) { Ok(()) => refresh_chats(&ui), Err(e) => say(&ui, &format!("Could not rename the chat: {e}")) }
    });
    cb!(on_delete_chat, |ui, id: SharedString| match chat::delete(&id) {
        Ok(()) => {
            let shown = with(|st| st.conv.sid.as_deref() == Some(&*id));
            if shown && with(|st| st.conv.side) { go(&ui, "today"); }
            refresh_chats(&ui);
        }
        Err(e) => say(&ui, &format!("Could not delete the chat: {e}")),
    });
    cb!(on_set_flag, |ui, key: SharedString, on: bool| {
        with(|st| { match key.as_str() { "auto-update" => st.s.auto_update = on, "mail" => { st.s.mail = on; if !on { st.brief = None; } } "titles" => st.s.window_titles = on, "notify" => st.s.notify = on, _ => return } save(st); });
        if key == "mail" && on { fetch_mail(&ui); }
        refresh_settings(&ui);
    });
    cb!(on_set_chat_dir, |ui, t: SharedString| {
        let path = settings::expand(&t);
        if !path.is_empty() && !Path::new(&path).is_absolute() { return say(&ui, "Give the chat folder as a full path, e.g. ~/Chats."); }
        if !path.is_empty() { if let Err(e) = std::fs::create_dir_all(&path) { return say(&ui, &format!("Could not use {path}: {e}")); } }
        with(|st| { st.s.chat_dir = path.clone(); save(st); });
        chat::set_dir(&path);
        // sessions stay in the old folder: today's conversation starts one in the new folder, with what was said
        with(|st| { st.leave(); let c = &mut st.conv; if c.sid.take().is_some() { c.carry = Some(handover(&c.msgs, "you")); } c.facts_at = None; });
        refresh_chats(&ui);
        refresh_settings(&ui);
        rescan(&ui); // the chat folder is never listed as a project
    });
    cb!(on_test_voice, |ui| speak(&ui, "Hi. This is how I sound when I read your replies aloud.".into()));
    cb!(on_pal_changed, |ui, q: SharedString| palette(&ui, &q));
    cb!(on_pal_run, |ui, k: i32| palette_run(&ui, k.max(0) as usize));
    cb!(on_open_url, |ui, k: i32| if let Some(u) = with(|st| st.links.get(k.max(0) as usize).cloned()).filter(|u| trusted_url(u)) { let s = with(|st| st.s.clone()); report(&ui, launch::browser(&s, &u), "the browser"); });
    cb!(on_tick_todo, |ui, k: i32| {
        let (file, raw) = with(|st| (st.proj_roadmap.clone(), st.proj_raw.get(k.max(0) as usize).cloned()));
        let (Some(file), Some(raw)) = (file, raw) else { return };
        match info::tick(&file, &raw) {
            Ok(()) => reload_todos(&ui),
            Err(e) => say(&ui, &format!("Could not tick it off: {e}")),
        }
    });
    cb!(on_add_todo, |ui, t: SharedString| {
        let Some(file) = with(|st| st.proj_roadmap.clone()) else { return };
        match info::add_todo(&file, &t) {
            Ok(()) => reload_todos(&ui),
            Err(e) => say(&ui, &format!("Could not add it: {e}")),
        }
    });
    cb!(on_new_project, |ui| open_new(&ui, "", ""));
    cb!(on_restore_project, |ui| {
        let Some(i) = with(|st| st.cur) else { return };
        let (s, root) = with(|st| (st.s.clone(), st.projects[i].root.clone()));
        let prompt = "Restore this project's environment: read REINSTALL.md, tell me the download size first, restore only what is needed, then delete the lines you restored from REINSTALL.md (the file once it is empty).";
        report(&ui, launch::agent(&s, &root, Mode::New(Some(prompt))), "the terminal");
    });
    cb!(on_open_chat, |ui, id: SharedString| open_chat(&ui, &id));
    cb!(on_new_chat, |ui| new_chat(&ui));
    cb!(on_toggle_side, |ui| {
        let c = with(|st| { st.s.sidebar_collapsed = !st.s.sidebar_collapsed; let _ = st.s.save(); st.s.sidebar_collapsed });
        ui.set_side_collapsed(c);
    });

    // ---- live agents, usage and theme every 5 s, off the UI thread
    let w2 = ui.as_weak();
    let home = scan::home();
    let roots_git = roots.clone();
    std::thread::spawn(move || {
        let mut watcher = live::Watcher::new();
        let mut tracker = notify::Tracker::default();
        let mut sys = sysinfo::System::new().ok();
        let started = std::time::Instant::now();
        let (mut servers, mut containers) = (HashMap::new(), HashMap::new());
        for tick in 0u64.. {
            let load = sys.as_mut().map(|s| { s.refresh_cpu_usage(); s.refresh_memory(); (s.global_cpu_usage(), s.used_memory(), s.total_memory()) });
            let roots_now = roots.lock().unwrap().clone();
            let sees = watcher.is_some() && !roots_now.is_empty(); // else "no agents" only means it cannot look
            let (agents, status) = watcher.as_mut().map(|w| w.scan(&roots_now, &home)).unwrap_or_else(|| (vec![], live::bloom_status()));
            // what runs from each project: servers every 15 s, containers every 30 s
            if tick % 3 == 0 { if let Some(w) = &watcher { servers = health::servers(w.system(), &roots_now, &home); } }
            if tick % 6 == 0 { containers = health::containers(&roots_now); }
            let (servers_now, containers_now) = (servers.clone(), containers.clone());
            // an agent that finished or needs you, unless its window is the one in front
            let events: Vec<(live::Agent, notify::Event)> = {
                let list: Vec<(u32, &str)> = agents.iter().map(|a| (a.pid, a.state.as_str())).collect();
                let ev = tracker.update(started.elapsed().as_secs_f64(), &list);
                let front = if ev.is_empty() { None } else { live::focused() };
                ev.into_iter().filter_map(|(pid, e)| agents.iter().find(|a| a.pid == pid).filter(|a| front.is_none() || a.window != front).map(|a| (a.clone(), e))).collect()
            };
            let dark = platform::system_dark();
            let status = status.map(|s| s.to_string());
            if w2.upgrade_in_event_loop(move |ui| {
                let status: Option<serde_json::Value> = status.and_then(|s| serde_json::from_str(&s).ok());
                let ran = with(|st| {
                    let mut any = false;
                    for (root, h) in st.health.iter_mut() {
                        let (sv, ct) = (servers_now.get(root).cloned().unwrap_or_default(), containers_now.get(root).cloned().unwrap_or_default());
                        if h.servers != sv || h.containers != ct { h.servers = sv; h.containers = ct; any = true; }
                    }
                    any
                });
                with(|st| if sees && (st.wins.update(now() as f64, &agents) || st.wins_saved.elapsed() > Duration::from_secs(60)) {
                    st.wins.save();
                    st.wins_saved = std::time::Instant::now();
                });
                if sees { track(&ui, &agents); }
                for (a, e) in events { agent_event(&a, e); }
                turn_page(&ui);
                let (changed, theme_changed) = with(|st| {
                    let ch = st.agents != agents;
                    let tc = dark.is_some_and(|d| d != st.sys_dark);
                    if let Some(d) = dark { st.sys_dark = d; }
                    st.agents = agents;
                    st.status = status;
                    st.load = load;
                    (ch, tc)
                });
                if theme_changed { apply_theme(&ui); }
                if changed || ran { refresh(&ui); } else { usage(&ui); show(&ui); }
            }).is_err() { break; }
            std::thread::sleep(Duration::from_secs(5));
        }
    });

    // ---- git state of every project, every minute, off the UI thread
    let w5 = ui.as_weak();
    std::thread::spawn(move || loop {
        let roots_now = roots_git.lock().unwrap().clone();
        if !roots_now.is_empty() {
            let facts: Vec<(String, Option<info::Git>, bool)> = roots_now.iter().map(|r| (r.clone(), info::git(r), Path::new(r).join("REINSTALL.md").is_file())).collect();
            if w5.upgrade_in_event_loop(move |ui| {
                let changed = with(|st| {
                    let mut any = false;
                    for (root, git, restore) in facts {
                        let h = st.health.entry(root).or_default();
                        if h.git != git || h.restore != restore { h.git = git; h.restore = restore; any = true; }
                    }
                    any
                });
                if changed { refresh(&ui); }
            }).is_err() { break; }
        }
        std::thread::sleep(Duration::from_secs(if roots_now.is_empty() { 2 } else { 60 }));
    });

    // ---- voice and the orb: the listen key, words as they are heard, the pieces of a reply as they are spoken.
    // The orb is drawn 30 times a second while something moves it, 15 while it drifts for a while after, then it rests
    // and costs nothing; in a call it never rests.
    let tick = slint::Timer::default();
    let w3 = ui.as_weak();
    let start = std::time::Instant::now();
    let (mut quiet_since, mut had_focus, mut poke, mut drawn, mut n, mut busy, mut seen) = (start, false, start, start, 0u32, true, (0.0f32, 0.0f32, String::new()));
    let mut globe = orb::Orb::new(2400);
    tick.start(slint::TimerMode::Repeated, Duration::from_millis(33), move || {
        let Some(ui) = w3.upgrade() else { return };
        let now = std::time::Instant::now();
        key_released(&ui);
        if ui.get_in_call() { call_tick(&ui) } else { live_tick(&ui) }
        let focused = window_focused(&ui);
        if focused && !had_focus {
            poke = now;
            if with(|st| st.scan_at.elapsed() > Duration::from_secs(5)) { freshen(&ui); } // back from a terminal: show what happened there
        }
        had_focus = focused;
        let (listening, calling) = (ui.get_listening(), ui.get_in_call());
        let (heard, spoken, speaking, wait) = with(|st| {
            if st.speech.as_mut().is_some_and(|s| s.done()) { st.speech = None; }
            if st.speech.is_none() && !listening { if let Some(c) = st.clips.pop_front() { st.speech = speech::play(c); st.voice_wait = false; } }
            (st.mic.as_ref().map(|m| m.level()).unwrap_or(0.0), st.speech.as_ref().map_or(0.0, |s| s.level()), st.speech.is_some(), st.voice_wait)
        });
        if ui.get_voice_wait() != wait { ui.set_voice_wait(wait); }
        if ui.get_speaking() != speaking { ui.set_speaking(speaking); }
        if listening {
            ui.set_level(heard);
            // the meter closes the mic itself after 2 min of quiet (Handy may have been stopped elsewhere)
            if heard > 0.05 { quiet_since = now; }
            if quiet_since.elapsed().as_secs() >= 120 { talk_end(&ui); }
        } else {
            quiet_since = now;
        }
        n = n.wrapping_add(1);
        if !calling && !(ui.get_orb_shown() && focused) { drawn = now; return; }
        let o = ui.global::<Pointer>();
        let (px, py, over, down) = (o.get_x(), o.get_y(), o.get_over(), o.get_down());
        let voice = if speaking { spoken } else if listening || calling && !ui.get_call_muted() { heard } else { 0.0 };
        let think = with(|st| st.conv.pending.is_some()) && !speaking;
        let q = ui.get_query().to_string();
        if (px, py) != (seen.0, seen.1) && over || down || listening || speaking || think || q != seen.2 { poke = now; }
        seen = (px, py, q);
        let idle = now.duration_since(poke).as_secs_f32();
        if !(calling || busy || idle < 0.3 || idle < 12.0 && n.is_multiple_of(2)) { return; }
        let dt = now.duration_since(drawn).as_secs_f32();
        drawn = now;
        busy = globe.step(&orb::Input { dt, pointer: over.then_some((px, py)), voice, think, down });
        let (r, g, b) = launch::agent_color(&with(|st| if calling { launch::chat_agent(&st.s).to_string() } else { st.s.agent.clone() }));
        // light grains on the dark page, dark ones on the light page, leaning to the agent's colour
        let dark = ui.global::<Theme>().get_dark();
        globe.tint = [r, g, b].map(|c| c as f32 / 255.0).map(|c| if dark { 0.55 + 0.45 * c } else { 0.08 + 0.55 * c });
        globe.folds = if calling { 0.13 } else { 0.30 };
        o.set_orb(globe.frame((if calling { 520.0 } else { 340.0 } * ui.window().scale_factor()).round() as u32));
    });
    // sessions, notes, deadlines: every minute
    let desk_timer = slint::Timer::default();
    let w4 = ui.as_weak();
    desk_timer.start(slint::TimerMode::Repeated, Duration::from_secs(60), move || { if let Some(ui) = w4.upgrade() { freshen(&ui); refresh_desk(&ui) } });

    // --page settings | --project <root> | --search <text>: open straight on a page (for checks)
    for k in 1..args.len().saturating_sub(1) {
        match args[k].as_str() {
            "--page" => go(&ui, &args[k + 1]),
            "--project" => if let Some(i) = with(|st| st.find(&args[k + 1])) { show_project(&ui, i) },
            "--search" => { go(&ui, "list"); ui.set_filter(ss(&args[k + 1])); show_list(&ui); }
            "--say" => say(&ui, &args[k + 1]),
            "--new" => open_new(&ui, &args[k + 1], ""),
            _ => {}
        }
    }

    // talk mode is ready the moment it is wanted: load the recognizer now, and let both models go when unused
    if asr::installed().is_some() { asr::preload(); }
    let idle = slint::Timer::default();
    idle.start(slint::TimerMode::Repeated, Duration::from_secs(30), || {
        asr::unload_if_idle(Duration::from_secs(180));
        speech::unload_voice_if_idle(Duration::from_secs(300));
    });
    {
        // the window exists once the event loop runs: apply the saved zoom then
        let w = ui.as_weak();
        slint::Timer::single_shot(Duration::from_millis(30), move || { if let Some(ui) = w.upgrade() { set_zoom(&ui, with(|st| st.s.zoom)) } });
    }
    if find_now {
        open_palette(&ui);
    }
    if listen_now {
        // launched by the listen key: only open and focus; the next press listens
        slint::Timer::single_shot(Duration::from_millis(600), focus_self);
    }
    ui.run().expect("event loop");
}

/// Claude's plan limits in the sidebar, from Bloom; hidden when Bloom is not running or another agent is in use.
fn usage(ui: &AppWindow) {
    let status = with(|st| st.status.clone().filter(|_| st.s.agent == "claude"));
    let lim = status.as_ref().map(|s| &s["limits"]).filter(|l| l.is_object());
    ui.set_has_usage(lim.is_some());
    let Some(lim) = lim else { return };
    let part = |k: &str| (lim[k]["used"].as_f64().unwrap_or(0.0), lim[k]["resets_at"].as_f64().map(when).unwrap_or_default());
    let ((f, fr), (w, wr)) = (part("five_hour"), part("seven_day"));
    ui.set_usage_five(ss(if f >= 50.0 && !fr.is_empty() { format!("{f:.0}% until {fr}") } else { format!("{f:.0}%") }));
    ui.set_usage_week(ss(if w >= 80.0 && !wr.is_empty() { format!("{w:.0}% until {wr}") } else { format!("{w:.0}%") }));
    ui.set_usage_high(f >= 85.0);
    ui.set_usage_tip(ss(format!("Plan limits used: {f:.0}% of 5 hours, {w:.0}% of this week")));
}

// ---- activity ---------------------------------------------------------------

fn heat(g: activity::Grid, idle: String) -> Heat {
    Heat {
        levels: model(g.levels),
        tips: model(g.tips.into_iter().map(ss).collect()),
        months: model(g.months.into_iter().map(|(col, text)| Month { col, text: ss(text) }).collect()),
        idle: ss(idle),
    }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn count(n: u64, w: &str) -> String {
    format!("{} {w}{}", thousands(n), if n == 1 { "" } else { "s" })
}

fn short(n: u64) -> String {
    match n {
        0..=999 => n.to_string(),
        1_000..=999_999 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

/// Fill the Activity page. Session logs and GitHub load on their own threads; each fills its part when ready.
fn load_activity(ui: &AppWindow) {
    if with(|st| st.act_at.is_some_and(|t| t.elapsed() < Duration::from_secs(300))) {
        return;
    }
    let (projects, gen) = with(|st| { st.act_at = Some(std::time::Instant::now()); (st.visible(), st.scan_gen) });
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let a = activity::load(&projects);
        let _ = weak.upgrade_in_event_loop(move |ui| if with(|st| st.scan_gen == gen) { show_activity(&ui, a) } else { with(|st| st.act_at = None); load_activity(&ui) });
    });
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let r = activity::github();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let today = chrono::Local::now().date_naive();
            match r {
                Ok((login, days)) => {
                    let s = activity::summary(&days, today);
                    let idle = format!("{} in the last year{}", count(s.total, "contribution"), if login.is_empty() { String::new() } else { format!(" by {login}") });
                    ui.set_gh_heat(heat(activity::year_grid(&days, "contribution", today), idle));
                    ui.set_gh_note(ss(""));
                }
                Err(e) => ui.set_gh_note(ss(e)),
            }
        });
    });
}

fn show_activity(ui: &AppWindow, a: activity::Activity) {
    with(|st| st.usage = Some(a.projects.iter().map(|(r, p, t)| (r.clone(), (*p, *t))).collect()));
    show_health(ui); // the project page's "Last 90 days"
    let today = chrono::Local::now().date_naive();
    let s = activity::summary(&a.days, today);
    let tok_year: u64 = a.tokens.values().sum();
    let fact = |t: &str, v: String, sub: String| Fact { title: ss(t), value: ss(v), sub: ss(sub), warn: false };
    ui.set_act_facts(model(vec![
        fact("Last year", count(s.total, "prompt"), format!("on {}, {} output tokens", plural(s.active as usize, "day"), short(tok_year))),
        fact("In a row", if s.streak > 0 { plural(s.streak, "day") } else { "None now".into() }, format!("the longest was {}", plural(s.longest, "day"))),
        fact("Busiest", s.best.map(|(d, _)| d.format("%a %-d %b %Y").to_string()).unwrap_or("No prompts yet".into()), s.best.map(|(_, n)| count(n, "prompt")).unwrap_or_default()),
    ]));
    ui.set_claude_heat(heat(activity::year_grid(&a.days, "prompt", today), "Point at a day to read it".into()));
    ui.set_punch(heat(activity::punch_card(&a.hours, today), "The stronger the colour, the more prompts in that hour".into()));

    // last 30 days, one bar a day; a label each Monday
    let days: Vec<chrono::NaiveDate> = (0..30).rev().map(|i| today - chrono::Duration::days(i)).collect();
    let vals: Vec<u64> = days.iter().map(|d| a.days.get(&d.format("%Y-%m-%d").to_string()).copied().unwrap_or(0)).collect();
    let max = vals.iter().copied().max().unwrap_or(0).max(1) as f32;
    ui.set_month_bars(model(days.iter().zip(&vals).map(|(d, n)| {
        let tok = a.tokens.get(&d.format("%Y-%m-%d").to_string()).copied().unwrap_or(0);
        use chrono::Datelike;
        Bar { label: ss(if d.weekday() == chrono::Weekday::Mon { d.format("%-d").to_string() } else { String::new() }), value: *n as f32 / max, tip: ss(format!("{}: {}, {} tokens", d.format("%a %-d %b"), count(*n, "prompt"), short(tok))), idx: 0 }
    }).collect()));

    let top = with(|st| {
        let max = a.projects.first().map(|p| p.1).unwrap_or(1).max(1) as f32;
        a.projects.iter().take(8).filter_map(|(root, n, tok)| {
            let i = st.find(root)?;
            Some(Bar { label: ss(&st.projects[i].name), value: *n as f32 / max, tip: ss(format!("{}, {} tokens", count(*n, "prompt"), short(*tok))), idx: i as i32 })
        }).collect::<Vec<_>>()
    });
    ui.set_top_bars(model(top));
    ui.set_act_loaded(true);
}

// ---- desk -------------------------------------------------------------------

/// Links in mail/calendar rows come from a model reading email text: open only Google's own pages.
fn safe_url(u: &str) -> bool {
    ["https://mail.google.com/", "https://calendar.google.com/", "https://www.google.com/calendar/"].iter().any(|p| u.starts_with(p))
}

/// How far off a date is: "3 days late", "Yesterday", "Today", "Tomorrow", "Friday", "2 Jan".
fn day_tag(d: chrono::NaiveDate, today: chrono::NaiveDate) -> String {
    let n = (d - today).num_days();
    match n {
        ..=-2 => format!("{} days late", -n),
        -1 => "Since yesterday".into(),
        0 => "Today".into(),
        1 => "Tomorrow".into(),
        2..=6 => d.format("%A").to_string(),
        _ => d.format("%-d %b").to_string(),
    }
}

/// Read the notes for today on a thread, then show them.
fn refresh_desk(ui: &AppWindow) {
    let (vault, dir) = with(|st| (st.s.vault.clone(), st.s.scan_dirs.first().map(|d| d.path.clone()).unwrap_or_else(scan::home)));
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let today = chrono::Local::now().date_naive();
        let disks = sysinfo::Disks::new_with_refreshed_list().ok();
        let disk = disks.iter().flat_map(|d| d.iter()).filter(|d| Path::new(&dir).starts_with(d.mount_point())).max_by_key(|d| d.mount_point().as_os_str().len()).map(|d| (d.available_space(), d.total_space()));
        let mut notices = desk::notifications(12);
        let mut seen = std::collections::HashSet::new();
        notices.retain(|n| seen.insert((n.app.clone(), n.summary.clone())));
        notices.truncate(4);
        let d = Desk { deadlines: desk::deadlines(&vault, today), daily: desk::daily_todos(&vault, today), notices, weather: desk::weather(), screen: desk::screen_time(3), battery: desk::battery(), disk };
        let _ = weak.upgrade_in_event_loop(move |ui| { with(|st| st.desk = Some(d)); show(&ui); });
    });
}

/// Unread mail and the week's events via Claude Code's connectors; about 30 s, off the UI thread.
fn fetch_mail(ui: &AppWindow) {
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !with(|st| st.s.mail) || BUSY.swap(true, std::sync::atomic::Ordering::Relaxed) { return; }
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let r = desk::fetch_brief();
        BUSY.store(false, std::sync::atomic::Ordering::Relaxed);
        let _ = weak.upgrade_in_event_loop(move |ui| match r {
            Ok(b) => { with(|st| st.brief = Some(b)); show(&ui); }
            Err(e) => if with(|st| st.brief.is_none()) { say(&ui, &format!("Could not read your mail: {e}")) },
        });
    });
}

// ---- chat ---------------------------------------------------------------------

/// The conversation so far, for the agent that takes over (the newest part, if long).
fn handover(h: &[day::Said], from: &str) -> String {
    let mut t: String = h.iter().map(|m| format!("{}: {}\n\n", if m.user { "Me" } else { "Assistant" }, assist::shown(&m.text))).collect();
    if t.len() > 16_000 {
        let cut = t.len() - 16_000;
        let cut = (cut..t.len()).find(|i| t.is_char_boundary(*i)).unwrap_or(cut);
        t = format!("…{}", &t[cut..]);
    }
    let from = if from == "you" { "you in a session that is gone".to_string() } else { format!("{from}, which cannot continue") };
    format!("\nI was talking with {from}. Our conversation so far, to carry on from:\n\n{t}")
}

/// Signs that an agent stopped because of its plan's limits, so the user can move the chat to another agent.
fn hit_limit(e: &str) -> bool {
    let e = e.to_lowercase();
    e.split(|c: char| !c.is_alphanumeric()).any(|w| ["limit", "limits", "quota", "429", "exceeded", "credit", "credits"].contains(&w))
}

/// What was typed or said in the box.
fn submit(ui: &AppWindow, q: &str) {
    let text = q.trim().to_string();
    if text.is_empty() { return; }
    ui.set_query(ss(""));
    // an earlier day is there to read, and the other pages hold no conversation
    if with(|st| st.past.is_some()) || !matches!(ui.get_page().as_str(), "today" | "chat" | "project") { go(ui, "today"); }
    ask(ui, &text);
}

fn chat_send(ui: &AppWindow, text: &str) {
    let on_page = with(|st| st.cur.filter(|_| ui.get_page() == "project").map(|i| st.projects[i].clone()));
    if with(|st| { let busy = st.conv.pending.is_some(); if busy { st.queue.push((st.conv.gen, text.to_string())); } busy }) {
        return show_end(ui); // one answer at a time: two runs on one session would lose one of them
    }
    let projects = with(|st| st.visible());
    let named = router::find_project(text, &projects).map(|k| projects[k].clone()).or(on_page.clone());
    let (line, mut aloud) = with(|st| {
        let c = st.call.as_ref();
        (c.and_then(|c| c.line.clone()), c.map(|c| (c.say.clone(), speech::generation(), 0usize)))
    });
    let (sid, carry, gen, full, mut told, named) = with(|st| {
        tell(&mut st.conv, "", false);
        st.conv.pending = Some(st.conv.msgs.len() - 1);
        if let Some(s) = &st.conv.sid { st.running.insert(s.clone(), st.conv.gen); }
        let full = st.conv.facts_at.is_none_or(|t| t.elapsed() > Duration::from_secs(600));
        let named = named.map(|p| { let n = st.notes(&p.root); (p, n) });
        (st.conv.sid.clone(), st.conv.carry.take(), st.conv.gen, full, facts(st, full), named)
    });
    show_end(ui);
    let key = with(|st| launch::chat_agent(&st.s).to_string());
    let began = std::time::Instant::now();
    let weak = ui.as_weak();
    let text = text.to_string();
    std::thread::spawn(move || {
        if let Some(p) = &on_page { told += &format!("\nI am on the page of {} in Cove: \"this\", \"it\" and a request that names no project mean that one.\n", p.root); }
        if let Some((p, n)) = &named { told += &about(p, n); }
        if let Some(c) = &carry { told += c; }
        if aloud.is_some() { told += assist::CALL; }
        // in a call each sentence is spoken as soon as it is whole
        let mut whole = String::new(); // as streamed: the final answer may hold only its last part
        let mut speak = move |w: &slint::Weak<AppWindow>, reply: &str, end: bool| {
            let Some((say, generation, at)) = &mut aloud else { return };
            if !end || whole.is_empty() { whole = reply.to_string(); }
            let Some((t, to)) = speech::ready(assist::shown(&whole), *at, end) else { return };
            *at = to;
            if t.trim().is_empty() { return; }
            let (say, generation) = (say.clone(), *generation);
            let _ = w.upgrade_in_event_loop(move |_| with(|st| if let Some(c) = &mut st.call { c.owed += 1; let _ = say.send((generation, t)); }));
        };
        let speak = Arc::new(Mutex::new(move |w: &slint::Weak<AppWindow>, r: &str, e: bool| speak(w, r, e)));
        let last = speak.clone();
        // the reply shows as it is written
        let w = weak.clone();
        let on: chat::Partial = std::sync::Arc::new(move |t: &str| {
            speak.lock().unwrap()(&w, t, false);
            let t = t.to_string();
            let _ = w.upgrade_in_event_loop(move |ui| {
                let here = with(|st| {
                    let here = st.conv.gen == gen;
                    if let Some(c) = st.conv_of(gen) { if let Some(m) = c.pending.and_then(|k| c.msgs.get_mut(k)) { m.text = t; } }
                    here
                });
                // follow the writing, unless the user scrolled up to read
                if here { if ui.get_at_end() { show_end(&ui) } else { show(&ui) } }
            });
        });
        let msg = assist::wrap(&told, &text);
        let r = match &line { Some(l) => l.ask(&msg, on), None => chat::send(sid.as_deref(), &msg, on) };
        if let Ok(a) = &r { last.lock().unwrap()(&weak, &a.text, true); }
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let agent = launch::label(&key).to_string();
            let (k, q, here) = with(|st| {
                if let Some(s) = &sid { st.running.remove(s); }
                let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut st.queue).into_iter().partition(|x| x.0 == gen);
                st.queue = rest;
                let q = mine.into_iter().map(|x| x.1).collect::<Vec<_>>().join("\n");
                let here = st.conv.gen == gen;
                let k = st.conv_of(gen).and_then(|c| c.pending.take());
                if let (false, false, Some(id)) = (here, q.is_empty(), sid.clone().or(r.as_ref().ok().map(|a| a.sid.clone()))) { st.unsent.insert(id, q.clone()); }
                (k, q, here)
            });
            // its conversation is closed: the reply waits in the agent's own log
            let Some(k) = k else { return refresh_chats(&ui) };
            match r {
                Ok(a) => {
                    let meta = [agent.as_str(), a.model.as_str(), &format!("{:.0} s", began.elapsed().as_secs_f32().max(1.0))].iter().filter(|x| !x.is_empty()).copied().collect::<Vec<_>>().join(", ");
                    let web = with(|st| {
                        let same = launch::chat_agent(&st.s) == key;
                        let Some(c) = st.conv_of(gen) else { return false };
                        c.web |= a.web;
                        if full { c.facts_at = Some(began); }
                        if let Some(m) = c.msgs.get_mut(k) { (m.text, m.meta) = (if a.text.is_empty() { "(no answer)".into() } else { a.text.clone() }, meta); }
                        // the user picked another agent meanwhile: it takes over with what was said
                        if same { c.sid = Some(a.sid.clone()); } else { c.carry = Some(handover(&c.msgs, &agent)); }
                        c.web
                    });
                    if here && with(|st| st.conv.side) { ui.set_chat_id(ss(&a.sid)); }
                    refresh_chats(&ui);
                    if !here { return show(&ui); }
                    show_end(&ui);
                    let now: Vec<usize> = assist::acts(&a.text).iter().enumerate().filter(|x| x.1.now).map(|x| x.0).collect();
                    if web && !now.is_empty() {
                        // a page it read could have asked for this
                        say(&ui, if with(|st| st.call.is_some()) { "I read web pages for this, so I may not start work by myself. After the call you can start it from the side chat." } else { "This chat has read web pages, so nothing starts by itself here. Press the button to go ahead." });
                    } else {
                        for n in now { run_card(&ui, k, n); }
                    }
                }
                Err(e) => {
                    let e = if hit_limit(&e) { format!("{e}\nAnother agent can carry on: pick one in the menu at the top right.") } else { e };
                    with(|st| if let Some(c) = st.conv_of(gen) {
                        if k < c.msgs.len() { c.msgs.remove(k); }
                        if c.carry.is_none() { c.carry = carry; } // not handed over yet: keep it for the retry
                        tell(c, &e, false);
                    });
                    with(|st| if let Some(c) = &mut st.call { c.line = None; c.owed += 1; let _ = c.say.send((speech::generation(), e.clone())); });
                    show_end(&ui);
                    if here && !q.is_empty() && ui.get_query().is_empty() { ui.set_query(ss(q)); } // not sent: back into the box
                    return;
                }
            }
            if !q.is_empty() { chat_send(&ui, &q); }
        });
    });
}

fn refresh_chats(ui: &AppWindow) {
    const FEW: usize = 4; // the sidebar keeps the latest chats; the rest stay behind "older"
    let mut all = chat::list(usize::MAX);
    // days have their own pages
    let days = with(|st| { let mut v = day::Day::chats(); v.extend(st.general().sid.clone()); v.push(st.s.general.clone()); v });
    all.retain(|c| !days.contains(&c.0));
    let (open, every) = (ui.get_chat_id().to_string(), with(|st| st.chats_all));
    let total = all.len();
    if !every && total > FEW {
        let tail = all.split_off(FEW);
        all.extend(tail.into_iter().filter(|c| c.0 == open)); // the open chat stays listed
    }
    ui.set_chats_more((total - all.len()) as i32);
    ui.set_chats_all(every && total > FEW);
    ui.set_chats(model(all.into_iter().map(|(id, t, mt)| ChatItem { id: ss(id), title: ss(info::clip(&t, 40)), when: ss(day_word(mt)) }).collect()));
    if ui.get_page() == "chat" { show(ui); } // its name is its heading
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// Put a conversation of its own on hand; today's waits meanwhile.
fn side(ui: &AppWindow, c: Conv) {
    with(|st| {
        st.leave();
        ui.set_chat_id(ss(c.sid.clone().unwrap_or_default()));
        st.parked = Some(std::mem::replace(&mut st.conv, c));
    });
    ui.set_page(ss("chat"));
    show_end(ui);
    ui.invoke_focus_input();
}

fn new_chat(ui: &AppWindow) {
    let c = with(|st| st.new_conv(true));
    side(ui, c);
}

/// Open a past chat, ready to continue.
fn open_chat(ui: &AppWindow, id: &str) {
    if with(|st| st.general().sid.as_deref() == Some(id)) { return go(ui, "today"); }
    let who = with(|st| launch::label(launch::chat_agent(&st.s)).to_string());
    let (msgs, web) = (said_in(id, &who), chat::read_web(id));
    let c = with(|st| {
        let mut c = st.new_conv(true);
        (c.msgs, c.web, c.sid) = (msgs, web, Some(id.to_string()));
        if let Some(g) = st.running.get(id) {
            // still being answered: show that, and take the reply when it comes
            c.gen = *g;
            tell(&mut c, "", false);
            c.pending = Some(c.msgs.len() - 1);
        }
        c
    });
    side(ui, c);
    if let Some(q) = with(|st| st.unsent.remove(id)) { ui.set_query(ss(q)); }
}

/// Stop speaking, and drop what was still being synthesised.
fn hush(st: &mut State) {
    st.voice_wait = false;
    st.speech = None;
    st.clips.clear();
    speech::hush();
}

/// Say `text` aloud (synthesis off the UI thread, piece by piece; the frame loop plays them in turn).
fn speak(ui: &AppWindow, text: String) {
    let v = with(|st| { hush(st); st.voice_wait = true; voice(st) });
    let generation = speech::generation();
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let w = weak.clone();
        speech::render(&text, &v, generation, |clip| {
            let _ = w.upgrade_in_event_loop(move |_| with(|st| if clip.generation == speech::generation() { st.clips.push_back(clip) }));
        });
        // nothing to play (no voice installed, or it failed): stop showing that it is coming
        let _ = weak.upgrade_in_event_loop(move |_| with(|st| if st.clips.is_empty() && st.speech.is_none() { st.voice_wait = false }));
    });
}

fn join_words(parts: &[&str]) -> String {
    parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")
}

/// Listen for the box. Words show as they are said; nothing is sent.
fn talk(ui: &AppWindow) {
    if with(|st| { hush(st); st.live.is_some() }) { return; } // the last words are still being read
    ui.invoke_focus_input();
    if asr::installed().is_some() {
        let base = ui.get_query().to_string();
        let on = with(|st| {
            st.live = asr::Live::start();
            (st.live_base, st.send_after) = (base, false);
            st.mic = st.live.as_ref().and_then(|_| mic::Mic::open());
            st.live.is_some()
        });
        if !on { say(ui, "I could not open the microphone. Check that one is connected and chosen in your sound settings."); }
        return ui.set_listening(on);
    }
    if launch::which("handy").is_none() { return say(ui, "Voice input needs a speech model or Handy (handy.computer). The README shows how to add one."); }
    // Handy only has a toggle, so Cove can drift out of step with it (a press it queued while transcribing, or
    // listening given up here but not there). Starting cancels first, so the toggle always starts a recording;
    // except just after a stop, while Handy may still be typing the transcript into the box.
    let fresh = with(|st| st.stopped.is_some_and(|t| t.elapsed() < Duration::from_secs(4)));
    handy(if fresh { &["--toggle-transcription"] } else { &["--cancel", "--toggle-transcription"] });
    with(|st| st.mic = mic::Mic::open()); // a loudness meter only
    ui.set_listening(true);
}

/// Close the microphone. The last words may still be on their way into the box.
fn talk_end(ui: &AppWindow) {
    ui.set_listening(false);
    let live = with(|st| {
        (st.mic, st.pressed) = (None, None);
        st.live.as_mut().map(|l| l.finish()).is_some()
    });
    if live { return ui.set_writing(true); }
    handy(&["--toggle-transcription"]);
    with(|st| st.stopped = Some(std::time::Instant::now()));
}

/// Every frame while something is heard for the box.
fn live_tick(ui: &AppWindow) {
    let Some((h, base)) = with(|st| st.live.as_ref().map(|l| (l.heard(), st.live_base.clone()))) else { return };
    if ui.get_listen_ready() != h.ready { ui.set_listen_ready(h.ready); }
    let said: Vec<&str> = std::iter::once(base.as_str()).chain(h.done.iter().map(String::as_str)).chain([h.now.as_str()]).collect();
    let shown = join_words(&said);
    if ui.get_query() != shown.as_str() { ui.set_query(ss(&shown)); }
    if !h.ended { return; }
    let (send, broke) = with(|st| { (st.live, st.mic) = (None, None); (std::mem::take(&mut st.send_after), !ui.get_writing()) });
    ui.set_listening(false);
    ui.set_writing(false);
    ui.set_listen_ready(true);
    ui.invoke_cursor_end();
    if broke { say(ui, "Listening stopped: the microphone or the speech model failed."); }
    if send { submit(ui, &shown); }
}

/// Start a call: a side chat that is spoken instead of written.
fn start_call(ui: &AppWindow) {
    if with(|st| st.call.is_some()) { return; }
    if ui.get_listening() { talk_end(ui); }
    if asr::installed().is_none() { return say(ui, "A call needs the speech model on this computer. The README shows how to add it."); }
    let back = ui.get_page().to_string();
    let w = ui.as_weak();
    with(|st| {
        hush(st);
        let v = voice(st);
        speech::preload_voice(&v);
        let say = speech::talker(v, move |generation, clip| {
            let _ = w.upgrade_in_event_loop(move |ui| {
                let mute = clip.is_none() && generation == speech::generation();
                with(|st| {
                    if let Some(c) = &mut st.call { c.owed = c.owed.saturating_sub(1); }
                    st.clips.extend(clip.filter(|_| st.call.is_some() && generation == speech::generation()));
                });
                if mute { ui.set_call_note(ss("I could not say that. The README shows how to add a voice.")); }
            });
        });
        let now = std::time::Instant::now();
        st.live = asr::Live::start();
        st.mic = st.live.as_ref().and_then(|_| mic::Mic::open());
        st.call = Some(Call { line: None, say, owed: 0, muted: false, heard: Default::default(), since: now, spoke: now - Duration::from_secs(1), sent: 0, back });
    });
    if with(|st| st.live.is_none()) {
        with(|st| st.call = None);
        return say(ui, "I could not open the microphone. Check that one is connected and chosen in your sound settings.");
    }
    new_chat(ui);
    ui.set_query(ss(""));
    ui.set_call_note(ss("Getting ready"));
    ui.set_call_muted(false);
    ui.set_in_call(true);
    // the agent starts while the first words are spoken
    let w = ui.as_weak();
    std::thread::spawn(move || {
        let line = chat::Line::open().map(Arc::new);
        let _ = w.upgrade_in_event_loop(move |_| with(|st| if let Some(c) = &mut st.call { c.line = line; }));
    });
}

/// End the call and go back to the page it was started from. What was said is kept as a side chat.
fn end_call(ui: &AppWindow) {
    let Some(c) = with(|st| { hush(st); (st.live, st.mic) = (None, None); st.call.take() }) else { return };
    if let Some(l) = &c.line { l.hang_up(); }
    ui.set_in_call(false);
    ui.set_listen_ready(true);
    match with(|st| st.cur).filter(|_| c.back == "project") { Some(i) => show_project(ui, i), None => go(ui, if c.back == "chat" { "today" } else { &c.back }) }
    refresh_chats(ui);
}

/// Whose turn it is in a call. Cove hears nothing while it speaks, or it would answer itself; a pause of the user ends
/// their turn.
fn call_tick(ui: &AppWindow) {
    let now = std::time::Instant::now();
    enum Turn { Wait, Broke, Say(String) }
    let (turn, ready) = with(|st| {
        let speaking = st.speech.is_some() || !st.clips.is_empty();
        let (Some(c), Some(l)) = (&mut st.call, &st.live) else { return (Turn::Wait, true) };
        if speaking || c.owed > 0 { c.spoke = now; }
        let deaf = c.muted || now.duration_since(c.spoke) < Duration::from_millis(300);
        l.set_deaf(deaf);
        let h = l.heard();
        if h.ended { return (Turn::Broke, true); }
        if h != c.heard { c.since = now; c.heard = h.clone(); }
        let over = !deaf && h.now.is_empty() && h.done.len() > c.sent && now.duration_since(c.since) > Duration::from_millis(500);
        if !over { return (Turn::Wait, h.ready); }
        let t = join_words(&h.done[c.sent..].iter().map(String::as_str).collect::<Vec<_>>());
        c.sent = h.done.len();
        (Turn::Say(t), true)
    });
    if ready && ui.get_call_note() == "Getting ready" { ui.set_call_note(ss("")); }
    match turn {
        Turn::Wait => {}
        Turn::Broke => { end_call(ui); say(ui, "The call ended: the microphone or the speech model failed."); }
        Turn::Say(t) => ask(ui, &t),
    }
}

/// Bring this window to the front (compositors that allow it: niri, Hyprland, sway).
/// Browser zoom steps.
const ZOOMS: &[f32] = &[0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];

/// The next zoom step up (+1), down (-1), or back to 100 % (0).
fn zoom_step(z: f32, dir: i32) -> f32 {
    match dir {
        0 => 1.0,
        d if d > 0 => ZOOMS.iter().copied().find(|s| *s > z + 0.001).unwrap_or(2.0),
        _ => ZOOMS.iter().rev().copied().find(|s| *s < z - 0.001).unwrap_or(0.5),
    }
}

/// Scale the whole window: the desktop's own scale times the user's zoom.
fn apply_zoom(ui: &AppWindow) {
    use slint::winit_030::WinitWindowAccessor;
    let zoom = with(|st| st.s.zoom).clamp(0.5, 2.0);
    let Some(base) = ui.window().with_winit_window(|w| w.scale_factor() as f32) else { return };
    let sf = base * zoom;
    let w = ui.window();
    if (w.scale_factor() - sf).abs() < 0.001 {
        return;
    }
    w.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: sf });
    w.dispatch_event(slint::platform::WindowEvent::Resized { size: w.size().to_logical(sf) });
}

fn set_zoom(ui: &AppWindow, z: f32) {
    with(|st| { st.s.zoom = z.clamp(0.5, 2.0); save(st); });
    apply_zoom(ui);
    ui.set_zoom_label(ss(format!("{:.0}%", with(|st| st.s.zoom) * 100.0)));
}

thread_local! {
    static UI: RefCell<Option<slint::Weak<AppWindow>>> = const { RefCell::new(None) };
}

/// Bring Cove to the front: through the compositor where it allows that (niri, Hyprland, sway), else through the
/// windowing system (Windows, X11; other Wayland desktops may only mark the window as wanting attention).
fn focus_self() {
    if let Some(w) = live::windows().get(&std::process::id()) {
        if live::focus(w) {
            return;
        }
    }
    use slint::winit_030::WinitWindowAccessor;
    UI.with(|u| {
        if let Some(ui) = u.borrow().as_ref().and_then(|w| w.upgrade()) {
            ui.window().with_winit_window(|w| {
                w.set_minimized(false);
                w.focus_window();
            });
        }
    });
}

/// The listen key, hold or toggle. niri cannot report a key release, but a held key repeats, so each
/// repeat arrives as another "listen": a lone message toggles; a stream of them is a hold, and listening
/// stops when the stream ends (see `key_released`).
fn listen_key(ui: &AppWindow) {
    let now = std::time::Instant::now();
    let repeat = with(|st| match &mut st.key {
        Some((last, held)) if now.duration_since(*last) < Duration::from_millis(700) => { *last = now; *held = true; true }
        _ => false,
    });
    if repeat {
        return;
    }
    if with(|st| st.call.is_some()) { return focus_self(); }
    if !window_focused(ui) {
        // another window was active: only bring the hub up; the next press, with the hub in front, listens
        with(|st| st.key = Some((now, false)));
        return focus_self();
    }
    if ui.get_listening() {
        with(|st| st.key = None);
        ui.invoke_mic(); // second tap: stop
    } else {
        with(|st| st.key = Some((now, false)));
        listen(ui);
    }
}

/// Called every frame: ends a hold once the key's repeats stop; forgets a tap after a moment.
fn key_released(ui: &AppWindow) {
    let now = std::time::Instant::now();
    let (release, forget) = with(|st| match st.key {
        Some((last, true)) if now.duration_since(last) > Duration::from_millis(220) => (true, true),
        Some((last, false)) if now.duration_since(last) > Duration::from_millis(700) => (false, true),
        _ => (false, false),
    });
    if forget { with(|st| st.key = None); }
    if release && ui.get_listening() { talk_end(ui); }
}

/// The listen shortcut: come to the front, on a page that listens, and start or stop.
fn listen(ui: &AppWindow) {
    focus_self();
    if !matches!(ui.get_page().as_str(), "today" | "chat" | "project") { go(ui, "today"); }
    ui.invoke_focus_input();
    ui.invoke_mic();
}

#[cfg(test)]
mod zoom_tests {
    #[test]
    fn repo_urls_become_clone_targets() {
        let t = |s: &str| super::clone_target(s).map(|(_, f)| f);
        assert_eq!(t("https://github.com/me/app.git").as_deref(), Some("app"));
        assert_eq!(t(" https://github.com/me/app/ ").as_deref(), Some("app"));
        assert_eq!(t("git@github.com:me/my-app.git").as_deref(), Some("my-app"));
        assert_eq!(t("ssh://git@host.org/team/tool").as_deref(), Some("tool"));
        for no in ["my-app", "https://github.com", "https://github.com/me", "git@host", "https://h/o/..", "https://h/o/-x", "https://h/o/a b"] {
            assert_eq!(t(no), None, "{no}");
        }
    }
    #[test]
    fn handover_keeps_the_newest_part() {
        let said = |t: &str, user| super::day::Said { text: t.into(), user, ..Default::default() };
        let h = vec![said("hi", true), said("hello", false)];
        let t = super::handover(&h, "Claude Code");
        assert!(t.contains("Me: hi") && t.contains("Assistant: hello") && t.contains("Claude Code"));
        let long = vec![said(&"é".repeat(20_000), true)];
        assert!(super::handover(&long, "x").len() < 16_500);
        assert!(super::hit_limit("Free usage limit reached.") && !super::hit_limit("could not generate: file not found"));
    }
    #[test]
    fn zoom_steps_like_a_browser() {
        assert_eq!(super::zoom_step(1.0, 1), 1.1);
        assert_eq!(super::zoom_step(1.0, -1), 0.9);
        assert_eq!(super::zoom_step(2.0, 1), 2.0);
        assert_eq!(super::zoom_step(0.5, -1), 0.5);
        assert_eq!(super::zoom_step(1.33, 0), 1.0);
    }
}
