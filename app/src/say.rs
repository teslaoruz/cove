//! English text to the sounds of the Kokoro voice. Its word list lacks numbers, most plurals and all names, and what it
//! lacks is left out in silence; so endings, compounds, abbreviations and numbers are worked out here.
use std::collections::HashMap;
use std::path::Path;

pub struct Lexicon(HashMap<String, String>);

const ONES: [&str; 20] = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen"];
const TENS: [&str; 10] = ["", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

fn cardinal(n: u64) -> String {
    let rest = |r: u64| if r == 0 { String::new() } else { format!(" {}", cardinal(r)) };
    match n {
        0..=19 => ONES[n as usize].into(),
        20..=99 => format!("{}{}", TENS[n as usize / 10], rest(n % 10)),
        100..=999 => format!("{} hundred{}", ONES[n as usize / 100], rest(n % 100)),
        1000..=999_999 => format!("{} thousand{}", cardinal(n / 1000), rest(n % 1000)),
        1_000_000..=999_999_999 => format!("{} million{}", cardinal(n / 1_000_000), rest(n % 1_000_000)),
        _ => format!("{} billion{}", cardinal(n / 1_000_000_000), rest(n % 1_000_000_000)),
    }
}

fn ordinal(n: u64) -> String {
    let c = cardinal(n);
    let (head, last) = c.rsplit_once(' ').map_or(("", c.as_str()), |(a, b)| (a, b));
    let last = match last {
        "one" => "first".into(),
        "two" => "second".into(),
        "three" => "third".into(),
        "five" => "fifth".into(),
        "eight" => "eighth".into(),
        "nine" => "ninth".into(),
        "twelve" => "twelfth".into(),
        l if l.ends_with('y') => format!("{}ieth", &l[..l.len() - 1]),
        l => format!("{l}th"),
    };
    format!("{head} {last}").trim().to_string()
}

fn year(n: u64) -> String {
    match (n / 100, n % 100) {
        (20, 0..=9) | (_, 0) => cardinal(n),
        (c, r @ 1..=9) => format!("{} oh {}", cardinal(c), cardinal(r)),
        (c, r) => format!("{} {}", cardinal(c), cardinal(r)),
    }
}

/// The words of a token with digits in it: times, dates, versions, money, "lab3".
fn digits(t: &str) -> String {
    let num = |s: &str| s.parse::<u64>().ok().filter(|_| s.len() <= 12 && s.bytes().all(|b| b.is_ascii_digit()));
    let one_by_one = |s: &str| s.bytes().map(|b| ONES[(b - b'0') as usize]).collect::<Vec<_>>().join(" ");
    if let Some((h, m)) = t.split_once(':') {
        if let (Some(h @ 0..=24), Some(mm @ 0..=59), 2) = (num(h), num(m), m.len()) {
            return format!("{} {}", cardinal(h), match mm { 0 => "o'clock".into(), 1..=9 => format!("oh {}", cardinal(mm)), _ => cardinal(mm) });
        }
    }
    if let [y, m, d] = t.split('-').collect::<Vec<_>>()[..] {
        if let (4, Some(y), Some(m @ 1..=12), Some(d @ 1..=31)) = (y.len(), num(y), num(m), num(d)) {
            return format!("{} {}, {}", MONTHS[m as usize - 1], ordinal(d), year(y));
        }
    }
    let t = t.replace(',', "");
    if let Some(n) = num(&t) { return if t.len() == 4 && (1900..2100).contains(&n) { year(n) } else { cardinal(n) }; }
    if let Some(n) = t.strip_suffix("st").or(t.strip_suffix("nd")).or(t.strip_suffix("rd")).or(t.strip_suffix("th")).and_then(num) { return ordinal(n); }
    for (sign, unit) in [('$', "dollars"), ('€', "euros"), ('£', "pounds")] {
        if let Some(r) = t.strip_prefix(sign) { return format!("{} {unit}", digits(r)); }
    }
    // runs of digits and of the rest
    let mut out: Vec<String> = vec![];
    let cs: Vec<char> = t.chars().collect();
    let mut i = 0;
    let mut point = false;
    while i < cs.len() {
        let j = (i..cs.len()).find(|j| cs[*j].is_ascii_digit() != cs[i].is_ascii_digit()).unwrap_or(cs.len());
        let run: String = cs[i..j].iter().collect();
        out.push(match (cs[i].is_ascii_digit(), run.as_str()) {
            (true, r) if point && r.len() > 1 || r.len() > 12 => one_by_one(r),
            (true, r) => cardinal(r.parse().unwrap_or(0)),
            (_, ".") => "point".into(),
            (_, "%") => "percent".into(),
            (_, "-") if i == 0 => "minus".into(),
            (_, "-" | "–") => "to".into(),
            (_, "°") => "degrees".into(),
            (_, r) => r.to_string(),
        });
        point = run == ".";
        i = j;
    }
    out.join(" ")
}

impl Lexicon {
    pub fn load(file: &Path) -> Option<Lexicon> {
        let mut m = HashMap::new();
        for l in std::fs::read_to_string(file).ok()?.lines() {
            if let Some((w, p)) = l.split_once(char::is_whitespace) { m.entry(w.to_string()).or_insert_with(|| p.split_whitespace().collect()); }
        }
        m.insert("a".into(), "ɐ".into()); // the list has only the letter's name
        Some(Lexicon(m))
    }

    fn known(&self, w: &str) -> Option<String> {
        self.0.get(w).cloned()
    }

    /// A known word with an ending the list does not have.
    fn ending(&self, w: &str) -> Option<String> {
        let last = |p: &str| p.chars().last().unwrap_or(' ');
        let plural = |p: String| match last(&p) { 'p' | 't' | 'k' | 'f' | 'θ' => p + "s", 's' | 'z' | 'ʃ' | 'ʒ' | 'ʧ' | 'ʤ' => p + "ᵻz", _ => p + "z" };
        let past = |p: String| match last(&p) { 't' | 'd' => p + "ᵻd", 'p' | 'k' | 'f' | 'θ' | 's' | 'ʃ' | 'ʧ' => p + "t", _ => p + "d" };
        // the stem as written: run(ning), stop(ped), mak(ing) from make
        let stem = |s: &str| {
            let b = s.as_bytes();
            let twice = b.len() > 3 && b[b.len() - 1] == b[b.len() - 2];
            self.known(s).filter(|_| s.len() > 2).or_else(|| self.known(&format!("{s}e"))).or_else(|| if twice { self.known(&s[..s.len() - 1]) } else { None })
        };
        let y = |s: &str| self.known(&format!("{s}y"));
        if let Some(s) = w.strip_suffix("'s").or(w.strip_suffix("s'")) { return self.word(s).map(plural); }
        if let Some(s) = w.strip_suffix("ies") { if let Some(p) = y(s) { return Some(plural(p)); } }
        if let Some(s) = w.strip_suffix("ied") { if let Some(p) = y(s) { return Some(past(p)); } }
        if let Some(s) = w.strip_suffix('s').filter(|s| s.len() > 1 && !s.ends_with('s')) {
            if let Some(p) = self.known(s).or_else(|| s.strip_suffix('e').and_then(|s| self.known(s))).or_else(|| self.ending(s)) { return Some(plural(p)); }
        }
        if let Some(s) = w.strip_suffix("ed") { if let Some(p) = stem(s) { return Some(past(p)); } }
        if let Some(s) = w.strip_suffix("ing") { if let Some(p) = stem(s) { return Some(p + "ɪŋ"); } }
        if let Some(s) = w.strip_suffix("ly") { if let Some(p) = self.known(s) { return Some(p + "li"); } }
        None
    }

    /// Two known words written as one: GitHub, shortcut.
    fn compound(&self, w: &str) -> Option<String> {
        (3..w.len().saturating_sub(2)).rev().filter(|i| w.is_char_boundary(*i)).find_map(|i| {
            let (a, b) = w.split_at(i);
            Some(self.known(a)? + &self.known(b).or_else(|| self.ending(b))?)
        })
    }

    fn word(&self, w: &str) -> Option<String> {
        self.known(w).or_else(|| self.ending(w)).or_else(|| self.compound(w))
    }

    fn letters(&self, w: &str) -> String {
        w.chars().filter_map(|c| if c == 'a' { Some("ˈA".into()) } else { self.known(&c.to_string()) }).collect()
    }

    /// Any word at all; "" for one that is not English letters.
    fn sound(&self, raw: &str) -> String {
        let w = raw.to_lowercase();
        if let Some(p) = self.word(&w) { return p; }
        if !w.is_ascii() || w.is_empty() { return String::new(); }
        let cs: Vec<char> = raw.chars().collect();
        // camelCase is two words
        if let Some(i) = (1..cs.len()).find(|i| cs[*i].is_uppercase() && cs[*i - 1].is_lowercase()) {
            return format!("{} {}", self.sound(&raw[..i]), self.sound(&raw[i..])); // all ASCII, so a char is a byte
        }
        let vowel = |c: char| "aeiouy".contains(c);
        if w.len() <= 3 || !w.contains(vowel) || cs.iter().all(|c| c.is_uppercase()) { return self.letters(&w); }
        guess(&w)
    }

    /// The sounds of `text`, one list per sentence; empty when nothing in it can be said.
    pub fn sentences(&self, text: &str) -> Vec<Vec<i32>> {
        let mut all = vec![];
        let mut s = String::new();
        let mut spoke = false;
        for tok in text.replace(['’', '‘'], "'").split_whitespace() {
            let core = tok.trim_matches(|c: char| !c.is_alphanumeric() && !"$€£%°-".contains(c));
            let core = if core.starts_with(|c: char| c == '-') && !core[1..].starts_with(|c: char| c.is_ascii_digit()) { core.trim_start_matches('-') } else { core }.trim_end_matches('-');
            let words = if core.contains(|c: char| c.is_ascii_digit()) { digits(core) } else { match tok { "&" => "and".into(), "+" => "plus".into(), "=" => "equals".into(), _ => core.replace('&', " and ") } };
            for w in words.split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()) {
                let p = self.sound(w.trim_matches('\''));
                if p.is_empty() { continue; }
                if !s.is_empty() { s.push(' '); }
                s += &p;
                spoke = true;
            }
            // the pause after it
            let end = tok.trim_end_matches(['"', '\'', ')', ']', '”', '*']).chars().last().unwrap_or(' ');
            let mark = match end { '.' | '!' | '?' | ',' | ';' | ':' | '…' => end, '—' | '–' | '-' | '→' if core.is_empty() => ',', _ => continue };
            if s.is_empty() || s.ends_with([',', '.']) { continue; }
            s.push(mark);
            if matches!(mark, '.' | '!' | '?' | '…') && spoke { all.push(std::mem::take(&mut s)); spoke = false; }
        }
        if spoke { all.push(s); }
        // shortcut: the voice takes about 500 sounds at a time; a longer sentence is cut there, split at commas if it matters
        all.into_iter().map(|s| s.chars().take(480).map(|c| c as i32).collect()).collect()
    }
}

/// How a name might sound, letter by letter: niri, ollama.
fn guess(w: &str) -> String {
    const PAIRS: [(&str, &str); 14] = [("sh", "ʃ"), ("ch", "ʧ"), ("th", "θ"), ("ph", "f"), ("ck", "k"), ("qu", "kw"), ("ng", "ŋ"), ("ee", "i"), ("ea", "i"), ("oo", "u"), ("ou", "W"), ("ai", "A"), ("ay", "A"), ("oa", "O")];
    let mut out = String::new();
    let mut stressed = false;
    let mut i = 0;
    while i < w.len() {
        let r = &w[i..];
        let c = r.as_bytes()[0] as char;
        let (p, n) = match PAIRS.iter().find(|p| r.starts_with(p.0)) {
            Some(p) => (p.1, 2),
            None => (match (c, r.len() == 1) {
                ('a', true) => "ə", ('e', true) => "", ('i' | 'y', true) => "i", ('o', _) if r.len() < 3 => "O", ('u', true) => "u",
                ('a', _) => "æ", ('e', _) => "ɛ", ('i', _) => "ɪ", ('o', _) => "ɑ", ('u', _) => "ʌ", ('y', _) if i > 0 => "I",
                ('c' | 'q', _) => "k", ('g', _) => "ɡ", ('j', _) => "ʤ", ('r', _) => "ɹ", ('x', _) => "ks", ('y', _) => "j",
                _ => &r[..1],
            }, 1 + usize::from(r.len() > 1 && r.as_bytes()[1] == r.as_bytes()[0])),
        };
        if !stressed && "aeiouy".contains(c) && !(c == 'y' && i == 0) { out.push('ˈ'); stressed = true; }
        out += p;
        i += n;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numbers_become_words() {
        for (t, w) in [("23", "twenty three"), ("23rd", "twenty third"), ("30th", "thirtieth"), ("12th", "twelfth"), ("18:05", "eighteen oh five"), ("18:00", "eighteen o'clock"), ("3.5", "three point five"), ("40%", "forty percent"),
            ("2026-12-23", "December twenty third, twenty twenty six"), ("2005", "two thousand five"), ("1,250", "one thousand two hundred fifty"), ("lab3", "lab three"), ("$20", "twenty dollars"), ("-4°", "minus four degrees"), ("0.12.7", "zero point one two point seven")] {
            assert_eq!(digits(t), w, "{t}");
        }
        digits("99999999999999999999.é9:-,"); // whatever a reply holds must not end the program
    }
    #[test]
    fn unknown_words_are_still_said() {
        let l = Lexicon([("agent", "ˈAʤənt"), ("copy", "kˈɑpi"), ("release", "ɹəlˈis"), ("stop", "stˈɑp"), ("git", "ɡˈɪt"), ("hub", "hˈʌb"), ("u", "jˈu"), ("i", "ˈI")].map(|(a, b)| (a.to_string(), b.to_string())).into());
        for (w, p) in [("agents", "ˈAʤənts"), ("agent's", "ˈAʤənts"), ("copies", "kˈɑpiz"), ("released", "ɹəlˈist"), ("stopped", "stˈɑpt"), ("releasing", "ɹəlˈisɪŋ"), ("GitHub", "ɡˈɪthˈʌb"), ("UI", "jˈuˈI"), ("niri", "nˈɪɹi"), ("привет", "")] {
            assert_eq!(l.sound(w), p, "{w}");
        }
        assert_eq!(l.sentences("Stop. (Agents) — copy!").len(), 2);
        assert!(l.sentences("Привет, мир. ... — é 🙂").is_empty());
    }
}
