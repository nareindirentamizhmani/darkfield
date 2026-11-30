//! Progress and cancellation handle shared between a long engine call and its caller (GUI or tests).
//! Convention: an engine function that may exceed 0.5 s takes `progress: &Progress` last, calls
//! `progress.check()?` at least every 100 ms of work and reports with `progress.set(frac, text)`.
//! Design choice; the 0.5 s threshold follows the PixInsight FileExplorer doc §8.4 (progress after half a second).
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

struct Inner {
    cancel: AtomicBool,
    /// f32 bits; NaN = indeterminate.
    frac: AtomicU32,
    text: Mutex<String>,
}

impl Default for Inner {
    fn default() -> Self {
        Self { cancel: AtomicBool::new(false), frac: AtomicU32::new(f32::NAN.to_bits()), text: Mutex::new(String::new()) }
    }
}

/// Cheap to clone; clones share state.
#[derive(Clone, Default)]
pub struct Progress(Arc<Inner>);

impl Progress {
    pub fn new() -> Self {
        Self::default()
    }

    /// Shared never-cancelled instance for callers that don't care. `cancel`/`set` on it are no-ops.
    pub fn none() -> &'static Progress {
        static NONE: OnceLock<Progress> = OnceLock::new();
        NONE.get_or_init(Progress::new)
    }

    pub fn cancel(&self) {
        if !self.is_none() {
            self.0.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// `none()` (or a clone of it) ignores `cancel`/`set`, so unrelated callers never share state or a lock.
    fn is_none(&self) -> bool {
        Arc::ptr_eq(&self.0, &Self::none().0)
    }

    pub fn cancelled(&self) -> bool {
        self.0.cancel.load(Ordering::Relaxed)
    }

    /// `Err("cancelled")` once cancelled; use with `?` in loops.
    pub fn check(&self) -> Result<(), String> {
        if self.cancelled() { Err("cancelled".into()) } else { Ok(()) }
    }

    /// `frac` is clamped to 0..1; NaN means indeterminate.
    pub fn set(&self, frac: f32, text: &str) {
        if self.is_none() {
            return;
        }
        self.0.frac.store(frac.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        self.set_text(text);
    }

    pub fn set_text(&self, text: &str) {
        if self.is_none() {
            return;
        }
        let mut t = self.0.text.lock().unwrap_or_else(|e| e.into_inner());
        t.clear();
        t.push_str(text);
    }

    /// (fraction, or None while indeterminate; status text)
    pub fn get(&self) -> (Option<f32>, String) {
        let f = f32::from_bits(self.0.frac.load(Ordering::Relaxed));
        let t = self.0.text.lock().unwrap_or_else(|e| e.into_inner()).clone();
        ((!f.is_nan()).then_some(f), t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_cancel_check() {
        let p = Progress::new();
        assert!(!p.cancelled());
        assert!(p.check().is_ok());
        let q = p.clone();
        std::thread::spawn(move || q.cancel()).join().unwrap();
        assert!(p.cancelled());
        assert_eq!(p.check(), Err("cancelled".to_string()));
    }

    #[test]
    fn progress_frac_roundtrip_nan_indeterminate() {
        let p = Progress::default();
        assert_eq!(p.get(), (None, String::new()));
        p.set(0.25, "iteration 1/4");
        assert_eq!(p.get(), (Some(0.25), "iteration 1/4".to_string()));
        p.set(1.5, "x");
        assert_eq!(p.get().0, Some(1.0));
        p.set(-1.0, "y");
        assert_eq!(p.get().0, Some(0.0));
        p.set_text("z");
        assert_eq!(p.get(), (Some(0.0), "z".to_string()));
        p.set(f32::NAN, "busy");
        assert_eq!(p.get(), (None, "busy".to_string()));
    }

    #[test]
    fn progress_none_never_cancels() {
        Progress::none().cancel();
        Progress::none().clone().cancel();
        Progress::none().set(0.5, "ignored");
        assert_eq!(Progress::none().get(), (None, String::new()));
        assert!(!Progress::none().cancelled());
        assert!(Progress::none().check().is_ok());
    }
}
