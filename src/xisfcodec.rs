//! XISF 1.0 compressed data blocks (spec Rev 2 §10.6): zlib, lz4, lz4hc, zstd, each ±byte shuffling,
//! with subblocks, Rev 2 uncompressed subblocks and exact-length verification.
//! LZ4 block decoding follows the public LZ4 block format description; zstd uses `ruzstd` (decision D2).
//! Checksums are not verified (sha1/sha2 deferred): callers log "XISF checksum present, not verified".
use std::io::Read;

type R<T> = Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Codec { Zlib, Lz4, Lz4Hc, Zstd }

#[derive(Clone, Debug, PartialEq)]
pub struct Compression {
    pub codec: Codec,
    pub shuffle: bool,
    pub item_size: usize,
    pub uncompressed_size: usize,
    /// (compressed, uncompressed) lengths; empty = one subblock spanning the whole block.
    pub subblocks: Vec<(usize, usize)>,
}

/// Parse `compression="codec[+sh]:size[:item]"` and the optional `subblocks="c1,u1:c2,u2:…"`.
pub fn parse_compression(attr: &str, subblocks: Option<&str>) -> R<Compression> {
    let p: Vec<&str> = attr.trim().split(':').collect();
    let (name, shuffle) = match p[0].strip_suffix("+sh") { Some(n) => (n, true), None => (p[0], false) };
    let codec = match name {
        "zlib" => Codec::Zlib,
        "lz4" => Codec::Lz4,
        "lz4hc" => Codec::Lz4Hc,
        "zstd" => Codec::Zstd,
        _ => return Err(format!("XISF data block uses unsupported compression codec {:?}", p[0])),
    };
    let num = |s: &str| s.trim().parse::<usize>().map_err(|_| format!("bad XISF compression attribute {attr:?}"));
    let uncompressed_size = num(p.get(1).ok_or_else(|| format!("bad XISF compression attribute {attr:?}"))?)?;
    let item_size = if shuffle { num(p.get(2).ok_or_else(|| format!("XISF {attr:?}: shuffling needs an item size"))?)? } else { 1 };
    if item_size == 0 { return Err(format!("XISF {attr:?}: item size 0")); }
    let subblocks = match subblocks {
        None => vec![],
        Some(s) => s.split(':').map(|cu| match cu.split(',').collect::<Vec<_>>().as_slice() {
            [c, u] => Ok((num(c)?, num(u)?)),
            _ => Err(format!("bad XISF subblocks attribute {s:?}")),
        }).collect::<R<_>>()?,
    };
    Ok(Compression { codec, shuffle, item_size, uncompressed_size, subblocks })
}

/// Decompress a whole data block (as stored, after any base64/hex decoding).
pub fn decompress(c: &Compression, block: &[u8]) -> R<Vec<u8>> {
    let subs = if c.subblocks.is_empty() { vec![(block.len(), c.uncompressed_size)] } else { c.subblocks.clone() };
    let sum = |f: fn(&(usize, usize)) -> usize| subs.iter().map(f).try_fold(0usize, |a, v| a.checked_add(v));
    if sum(|s| s.0) != Some(block.len()) { return Err(format!("XISF subblocks cover {:?} bytes, data block has {}", sum(|s| s.0), block.len())); }
    if sum(|s| s.1) != Some(c.uncompressed_size) { return Err("XISF subblock sizes do not add up to the uncompressed size".into()); }
    // Reserve at most what the stored data could plausibly expand to; never trust the attribute blindly.
    let mut out = Vec::with_capacity(c.uncompressed_size.min(block.len().saturating_mul(64)));
    let mut pos = 0;
    for (k, &(ci, ui)) in subs.iter().enumerate() {
        let src = &block[pos..pos + ci];
        pos += ci;
        if ci == ui {
            // Rev 2: an uncompressed subblock; older encoders may have compressed it anyway, so try first.
            match one(c.codec, src, ui) {
                Ok(d) if d.len() == ui => out.extend_from_slice(&d),
                _ => out.extend_from_slice(src),
            }
        } else {
            let d = one(c.codec, src, ui)?;
            if d.len() != ui { return Err(format!("XISF subblock {k} decompressed to {} of {ui} bytes", d.len())); }
            out.extend_from_slice(&d);
        }
    }
    Ok(if c.shuffle { unshuffle(&out, c.item_size) } else { out })
}

/// One subblock; reads at most `ui + 1` bytes so a lying stream can't balloon memory.
fn one(codec: Codec, src: &[u8], ui: usize) -> R<Vec<u8>> {
    let cap = ui as u64 + 1;
    let mut out = Vec::new();
    match codec {
        Codec::Zlib => { flate2::read::ZlibDecoder::new(src).take(cap).read_to_end(&mut out).map_err(|e| format!("XISF zlib: {e}"))?; }
        Codec::Lz4 | Codec::Lz4Hc => out = lz4_block(src, ui)?,
        Codec::Zstd => {
            let d = ruzstd::decoding::StreamingDecoder::new(src).map_err(|e| format!("XISF zstd: {e}"))?;
            d.take(cap).read_to_end(&mut out).map_err(|e| format!("XISF zstd: {e}"))?;
        }
    }
    Ok(out)
}

/// LZ4 block format: sequences of [token][literal-length ext][literals][offset u16 LE][match-length ext].
/// High token nibble = literal length, low = match length − 4; 15 means "add following bytes until one < 255".
/// The last sequence has literals only. lz4hc writes the same format.
fn lz4_block(src: &[u8], out_len: usize) -> R<Vec<u8>> {
    let err = || "XISF lz4: corrupt block".to_string();
    let mut out: Vec<u8> = Vec::with_capacity(out_len.min(src.len().saturating_mul(255)));
    let mut i = 0;
    let ext = |i: &mut usize, mut n: usize| -> R<usize> {
        if n == 15 {
            loop {
                let b = *src.get(*i).ok_or_else(err)?;
                *i += 1;
                n = n.checked_add(b as usize).ok_or_else(err)?;
                if b != 255 { break; }
            }
        }
        Ok(n)
    };
    while i < src.len() {
        let t = src[i];
        i += 1;
        let lit = ext(&mut i, (t >> 4) as usize)?;
        let l = src.get(i..i.checked_add(lit).ok_or_else(err)?).ok_or_else(err)?;
        if out.len() + lit > out_len { return Err(err()); }
        out.extend_from_slice(l);
        i += lit;
        if i == src.len() { break; }
        let off = u16::from_le_bytes([*src.get(i).ok_or_else(err)?, *src.get(i + 1).ok_or_else(err)?]) as usize;
        i += 2;
        if off == 0 || off > out.len() { return Err(err()); }
        let ml = ext(&mut i, (t & 15) as usize)? + 4;
        if out.len() + ml > out_len { return Err(err()); }
        let start = out.len() - off;
        // Overlapping copies (off < ml) repeat the pattern, so copy byte by byte.
        for k in 0..ml { let b = out[start + k]; out.push(b); }
    }
    Ok(out)
}

/// Reverse byte shuffling over the whole block; the trailing partial item is stored unaltered (spec §10.6.3).
fn unshuffle(b: &[u8], item: usize) -> Vec<u8> {
    let n = b.len() / item;
    let mut out = vec![0u8; b.len()];
    for j in 0..item {
        for i in 0..n { out[i * item + j] = b[j * n + i]; }
    }
    out[n * item..].copy_from_slice(&b[n * item..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn hx(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }
    // Vectors from the reference `lz4`/`zstandard` Python packages (black box), 131-byte source.
    const SRC: &str = "000701080209030a040b050c06000701080209030a040b050c06000701080209030a040b050c06000701080209030a040b050c06000701080209030a040b050c61626361626361626361626361626361626361626361626361626300000000000000000000000000000000000000000000000000000000000000000000000000000000";
    const LZ4: &str = "df000701080209030a040b050c060d00203f6162630300051f0001000f500000000000";
    const ZSTD: &str = "28b52ffd2083e5000088000701080209030a040b050c0661626300030070a5d08103e09c5f";

    fn zlib(b: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
        e.write_all(b).unwrap();
        e.finish().unwrap()
    }
    fn shuffle(b: &[u8], item: usize) -> Vec<u8> {
        let n = b.len() / item;
        let mut o: Vec<u8> = (0..item).flat_map(|j| (0..n).map(move |i| b[i * item + j])).collect();
        o.extend_from_slice(&b[n * item..]);
        o
    }

    #[test]
    fn lz4_block_literals_and_matches() {
        let src = hx(SRC);
        for codec in ["lz4", "lz4hc"] {
            let c = parse_compression(&format!("{codec}:131"), None).unwrap();
            assert_eq!(decompress(&c, &hx(LZ4)).unwrap(), src);
        }
        // literals only
        assert_eq!(lz4_block(&[0x30, 1, 2, 3], 3).unwrap(), vec![1, 2, 3]);
    }

    #[test]
    fn lz4_overlapping_match() {
        // 'a', then match offset 1 length 4+6 = 10, then 0 literals end token
        assert_eq!(lz4_block(&[0x16, b'a', 1, 0, 0x00], 11).unwrap(), vec![b'a'; 11]);
        // offset 0 and offset past the output are corrupt
        assert!(lz4_block(&[0x10, b'a', 0, 0, 0x00], 5).is_err());
        assert!(lz4_block(&[0x10, b'a', 2, 0, 0x00], 5).is_err());
        assert!(lz4_block(&[0xf0], 5).is_err());
    }

    #[test]
    fn zstd_frame_decodes() {
        let c = parse_compression("zstd:131", None).unwrap();
        assert_eq!(decompress(&c, &hx(ZSTD)).unwrap(), hx(SRC));
    }

    #[test]
    fn zlib_sh_roundtrip() {
        let data: Vec<u8> = (0..1001u32).flat_map(|i| (i as f32 / 7.0).to_le_bytes()).chain([9, 8, 7]).collect();
        let c = parse_compression(&format!("zlib+sh:{}:4", data.len()), None).unwrap();
        assert!(c.shuffle && c.item_size == 4);
        assert_eq!(decompress(&c, &zlib(&shuffle(&data, 4))).unwrap(), data);
    }

    #[test]
    fn subblocks_and_uncompressed_subblock_copied() {
        // shuffled block split in three: compressed, uncompressed (ci = ui, not a valid zlib stream), compressed
        let data: Vec<u8> = (0..300u16).flat_map(|i| (i * 3).to_le_bytes()).collect();
        let s = shuffle(&data, 2);
        let (a, b, c) = (&s[..200], &s[200..260], &s[260..]);
        let (za, zc) = (zlib(a), zlib(c));
        let blk = [za.as_slice(), b, zc.as_slice()].concat();
        let sb = format!("{},200:60,60:{},{}", za.len(), zc.len(), c.len());
        let comp = parse_compression("zlib+sh:600:2", Some(&sb)).unwrap();
        assert_eq!(decompress(&comp, &blk).unwrap(), data);
    }

    #[test]
    fn ci_eq_ui_tries_decompress_first() {
        // |zlib("aaa…")| is ~constant, so some run length n has a zlib stream exactly n bytes long:
        // it must be decompressed, not copied.
        let found = (1..64).map(|n| vec![b'a'; n]).map(|x| { let z = zlib(&x); (x, z) }).find(|(x, z)| x.len() == z.len());
        let (x, zx) = found.expect("an equal-length zlib vector");
        assert_ne!(x, zx);
        let c = parse_compression(&format!("zlib:{}", x.len()), Some(&format!("{},{}", zx.len(), x.len()))).unwrap();
        assert_eq!(decompress(&c, &zx).unwrap(), x);
    }

    #[test]
    fn wrong_length_is_err() {
        let z = zlib(&[1u8; 100]);
        let c = parse_compression("zlib:99", None).unwrap();
        assert!(decompress(&c, &z).unwrap_err().contains("decompressed to 100 of 99"));
        let c = parse_compression("zlib:101", None).unwrap();
        assert!(decompress(&c, &z).is_err());
        // subblock lengths that don't match the block or the size
        assert!(decompress(&parse_compression("zlib:100", Some(&format!("{},100", z.len() + 1))).unwrap(), &z).is_err());
        assert!(decompress(&parse_compression("zlib:100", Some(&format!("{},99", z.len()))).unwrap(), &z).is_err());
        // a huge claimed size never allocates it
        let c = parse_compression(&format!("zlib:{}", usize::MAX / 2), None).unwrap();
        assert!(decompress(&c, &z).is_err());
        // garbage for every codec: Err, no panic
        for codec in ["zlib", "lz4", "lz4hc", "zstd"] {
            let c = parse_compression(&format!("{codec}:50"), None).unwrap();
            assert!(decompress(&c, &[0xff; 20]).is_err(), "{codec}");
            assert!(decompress(&c, &[]).is_err(), "{codec} empty");
        }
    }

    #[test]
    fn bad_attributes_are_clean_err() {
        for a in ["", "brotli:10", "zlib", "zlib:x", "zlib+sh:10", "zlib+sh:10:0", "zstd+sh:5"] {
            assert!(parse_compression(a, None).is_err(), "{a}");
        }
        assert!(parse_compression("zlib:10", Some("1,2:3")).is_err());
        assert_eq!(parse_compression("zstd+sh:8:4", Some("5,4:3,4")).unwrap(),
            Compression { codec: Codec::Zstd, shuffle: true, item_size: 4, uncompressed_size: 8, subblocks: vec![(5, 4), (3, 4)] });
    }

    #[test]
    fn unshuffle_partial_tail_untouched() {
        // items AB CD EF + tail G  -> shuffled A C E B D F G
        assert_eq!(unshuffle(b"ACEBDFG", 2), b"ABCDEFG".to_vec());
        assert_eq!(unshuffle(b"xyz", 4), b"xyz".to_vec());
        assert_eq!(unshuffle(b"", 2), Vec::<u8>::new());
        let d: Vec<u8> = (0..103).collect();
        assert_eq!(unshuffle(&shuffle(&d, 8), 8), d);
    }
}
