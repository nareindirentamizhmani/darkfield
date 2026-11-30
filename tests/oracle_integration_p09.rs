//! P09 rungs replayed offline: DarkField integrate vs PixInsight 1.9.6 outputs saved by the probe scripts in
//! research/oracle/tools (p09_*.py: run them first; they write inputs and `o_<case>_*.xisf` under one dir per rung).
//! Run: DARKFIELD_P09_ORACLE=<dir with l3/ r2/ r3/ l4/ l1/> cargo test --release --test oracle_integration_p09 -- --ignored --nocapture
use darkfield::integrate::*;
use darkfield::{io, Image};
use std::path::{Path, PathBuf};

fn root() -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var("DARKFIELD_P09_ORACLE").ok()?);
    p.exists().then_some(p)
}
fn load(d: &Path, f: &str) -> Option<Image> { io::load(&d.join(f)).ok() }
fn frames(d: &Path, prefix: &str, n: usize) -> Vec<Image> { (0..n).map(|k| load(d, &format!("{prefix}{k}.xisf")).unwrap()).collect() }

fn base() -> Params {
    Params { normalize: Normalize::None, reject: Reject::None, range_low: None, reject_normalized: false, out_of_range: OutOfRange::RescaleMinMax, ..Default::default() }
}

/// (max |image diff|, #px > 1e-6, max |map diff|)
fn cmp(d: &Path, name: &str, got: &Output) -> Option<(f32, usize, f32)> {
    let want = load(d, &format!("o_{name}_integration.xisf"))?;
    let diff: Vec<f32> = got.image.data.iter().zip(&want.data).map(|(a, b)| (a - b).abs()).collect();
    let mut map = 0f32;
    for (m, id) in [(&got.reject_low, "rejection_low"), (&got.reject_high, "rejection_high")] {
        if let Some(t) = load(d, &format!("o_{name}_{id}.xisf")) { map = map.max(m.data.iter().zip(&t.data).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)); }
    }
    Some((diff.iter().copied().fold(0.0, f32::max), diff.iter().filter(|e| **e > 1e-6).count(), map))
}

#[test]
#[ignore]
fn oracle_integration_p09_replay() {
    let Some(r) = root() else { eprintln!("DARKFIELD_P09_ORACLE not set; skipping"); return };
    let mut bad = vec![];
    let mut check = |d: &Path, name: &str, f: &[Image], p: Params, exact: bool| {
        let o = integrate(f, None, &p).unwrap();
        let Some((e, n, m)) = cmp(d, name, &o) else { eprintln!("{name}: no oracle output"); return };
        eprintln!("{name}: max |diff| {e:.2e}, {n}/{} px > 1e-6, max |map diff| {m:.2e}{}", o.image.data.len(), if exact { "" } else { "  [differs: reported]" });
        if exact && !(e < 1e-6 && m < 1e-6) { bad.push(name.to_string()); }
    };
    // L3: scaling normalisation (two-sided BWMV), pure-scale and noisy-shape frames
    let l3 = r.join("l3");
    if l3.exists() {
        for (pre, tag) in [("z", "z"), ("m", "m")] {
            let f = frames(&l3, pre, 5);
            for (code, n) in [(0, Normalize::None), (1, Normalize::Additive), (2, Normalize::Multiplicative), (3, Normalize::AdditiveScaling), (4, Normalize::MultiplicativeScaling)] {
                check(&l3, &format!("{tag}_n{code}"), &f, Params { normalize: n, ..base() }, true);
            }
        }
        let f = frames(&l3, "m", 5);
        let sig = Params { reject: Reject::Sigma { low: 1.0, high: 1.0 }, ..base() };
        // one pixel is an exact tie (both tails 0.1 from the median) that float rounding breaks either way
        check(&l3, "m_rn0_sig", &f, Params { reject_norm: RejectNorm::None, ..sig.clone() }, false);
        check(&l3, "m_rn2_sig", &f, Params { reject_norm: RejectNorm::EqualizeFluxes, ..sig.clone() }, true);
        check(&l3, "m_rn1_sig", &f, Params { reject_norm: RejectNorm::Scale, ..sig }, false);
    }
    let r2 = r.join("r2");
    if r2.exists() {
        let f = frames(&r2, "e", 5);
        check(&r2, "est_n3", &f, Params { normalize: Normalize::AdditiveScaling, ..base() }, true);
        check(&r2, "est_n4", &f, Params { normalize: Normalize::MultiplicativeScaling, ..base() }, true);
        let f = frames(&r2, "f", 12);
        check(&r2, "esd_r1", &f, Params { reject: Reject::Esd { fraction: 0.3, alpha: 0.05 }, ..base() }, false);
        check(&r2, "lf_h4", &f, Params { reject: Reject::LinearFit { low: 4.0, high: 4.0 }, ..base() }, false);
    }
    // L5 biweight + min/max, L6 out of range
    let r3 = r.join("r3");
    if r3.exists() {
        let f = frames(&r3, "b", 11);
        check(&r3, "min", &f, Params { combine: Combine::Minimum, ..base() }, true);
        check(&r3, "max", &f, Params { combine: Combine::Maximum, ..base() }, true);
        for (name, c, g, gs) in [("bw_c6_g0.1", 6.0, 0.1, 2), ("bw_c4_g0.1", 4.0, 0.1, 2), ("bw_c9_g0.1", 9.0, 0.1, 2), ("bw_c6_g0.5", 6.0, 0.5, 2), ("bw_gs0", 6.0, 0.1, 0), ("bw_gs5", 6.0, 0.1, 5)] {
            check(&r3, name, &f, Params { combine: Combine::Biweight, biweight: BiweightParams { cutoff: c, guard: g, guard_samples: gs, ..Default::default() }, ..base() }, false);
        }
        let add = Params { normalize: Normalize::Additive, ..base() };
        check(&r3, "oor_clean", &frames(&r3, "g", 11), add.clone(), true);
        let p = frames(&r3, "p", 11);
        check(&r3, "oor_plant", &p, add.clone(), true);
        check(&r3, "oor_plant_trunc", &p, Params { out_of_range: OutOfRange::Truncate, ..add.clone() }, true);
        check(&r3, "oor_plant_rl5", &p, Params { range_low: Some(0.0005), ..add.clone() }, true);
        let robust = integrate(&p, None, &Params { out_of_range: OutOfRange::RescaleRobust, ..add.clone() }).unwrap();
        let clean = integrate(&frames(&r3, "g", 11), None, &add).unwrap();
        let med = |o: &Output| darkfield::median(&o.image.data);
        let pi = load(&r3, "o_oor_plant_integration.xisf").unwrap();
        eprintln!("L6 planted pixel: master median clean {:.7}, PixInsight default {:.7}, DarkField RescaleRobust {:.7} (out_min {:.4})",
            med(&clean), darkfield::median(&pi.data), med(&robust), robust.stats.out_min);
    }
    // L4 large-scale rejection
    let l4 = r.join("l4");
    if l4.exists() {
        let f = frames(&l4, "t", 11);
        let sig = Params { reject: Reject::Sigma { low: 4.0, high: 3.0 }, ..base() };
        check(&l4, "ls_off", &f, sig.clone(), true);
        for (layers, g) in [(1, 2), (1, 4), (2, 2), (2, 4), (3, 2), (3, 4)] {
            check(&l4, &format!("ls_L{layers}_g{g}"), &f, Params { large_scale: Some(LargeScale { low: None, high: Some((layers, g)) }), ..sig.clone() }, false);
        }
    }
    // L1 Winsorized ladder
    let l1 = r.join("l1");
    if l1.exists() {
        let f = frames(&l1, "f", 12);
        for h in [2, 3, 4] {
            for c in [3, 5, 10] {
                check(&l1, &format!("wi_h{h}_c{c}"), &f, Params { reject: Reject::Winsorized { low: h as f32, high: h as f32 }, winsorization_cutoff: c as f32, ..base() }, false);
            }
        }
    }
    assert!(bad.is_empty(), "not exact: {bad:?}");
}
