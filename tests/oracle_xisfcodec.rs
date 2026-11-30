//! XISF codecs on a 16 MP RGB Float32 block vs the reference compressors (Python `zlib`, `lz4`,
//! `zstandard`; black box). PixInsight-written files (rungs X1–X3) still need the PixInsight oracle.
//! Make blocks: see research/oracle/formats.md; run with XISF_BLOCKS=<dir>
//! cargo test --release --test oracle_xisfcodec -- --ignored --nocapture
use darkfield::xisfcodec::{decompress, parse_compression};
use std::time::Instant;

#[test]
#[ignore]
fn oracle_xisfcodec_16mp_budget() {
    let dir = std::env::var("XISF_BLOCKS").expect("set XISF_BLOCKS");
    let raw = std::fs::read(format!("{dir}/raw")).unwrap();
    for (codec, budget) in [("zlib+sh", 1.0), ("lz4+sh", 0.4), ("zstd+sh", 1.0)] {
        let blk = std::fs::read(format!("{dir}/{codec}")).unwrap();
        let c = parse_compression(&format!("{codec}:{}:4", raw.len()), None).unwrap();
        let t = Instant::now();
        let out = decompress(&c, &blk).unwrap();
        let dt = t.elapsed().as_secs_f64();
        println!("{codec}: {dt:.3} s (budget {budget} s)");
        assert!(out == raw, "{codec} differs");
        assert!(dt <= budget, "{codec}: {dt:.3} s > {budget} s");
    }
}
