//! Talking back: text to a WAV with the best voice on this machine (Kokoro, loaded inside Cove with sherpa-onnx, else Piper, else
//! espeak-ng; `say` on macOS, the system voice on Windows), played by the system player. The loudness envelope of the
//! same WAV drives the orb while it speaks.
use crate::settings::cache_dir;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// One synthesised piece of a reply, waiting to be played. Its WAV is deleted when it is dropped.
pub struct Clip {
    env: Vec<f32>, // loudness 0..1 per 20 ms
    wav: PathBuf,
    pub generation: u64,
}

impl Drop for Clip {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.wav);
    }
}

pub struct Speech {
    clip: Clip,
    start: Instant,
    player: Child,
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Stop whatever is being synthesised: pieces of older replies are dropped. Returns the new generation.
pub fn hush() -> u64 {
    GENERATION.fetch_add(1, Ordering::SeqCst) + 1
}

pub fn generation() -> u64 {
    GENERATION.load(Ordering::SeqCst)
}

impl Speech {
    pub fn level(&self) -> f32 {
        self.clip.env.get((self.start.elapsed().as_millis() / 20) as usize).copied().unwrap_or(0.0)
    }
    pub fn done(&mut self) -> bool {
        if self.clip.env.is_empty() {
            return !matches!(self.player.try_wait(), Ok(None)); // no envelope (odd WAV): done when the player is
        }
        self.start.elapsed().as_millis() as usize / 20 >= self.clip.env.len()
    }
}

impl Drop for Speech {
    fn drop(&mut self) {
        let _ = self.player.kill(); // a new reply, or talking over it, cuts the old one off
        let _ = self.player.wait(); // reap it, or it lingers as a zombie
    }
}

/// Readable text: no markdown marks, no code blocks, at most ~600 characters.
pub fn speakable(text: &str) -> String {
    let mut out = String::new();
    let mut code = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            code = !code;
            continue;
        }
        if !code {
            out.push_str(&line.replace(['*', '#', '`', '_', '>'], ""));
            out.push(' ');
        }
    }
    let out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    match out.char_indices().nth(600) {
        Some((i, _)) => format!("{}…", &out[..out[..i].rfind(". ").map(|j| j + 1).unwrap_or(i)]),
        None => out,
    }
}

/// What Settings choose: engine (auto | kokoro | piper | espeak), Kokoro voice, speed (1 = normal).
#[derive(Clone)]
pub struct Voice {
    pub engine: String,
    pub voice: String,
    pub speed: f32,
}

/// Kokoro voices offered in Settings (id, label). The id's index in the model's voices.bin is its speaker id.
pub const KOKORO_VOICES: &[(&str, &str)] = &[
    ("af_heart", "Heart (US, female)"),
    ("af_bella", "Bella (US, female)"),
    ("af_nicole", "Nicole (US, female, soft)"),
    ("af_sarah", "Sarah (US, female)"),
    ("am_michael", "Michael (US, male)"),
    ("am_adam", "Adam (US, male)"),
    ("bf_emma", "Emma (UK, female)"),
    ("bf_isabella", "Isabella (UK, female)"),
    ("bm_george", "George (UK, male)"),
    ("bm_lewis", "Lewis (UK, male)"),
];

/// Speaker ids of kokoro-multi-lang-v1_0, in voices.bin order.
const KOKORO_SIDS: &[&str] = &[
    "af_alloy", "af_aoede", "af_bella", "af_heart", "af_jessica", "af_kore", "af_nicole", "af_nova", "af_river", "af_sarah", "af_sky",
    "am_adam", "am_echo", "am_eric", "am_fenrir", "am_liam", "am_michael", "am_onyx", "am_puck", "am_santa",
    "bf_alice", "bf_emma", "bf_isabella", "bf_lily", "bm_daniel", "bm_fable", "bm_george", "bm_lewis",
];

/// A Kokoro model (folder, .onnx file) in ~/.local/share/kokoro. The fp32 model.onnx is preferred: on x86 CPUs it
/// runs faster than model.int8.onnx.
pub fn kokoro() -> Option<(PathBuf, PathBuf)> {
    let dir = dirs::data_dir()?.join("kokoro");
    let mut model: Option<(PathBuf, PathBuf)> = None;
    for e in std::fs::read_dir(&dir).ok()?.flatten() {
        let p = e.path();
        if e.file_name().to_string_lossy().starts_with("kokoro-") && p.join("voices.bin").is_file() {
            if p.join("model.onnx").is_file() {
                model = Some((p.clone(), p.join("model.onnx")));
            } else if p.join("model.int8.onnx").is_file() && model.is_none() {
                model = Some((p.clone(), p.join("model.int8.onnx")));
            }
        }
    }
    model
}

/// The Kokoro voice, kept loaded (about 350 MB) so a reply starts speaking at once; keyed by its lexicon (US or UK
/// English), which the chosen voice decides.
type Kokoro = Arc<(sherpa_onnx::OfflineTts, crate::say::Lexicon)>;
static KOKORO: Mutex<Option<(bool, Kokoro)>> = Mutex::new(None);
static KOKORO_LOADING: AtomicBool = AtomicBool::new(false);
static KOKORO_USED: Mutex<Option<Instant>> = Mutex::new(None);

fn kokoro_tts(uk: bool) -> Option<Kokoro> {
    *KOKORO_USED.lock().unwrap() = Some(Instant::now());
    if let Some((k, t)) = KOKORO.lock().unwrap().as_ref() {
        if *k == uk {
            return Some(t.clone());
        }
    }
    let (m, model) = kokoro()?;
    KOKORO_LOADING.store(true, Ordering::SeqCst);
    let words = if uk { "lexicon-gb-en.txt" } else { "lexicon-us-en.txt" };
    let path = |f: &str| Some(m.join(f).to_string_lossy().into_owned());
    let mut c = sherpa_onnx::OfflineTtsConfig::default();
    c.model.kokoro = sherpa_onnx::OfflineTtsKokoroModelConfig {
        model: Some(model.to_string_lossy().into_owned()),
        voices: path("voices.bin"),
        tokens: path("tokens.txt"),
        lexicon: path(words),
        length_scale: 1.0,
        ..Default::default()
    };
    c.model.num_threads = 8; // fp32 on 8 threads speaks ~3x faster than real time here
    let t = sherpa_onnx::OfflineTts::create(&c).zip(crate::say::Lexicon::load(&m.join(words))).map(Arc::new);
    if let Some(t) = &t {
        *KOKORO.lock().unwrap() = Some((uk, t.clone()));
    }
    KOKORO_LOADING.store(false, Ordering::SeqCst);
    t
}

/// Load the voice in the background, ahead of a reply.
pub fn preload_voice(v: &Voice) {
    let uk = v.voice.starts_with('b');
    if (v.engine == "auto" || v.engine == "kokoro") && !KOKORO_LOADING.load(Ordering::SeqCst) && KOKORO.lock().unwrap().as_ref().is_none_or(|(k, _)| *k != uk) {
        std::thread::spawn(move || { kokoro_tts(uk); });
    }
}

/// Let the voice go after `idle` unused.
pub fn unload_voice_if_idle(idle: Duration) {
    if KOKORO_USED.lock().unwrap().is_some_and(|t| t.elapsed() > idle) {
        *KOKORO.lock().unwrap() = None;
    }
}

fn kokoro_synth(text: &str, wav: &str, v: &Voice) -> bool {
    let Some(tts) = kokoro_tts(v.voice.starts_with('b')) else { return false };
    let sounds = tts.1.sentences(text);
    if sounds.is_empty() { return false; } // not English: another voice may do it
    let sid = KOKORO_SIDS.iter().position(|x| *x == v.voice).unwrap_or(3) as i32;
    let g = sherpa_onnx::GenerationConfig { sid, speed: v.speed.clamp(0.5, 2.0), phoneme_codepoints: Some(sounds), ..Default::default() };
    match tts.0.generate_with_config(text, &g, None::<fn(&[f32], f32) -> bool>) {
        Some(a) => sherpa_onnx::write(wav, a.samples(), a.sample_rate()),
        None => false,
    }
}

pub fn piper_voice() -> Option<PathBuf> {
    let dir = dirs::data_dir()?.join("piper");
    std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|x| x == "onnx"))
}

fn synth(text: &str, wav: &Path, v: &Voice) -> bool {
    let w = wav.to_string_lossy().into_owned();
    if cfg!(target_os = "macos") {
        return crate::platform::bg("say").args(["-o", &w, "--data-format=LEI16@22050", text]).status().is_ok_and(|s| s.success());
    }
    if cfg!(windows) {
        let ps = format!(
            "Add-Type -AssemblyName System.Speech; $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; $s.SetOutputToWaveFile('{}'); $s.Speak([Console]::In.ReadToEnd())",
            w.replace('\'', "''")
        );
        return pipe(crate::platform::bg("powershell").args(["-NoProfile", "-Command", &ps]), text);
    }
    let any = v.engine == "auto" || v.engine.is_empty();
    if (any || v.engine == "kokoro") && kokoro_synth(text, &w, v) {
        return true;
    }
    if any || v.engine == "piper" {
        if let (Some(p), Some(model)) = (crate::launch::which("piper-tts").or_else(|| crate::launch::which("piper")), piper_voice()) {
            let ls = format!("{}", 1.0 / v.speed.clamp(0.5, 2.0));
            if pipe(crate::platform::bg(p).args(["--model", &model.to_string_lossy(), "--length_scale", &ls, "--output_file", &w]), text) {
                return true;
            }
        }
    }
    // espeak-ng: the chosen engine is missing or failed, or it was chosen
    let wpm = format!("{}", (165.0 * v.speed.clamp(0.5, 2.0)) as u32);
    crate::platform::bg("espeak-ng").args(["-v", "en-us", "-s", &wpm, "-w", &w, text]).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

fn pipe(c: &mut Command, text: &str) -> bool {
    use std::io::Write;
    let Ok(mut ch) = c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else { return false };
    if let Some(mut i) = ch.stdin.take() {
        let _ = i.write_all(text.as_bytes());
    }
    ch.wait().is_ok_and(|s| s.success())
}

/// Loudness per 20 ms of a 16-bit PCM WAV, scaled so speech peaks near 1.
pub fn envelope(bytes: &[u8]) -> Vec<f32> {
    let find = |id: &[u8]| bytes.windows(4).position(|w| w == id);
    let (Some(f), Some(d)) = (find(b"fmt "), find(b"data")) else { return vec![] };
    let u16at = |i: usize| bytes.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).unwrap_or(0) as usize;
    let u32at = |i: usize| bytes.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).unwrap_or(0) as usize;
    let (ch, rate, bits) = (u16at(f + 10).max(1), u32at(f + 12).max(1), u16at(f + 22));
    if bits != 16 {
        return vec![];
    }
    let data = &bytes[(d + 8).min(bytes.len())..];
    let frame = rate * ch / 50; // samples per 20 ms
    let mut env: Vec<f32> = data
        .chunks(frame.max(1) * 2)
        .map(|c| {
            let n = c.len() / 2;
            (c.as_chunks::<2>().0.iter().map(|s| (i16::from_le_bytes([s[0], s[1]]) as f32 / 32768.0).powi(2)).sum::<f32>() / n.max(1) as f32).sqrt()
        })
        .collect();
    let peak = env.iter().cloned().fold(0.0, f32::max).max(1e-4);
    env.iter_mut().for_each(|v| *v = (*v / peak).min(1.0));
    env
}

/// A voice that says sentences in the order they are given, each as soon as it is ready. `each` gets None for one that
/// could not be spoken or was cut off. It lasts as long as its sender.
pub fn talker(v: Voice, each: impl Fn(u64, Option<Clip>) + Send + 'static) -> std::sync::mpsc::Sender<(u64, String)> {
    let (tx, rx) = std::sync::mpsc::channel::<(u64, String)>();
    std::thread::spawn(move || {
        let _ = std::fs::create_dir_all(cache_dir());
        let warm = cache_dir().join("speech-warm.wav");
        synth("Hello.", &warm, &v); // the first sentence takes seconds longer than the rest: not while someone waits
        let _ = std::fs::remove_file(&warm);
        for (k, (generation, text)) in rx.iter().enumerate() {
            let wav = cache_dir().join(format!("speech-call-{generation}-{k}.wav"));
            let ok = GENERATION.load(Ordering::SeqCst) == generation && synth(&text, &wav, &v);
            if !ok { let _ = std::fs::remove_file(&wav); }
            each(generation, ok.then(|| Clip { env: envelope(&std::fs::read(&wav).unwrap_or_default()), wav, generation }));
        }
    });
    tx
}

/// What of a growing reply can be said now: the whole sentences after `from`, at the end all that is left.
/// The very first part may end at a comma, so that an answer starts soon. Returns the text and where the next part starts.
pub fn ready(reply: &str, from: usize, end: bool) -> Option<(String, usize)> {
    let rest = reply.get(from..)?;
    let to = if end { rest.len() } else {
        let ends = |marks: &'static [char]| rest.char_indices().zip(rest.char_indices().skip(1)).filter(move |((_, c), (_, n))| (marks.contains(c) && n.is_whitespace()) || *c == '\n').map(|(_, (j, _))| j);
        ends(&['.', '!', '?', ':', '…']).last().or_else(|| ends(&[',', ';']).find(|j| from == 0 && *j > 24))?
    };
    let text = speakable(&rest[..to]);
    // a few letters ("1.", "Hm.") sound cut off alone: they wait for the next sentence
    if !end && text.len() < 12 { return None; }
    Some((text, from + to))
}

/// Readable text in pieces that grow: the first sentence alone, so the voice starts at once, then larger
/// pieces that are synthesised while the earlier ones play.
pub fn pieces(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    let mut budget = 30;
    for word in text.split_inclusive(' ') {
        cur.push_str(word);
        let end = word.trim_end().ends_with(['.', '!', '?', ':', ';', '…']);
        if end && cur.len() >= budget {
            out.push(cur.trim().to_string());
            cur.clear();
            budget = budget * 5 / 2;
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// Synthesise `text` piece by piece (blocking; call off the UI thread), handing each piece over as soon as it
/// is ready. Stops early when a newer reply (or hush) starts.
pub fn render(text: &str, v: &Voice, generation: u64, mut each: impl FnMut(Clip)) {
    let _ = std::fs::create_dir_all(cache_dir());
    for (k, part) in pieces(&speakable(text)).iter().enumerate() {
        if GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        let wav = cache_dir().join(format!("speech-{generation}-{k}.wav"));
        if !synth(part, &wav, v) {
            let _ = std::fs::remove_file(&wav);
            return;
        }
        let env = envelope(&std::fs::read(&wav).unwrap_or_default());
        each(Clip { env, wav, generation });
    }
}

/// Start playing a piece with the system player.
pub fn play(clip: Clip) -> Option<Speech> {
    let w = clip.wav.to_string_lossy().into_owned();
    let player = if cfg!(target_os = "macos") {
        crate::platform::bg("afplay").arg(&w).spawn()
    } else if cfg!(windows) {
        crate::platform::bg("powershell").args(["-NoProfile", "-Command", &format!("(New-Object Media.SoundPlayer '{}').PlaySync()", w.replace('\'', "''"))]).spawn()
    } else {
        ["pw-play", "paplay", "aplay"].iter().find_map(|p| crate::launch::which(p)).map(|p| crate::platform::bg(p).arg(&w).stdout(Stdio::null()).stderr(Stdio::null()).spawn())?
    }
    .ok()?;
    Some(Speech { clip, start: Instant::now(), player })
}

#[cfg(test)]
mod tests {
    /// Speaks and listens to itself: `SAY="…" cargo test -- --ignored heard --nocapture`. Needs both models.
    #[test]
    #[ignore]
    fn heard() {
        let v = Voice { engine: "kokoro".into(), voice: "af_heart".into(), speed: 1.0 };
        let f = std::env::temp_dir().join("cove-heard.wav");
        for t in std::env::var("SAY").unwrap().split('|') {
            let t0 = Instant::now();
            assert!(synth(t, &f, &v));
            println!("{t}\n   {:.1} s -> {}", t0.elapsed().as_secs_f32(), crate::asr::read_file(&f));
        }
    }
    use super::*;
    #[test]
    fn sentences_are_said_once_and_whole() {
        let full = "Sure. Two things are due today. The first is lab 3.5 for os-course.";
        let (mut at, mut said) = (0, vec![]);
        for n in 1..=full.len() {
            if let Some((t, to)) = ready(&full[..n], at, false) { said.push(t); at = to; }
        }
        said.extend(ready(full, at, true).map(|x| x.0));
        assert_eq!(said, ["Sure. Two things are due today.", "The first is lab 3.5 for os-course."]);
        assert_eq!(ready("Several projects show a session today, but one", 0, false).unwrap().0, "Several projects show a session today,");
        assert_eq!(ready("Several projects show a session today, but one", 5, false), None);
        assert_eq!(ready("Да. Два дела", 0, false), None);
        assert_eq!(ready("Привет, мир. Два", 0, false).unwrap().0, "Привет, мир.");
    }
    #[test]
    fn first_piece_is_short_and_nothing_is_lost() {
        let t = "Sure. The audio problem had two causes, both fixed now. First, your speakers are muted, so replies played into silence. Second, the hub lost track of Handy. That is all.";
        let p = pieces(t);
        assert!(p[0].len() < 70 && p.len() >= 2, "{p:?}");
        assert_eq!(p.join(" "), t);
        assert_eq!(pieces("Hi"), ["Hi"]);
    }
    #[test]
    fn markdown_and_code_are_not_read_aloud() {
        assert_eq!(speakable("**Hi** there\n```\nlet x = 1;\n```\n# Done"), "Hi there Done");
    }
    #[test]
    fn envelope_of_a_tone_then_silence() {
        let rate = 1000u32;
        let mut pcm = vec![];
        for i in 0..40 {
            let v: i16 = if i < 20 { if i % 2 == 0 { 8000 } else { -8000 } } else { 0 };
            pcm.extend_from_slice(&v.to_le_bytes());
        }
        let mut w = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes()); // PCM
        w.extend_from_slice(&1u16.to_le_bytes()); // mono
        w.extend_from_slice(&rate.to_le_bytes());
        w.extend_from_slice(&(rate * 2).to_le_bytes());
        w.extend_from_slice(&2u16.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(pcm.len() as u32).to_le_bytes());
        w.extend_from_slice(&pcm);
        let e = envelope(&w);
        assert_eq!(e.len(), 2); // 20 samples per 20 ms frame at 1 kHz
        assert!((e[0] - 1.0).abs() < 1e-3 && e[1] == 0.0);
    }
}
