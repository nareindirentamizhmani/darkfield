//! Batch preprocessing wizard: plan from headers → masters → per-light calibrate/debayer/
//! grade/register → weighted integration per group. DarkField design (SPEC.md "Batch").
//! Default grouping (dimensions, filter, exposure; lights also split by object) follows the
//! behaviour shown in a community WBPP tutorial video (The Space Koala, "All About Pixinsight
//! WBPP Grouping Keywords"); everything else is DarkField's own design.
use crate::{grade, io, stack, Cfa, Image};
use std::{collections::BTreeMap, fs, path::{Path, PathBuf}, sync::atomic::{AtomicBool, Ordering}};

type R<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind { Bias, Dark, Flat, Light }

/// One input file's header facts used for grouping.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub path: PathBuf,
    pub kind: Kind,
    pub width: usize,
    pub height: usize,
    pub channels: usize,
    pub cfa: bool,
    /// Normalised (lowercase, no whitespace) — used only for grouping comparisons.
    pub filter: String,
    /// As written in the header, for output names/keywords.
    pub filter_raw: String,
    pub exposure: f64,
    pub gain: Option<f64>,
    pub temperature: Option<f64>,
    pub object: String,
    pub object_raw: String,
    /// IMAGETYP says the file is already a master (e.g. 'Master Dark'): a group of one is expected.
    pub master: bool,
}

fn kw_f64(h: &io::Header, names: &[&str]) -> Option<f64> {
    names.iter().find_map(|n| h.keyword(n)).and_then(|v| v.trim().parse().ok())
}
fn kw_raw(h: &io::Header, names: &[&str]) -> String {
    names.iter().find_map(|n| h.keyword(n)).map(|s| s.trim().to_string()).unwrap_or_default()
}
/// Filters/objects compare ignoring case and whitespace.
fn norm_text(s: &str) -> String { s.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase() }

/// Read a frame's header. `kind` comes from which list the user put the file in (authoritative).
/// Keyword names EXPTIME/EXPOSURE, FILTER, OBJECT, GAIN/ISOSPEED, SET-TEMP/CCD-TEMP are common
/// capture-software conventions (unverified which are FITS-reserved).
pub fn read_frame(path: &Path, kind: Kind) -> R<Frame> {
    let h = io::load_header(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Frame {
        path: path.to_path_buf(), kind, width: h.width, height: h.height, channels: h.channels, cfa: h.cfa,
        filter: norm_text(&kw_raw(&h, &["FILTER"])),
        filter_raw: kw_raw(&h, &["FILTER"]),
        exposure: kw_f64(&h, &["EXPTIME", "EXPOSURE"]).unwrap_or(0.0),
        gain: kw_f64(&h, &["GAIN", "ISOSPEED"]),
        // set-point first: the measured CCD-TEMP jitters by tenths of a degree
        temperature: kw_f64(&h, &["SET-TEMP", "CCD-TEMP"]),
        object: norm_text(&kw_raw(&h, &["OBJECT"])),
        object_raw: kw_raw(&h, &["OBJECT"]),
        master: norm_text(&kw_raw(&h, &["IMAGETYP"])).contains("master"),
    })
}

fn same(a: f64, b: f64) -> bool { (a - b).abs() <= 0.01 * a.abs().max(b.abs()).max(1e-3) }
/// Optional values match when equal, or when either side is missing (no keyword = no constraint).
fn same_opt(a: Option<f64>, b: Option<f64>) -> bool { match (a, b) { (Some(a), Some(b)) => same(a, b), _ => true } }
/// Temperatures match within ±2 °C (design choice; sensors regulate to about ±1 °C).
fn same_temp(a: Option<f64>, b: Option<f64>) -> bool { match (a, b) { (Some(a), Some(b)) => (a - b).abs() <= 2.0, _ => true } }
/// Temperature bucket for grouping darks: nearest 5 °C step.
fn temp_key(t: Option<f64>) -> i64 { t.map_or(i64::MIN, |x| (x / 5.0).round() as i64) }

/// A set of lights that combine into one master, with the matched calibration groups.
#[derive(Clone, Debug, PartialEq)]
pub struct LightGroup {
    pub key: String,
    pub frames: Vec<Frame>,
    pub bias: Option<usize>,
    pub dark: Option<usize>,
    /// Dark has a different exposure — used only with bias + dark scaling.
    pub dark_scaled: bool,
    pub flat: Option<usize>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub bias: Vec<Vec<Frame>>,
    pub darks: Vec<Vec<Frame>>,
    pub flats: Vec<Vec<Frame>>,
    pub lights: Vec<LightGroup>,
    pub warnings: Vec<String>,
}

fn group_by<K: Ord>(frames: Vec<Frame>, key: impl Fn(&Frame) -> K) -> Vec<Vec<Frame>> {
    let mut m: BTreeMap<K, Vec<Frame>> = BTreeMap::new();
    for f in frames { m.entry(key(&f)).or_default().push(f); }
    m.into_values().collect()
}

/// Buckets so 300 and 300.0001 group together.
fn exp_key(e: f64) -> i64 { (e * 100.0).round() as i64 }
fn opt_key(v: Option<f64>) -> i64 { v.map_or(i64::MIN, |x| (x * 10.0).round() as i64) }

/// Build the plan from headers only (no pixel reads). Missing matches are warnings, never a
/// silently borrowed frame.
pub fn plan(frames: Vec<Frame>) -> Plan {
    let by = |k: Kind| frames.iter().filter(|f| f.kind == k).cloned().collect::<Vec<_>>();
    let bias = group_by(by(Kind::Bias), |f| (f.width, f.height, opt_key(f.gain)));
    let darks = group_by(by(Kind::Dark), |f| (f.width, f.height, exp_key(f.exposure), opt_key(f.gain), temp_key(f.temperature)));
    let flats = group_by(by(Kind::Flat), |f| (f.width, f.height, f.filter.clone(), opt_key(f.gain)));
    let lights_g = group_by(by(Kind::Light), |f| (f.width, f.height, f.object.clone(), f.filter.clone(), exp_key(f.exposure), opt_key(f.gain)));
    let mut warnings = vec![];
    for (name, set) in [("bias", &bias), ("dark", &darks), ("flat", &flats)] {
        for g in set.iter() { if g.len() <= 3 && !g.iter().all(|f| f.master) { warnings.push(format!("{name} group of {} frame(s): median used, rejection needs >3", g.len())); } }
    }
    let lights = lights_g.into_iter().map(|fr| {
        let l = fr[0].clone();
        let dims = |g: &[Frame]| g[0].width == l.width && g[0].height == l.height;
        let bias_i = bias.iter().position(|g| dims(g) && same_opt(g[0].gain, l.gain));
        let exact_dark = darks.iter().position(|g| dims(g) && same(g[0].exposure, l.exposure) && same_opt(g[0].gain, l.gain) && same_temp(g[0].temperature, l.temperature));
        let (dark, dark_scaled) = match exact_dark {
            Some(i) => (Some(i), false),
            None if bias_i.is_some() => {
                let best = darks.iter().enumerate()
                    .filter(|(_, g)| dims(g) && same_opt(g[0].gain, l.gain) && same_temp(g[0].temperature, l.temperature))
                    .min_by(|a, b| (a.1[0].exposure - l.exposure).abs().total_cmp(&(b.1[0].exposure - l.exposure).abs()))
                    .map(|(i, _)| i);
                (best, best.is_some())
            }
            None => (None, false),
        };
        // doc (WBPPLogAnalysis): groups key on type, binning, size, filter and exposure — not gain. Flats at another
        // ISO/gain are normal (short sky/panel exposures); prefer a same-gain flat, else any flat of the filter.
        let flat = flats.iter().position(|g| dims(g) && g[0].filter == l.filter && same_opt(g[0].gain, l.gain))
            .or_else(|| flats.iter().position(|g| dims(g) && g[0].filter == l.filter));
        let mut w = vec![];
        if !bias.is_empty() && bias_i.is_none() { w.push("no matching bias (size/gain)".to_string()); }
        if !darks.is_empty() && dark.is_none() {
            w.push(if bias_i.is_none() { "no dark with matching exposure (a different exposure needs bias to scale)".into() } else { "no matching dark (size/gain/temperature)".into() });
        }
        if dark_scaled { w.push(format!("dark exposure {}s ≠ light {}s: scaled (needs bias)", darks[dark.unwrap()][0].exposure, l.exposure)); }
        if !flats.is_empty() && flat.is_none() { w.push(format!("no flat for filter '{}'", l.filter)); }
        if let Some(fi) = flat { if !same_opt(flats[fi][0].gain, l.gain) { w.push(format!("flat gain {:?} ≠ light gain {:?}: used (flats only need the same optics)", flats[fi][0].gain, l.gain)); } }
        if fr.len() < 3 { w.push(format!("only {} light(s): registration/rejection weak", fr.len())); }
        let key = format!("{}{}_{}s{}",
            if l.object_raw.is_empty() { String::new() } else { format!("{}_", l.object_raw) },
            if l.filter_raw.is_empty() { "nofilter".into() } else { l.filter_raw.clone() },
            l.exposure, l.gain.map_or(String::new(), |g| format!("_g{g}")));
        LightGroup { key, frames: fr, bias: bias_i, dark, dark_scaled, flat, warnings: w }
    }).collect::<Vec<_>>();
    if lights.is_empty() { warnings.push("no lights".into()); }
    Plan { bias, darks, flats, lights, warnings }
}

/// Lights that are registered and integrated into one master: same size, object and filter (doc, WBPPLogAnalysis:
/// post-calibration groups). Exposure and gain only split the *calibration* groups.
/// Gain/ISO stays in the key: different gains have different noise and would be weighted as one population.
pub fn integration_key(f: &Frame) -> (usize, usize, String, String, i64) { (f.width, f.height, f.object.clone(), f.filter.clone(), opt_key(f.gain)) }

impl Plan {
    /// Human-readable plan.
    pub fn describe(&self) -> String {
        let mut s = String::new();
        for (n, set) in [("Bias", &self.bias), ("Dark", &self.darks), ("Flat", &self.flats)] {
            for (i, g) in set.iter().enumerate() {
                let f = &g[0];
                s += &format!("{n} #{i}: {} frames, {}×{}, exp {}s, filter '{}', gain {:?}, temp {:?}\n", g.len(), f.width, f.height, f.exposure, f.filter, f.gain, f.temperature);
            }
        }
        for g in &self.lights {
            s += &format!("Light {}: {} frames → bias {:?}, dark {:?}{}, flat {:?}\n", g.key, g.frames.len(), g.bias, g.dark, if g.dark_scaled { " (scaled)" } else { "" }, g.flat);
            for w in &g.warnings { s += &format!("   ⚠ {w}\n"); }
        }
        for w in &self.warnings { s += &format!("⚠ {w}\n"); }
        s
    }

    /// Peak memory estimate in bytes: the larger of one calibration group or the light phase, plus masters.
    /// The light phase holds the reference, one frame in flight (plus its warp) and the integration strips
    /// (≈ 256 MB, `strip_rows`), independent of the frame count (M7: aligned frames stream from disk).
    pub fn peak_bytes(&self, cfa_override: bool) -> usize {
        let px = |f: &Frame| f.width * f.height;
        let rgb = |f: &Frame| if f.cfa || cfa_override || f.channels == 3 { 3 } else { 1 };
        // bias/dark: frames + master; flats: master_flat keeps a scaled copy of every flat (2×)
        let cal = [(&self.bias, 1), (&self.darks, 1), (&self.flats, 2)].iter()
            .flat_map(|(s, m)| s.iter().map(move |g| (g.len() * *m + 1) * px(&g[0]) * 4)).max().unwrap_or(0);
        let mut sets: Vec<((usize, usize, String, String, i64), usize, &Frame)> = vec![];
        for g in &self.lights {
            let k = integration_key(&g.frames[0]);
            match sets.iter_mut().find(|s| s.0 == k) { Some(s) => s.1 += g.frames.len(), None => sets.push((k, g.frames.len(), &g.frames[0])) }
        }
        // measured, not derived: the 120-light Rosette run (3908×2602 RGB, 122 MB per frame) peaked at 4.0 GB ≈ 33 frames
        // (reference, frames in flight, star/LN work, output + maps, strips, allocator slack); budget 34 frames
        let lig = sets.iter().map(|(_, _, f)| 34 * px(f) * rgb(f) * 4).max().unwrap_or(0);
        let masters: usize = [&self.bias, &self.darks, &self.flats].iter().flat_map(|s| s.iter()).map(|g| px(&g[0]) * 4).sum();
        cal.max(lig) + masters
    }

    /// Extra peak memory of the drizzle pass (P06): the largest light set's accumulator, one input frame, the master
    /// (rejection reference) and the rejection work planes (blot 16 B + 2 masks per input sample).
    pub fn drizzle_bytes(&self, p: &crate::drizzle::Params) -> usize {
        self.lights.iter().map(|g| {
            let f = &g.frames[0];
            let (px, cin) = (f.width * f.height, f.channels.max(1));
            // ponytail: a headerless mosaic with a CFA override counts as mono here (signature has no override); 3× under
            let ch = if f.cfa || f.channels == 3 { 3 } else { 1 };
            crate::drizzle::accumulator_bytes(f.width, f.height, ch, p) + px * cin * (4 + 18) + px * ch * 4
        }).max().unwrap_or(0)
    }

    /// Extra temporary disk for drizzle: the pre-debayer CFA frame of every mosaic light (W·H·4 each).
    pub fn drizzle_temp_bytes(&self) -> usize {
        self.lights.iter().flat_map(|g| &g.frames).filter(|f| f.cfa).map(|f| f.width * f.height * 4).sum()
    }

    /// Temporary disk space in the output folder: every calibrated light (phase 1 parks them all) plus one set's
    /// aligned raw frames (f32).
    pub fn temp_disk_bytes(&self, cfa_override: bool) -> usize {
        let one = |g: &LightGroup| { let f = &g.frames[0]; g.frames.len() * f.width * f.height * if f.cfa || cfa_override || f.channels == 3 { 3 } else { 1 } * 4 };
        self.lights.iter().map(one).sum::<usize>() + self.lights.iter().map(one).max().unwrap_or(0)
    }
}

/// Options for a run.
#[derive(Clone, Debug)]
pub struct RunOptions {
    pub out_dir: PathBuf,
    pub cfa_override: Option<Cfa>,
    pub optimize_dark: bool,
    /// Reject frames whose grade is beyond this many robust σ (0 = keep all).
    pub reject_k: f32,
    pub max_memory: usize,
    /// Cosmetic correction on each calibrated light, before debayer. CFA stride is set from the frame.
    pub cosmetic: Option<crate::cosmetic::Params>,
    /// Pixel rejection, normalisation and combination for the light masters.
    pub integration: crate::integrate::Params,
    /// Also write low/high rejection maps next to each master.
    pub rejection_maps: bool,
    /// Local normalisation of each aligned light to the reference before integration (replaces the transparency scale).
    pub local_norm: Option<crate::localnorm::Params>,
    /// Star registration model, star count, RANSAC tolerance/iterations and interpolation.
    pub registration: stack::RegParams,
    /// Crash resume (WBPP 3.1): a journal `darkfield_run.json` in `out_dir` records finished steps; a re-run with the
    /// same inputs (path, size, mtime) and options skips them. Calibrated temp frames are kept until the run ends.
    pub resume: bool,
    /// Lights that differ only in size form one master when registered (WBPP 3.1); the canvas is the largest frame.
    pub mixed_sizes: bool,
    /// FastIntegration above this many frames: rejection in batches of 50 (WBPP 2.8 auto-threshold 150).
    pub fast_integration_above: Option<usize>,
    /// Debayer method for CFA lights (PixInsight default VNG).
    pub debayer: crate::debayer::Method,
    /// Extra drizzled master per set (DrizzleIntegration); CFA lights drizzle their raw mosaics (Bayer drizzle).
    pub drizzle: Option<crate::drizzle::Params>,
}

impl Default for RunOptions {
    /// `out_dir` empty (callers set it); defaults as the GUI starts.
    fn default() -> Self {
        Self { out_dir: PathBuf::new(), cfa_override: None, optimize_dark: true, reject_k: 3.0, max_memory: 16_000_000_000, cosmetic: None,
               integration: Default::default(), rejection_maps: false, local_norm: None, registration: Default::default(),
               resume: false, mixed_sizes: false, fast_integration_above: Some(150), debayer: crate::debayer::Method::Vng, drizzle: None }
    }
}

/// FastIntegration batch size (WBPP doc: integrationBatchSize 50).
const FAST_BATCH: usize = 50;
/// Rows per integration strip: bounded so N frames × strip stay ≈ 256 MB (design choice).
fn strip_rows(n: usize, w: usize, ch: usize) -> usize { (256_000_000 / (n.max(1) * w.max(1) * ch.max(1) * 4)).max(1) }

fn load_one(f: &Frame, cfa: &Option<Cfa>) -> R<Image> {
    let mut i = io::load(&f.path).map_err(|e| format!("{}: {e}", f.path.display()))?;
    if let (Some(c), 1) = (cfa, i.channels) { i.cfa = Some(c.clone()); }
    Ok(i)
}
fn load_all(frames: &[Frame]) -> R<Vec<Image>> { frames.iter().map(|f| load_one(f, &None)).collect() }

fn unique_path(dir: &Path, name: &str) -> PathBuf { unique_ext(dir, name, "xisf") }
fn unique_ext(dir: &Path, name: &str, ext: &str) -> PathBuf {
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect();
    let mut p = dir.join(format!("{safe}.{ext}"));
    let mut k = 1;
    while p.exists() { p = dir.join(format!("{safe}_{k}.{ext}")); k += 1; }
    p
}

/// Removes temp files even on error/cancel, unless `keep` (resume keeps them for the next attempt).
struct TempFiles(Vec<PathBuf>, bool);
impl Drop for TempFiles { fn drop(&mut self) { if !self.1 { for p in &self.0 { fs::remove_file(p).ok(); } } } }

/// Aligned frames parked as raw planar f32 (little endian), read back a row strip at a time (M7).
struct RawFrames { paths: Vec<PathBuf>, w: usize, h: usize, ch: usize }
impl crate::integrate::RowSource for RawFrames {
    fn rows(&self, k: usize, y0: usize, y1: usize) -> R<Vec<f32>> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = fs::File::open(&self.paths[k]).map_err(|e| e.to_string())?;
        let (n, rw) = (self.w * self.h, (y1 - y0) * self.w);
        let mut out = Vec::with_capacity(rw * self.ch);
        let mut buf = vec![0u8; rw * 4];
        for c in 0..self.ch {
            f.seek(SeekFrom::Start(((c * n + y0 * self.w) * 4) as u64)).map_err(|e| e.to_string())?;
            f.read_exact(&mut buf).map_err(|e| e.to_string())?;
            out.extend(buf.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        }
        Ok(out)
    }
}
fn write_raw(img: &Image, p: &Path) -> R<()> {
    let mut b = Vec::with_capacity(img.data.len() * 4);
    for v in &img.data { b.extend_from_slice(&v.to_le_bytes()); }
    fs::write(p, b).map_err(|e| format!("{}: {e}", p.display()))
}

/// FNV-1a 64.
fn fnv(bytes: &[u8], mut h: u64) -> u64 { for b in bytes { h ^= *b as u64; h = h.wrapping_mul(0x100_0000_01b3); } h }

/// Resume key: every input's (path, size, mtime) and the options (minus `out_dir`/`resume`), FNV-1a 64 (design choice).
pub fn run_hash(plan: &Plan, opt: &RunOptions) -> u64 {
    let mut files: Vec<&Frame> = plan.bias.iter().chain(&plan.darks).chain(&plan.flats).flatten().chain(plan.lights.iter().flat_map(|l| &l.frames)).collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for f in files {
        let m = fs::metadata(&f.path).ok();
        let mt = m.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        h = fnv(format!("{}|{}|{mt}\n", f.path.display(), m.map_or(0, |m| m.len())).as_bytes(), h);
    }
    let o = RunOptions { out_dir: PathBuf::new(), resume: false, ..opt.clone() };
    fnv(format!("{o:?}").as_bytes(), h)
}

/// Run journal for crash resume (`<out>/darkfield_run.json`): flat JSON object of string values, rewritten
/// atomically (`.tmp` + rename) after each finished step. Keys: `hash`, `cal:<group>` (calibrated temp files and
/// grades), `master:<set>` (finished master path).
struct Journal { path: PathBuf, hash: String, entries: BTreeMap<String, String> }

impl Journal {
    fn open(dir: &Path, hash: u64, resume: bool, log: &mut dyn FnMut(String)) -> Journal {
        let path = dir.join("darkfield_run.json");
        let hash = format!("{hash:016x}");
        let mut j = Journal { path, hash, entries: BTreeMap::new() };
        if !resume { return j; }
        match fs::read_to_string(&j.path).map_err(|e| e.to_string()).and_then(|t| parse_flat_json(&t)) {
            Ok(m) if m.get("hash") == Some(&j.hash) => { j.entries = m; j.entries.remove("hash"); log(format!("resume: journal found, {} finished step(s)", j.entries.len())); }
            Ok(old) => {
                // the stale run's calibrated frames are ours (tmp_* in out_dir): drop them before starting over
                for v in old.values() { for line in v.lines() {
                    let p = PathBuf::from(line.split('\t').next().unwrap_or(""));
                    if p.parent() == Some(dir) && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("tmp_")) { fs::remove_file(&p).ok(); fs::remove_file(cfa_of(&p)).ok(); }
                } }
                log("resume: inputs or options changed since the journal; starting over".into())
            }
            Err(e) if j.path.exists() => log(format!("resume: journal unreadable ({e}); starting over")),
            Err(_) => {}
        }
        j
    }
    fn set(&mut self, k: String, v: String) -> R<()> {
        self.entries.insert(k, v);
        let mut s = format!("{{\n  \"hash\": {}", json_str(&self.hash));
        for (k, v) in &self.entries { s += &format!(",\n  {}: {}", json_str(k), json_str(v)); }
        s += "\n}\n";
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, s).and_then(|_| fs::rename(&tmp, &self.path)).map_err(|e| format!("journal: {e}"))
    }
}

fn json_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() { match c { '"' => o += "\\\"", '\\' => o += "\\\\", '\n' => o += "\\n", '\t' => o += "\\t", c if (c as u32) < 0x20 => o += &format!("\\u{:04x}", c as u32), c => o.push(c) } }
    o + "\""
}

/// Reads a flat JSON object of string values (the journal's own format).
// ponytail: own flat-JSON reader; switch to serde_json only if the format grows nesting
fn parse_flat_json(t: &str) -> R<BTreeMap<String, String>> {
    let mut it = t.trim().chars().peekable();
    let bad = || "journal: malformed JSON".to_string();
    if it.next() != Some('{') { return Err(bad()); }
    let mut m = BTreeMap::new();
    let ws = |it: &mut std::iter::Peekable<std::str::Chars>| while it.peek().is_some_and(|c| c.is_whitespace()) { it.next(); };
    let string = |it: &mut std::iter::Peekable<std::str::Chars>| -> R<String> {
        if it.next() != Some('"') { return Err("journal: expected a string".into()); }
        let mut s = String::new();
        loop {
            match it.next().ok_or("journal: unterminated string")? {
                '"' => return Ok(s),
                '\\' => match it.next().ok_or("journal: bad escape")? {
                    'n' => s.push('\n'), 't' => s.push('\t'), 'r' => s.push('\r'),
                    'u' => { let h: String = (0..4).filter_map(|_| it.next()).collect(); s.push(u32::from_str_radix(&h, 16).ok().and_then(char::from_u32).ok_or("journal: bad \\u")?); }
                    c => s.push(c),
                },
                c => s.push(c),
            }
        }
    };
    loop {
        ws(&mut it);
        if it.peek() == Some(&'}') { it.next(); break; }
        let k = string(&mut it)?;
        ws(&mut it);
        if it.next() != Some(':') { return Err(bad()); }
        ws(&mut it);
        let v = string(&mut it)?;
        m.insert(k, v);
        ws(&mut it);
        match it.next() { Some(',') => continue, Some('}') => break, _ => return Err(bad()) }
    }
    ws(&mut it);
    if it.next().is_some() { return Err(bad()); }
    Ok(m)
}

fn grade_str(g: &grade::Grade) -> String { format!("{} {} {} {} {} {}", g.stars, g.fwhm, g.eccentricity, g.noise, g.background, g.star_flux) }
fn grade_parse(s: &str) -> Option<grade::Grade> {
    let v: Vec<&str> = s.split(' ').collect();
    if v.len() != 6 { return None; }
    let f = |i: usize| v[i].parse::<f32>().ok();
    Some(grade::Grade { stars: v[0].parse().ok()?, fwhm: f(1)?, eccentricity: f(2)?, noise: f(3)?, background: f(4)?, star_flux: f(5)? })
}

/// The pre-debayer CFA temp that belongs to a calibrated temp `tmp_cal…xisf` (drizzle input).
fn cfa_of(p: &Path) -> PathBuf { p.with_extension("cfa.xisf") }

/// What the drizzle pass needs from one integrated set.
struct DrizzleSet<'a> {
    key: &'a str,
    frames: &'a [Frame],
    /// calibrated temps, indexed like `frames`
    tmp: &'a [PathBuf],
    /// per aligned frame: (frame index, transform to the common grid, registration distortion, 1/s)
    drz: &'a [(usize, stack::Transform, Option<crate::distortion::Distortion>, f32)],
    stats: &'a [crate::integrate::FrameStats],
    geom: (usize, usize, usize),
}

/// Drizzle pass of one set (P06): streams each aligned frame's raw source (CFA mosaic, or the calibrated frame for
/// mono/debayered) through `drizzle::Accumulator` with the batch's transform (+ the inverted distortion spline), the
/// integration's own normalisation triple and weight, and rejection against the un-rescaled master. Writes the
/// drizzled master and its weight map; returns their paths.
#[allow(clippy::too_many_arguments)]
fn drizzle_set(c: &DrizzleSet, dp: &crate::drizzle::Params, ip: &crate::integrate::Params, weights: &[f32], master: &Image, ist: &crate::integrate::IntegrationStats,
               opt: &RunOptions, rl: &mut crate::runlog::RunLog, stop: &dyn Fn() -> R<()>, log: &mut dyn FnMut(String)) -> R<Vec<PathBuf>> {
    let t0 = std::time::Instant::now();
    let (w0, h0, ch) = c.geom;
    let mut p = dp.clone();
    if p.reject.is_some() && opt.local_norm.is_some() { p.reject = None; log("  drizzle: rejection off (local normalisation active)".into()); }
    if opt.local_norm.is_some() { log("  drizzle uses global normalisation (local normalisation not applied to drizzle)".into()); }
    let norm = crate::integrate::normalization_from_stats(c.stats, ip);
    // the master in normalised space: undo the out-of-range step
    let reference = p.reject.map(|_| {
        let mut m = master.clone();
        match ist.rescale {
            Some((lo, hi)) => m.data.iter_mut().for_each(|v| *v = *v * (hi - lo) + lo),
            None if ist.pedestal_added > 0.0 => m.data.iter_mut().for_each(|v| *v -= ist.pedestal_added),
            None => {}
        }
        m
    });
    log(format!("== drizzle {} ({} frames, scale {}, drop {}, {:?}{})", c.key, c.drz.len(), p.scale, p.drop_shrink, p.kernel, if p.fast { ", fast" } else { "" }));
    let mut acc = crate::drizzle::Accumulator::new(w0, h0, ch, &p)?;
    let mut used_cfa = false;
    for (k, (i, t, d, pre)) in c.drz.iter().enumerate() {
        stop()?;
        let tf = std::time::Instant::now();
        let cp = cfa_of(&c.tmp[*i]);
        let src = if p.cfa && cp.exists() { cp } else {
            if p.cfa && ch == 3 && c.frames[*i].cfa { log(format!("  drizzle {}: no CFA temp (resumed from an older journal); drizzling the debayered frame", c.frames[*i].path.display())); }
            c.tmp[*i].clone()
        };
        used_cfa |= src.to_string_lossy().ends_with(".cfa.xisf");
        let img = io::load(&src)?;
        // forward distortion on the frame's own grid: reference = T(q) + F(q) (`Distortion::invert`)
        let fwd = d.as_ref().map(|d| d.invert(t));
        let t = *t;
        let map = move |x: f64, y: f64| { let (u, v) = t.map(x, y); match &fwd { Some(f) => { let (a, b) = f.at(x, y); (u + a, v + b) } None => (u, v) } };
        let fr = crate::drizzle::Frame { data: &img, map: &map, weight: weights[k], pre_scale: *pre, norm: norm[k].clone() };
        let (used, rej) = acc.add(&fr, reference.as_ref())?;
        let path = &c.frames[*i].path;
        log(format!("  drizzle {}: {used} used, {rej} rejected, {:.2} s", path.file_name().unwrap_or_default().to_string_lossy(), tf.elapsed().as_secs_f32()));
        rl.event(&Ev::Frame { group: c.key.into(), path: path.clone(), step: "drizzle".into(), status: FS::Ok, values: vec![("used".into(), used as f64), ("rejected".into(), rej as f64)], reason: None });
    }
    // same out-of-range mapping as the master (RescaleRobust: v → (v + ped)/top = (v − lo)/(hi − lo); pedestal only:
    // lo = −ped, hi = 1 − ped), so both masters share one photometric scale
    let mapping = ist.rescale.or((ist.pedestal_added > 0.0).then(|| (-ist.pedestal_added, 1.0 - ist.pedestal_added))).unwrap_or((0.0, 1.0));
    let out = acc.finish_mapped(Some(mapping))?;
    let mut img = out.image;
    let cov = img.keyword("DRIZCOV").unwrap_or("?").to_string();
    // DRIZCFA says whether a Bayer/X-Trans mosaic was actually drizzled (mono sets: F)
    let driz_kw: Vec<(String, String)> = img.keywords.iter().map(|(k, v)| if k == "DRIZCFA" { (k.clone(), if used_cfa { "T".into() } else { "F".into() }) } else { (k.clone(), v.clone()) }).collect();
    img.keywords = master.keywords.iter().filter(|(k, _)| k != "NCOMBINE").cloned().chain(driz_kw).collect();
    img.pedestal = master.pedestal;
    let s = format!("{}", p.scale);
    let o1 = unique_path(&opt.out_dir, &format!("MasterLight_{}_drizzle{s}x", c.key));
    io::write_xisf(&img, &o1)?;
    let o2 = unique_path(&opt.out_dir, &format!("MasterLight_{}_drizzle{s}x_weights", c.key));
    io::write_xisf(&out.weight, &o2)?;
    log(format!("  wrote {} ({}×{}, coverage {cov}) and its weight map", o1.display(), img.width, img.height));
    rl.event(&Ev::Op { group: c.key.into(), name: "drizzle".into(), status: OS::Ok, secs: t0.elapsed().as_secs_f32(), detail: format!("{} frames, coverage {cov}, {}", c.drz.len(), o1.display()) });
    Ok(vec![o1, o2])
}

/// Execute the plan. Writes masters to `out_dir` (never overwriting) and returns their paths.
/// `cancel` is polled between frames. A structured log goes to `<out_dir>/logs/<UTC>.jsonl` (`runlog`).
pub fn run(plan: &Plan, opt: &RunOptions, cancel: &AtomicBool, log: &mut dyn FnMut(String)) -> R<Vec<PathBuf>> {
    let any_cfa = opt.cfa_override.is_some() || plan.lights.iter().any(|g| g.frames.iter().any(|f| f.cfa));
    // without an override the pattern is unknown here: Superpixel is assumed to halve the frame (2×2 Bayer)
    let probe = opt.cfa_override.clone().unwrap_or_else(|| Cfa::bayer("RGGB").unwrap());
    if opt.drizzle.is_some() && any_cfa && !crate::debayer::keeps_geometry(&probe, opt.debayer) {
        return Err("Drizzle needs a full-resolution debayer (VNG or Bilinear), not Superpixel".into());
    }
    let need = plan.peak_bytes(opt.cfa_override.is_some()) + opt.drizzle.as_ref().map_or(0, |p| plan.drizzle_bytes(p));
    if need > opt.max_memory {
        return Err(format!("estimated peak memory {:.1} GB exceeds limit {:.1} GB; split the session", need as f64 / 1e9, opt.max_memory as f64 / 1e9));
    }
    if plan.lights.is_empty() { return Err("no lights".into()); }
    fs::create_dir_all(&opt.out_dir).map_err(|e| e.to_string())?;
    let mut rl = crate::runlog::RunLog::create(&opt.out_dir)?;
    let hash = run_hash(plan, opt);
    rl.event(&Ev::RunStart { version: env!("CARGO_PKG_VERSION").into(), options_hash: hash });
    let res = run_inner(plan, opt, cancel, hash, &mut rl, log);
    if let Err(e) = &res { rl.event(&Ev::Error { group: None, msg: e.clone() }); }
    else { rl.event(&Ev::RunEnd { secs: rl.elapsed() }); }
    res
}

use crate::runlog::{Event as Ev, FrameStatus as FS, OpStatus as OS};

fn run_inner(plan: &Plan, opt: &RunOptions, cancel: &AtomicBool, hash: u64, rl: &mut crate::runlog::RunLog, log: &mut dyn FnMut(String)) -> R<Vec<PathBuf>> {
    let stop = || if cancel.load(Ordering::Relaxed) { Err("cancelled".to_string()) } else { Ok(()) };
    let mut journal = Journal::open(&opt.out_dir, hash, opt.resume, log);
    // aligned raw frames from an interrupted run are never reused (registration is redone per set): drop them
    if opt.resume {
        for e in fs::read_dir(&opt.out_dir).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with("tmp_aligned") && n.ends_with(".raw") { fs::remove_file(e.path()).ok(); }
        }
    }
    let mut outputs = vec![];
    // Masters, one calibration group at a time.
    let op = |rl: &mut crate::runlog::RunLog, group: &str, name: &str, t: std::time::Instant, detail: String| rl.event(&Ev::Op { group: group.into(), name: name.into(), status: OS::Ok, secs: t.elapsed().as_secs_f32(), detail });
    // journaled calibrations whose temp files all still exist; masters are rebuilt only if a group is missing
    let resumed_cal: Vec<Option<(Vec<PathBuf>, Vec<grade::Grade>)>> = plan.lights.iter().map(|lg| journal.entries.get(&format!("cal:{}", lg.key)).and_then(|v| {
        let mut ps = vec![];
        let mut gs = vec![];
        for line in v.lines() {
            let (p, g) = line.split_once('\t')?;
            if !Path::new(p).exists() { return None; }
            ps.push(PathBuf::from(p));
            gs.push(grade_parse(g)?);
        }
        (ps.len() == lg.frames.len()).then_some((ps, gs))
    })).collect();
    let need_masters = resumed_cal.iter().any(|r| r.is_none());
    for (name, set) in [("bias", &plan.bias), ("dark", &plan.darks), ("flat", &plan.flats)] {
        for (i, g) in set.iter().enumerate() { rl.event(&Ev::Group { key: format!("{name}#{i}"), kind: name.into(), frames: g.len() }); }
    }
    for lg in &plan.lights { rl.event(&Ev::Group { key: lg.key.clone(), kind: "light".into(), frames: lg.frames.len() }); for w in &lg.warnings { rl.event(&Ev::Warn { group: Some(lg.key.clone()), msg: w.clone() }); } }
    for w in &plan.warnings { rl.event(&Ev::Warn { group: None, msg: w.clone() }); }
    let mut mbias = vec![];
    let mut mdark = vec![];
    let mut mflat = vec![];
    if need_masters {
        for (i, g) in plan.bias.iter().enumerate() {
            stop()?;
            let t = std::time::Instant::now();
            log(format!("master bias #{i} from {}", g.len()));
            mbias.push(stack::master_bias(&load_all(g)?)?);
            op(rl, &format!("bias#{i}"), "master_bias", t, String::new());
        }
        // A dark is bias-subtracted when a bias exists for its lights; then lights subtract bias + k·dark.
        // Without bias the master dark keeps its bias and lights subtract it alone (k = 1).
        for (i, g) in plan.darks.iter().enumerate() {
            stop()?;
            let t = std::time::Instant::now();
            let bi = plan.lights.iter().find(|l| l.dark == Some(i)).and_then(|l| l.bias);
            log(format!("master dark #{i} from {}{}", g.len(), if bi.is_some() { " (bias-subtracted)" } else { "" }));
            mdark.push((stack::master_dark(&load_all(g)?, bi.map(|b| &mbias[b]))?, bi.is_some()));
            op(rl, &format!("dark#{i}"), "master_dark", t, String::new());
        }
        for (i, g) in plan.flats.iter().enumerate() {
            stop()?;
            let t = std::time::Instant::now();
            let user = plan.lights.iter().find(|l| l.flat == Some(i));
            // the flat's own gain picks its bias (flats may be shot at another ISO than the lights they serve)
            let bi = user.and(plan.bias.iter().position(|b| (b[0].width, b[0].height) == (g[0].width, g[0].height) && same_opt(b[0].gain, g[0].gain)));
            if user.is_some() && bi.is_none() && !plan.bias.is_empty() {
                let m = format!("master flat #{i}: no bias at its gain {:?}; flat is not bias-subtracted", g[0].gain);
                rl.event(&Ev::Warn { group: Some(format!("flat#{i}")), msg: m.clone() });
                log(m);
            }
            let cfa = match user { Some(l) if l.frames[0].cfa || opt.cfa_override.is_some() => opt.cfa_override.clone().or_else(|| io::load(&l.frames[0].path).ok().and_then(|i| i.cfa)), _ => None };
            let mut fl = load_all(g)?;
            fl.iter_mut().for_each(|f| f.cfa = cfa.clone());
            log(format!("master flat #{i} from {}", g.len()));
            mflat.push(stack::master_flat(&fl, bi.map(|b| &mbias[b]))?);
            op(rl, &format!("flat#{i}"), "master_flat", t, String::new());
        }
    } else {
        log("resume: every light group is already calibrated; masters not rebuilt".into());
    }
    // Every group is aligned to the first group's reference (design choice; PixInsight users pick one reference
    // for all filters), so per-filter masters line up for channel combination. A group whose reference can't be
    // matched (other target, other size) keeps its own reference.
    let mut common: Option<(Vec<stack::Star>, usize, usize)> = None;
    // Phase 1: calibrate each calibration group (own dark/flat), park calibrated frames on disk, collected per
    // integration set. Phase 2 registers and integrates each set into one master.
    struct Set { key: String, frames: Vec<Frame>, tmp: TempFiles, grades: Vec<grade::Grade>, exposures: Vec<f64> }
    // mixed sizes merge sets that differ only in (w, h) (WBPP 3.1); registration warps them onto one canvas
    let set_key = |f: &Frame| { let k = integration_key(f); if opt.mixed_sizes { (0, 0, k.2, k.3, k.4) } else { k } };
    let mut sets: Vec<((usize, usize, String, String, i64), Set)> = vec![];
    // drizzle: pre-debayer CFA frames, next to each calibrated temp (`cfa_of`), alive until every drizzle pass is done
    let cfa_drz = opt.drizzle.as_ref().is_some_and(|p| p.cfa);
    let mut cfa_tmp = TempFiles(vec![], opt.resume);
    for (lg, resumed) in plan.lights.iter().zip(resumed_cal) {
        stop()?;
        let jk = format!("cal:{}", lg.key);
        let (tmp, grades) = if let Some((ps, gs)) = resumed {
            log(format!("== calibrate {} ({} lights): resumed", lg.key, lg.frames.len()));
            if cfa_drz { cfa_tmp.0.extend(ps.iter().map(|p| cfa_of(p)).filter(|p| p.exists())); }
            rl.event(&Ev::Op { group: lg.key.clone(), name: "calibrate".into(), status: OS::Resumed, secs: 0.0, detail: String::new() });
            (TempFiles(ps, opt.resume), gs)
        } else {
            let t = std::time::Instant::now();
            log(format!("== calibrate {} ({} lights)", lg.key, lg.frames.len()));
            let (d, d_bias_free) = match lg.dark { Some(i) => (Some(&mdark[i].0), mdark[i].1), None => (None, false) };
            // A dark that still contains bias already removes it; don't subtract bias twice.
            let b = if d.is_some() && !d_bias_free { None } else { lg.bias.map(|i| &mbias[i]) };
            let f = lg.flat.map(|i| &mflat[i]);
            // Calibrate + debayer + grade each light, one in memory at a time; park on disk.
            let mut tmp = TempFiles(vec![], opt.resume);
            let mut grades = vec![];
            for fr in &lg.frames {
                stop()?;
                let mut img = load_one(fr, &opt.cfa_override)?;
                let k = match (b, d) {
                    (Some(b), Some(d)) if d_bias_free && (opt.optimize_dark || lg.dark_scaled) => stack::dark_scale(&img, b, d),
                    _ => 1.0,
                };
                stack::calibrate_scaled(&mut img, b, d, f, k)?;
                let ped = stack::auto_pedestal(&mut img, 1e-4);
                let mut vals = vec![("dark_k".to_string(), k as f64), ("pedestal_dn".to_string(), (ped * 65535.0) as f64)];
                if let Some(cp) = &opt.cosmetic {
                    let cp = crate::cosmetic::Params { cfa: img.cfa.is_some(), ..cp.clone() };
                    let (fixed, n) = crate::cosmetic::correct(&img, None, &cp)?;
                    img = fixed;
                    log(format!("  cosmetic: {n} pixels"));
                    vals.push(("cosmetic_px".into(), n as f64));
                }
                let p = unique_path(&opt.out_dir, "tmp_cal");
                if let Some(c) = img.cfa.clone() {
                    if cfa_drz { let cp = cfa_of(&p); io::write_xisf(&img, &cp)?; cfa_tmp.0.push(cp); }
                    img = crate::debayer::debayer(&img, &c, opt.debayer)?;
                }
                let g = grade::grade(&img, 200);
                log(format!("  {}: stars {}, FWHM {:.2}, ecc {:.2}, noise {:.5}, dark k {:.2}", fr.path.file_name().unwrap_or_default().to_string_lossy(), g.stars, g.fwhm, g.eccentricity, g.noise, k));
                let (cmin, cmax) = img.data.iter().filter(|v| v.is_finite()).fold((f32::MAX, f32::MIN), |a, &v| (a.0.min(v), a.1.max(v)));
                vals.extend([("stars", g.stars as f64), ("fwhm", g.fwhm as f64), ("eccentricity", g.eccentricity as f64), ("noise", g.noise as f64),
                    ("background", g.background as f64), ("cal_min", cmin as f64), ("cal_max", cmax as f64)].map(|(k, v)| (k.to_string(), v)));
                rl.event(&Ev::Frame { group: lg.key.clone(), path: fr.path.clone(), step: "calibrate".into(), status: FS::Ok, values: vals, reason: None });
                grades.push(g);
                io::write_xisf(&img, &p)?;
                tmp.0.push(p);
            }
            if opt.resume {
                let v: Vec<String> = tmp.0.iter().zip(&grades).map(|(p, g)| format!("{}\t{}", p.display(), grade_str(g))).collect();
                journal.set(jk, v.join("\n"))?;
            }
            op(rl, &lg.key, "calibrate", t, format!("{} lights", lg.frames.len()));
            (tmp, grades)
        };
        let (mut tmp, mut grades) = (tmp, grades);
        let ik = set_key(&lg.frames[0]);
        let f0 = &lg.frames[0];
        let skey = format!("{}{}", if f0.object_raw.is_empty() { String::new() } else { format!("{}_", f0.object_raw) }, if f0.filter_raw.is_empty() { "nofilter".to_string() } else { f0.filter_raw.clone() });
        let si = match sets.iter().position(|s| s.0 == ik) { Some(i) => i, None => { sets.push((ik, Set { key: skey, frames: vec![], tmp: TempFiles(vec![], opt.resume), grades: vec![], exposures: vec![] })); sets.len() - 1 } };
        let st = &mut sets[si].1;
        st.frames.extend(lg.frames.iter().cloned());
        st.tmp.0.append(&mut tmp.0);
        st.grades.append(&mut grades);
        st.exposures.push(lg.frames[0].exposure);
    }
    // every calibrated temp file of the run, cleaned after the last master when resume kept them
    let mut all_tmp: Vec<PathBuf> = vec![];
    for (_, mut lg) in sets {
        stop()?;
        let tmp = std::mem::replace(&mut lg.tmp, TempFiles(vec![], true));
        all_tmp.extend(tmp.0.iter().cloned());
        let mk = format!("master:{}", lg.key);
        // journal value: the master, then any drizzle outputs, one path per line
        if let Some(ms) = journal.entries.get(&mk).map(|v| v.lines().map(PathBuf::from).collect::<Vec<_>>()).filter(|v| !v.is_empty() && v.iter().all(|m| m.exists())) {
            let m = ms[0].clone();
            log(format!("== integrate {} ({} lights): resumed, {}", lg.key, lg.frames.len(), m.display()));
            rl.event(&Ev::Op { group: lg.key.clone(), name: "integrate".into(), status: OS::Resumed, secs: 0.0, detail: m.display().to_string() });
            let extra: Vec<PathBuf> = ms.into_iter().skip(1).collect();
            // the finished set's reference frame seeds the common reference, exactly as in an uninterrupted run
            if common.is_none() {
                let r = journal.entries.get("common").map(PathBuf::from).ok_or("resume: journal lacks the common reference")?;
                let img = io::load(&r)?;
                common = Some((stack::detect_stars(&img, opt.registration.stars()), img.width, img.height));
            }
            outputs.push(m);
            outputs.extend(extra); // same order as a fresh run: master, drizzle, weights
            continue;
        }
        let t_set = std::time::Instant::now();
        let grades = &lg.grades;
        log(format!("== integrate {} ({} lights{})", lg.key, lg.frames.len(), if lg.exposures.len() > 1 { format!(", exposures {:?} s", lg.exposures) } else { String::new() }));
        // Grade-based rejection; reference = best remaining frame (lowest FWHM × noise); with mixed sizes the
        // largest canvas first (design choice: WBPP 3.1 names the behaviour, not the canvas rule).
        let rejected: Vec<usize> = if opt.reject_k > 0.0 {
            grade::reject_outliers(grades, opt.reject_k).into_iter().map(|(i, r)| {
                log(format!("  reject {}: {r}", lg.frames[i].path.display()));
                rl.event(&Ev::Frame { group: lg.key.clone(), path: lg.frames[i].path.clone(), step: "grade".into(), status: FS::Rejected, values: vec![], reason: Some(r) });
                i
            }).collect()
        } else { vec![] };
        let keep: Vec<usize> = (0..tmp.0.len()).filter(|i| !rejected.contains(i)).collect();
        let score = |i: usize| { let g = &grades[i]; if g.fwhm.is_finite() { g.fwhm * g.noise } else { f32::MAX } };
        let area = |i: usize| lg.frames[i].width * lg.frames[i].height;
        let max_area = keep.iter().map(|&i| area(i)).max().unwrap_or(0);
        let ref_i = *keep.iter().filter(|&&i| !opt.mixed_sizes || area(i) == max_area).min_by(|&&a, &&b| score(a).total_cmp(&score(b))).ok_or("no frames left")?;
        let mut reference = io::load(&tmp.0[ref_i])?;
        let rp = &opt.registration;
        // drizzle: the reference's own map to the common grid (identity unless warped onto it below)
        let mut ref_t = stack::Transform::identity();
        match &common {
            Some((cs, w, h)) if (*w, *h) == (reference.width, reference.height) => match stack::register(cs, &stack::detect_stars(&reference, rp.stars()), rp) {
                Ok(r) => {
                    let (dx, dy, rot, sc) = r.transform.describe(reference.width, reference.height);
                    log(format!("  aligned to the common reference: dx {dx:.1} dy {dy:.1} rot {rot:.2}° scale {sc:.4}, {} stars, rms {:.2} px", r.matches, r.rms));
                    reference = stack::warp(&reference, &r.transform, rp.interp);
                    ref_t = r.transform;
                }
                Err(e) => log(format!("  not aligned to the common reference ({e}); this master keeps its own framing")),
            },
            Some(_) => log("  different frame size: this master keeps its own framing".into()),
            None => {}
        }
        let refs = stack::detect_stars(&reference, rp.stars());
        if common.is_none() {
            common = Some((refs.clone(), reference.width, reference.height));
            if opt.resume { journal.set("common".into(), tmp.0[ref_i].display().to_string())?; }
        }
        log(format!("  reference: {} ({} stars, median {:.4e})", lg.frames[ref_i].path.display(), refs.len(), crate::median(&reference.data)));
        // aligned frames go to raw temp files and are integrated a row strip at a time (M7): memory holds the
        // reference, one frame in flight and the strips, independent of the frame count
        let ip = { let mut p = opt.integration.clone(); if opt.fast_integration_above.is_some_and(|t| keep.len() > t) { p.batch = Some(FAST_BATCH); } p };
        let mut aligned = TempFiles(vec![], false);
        let (mut weights, mut stats) = (vec![], vec![]);
        let mut fft_ref: Option<R<crate::fftreg::FftReference>> = None; // prepared on the first star failure
        // the distortion spline wants every detectable star; the global fit still uses the brightest rp.stars()
        let n_det = if rp.distortion.is_some() { rp.stars().max(2000) } else { rp.stars() };
        let refs_all = if rp.distortion.is_some() { stack::detect_stars(&reference, n_det) } else { refs.clone() };
        let mut used_exp = 0.0f64;
        // drizzle per aligned frame (same index as `weights`/`stats`): source frame, transform + distortion, 1/s, stats
        let mut drz: Vec<(usize, stack::Transform, Option<crate::distortion::Distortion>, f32)> = vec![];
        let mut drz_stats: Vec<crate::integrate::FrameStats> = vec![];
        for &i in &keep {
            stop()?;
            let img = if i == ref_i { reference.clone() } else { io::load(&tmp.0[i])? };
            let (iw, ih) = (reference.width, reference.height);
            let mut dist = None;
            let (mut img, r) = if i == ref_i { (img, stack::Registration { transform: stack::Transform::identity(), matches: refs.len(), rms: 0.0 }) } else {
                let opts = stack::InterpOpts { clamp: rp.clamp, ..Default::default() };
                match stack::register_distorted(&refs_all, &stack::detect_stars(&img, n_det), rp) {
                    Ok((r, d)) => {
                        if let Some(d) = &d { log(format!("  method: stars+distortion (rms {:.2} px, max {:.2} px)", d.rms(), d.max())); }
                        let out = (stack::warp_with(&img, &r.transform, d.as_ref(), iw, ih, &opts, rp.interp), r);
                        dist = d;
                        out
                    }
                    Err(e) if rp.fft_fallback => {
                        let fp = crate::fftreg::FftParams::default();
                        let fr = fft_ref.get_or_insert_with(|| crate::fftreg::prepare(&reference, &fp, crate::progress::Progress::none()));
                        match fr.as_ref().map_err(|e| e.clone()).and_then(|fr| crate::fftreg::register(fr, &img, &fp, crate::progress::Progress::none())) {
                            Ok(f) => {
                                log(format!("  {}: stars failed ({e}); registered by FFT (quality {:.1})", lg.frames[i].path.display(), f.quality));
                                let out = (stack::warp_with(&img, &f.transform, f.distortion.as_ref(), iw, ih, &opts, rp.interp), stack::Registration { transform: f.transform, matches: f.tiles_used, rms: f.rms });
                                dist = f.distortion;
                                out
                            }
                            Err(e2) => {
                                log(format!("  skip {}: {e}; FFT: {e2}", lg.frames[i].path.display()));
                                rl.event(&Ev::Frame { group: lg.key.clone(), path: lg.frames[i].path.clone(), step: "register".into(), status: FS::Failed, values: vec![], reason: Some(format!("{e}; FFT: {e2}")) });
                                continue;
                            }
                        }
                    }
                    Err(e) => {
                        log(format!("  skip {}: {e}", lg.frames[i].path.display()));
                        rl.event(&Ev::Frame { group: lg.key.clone(), path: lg.frames[i].path.clone(), step: "register".into(), status: FS::Failed, values: vec![], reason: Some(e) });
                        continue;
                    }
                }
            };
            if (img.width, img.height, img.channels) != (iw, ih, reference.channels) {
                log(format!("  skip {}: geometry differs from the reference (enable mixed sizes?)", lg.frames[i].path.display()));
                continue;
            }
            let s = if i == ref_i { 1.0 } else {
                grade::flux_scale(&img, &reference, |x, y| (x, y)).unwrap_or_else(|| { log(format!("  {}: too few matched stars for transparency; using 1.0", lg.frames[i].path.display())); 1.0 })
            };
            let wgt = grade::weight(s, grades[i].noise);
            let (dx, dy, rot, sc) = r.transform.describe(img.width, img.height);
            log(format!("  {} → dx {dx:.1} dy {dy:.1} rot {rot:.2}° scale {sc:.4}, {} stars matched, rms {:.2} px, transparency {s:.2}, weight {wgt:.3e}", lg.frames[i].path.file_name().unwrap_or_default().to_string_lossy(), r.matches, r.rms));
            let mut vals = vec![("matches".to_string(), r.matches as f64), ("rms".into(), r.rms as f64), ("dx".into(), dx as f64), ("dy".into(), dy as f64), ("rotation".into(), rot as f64), ("scale".into(), sc as f64),
                ("transparency".into(), s as f64), ("weight".into(), wgt as f64)];
            // drizzle normalises raw samples globally: with LN on, its stats are the pre-LN frame's / s (stats are
            // linear in the data, so scaling them equals measuring x/s)
            if opt.drizzle.is_some() && opt.local_norm.is_some() {
                let k = if s > 0.0 { 1.0 / s } else { 1.0 };
                drz_stats.push(crate::integrate::frame_stats_for(&img, &ip).into_iter().map(|(a, b, c, d)| (a * k, b * k, c * k, d * k)).collect());
            }
            // bring the frame to the reference: local normalisation (gradients + scale) or the global transparency scale
            let mut ln_done = false;
            if let Some(lp) = opt.local_norm.as_ref().filter(|_| i != ref_i) {
                match crate::localnorm::normalize(&img, &reference, lp) {
                    Ok((nimg, k)) => { img = nimg; ln_done = true; log(format!("  local normalisation #{}: relative flux {k:.3}", weights.len())); vals.push(("ln_scale".into(), k as f64)); }
                    Err(e) => log(format!("  local normalisation #{} failed ({e}); using transparency scale", weights.len())),
                }
            }
            if !ln_done && s > 0.0 && s != 1.0 { img.data.iter_mut().for_each(|v| *v /= s); }
            rl.event(&Ev::Frame { group: lg.key.clone(), path: lg.frames[i].path.clone(), step: "register".into(), status: FS::Ok, values: vals, reason: None });
            used_exp += lg.frames[i].exposure;
            stats.push(crate::integrate::frame_stats_for(&img, &ip));
            if opt.drizzle.is_some() && opt.local_norm.is_none() { drz_stats.push(stats.last().unwrap().clone()); }
            drz.push((i, if i == ref_i { ref_t } else { r.transform }, dist, if s > 0.0 { 1.0 / s } else { 1.0 }));
            let p = unique_ext(&opt.out_dir, "tmp_aligned", "raw");
            write_raw(&img, &p)?;
            aligned.0.push(p);
            weights.push(wgt);
        }
        // keeps the files when resume is on (cleaned after the last master); drizzle reads them after integration
        let tmp = if opt.drizzle.is_some() { Some(tmp) } else { drop(tmp); None };
        if weights.is_empty() {
            let m = format!("group {} produced no aligned frames", lg.key);
            rl.event(&Ev::Warn { group: Some(lg.key.clone()), msg: m.clone() });
            log(format!("  {m}"));
            continue;
        }
        let (w0, h0, ch) = (reference.width, reference.height, reference.channels);
        drop(reference);
        // drizzle advice (DrizzleIntegration doc: FWHM < 2.5 px "highly recommended") and dither spread
        let maps: Vec<Box<dyn Fn(f64, f64) -> (f64, f64) + Sync>> = drz.iter().map(|(_, t, _, _)| { let t = *t; Box::new(move |x: f64, y: f64| t.map(x, y)) as _ }).collect();
        let spread = crate::drizzle::dither_spread(&maps.iter().map(|m| m.as_ref()).collect::<Vec<_>>(), w0, h0);
        let fw = grades[ref_i].fwhm;
        if fw.is_finite() && fw < 2.5 { log(format!("  FWHM {fw:.1} px: drizzle 2× recommended (PixInsight doc)")); }
        if drz.len() >= 2 {
            log(format!("  dither spread {spread:.2} px"));
            if spread < 1.0 { log(format!("  dither spread {spread:.2} px: frames barely dithered; drizzle will show a grid pattern")); }
        }
        drop(maps);
        let src = RawFrames { paths: aligned.0.clone(), w: w0, h: h0, ch };
        let strip = strip_rows(weights.len(), w0, ch);
        if let Some(b) = ip.batch { log(format!("  FastIntegration: {} frames, rejection in batches of {b}", weights.len())); }
        let t_int = std::time::Instant::now();
        let res = crate::integrate::integrate_stream(&src, (w0, h0, ch), &stats, Some(&weights), &ip, strip, crate::progress::Progress::none())?;
        drop(aligned);
        let mut master = res.image;
        let mean_rej = |m: &Image| m.data.iter().sum::<f32>() / m.data.len().max(1) as f32 * 100.0;
        let (rlo, rhi) = (mean_rej(&res.reject_low), mean_rej(&res.reject_high));
        log(format!("  rejected {rlo:.2}% low, {rhi:.2}% high"));
        if res.stats.pedestal_added > 0.0 { log(format!("  out of range: pedestal {:.1} DN added (min {:.5})", res.stats.pedestal_added * 65535.0, res.stats.out_min)); }
        if let Some((a, b)) = res.stats.rescale { log(format!("  out of range: rescaled [{a:.5}, {b:.5}] → [0, 1]")); }
        op(rl, &lg.key, "integrate", t_int, format!("{} frames, rejected {rlo:.3}% low {rhi:.3}% high, out [{:.5}, {:.5}], pedestal {:.2e}", weights.len(), res.stats.out_min, res.stats.out_max, res.stats.pedestal_added));
        master.keywords = vec![
            ("IMAGETYP".into(), "Master Light".into()),
            ("FILTER".into(), lg.frames[0].filter_raw.clone()),
            ("EXPTIME".into(), format!("{}", lg.frames[0].exposure)),
            // design choice: integrated time over the frames actually combined (sets may mix exposures)
            ("TOTALEXP".into(), format!("{used_exp}")),
            ("NCOMBINE".into(), format!("{}", weights.len())),
            // registration interpolation for P07 MureDenoise: Interp Debug name, upper case, ≤ 8 chars (FITS)
            ("REGINTRP".into(), format!("{:?}", rp.interp).to_uppercase().chars().take(8).collect()),
        ];
        if !lg.frames[0].object_raw.is_empty() { master.keywords.push(("OBJECT".into(), lg.frames[0].object_raw.clone())); }
        let out = unique_path(&opt.out_dir, &format!("MasterLight_{}", lg.key));
        io::write_xisf(&master, &out)?;
        log(format!("  wrote {}", out.display()));
        if opt.rejection_maps {
            for (m, tag) in [(&res.reject_low, "rejection_low"), (&res.reject_high, "rejection_high")] {
                let p = unique_path(&opt.out_dir, &format!("MasterLight_{}_{tag}", lg.key));
                io::write_xisf(m, &p)?;
            }
        }
        let mut jv = vec![out.display().to_string()];
        if let (Some(dp), Some(tmp)) = (&opt.drizzle, &tmp) {
            let ctx = DrizzleSet { key: &lg.key, frames: &lg.frames, tmp: &tmp.0, drz: &drz, stats: &drz_stats, geom: (w0, h0, ch) };
            for p in drizzle_set(&ctx, dp, &ip, &weights, &master, &res.stats, opt, rl, &stop, log)? { jv.push(p.display().to_string()); outputs.push(p); }
        }
        drop(tmp);
        if opt.resume { journal.set(mk, jv.join("\n"))?; }
        op(rl, &lg.key, "master", t_set, out.display().to_string());
        outputs.insert(outputs.len() - (jv.len() - 1), out);
    }
    // finished: resume no longer needs the calibrated frames or the journal
    if opt.resume {
        for p in all_tmp.iter().chain(&cfa_tmp.0) { fs::remove_file(p).ok(); }
        fs::remove_file(&journal.path).ok();
    }
    Ok(outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fr(kind: Kind, filter: &str, exp: f64, gain: Option<f64>, obj: &str) -> Frame {
        Frame { path: PathBuf::from(format!("{kind:?}_{filter}_{exp}.fits")), kind, width: 100, height: 80, channels: 1, cfa: false,
            filter: norm_text(filter), filter_raw: filter.into(), exposure: exp, gain, temperature: Some(-10.0), object: norm_text(obj), object_raw: obj.into(), master: false }
    }

    #[test]
    fn dslr_flats_at_other_iso_and_mixed_exposures() {
        // the user's Rosette set: ISO 100 flats, ISO 1600 lights at 45 s and 50 s, darks at both
        let mut f = vec![fr(Kind::Bias, "", 0.0, Some(1600.0), "")];
        for e in [45.0, 50.0] { f.push(fr(Kind::Dark, "", e, Some(1600.0), "")); f.push(fr(Kind::Light, "", e, Some(1600.0), "Rosette")); }
        f.push(fr(Kind::Flat, "", 2.5, Some(100.0), ""));
        let p = plan(f);
        assert_eq!(p.lights.len(), 2, "calibration stays per exposure (own dark): {}", p.describe());
        assert!(p.lights.iter().all(|l| l.flat == Some(0) && l.dark.is_some() && !l.dark_scaled), "{}", p.describe());
        assert!(p.lights.iter().all(|l| l.warnings.iter().any(|w| w.contains("flat gain"))), "gain difference is noted");
        assert_eq!(integration_key(&p.lights[0].frames[0]), integration_key(&p.lights[1].frames[0]), "one master for both exposures");
        // a same-gain flat is preferred when present
        let mut f2 = vec![fr(Kind::Light, "R", 300.0, Some(90.0), "M101"), fr(Kind::Flat, "R", 1.0, Some(0.0), ""), fr(Kind::Flat, "R", 1.0, Some(90.0), "")];
        f2[2].path = PathBuf::from("flat90.fits");
        let p2 = plan(f2);
        assert_eq!(p2.flats[p2.lights[0].flat.unwrap()][0].gain, Some(90.0));
    }

    #[test]
    fn plan_groups_and_matches() {
        let mut f = vec![];
        for _ in 0..5 { f.push(fr(Kind::Bias, "", 0.0, Some(100.0), "")); }
        for _ in 0..5 { f.push(fr(Kind::Dark, "", 300.0, Some(100.0), "")); }
        for flt in ["Ha", "OIII"] { for _ in 0..5 { f.push(fr(Kind::Flat, flt, 2.0, Some(100.0), "")); } }
        for (flt, e) in [("Ha", 300.0), ("Ha", 300.0001), ("h a", 300.0), ("OIII", 300.0), ("SII", 300.0)] { f.push(fr(Kind::Light, flt, e, Some(100.0), "M42")); }
        for _ in 0..3 { f.push(fr(Kind::Light, "Ha", 120.0, Some(100.0), "M42")); }
        let p = plan(f);
        assert_eq!(p.lights.len(), 4, "{}", p.describe()); // Ha300 (3, incl. tolerance and case/space), OIII, SII, Ha120
        let ha = p.lights.iter().find(|g| g.frames.len() == 3 && same(g.frames[0].exposure, 300.0)).unwrap();
        assert_eq!((ha.bias, ha.dark, ha.dark_scaled, ha.flat.is_some()), (Some(0), Some(0), false, true));
        let sii = p.lights.iter().find(|g| g.frames[0].filter == "sii").unwrap();
        assert!(sii.flat.is_none() && sii.warnings.iter().any(|w| w.contains("no flat")), "missing flat must warn, not borrow");
        let ha120 = p.lights.iter().find(|g| same(g.frames[0].exposure, 120.0)).unwrap();
        assert!(ha120.dark_scaled && ha120.warnings.iter().any(|w| w.contains("scaled")));
        // without bias, a different-exposure dark is not used
        let p2 = plan(vec![fr(Kind::Dark, "", 300.0, None, ""), fr(Kind::Light, "Ha", 120.0, None, "")]);
        assert!(p2.lights[0].dark.is_none() && p2.lights[0].warnings.iter().any(|w| w.contains("needs bias")));
        // temperature jitter must not fragment the dark library
        let t = |k: Kind, temp: f64| Frame { temperature: Some(temp), ..fr(k, "", 300.0, None, "") };
        let p3 = plan(vec![t(Kind::Dark, -9.8), t(Kind::Dark, -10.0), t(Kind::Dark, -10.3), Frame { exposure: 300.0, ..t(Kind::Light, -10.1) }]);
        assert_eq!(p3.darks.len(), 1);
        assert_eq!(p3.lights[0].dark, Some(0));
        let p4 = plan(vec![t(Kind::Dark, -20.0), t(Kind::Light, -10.0)]);
        assert!(p4.lights[0].dark.is_none(), "10° off must not match");
    }

    /// Two filters on disk → two masters with keywords; no overwrite; cancel; no temp files left.
    #[test]
    fn run_end_to_end_two_filters() {
        let dir = std::env::temp_dir().join(format!("darkfield-batch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (w, h) = (160, 128);
        let mut seed = 1u32;
        let mut rnd = move || { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); (seed >> 8) as f32 / (1 << 24) as f32 };
        let stars: Vec<(f32, f32, f32)> = (0..30).map(|_| (12.0 + rnd() * 136.0, 12.0 + rnd() * 104.0, 0.2 + 0.4 * rnd())).collect();
        let write = |name: &str, kind: &str, filter: &str, dx: f32, dy: f32, noise_seed: u32| {
            let mut img = Image::new(w, h, 1);
            let mut s = noise_seed;
            for (i, v) in img.data.iter_mut().enumerate() {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = (s >> 8) as f32 / (1 << 24) as f32;
                *v = 0.05 + if kind == "Flat" { 0.4 } else { 0.0 } + 0.0005 * n + if i % 97 == 0 && kind != "Flat" { 0.02 } else { 0.0 };
            }
            if kind == "Light" {
                for &(x0, y0, a) in &stars {
                    for y in 0..h { for x in 0..w {
                        let d2 = (x as f32 - x0 - dx).powi(2) + (y as f32 - y0 - dy).powi(2);
                        if d2 < 50.0 { img.data[y * w + x] += a * (-d2 / 3.0).exp(); }
                    }}
                }
            }
            let exp = match kind { "Light" => "300", "Flat" => "2", _ => "0" };
            img.keywords = vec![("IMAGETYP".into(), kind.into()), ("FILTER".into(), filter.into()), ("EXPTIME".into(), exp.into()), ("OBJECT".into(), "Test".into())];
            let p = dir.join(name);
            io::write_xisf(&img, &p).unwrap();
            p
        };
        let mut frames = vec![];
        for i in 0..4 { frames.push(read_frame(&write(&format!("b{i}.xisf"), "Bias", "", 0.0, 0.0, 100 + i), Kind::Bias).unwrap()); }
        for flt in ["R", "G"] {
            for i in 0..4 { frames.push(read_frame(&write(&format!("f{flt}{i}.xisf"), "Flat", flt, 0.0, 0.0, 200 + i), Kind::Flat).unwrap()); }
            // G is framed (+6, −4) px from R: the masters must still line up (common reference)
            let off = if flt == "G" { (6.0, -4.0) } else { (0.0, 0.0) };
            for (i, (dx, dy)) in [(0.0, 0.0), (2.0, -1.0), (-1.5, 2.5), (1.0, 1.0)].iter().enumerate() {
                frames.push(read_frame(&write(&format!("l{flt}{i}.xisf"), "Light", flt, dx + off.0, dy + off.1, 300 + i as u32), Kind::Light).unwrap());
            }
        }
        let p = plan(frames);
        assert_eq!(p.lights.len(), 2, "{}", p.describe());
        let out = dir.join("out");
        let opt = RunOptions { out_dir: out.clone(), cfa_override: None, optimize_dark: true, reject_k: 3.0, max_memory: 1 << 30, cosmetic: None, integration: Default::default(), rejection_maps: false, local_norm: None, registration: Default::default(), ..Default::default() };
        let mut logs = vec![];
        let masters = run(&p, &opt, &AtomicBool::new(false), &mut |s| logs.push(s)).unwrap();
        assert_eq!(masters.len(), 2, "{}", logs.join("\n"));
        for m in &masters {
            let img = io::load(m).unwrap();
            assert_eq!(img.keyword("NCOMBINE"), Some("4"), "{}", logs.join("\n"));
            assert!(["R", "G"].contains(&img.keyword("FILTER").unwrap()), "raw filter kept");
            assert!(m.file_name().unwrap().to_string_lossy().starts_with("MasterLight_Test_"));
            assert!(crate::stack::detect_stars(&img, 100).len() >= 25, "stars survive alignment");
        }
        let st: Vec<Vec<crate::stack::Star>> = masters.iter().map(|m| crate::stack::detect_stars(&io::load(m).unwrap(), 30)).collect();
        let r = crate::stack::register(&st[0], &st[1], &Default::default()).unwrap();
        let (dx, dy, _, _) = r.transform.describe(w, h);
        assert!(dx.abs() < 0.3 && dy.abs() < 0.3, "R and G masters line up: {dx} {dy}\n{}", logs.join("\n"));
        assert!(logs.iter().any(|l| l.contains("aligned to the common reference")), "{}", logs.join("\n"));
        // no rescale-triggering values: finite outputs in [0,1], median ≈ the reference light's (logged)
        let ref_meds: Vec<f32> = logs.iter().filter_map(|l| l.split("median ").nth(1)?.trim_end_matches(')').parse().ok()).collect();
        assert_eq!(ref_meds.len(), 2, "{}", logs.join("\n"));
        for (m, rm) in masters.iter().zip(&ref_meds) {
            let img = io::load(m).unwrap();
            assert!(img.data.iter().filter(|v| v.is_finite()).all(|v| (0.0..=1.0).contains(v)));
            let med = crate::median(&img.data);
            // P08: the doc's Lanczos clamp (0.3) shifts this near-zero, noise-only median by ~2.7e-5 (0.2σ of the
            // fixture noise, σ ≈ 1.4e-4; clamp off gives 0.98–1.01×), so the 5 % bound gets a 0.3σ absolute floor
            assert!((med - rm).abs() < (0.05 * rm).max(4e-5), "master median {med} vs reference {rm}");
        }
        let again = run(&p, &opt, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert!(again.iter().all(|m| !masters.contains(m)), "never overwrite");
        assert_eq!(run(&p, &opt, &AtomicBool::new(true), &mut |_| {}).unwrap_err(), "cancelled");
        assert!(fs::read_dir(&out).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with("tmp_")));
        let small = RunOptions { max_memory: 1000, ..opt };
        assert!(run(&p, &small, &AtomicBool::new(false), &mut |_| {}).unwrap_err().contains("memory"));
        fs::remove_dir_all(&dir).ok();
    }

    /// Mosaic lights, half-exposure darks (scaled via bias), one blurred and one cloudy frame.
    #[test]
    fn run_hard_session() {
        let dir = std::env::temp_dir().join(format!("darkfield-batch2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (w, h) = (192, 160);
        let mut seed = 3u32;
        let mut rnd = move || { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); (seed >> 8) as f32 / (1 << 24) as f32 };
        // stars on a jittered grid so FWHM is well measured
        let stars: Vec<(f32, f32, f32)> = (0..30).map(|k| (20.0 + 30.0 * (k % 6) as f32 + 6.0 * rnd(), 20.0 + 28.0 * (k / 6) as f32 + 6.0 * rnd(), 0.2 + 0.3 * rnd())).collect();
        let dc: Vec<f32> = (0..w * h).map(|i| if i % 131 == 0 { 0.08 } else { 0.0005 }).collect(); // dark current per 300 s
        let bias_lvl = 0.03;
        let write = |name: &str, kind: &str, exp: f32, sigma: f32, transp: f32, dx: f32, noise_seed: u32| {
            let mut img = Image::new(w, h, 1);
            let mut s = noise_seed;
            for (i, v) in img.data.iter_mut().enumerate() {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = ((s >> 8) as f32 / (1 << 24) as f32 - 0.5) * 0.002;
                let dark = if kind == "Bias" || kind == "Flat" { 0.0 } else { dc[i] * exp / 300.0 };
                *v = bias_lvl + dark + n + if kind == "Flat" { 0.4 } else if kind == "Light" { 0.08 * transp } else { 0.0 };
            }
            if kind == "Light" {
                for &(x0, y0, a) in &stars { for y in 0..h { for x in 0..w {
                    let d2 = (x as f32 - x0 - dx).powi(2) + (y as f32 - y0).powi(2);
                    if d2 < 120.0 { img.data[y * w + x] += transp * a * (-d2 / (2.0 * sigma * sigma)).exp(); }
                }}}
                img.cfa = Some(Cfa::bayer("RGGB").unwrap());
                for y in 0..h { img.data[y * w + 77] = 0.9; } // dead-hot column, fixed by the defect list
            }
            let exps = format!("{exp}");
            img.keywords = vec![("FILTER".into(), if kind == "Light" || kind == "Flat" { "L".into() } else { String::new() }), ("EXPTIME".into(), exps), ("OBJECT".into(), "Hard".into())];
            if kind == "Flat" { img.cfa = Some(Cfa::bayer("RGGB").unwrap()); }
            let p = dir.join(name);
            io::write_xisf(&img, &p).unwrap();
            p
        };
        let mut frames = vec![];
        for i in 0..5 { frames.push(read_frame(&write(&format!("b{i}.xisf"), "Bias", 0.0, 0.0, 0.0, 0.0, 10 + i), Kind::Bias).unwrap()); }
        for i in 0..5 { frames.push(read_frame(&write(&format!("d{i}.xisf"), "Dark", 600.0, 0.0, 0.0, 0.0, 20 + i), Kind::Dark).unwrap()); }
        for i in 0..5 { frames.push(read_frame(&write(&format!("f{i}.xisf"), "Flat", 1.0, 0.0, 0.0, 0.0, 30 + i), Kind::Flat).unwrap()); }
        for i in 0..9u32 {
            let (sigma, transp) = match i { 7 => (4.0, 1.0), 8 => (1.6, 0.5), _ => (1.6, 1.0) }; // 7 blurred, 8 cloudy
            frames.push(read_frame(&write(&format!("l{i}.xisf"), "Light", 300.0, sigma, transp, (i % 3) as f32, 40 + i), Kind::Light).unwrap());
        }
        let p = plan(frames);
        assert_eq!(p.lights.len(), 1);
        assert!(p.lights[0].dark_scaled, "600 s darks for 300 s lights → scaled\n{}", p.describe());
        let opt = RunOptions { out_dir: dir.join("out"), cfa_override: None, optimize_dark: true, reject_k: 3.0, max_memory: 1 << 30,
            cosmetic: Some(crate::cosmetic::Params { auto_hot: Some(3.0), defects: vec![crate::cosmetic::Defect { row: false, pos: 77, range: None }], ..Default::default() }),
            integration: Default::default(), rejection_maps: true, local_norm: Some(crate::localnorm::Params { scale: 64, ..Default::default() }), registration: Default::default(), ..Default::default() };
        let mut logs = vec![];
        let masters = run(&p, &opt, &AtomicBool::new(false), &mut |s| logs.push(s)).unwrap();
        let all = logs.join("\n");
        assert_eq!(masters.len(), 1, "{all}");
        // dark factor ≈ 0.5 (600 s dark → 300 s light), proving bias was separated (k would be wrong if bias stayed in the dark)
        let ks: Vec<f32> = logs.iter().filter_map(|l| l.split("dark k ").nth(1)).map(|v| v.trim().parse().unwrap()).collect();
        assert!(!ks.is_empty() && ks.iter().all(|k| (k - 0.5).abs() < 0.1), "dark k {ks:?}\n{all}");
        assert!(logs.iter().any(|l| l.contains("reject") && l.contains("l7.xisf") && l.contains("FWHM")), "blurred frame rejected\n{all}");
        let cloudy = logs.iter().find(|l| l.contains("l8.xisf →")).expect("cloudy frame kept");
        let tr: f32 = cloudy.split("transparency ").nth(1).unwrap().split(',').next().unwrap().parse().unwrap();
        assert!((tr - 0.5).abs() < 0.08, "transparency {tr}");
        let m = io::load(&masters[0]).unwrap();
        assert_eq!(m.channels, 3, "mosaic debayered");
        assert_eq!(m.keyword("NCOMBINE"), Some("8"));
        // bias not subtracted twice: background ≈ sky level 0.08 (+pedestal ≤ a few DN), not ≈ 0.08 − 0.03
        let bg = crate::median(&m.data);
        assert!((bg - 0.08).abs() < 0.01, "background {bg}");
        // every light ran cosmetic correction and fixed at least the whole defect column (h px)
        let cc: Vec<usize> = logs.iter().filter_map(|l| l.trim().strip_prefix("cosmetic: ")?.split(' ').next()?.parse().ok()).collect();
        assert!(cc.len() == 9 && cc.iter().all(|&n| n >= h), "cosmetic counts {cc:?}\n{all}");
        assert!(logs.iter().any(|l| l.contains("rejected") && l.contains("% high")), "{all}");
        let maps: Vec<_> = fs::read_dir(dir.join("out")).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.contains("rejection_")).collect();
        assert_eq!(maps.len(), 2, "{maps:?}");
        // every non-reference light was locally normalised; the cloudy one (50 % transparency) reports ≈ 0.5
        let ln: Vec<f32> = logs.iter().filter_map(|l| l.split("relative flux ").nth(1)?.trim().parse().ok()).collect();
        assert_eq!(ln.len(), 7, "{all}");
        assert!(ln.iter().any(|k| (k - 0.5).abs() < 0.08) && ln.iter().filter(|k| (**k - 1.0).abs() < 0.08).count() == 6, "{ln:?}");
        fs::remove_dir_all(&dir).ok();
    }

    /// Lights of one star field (frame (w, h), shifted by (dx, dy)), plus flats/bias; returns their Frames.
    fn session(dir: &Path, specs: &[(&str, &str, usize, usize, f32, f32)]) -> Vec<Frame> {
        let stars: Vec<(f32, f32, f32)> = (0..40).map(|k| (14.0 + 23.0 * (k % 7) as f32 + 3.0 * ((k * 7) % 5) as f32, 12.0 + 19.0 * (k / 7) as f32 + 2.0 * ((k * 3) % 4) as f32, 0.2 + 0.05 * (k % 5) as f32)).collect();
        let mut out = vec![];
        for (n, &(name, filter, w, h, dx, dy)) in specs.iter().enumerate() {
            let mut img = Image::new(w, h, 1);
            let mut s = 1000 + n as u32;
            for v in img.data.iter_mut() { s = s.wrapping_mul(1664525).wrapping_add(1013904223); *v = 0.05 + 0.0005 * ((s >> 8) as f32 / (1 << 24) as f32); }
            for &(x0, y0, a) in &stars { for y in 0..h { for x in 0..w {
                let d2 = (x as f32 - x0 - dx).powi(2) + (y as f32 - y0 - dy).powi(2);
                if d2 < 50.0 { img.data[y * w + x] += a * (-d2 / 3.0).exp(); }
            }}}
            img.keywords = vec![("IMAGETYP".into(), "Light".into()), ("FILTER".into(), filter.into()), ("EXPTIME".into(), "300".into()), ("OBJECT".into(), "T".into())];
            let p = dir.join(name);
            io::write_xisf(&img, &p).unwrap();
            out.push(read_frame(&p, Kind::Light).unwrap());
        }
        out
    }

    #[test]
    fn resume_runlog_and_mixed_sizes() {
        let dir = std::env::temp_dir().join(format!("darkfield-batch3-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let shifts = [(0.0, 0.0), (2.0, -1.0), (-1.5, 2.5), (1.0, 1.0)];
        let mut specs = vec![];
        let names: Vec<String> = (0..8).map(|i| format!("l{i}.xisf")).collect();
        for (i, (dx, dy)) in shifts.iter().enumerate() { specs.push((names[i].as_str(), "R", 180, 150, *dx, *dy)); }
        for (i, (dx, dy)) in shifts.iter().enumerate() { specs.push((names[4 + i].as_str(), "G", 180, 150, *dx + 3.0, *dy)); }
        let p = plan(session(&dir, &specs));
        let out = dir.join("out");
        let opt = RunOptions { out_dir: out.clone(), reject_k: 0.0, max_memory: 1 << 30, resume: true, ..Default::default() };
        // uninterrupted reference run (no resume) into its own folder
        let ref_out = dir.join("ref");
        let full = run(&p, &RunOptions { out_dir: ref_out.clone(), resume: false, ..opt.clone() }, &AtomicBool::new(false), &mut |_| {}).unwrap();
        // cancel after the first master is written
        let cancel = AtomicBool::new(false);
        let mut logs = vec![];
        let e = run(&p, &opt, &cancel, &mut |s| { if s.contains("wrote") { cancel.store(true, Ordering::Relaxed); } logs.push(s); }).unwrap_err();
        assert_eq!(e, "cancelled");
        assert!(out.join("darkfield_run.json").exists(), "journal kept after the interruption");
        assert!(fs::read_dir(&out).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().starts_with("tmp_cal")), "calibrated frames kept for resume");
        let mut logs2 = vec![];
        let masters = run(&p, &opt, &AtomicBool::new(false), &mut |s| logs2.push(s)).unwrap();
        let all = logs2.join("\n");
        assert_eq!(masters.len(), 2, "{all}");
        assert!(all.contains("calibrate") && all.contains(": resumed") && all.matches(": resumed").count() >= 3, "two calibrations + one master resumed\n{all}");
        assert_eq!(all.matches("== integrate").count(), 2);
        assert!(!all.contains("master bias"), "no masters rebuilt");
        for (a, b) in masters.iter().zip(&full) {
            let bits = |p: &PathBuf| io::load(p).unwrap().data.iter().map(|v| v.to_bits()).collect::<Vec<u32>>();
            assert!(bits(a) == bits(b), "resumed output identical to an uninterrupted run");
        }
        assert!(!out.join("darkfield_run.json").exists() && fs::read_dir(&out).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with("tmp_")), "cleaned at the end");
        // a touched input (new mtime) invalidates the journal: everything is recomputed
        cancel.store(false, Ordering::Relaxed);
        assert_eq!(run(&p, &opt, &cancel, &mut |s| if s.contains("wrote") { cancel.store(true, Ordering::Relaxed) }).unwrap_err(), "cancelled");
        let l0 = dir.join("l0.xisf");
        let bytes = fs::read(&l0).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&l0, bytes).unwrap();
        let mut l2 = vec![];
        assert_eq!(run(&p, &opt, &AtomicBool::new(false), &mut |s| l2.push(s)).unwrap().len(), 2);
        assert!(l2.iter().any(|s| s.contains("changed since the journal")) && !l2.iter().any(|s| s.contains(": resumed")), "{}", l2.join("\n"));
        // run log: JSONL with start, frames, ops and an end; the cancelled run has no run_end
        let mut logs_dir: Vec<_> = fs::read_dir(out.join("logs")).unwrap().map(|e| e.unwrap().path()).collect();
        logs_dir.sort();
        assert!(logs_dir.len() >= 2);
        let texts: Vec<String> = logs_dir.iter().map(|p| fs::read_to_string(p).unwrap()).collect();
        assert!(texts.iter().any(|t| !t.contains("\"run_end\"") && t.contains("\"cancelled\"")), "interrupted run is incomplete");
        let done = texts.iter().find(|t| t.contains("\"run_end\"") && t.contains("\"resumed\"")).expect("resumed run log");
        assert!(done.lines().next().unwrap().contains("\"run_start\""));
        assert!(done.contains("\"ev\":\"frame\"") && done.contains("\"weight\":") && done.contains("\"name\":\"integrate\""));
        // journal corruption → fresh run, no panic
        fs::write(out.join("darkfield_run.json"), "{ broken").unwrap();
        let mut l3 = vec![];
        assert_eq!(run(&p, &opt, &AtomicBool::new(false), &mut |s| l3.push(s)).unwrap().len(), 2);
        assert!(l3.iter().any(|s| s.contains("journal unreadable")));
        // mixed sizes: 180×150 and 184×154 of the same field → one master on the larger canvas
        let mdir = dir.join("mixed");
        fs::create_dir_all(&mdir).unwrap();
        let ms: Vec<(&str, &str, usize, usize, f32, f32)> = vec![("a0.xisf", "R", 180, 150, 0.0, 0.0), ("a1.xisf", "R", 180, 150, 1.0, -1.0), ("a2.xisf", "R", 180, 150, -1.0, 1.5),
            ("b0.xisf", "R", 184, 154, 2.0, 2.0), ("b1.xisf", "R", 184, 154, 3.0, 1.0), ("b2.xisf", "R", 184, 154, 1.5, 2.5)];
        let pm = plan(session(&mdir, &ms));
        assert_eq!(pm.lights.len(), 2, "calibration groups stay per size");
        let mo = RunOptions { out_dir: mdir.join("out"), reject_k: 0.0, max_memory: 1 << 30, ..Default::default() };
        assert_eq!(run(&pm, &mo, &AtomicBool::new(false), &mut |_| {}).unwrap().len(), 2, "without mixed_sizes: one master per size");
        let mut ml = vec![];
        let m = run(&pm, &RunOptions { mixed_sizes: true, out_dir: mdir.join("out2"), ..mo }, &AtomicBool::new(false), &mut |s| ml.push(s)).unwrap();
        assert_eq!(m.len(), 1, "{}", ml.join("\n"));
        let img = io::load(&m[0]).unwrap();
        assert_eq!((img.width, img.height), (184, 154));
        assert_eq!(img.keyword("NCOMBINE"), Some("6"), "{}", ml.join("\n"));
        assert_eq!(img.keyword("REGINTRP"), Some("LANCZOS3"));
        // stars of the combined master sit where the reference (a 184×154 frame) has them: sub-0.1 px alignment
        let ms_stars = crate::stack::detect_stars(&img, 40);
        let best = ["b0.xisf", "b1.xisf", "b2.xisf"].iter().map(|f| {
            let r = crate::stack::register(&crate::stack::detect_stars(&io::load(&mdir.join(f)).unwrap(), 40), &ms_stars, &Default::default()).unwrap();
            let (dx, dy, _, _) = r.transform.describe(184, 154);
            dx.hypot(dy)
        }).fold(f32::MAX, f32::min);
        assert!(best < 0.1, "master vs its 184×154 reference: {best} px\n{}", ml.join("\n"));
        fs::remove_dir_all(&dir).ok();
    }

    /// 8 dithered RGGB mosaic lights of a star field (dithers of 1–3 px, sub-pixel parts); returns their Frames.
    fn osc_session(dir: &Path) -> Vec<Frame> {
        let (w, h) = (160, 128);
        let stars: Vec<(f32, f32, f32)> = (0..36).map(|k| (14.0 + 22.0 * (k % 6) as f32 + 3.0 * ((k * 7) % 5) as f32, 12.0 + 18.0 * (k / 6) as f32 + 2.0 * ((k * 3) % 4) as f32, 0.2 + 0.05 * (k % 5) as f32)).collect();
        let shifts = [(0.0, 0.0), (1.3, 0.4), (-0.7, 1.6), (2.2, -1.1), (-1.6, -0.6), (0.5, 2.4), (1.8, 1.7), (-2.3, 0.9)];
        let col = [1.0f32, 0.8, 0.6];
        let cfa = Cfa::bayer("RGGB").unwrap();
        shifts.iter().enumerate().map(|(n, &(dx, dy))| {
            let mut img = Image::new(w, h, 1);
            let mut s = 500 + n as u32;
            for y in 0..h { for x in 0..w {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                let c = match cfa.at(x, y) { b'R' => 0, b'G' => 1, _ => 2 };
                let mut v = 0.05 + 0.0005 * ((s >> 8) as f32 / (1 << 24) as f32);
                for &(x0, y0, a) in &stars { let d2 = (x as f32 - x0 - dx).powi(2) + (y as f32 - y0 - dy).powi(2); if d2 < 60.0 { v += col[c] * a * (-d2 / 4.0).exp(); } }
                img.data[y * w + x] = v;
            }}
            img.cfa = Some(cfa.clone());
            img.keywords = vec![("IMAGETYP".into(), "Light".into()), ("FILTER".into(), "".into()), ("EXPTIME".into(), "60".into()), ("OBJECT".into(), "Osc".into())];
            let p = dir.join(format!("o{n}.xisf"));
            io::write_xisf(&img, &p).unwrap();
            read_frame(&p, Kind::Light).unwrap()
        }).collect()
    }

    #[test]
    fn batch_drizzle_cfa_writes_master_and_weights() {
        let dir = std::env::temp_dir().join(format!("darkfield-batch-drz-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = plan(osc_session(&dir));
        let out = dir.join("out");
        let dp = crate::drizzle::Params { scale: 1.0, drop_shrink: 0.9, ..Default::default() };
        let opt = RunOptions { out_dir: out.clone(), reject_k: 0.0, max_memory: 1 << 30, drizzle: Some(dp), ..Default::default() };
        let mut logs = vec![];
        let outs = run(&p, &opt, &AtomicBool::new(false), &mut |s| logs.push(s)).unwrap();
        let all = logs.join("\n");
        assert_eq!(outs.len(), 3, "{all}");
        let (m, d, wt) = (io::load(&outs[0]).unwrap(), io::load(&outs[1]).unwrap(), io::load(&outs[2]).unwrap());
        assert!(outs[1].to_string_lossy().contains("_drizzle1x") && outs[2].to_string_lossy().contains("_weights"));
        assert_eq!((d.width, d.height, d.channels), (m.width, m.height, 3));
        assert_eq!(d.keyword("DRIZCFA"), Some("T"));
        assert_eq!(d.keyword("NCOMBINE"), Some("8"));
        let cov: f64 = d.keyword("DRIZCOV").unwrap().parse().unwrap();
        assert!(cov >= 0.99, "coverage {cov}\n{all}");
        assert!(wt.data.iter().all(|v| (0.0..=1.0).contains(v)));
        // the drizzled master lines up with the VNG master and has the same colour balance
        let (sm, sd) = (crate::stack::detect_stars(&m, 30), crate::stack::detect_stars(&d, 30));
        let r = crate::stack::register(&sm, &sd, &Default::default()).unwrap();
        let (dx, dy, _, _) = r.transform.describe(m.width, m.height);
        assert!(dx.hypot(dy) < 0.15, "drizzle vs master offset {dx} {dy}");
        let bgm: Vec<f32> = (0..3).map(|c| crate::median(m.plane(c))).collect();
        let bgd: Vec<f32> = (0..3).map(|c| crate::median(d.plane(c))).collect();
        for c in 0..3 { assert!((bgm[c] - bgd[c]).abs() < 0.003, "background c{c}: {bgm:?} vs {bgd:?}"); }
        assert!(all.contains("dither spread") && all.contains("== drizzle"), "{all}");
        let log_dir = fs::read_dir(out.join("logs")).unwrap().next().unwrap().unwrap().path();
        let jl = fs::read_to_string(log_dir).unwrap();
        assert!(jl.contains("\"name\":\"drizzle\"") && jl.contains("\"step\":\"drizzle\"") && jl.contains("\"rejected\":"), "run log events");
        assert!(fs::read_dir(&out).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with("tmp_")), "temps cleaned");
        // cancelled and failing runs leave no temps either
        let cancel = AtomicBool::new(false);
        let e = run(&p, &RunOptions { out_dir: dir.join("out2"), ..opt.clone() }, &cancel, &mut |s| if s.contains("drizzle o3") { cancel.store(true, Ordering::Relaxed) }).unwrap_err();
        assert_eq!(e, "cancelled");
        assert!(fs::read_dir(dir.join("out2")).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with("tmp_")), "cancel cleans temps");
        let bad = RunOptions { out_dir: dir.join("out3"), drizzle: Some(crate::drizzle::Params { scale: 1.0, roi: Some([0, 0, 10_000, 10]), ..Default::default() }), ..opt.clone() };
        assert!(run(&p, &bad, &AtomicBool::new(false), &mut |_| {}).unwrap_err().contains("ROI"));
        assert!(fs::read_dir(dir.join("out3")).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with("tmp_")), "error cleans temps");
        // resume keeps CFA temps across the interruption and still drizzles
        let ro = RunOptions { out_dir: dir.join("out4"), resume: true, ..opt.clone() };
        let c2 = AtomicBool::new(false);
        assert_eq!(run(&p, &ro, &c2, &mut |s| if s.contains("== integrate") { c2.store(true, Ordering::Relaxed) }).unwrap_err(), "cancelled");
        let mut l4 = vec![];
        let o4 = run(&p, &ro, &AtomicBool::new(false), &mut |s| l4.push(s)).unwrap();
        assert_eq!(o4.len(), 3, "{}", l4.join("\n"));
        assert!(l4.iter().any(|s| s.contains(": resumed")));
        let d4 = io::load(&o4[1]).unwrap();
        assert!(d.data.iter().zip(&d4.data).all(|(a, b)| a.to_bits() == b.to_bits()), "resumed drizzle identical");
        assert!(fs::read_dir(dir.join("out4")).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().starts_with("tmp_")));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn batch_drizzle_rejects_superpixel() {
        let dir = std::env::temp_dir().join(format!("darkfield-batch-drz2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let p = plan(osc_session(&dir));
        let opt = RunOptions { out_dir: dir.join("out"), max_memory: 1 << 30, debayer: crate::debayer::Method::Superpixel, drizzle: Some(Default::default()), ..Default::default() };
        assert!(run(&p, &opt, &AtomicBool::new(false), &mut |_| {}).unwrap_err().contains("Superpixel"));
        // Superpixel without drizzle: half-size master
        let m = run(&p, &RunOptions { drizzle: None, reject_k: 0.0, ..opt }, &AtomicBool::new(false), &mut |_| {}).unwrap();
        let img = io::load(&m[0]).unwrap();
        assert_eq!((img.width, img.height, img.channels), (80, 64, 3));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn batch_drizzle_memory_guard() {
        let mut f = fr(Kind::Light, "L", 300.0, None, "M");
        (f.width, f.height, f.cfa) = (4000, 3000, true);
        let p = plan(vec![f.clone(), f.clone(), f]);
        let dp = crate::drizzle::Params { scale: 3.0, ..Default::default() };
        // scale 3 on 4000×3000 RGB: 2·3·12000·9000·4 B ≈ 2.6 GB of accumulators
        assert!(p.drizzle_bytes(&dp) >= crate::drizzle::accumulator_bytes(4000, 3000, 3, &dp) && crate::drizzle::accumulator_bytes(4000, 3000, 3, &dp) > 2_500_000_000);
        assert_eq!(p.drizzle_temp_bytes(), 3 * 4000 * 3000 * 4);
        let lim = p.peak_bytes(false) + p.drizzle_bytes(&dp) - 1;
        let opt = RunOptions { out_dir: std::env::temp_dir().join("darkfield-never-created"), max_memory: lim, drizzle: Some(dp), ..Default::default() };
        assert!(run(&p, &opt, &AtomicBool::new(false), &mut |_| {}).unwrap_err().contains("memory"));
        assert!(!opt.out_dir.exists());
    }
}
