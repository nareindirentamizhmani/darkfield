//! Structured batch run log: one JSON object per line in `<out>/logs/<UTC yyyymmddHHMMSS>.jsonl` (WBPP names its
//! logs by UTC time, WBPPLogAnalysis doc). Written by `batch::run`; analysed by P23 `diagnostics::read_runlog`.
//! Every object has `"t"` (seconds since the run started) and `"ev"` (event name). Design choice: flat objects,
//! numbers and strings only, hand-written (no serde dependency).
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OpStatus { Ok, Failed, Skipped, Resumed }

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FrameStatus { Ok, Failed, Rejected, Excluded }

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    RunStart { version: String, options_hash: u64 },
    Group { key: String, kind: String, frames: usize },
    Op { group: String, name: String, status: OpStatus, secs: f32, detail: String },
    /// `values`: named measurements, e.g. fwhm, eccentricity, stars, background, noise, dark_k, cosmetic_px,
    /// matches, rms, transparency, weight, ln_scale (names listed in SPEC "Run log").
    Frame { group: String, path: PathBuf, step: String, status: FrameStatus, values: Vec<(String, f64)>, reason: Option<String> },
    Warn { group: Option<String>, msg: String },
    Error { group: Option<String>, msg: String },
    RunEnd { secs: f32 },
}

pub struct RunLog { out: BufWriter<File>, start: Instant, pub path: PathBuf }

/// JSON string literal.
fn js(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""), '\\' => o.push_str("\\\\"), '\n' => o.push_str("\\n"), '\r' => o.push_str("\\r"), '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}
/// JSON number; non-finite → null.
fn jn(v: f64) -> String { if v.is_finite() { format!("{v}") } else { "null".into() } }

/// Civil date from days since 1970-01-01 (H. Hinnant's algorithm, public domain description).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

/// `yyyymmddHHMMSS` in UTC for `secs` since the Unix epoch.
pub fn utc_stamp(secs: u64) -> String {
    let (d, s) = ((secs / 86_400) as i64, secs % 86_400);
    let (y, m, dd) = civil(d);
    format!("{y:04}{m:02}{dd:02}{:02}{:02}{:02}", s / 3600, s / 60 % 60, s % 60)
}

impl Event {
    /// One JSON line (without the trailing newline); `t` = seconds since the run started.
    pub fn to_json(&self, t: f32) -> String {
        let mut f: Vec<(&str, String)> = vec![("t", jn(t as f64))];
        let opt = |g: &Option<String>| g.as_deref().map_or("null".to_string(), js);
        match self {
            Event::RunStart { version, options_hash } => { f.push(("ev", js("run_start"))); f.push(("version", js(version))); f.push(("options_hash", js(&format!("{options_hash:016x}")))); }
            Event::Group { key, kind, frames } => { f.push(("ev", js("group"))); f.push(("group", js(key))); f.push(("kind", js(kind))); f.push(("frames", frames.to_string())); }
            Event::Op { group, name, status, secs, detail } => {
                f.push(("ev", js("op"))); f.push(("group", js(group))); f.push(("name", js(name)));
                f.push(("status", js(&format!("{status:?}").to_lowercase()))); f.push(("secs", jn(*secs as f64))); f.push(("detail", js(detail)));
            }
            Event::Frame { group, path, step, status, values, reason } => {
                f.push(("ev", js("frame"))); f.push(("group", js(group))); f.push(("path", js(&path.to_string_lossy()))); f.push(("step", js(step)));
                f.push(("status", js(&format!("{status:?}").to_lowercase())));
                f.push(("reason", opt(reason)));
                let vals: Vec<String> = values.iter().map(|(k, v)| format!("{}:{}", js(k), jn(*v))).collect();
                f.push(("values", format!("{{{}}}", vals.join(","))));
            }
            Event::Warn { group, msg } => { f.push(("ev", js("warn"))); f.push(("group", opt(group))); f.push(("msg", js(msg))); }
            Event::Error { group, msg } => { f.push(("ev", js("error"))); f.push(("group", opt(group))); f.push(("msg", js(msg))); }
            Event::RunEnd { secs } => { f.push(("ev", js("run_end"))); f.push(("secs", jn(*secs as f64))); }
        }
        format!("{{{}}}", f.iter().map(|(k, v)| format!("{}:{v}", js(k))).collect::<Vec<_>>().join(","))
    }
}

impl RunLog {
    /// Creates `<out_dir>/logs/<UTC>.jsonl` (a numeric suffix if that name exists).
    pub fn create(out_dir: &Path) -> Result<RunLog, String> {
        let dir = out_dir.join("logs");
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let stamp = utc_stamp(now);
        let mut path = dir.join(format!("{stamp}.jsonl"));
        let mut k = 1;
        while path.exists() { path = dir.join(format!("{stamp}_{k}.jsonl")); k += 1; }
        let f = File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(RunLog { out: BufWriter::new(f), start: Instant::now(), path })
    }

    /// Appends one event and flushes, so a crash leaves a readable (incomplete) log. Write errors are ignored:
    /// the log must never fail the batch.
    pub fn event(&mut self, e: &Event) {
        let line = e.to_json(self.start.elapsed().as_secs_f32());
        let _ = writeln!(self.out, "{line}");
        let _ = self.out.flush();
    }

    pub fn elapsed(&self) -> f32 { self.start.elapsed().as_secs_f32() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_stamp_known_dates() {
        assert_eq!(utc_stamp(0), "19700101000000");
        assert_eq!(utc_stamp(951_782_400), "20000229000000"); // leap day
        assert_eq!(utc_stamp(1_798_502_400 + 3_661), "20261229010101");
    }

    #[test]
    fn runlog_writes_flat_json_lines() {
        let dir = std::env::temp_dir().join(format!("darkfield-runlog-{}", std::process::id()));
        let mut l = RunLog::create(&dir).unwrap();
        assert!(l.path.parent().unwrap().ends_with("logs") && l.path.extension().unwrap() == "jsonl");
        l.event(&Event::RunStart { version: "0.2".into(), options_hash: 0xabc });
        l.event(&Event::Frame { group: "R".into(), path: PathBuf::from("/a \"b\".fits"), step: "grade".into(), status: FrameStatus::Ok,
            values: vec![("fwhm".into(), 2.5), ("noise".into(), f64::NAN)], reason: None });
        l.event(&Event::Warn { group: None, msg: "line1\nline2".into() });
        l.event(&Event::RunEnd { secs: 1.5 });
        let text = std::fs::read_to_string(&l.path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4);
        assert!(lines[0].contains(r#""ev":"run_start""#) && lines[0].contains(r#""options_hash":"0000000000000abc""#));
        assert!(lines[1].contains(r#""path":"/a \"b\".fits""#) && lines[1].contains(r#""values":{"fwhm":2.5,"noise":null}"#) && lines[1].contains(r#""reason":null"#));
        assert!(lines[2].contains(r#""msg":"line1\nline2""#) && !lines[2].contains('\n'));
        assert!(lines.iter().all(|l| l.starts_with("{\"t\":") && l.ends_with('}')));
        // a second log in the same second gets a suffix
        let l2 = RunLog::create(&dir).unwrap();
        assert_ne!(l2.path, l.path);
        std::fs::remove_dir_all(&dir).ok();
    }
}
