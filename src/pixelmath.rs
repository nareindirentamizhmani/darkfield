//! PixelMath: per-pixel expressions over the current image and named operand images.
//! The expression language is DarkField's own design (see SPEC.md "PixelMath").
use crate::{median, Image};
use rayon::prelude::*;

type R<T> = Result<T, String>;

const MAX_DEPTH: usize = 64;
/// Also bounds left-deep chains (`1+1+…`), which the evaluator walks recursively.
const MAX_TOKENS: usize = 2000;

#[derive(Clone, Debug, PartialEq)]
enum Tok { Num(f32), Id(String), Op(&'static str) }

fn lex(s: &str) -> R<Vec<Tok>> {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() { i += 1; continue; }
        if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)) {
            let st = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'.') { i += 1; }
            if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
                let mut j = i + 1;
                if j < b.len() && (b[j] == b'+' || b[j] == b'-') { j += 1; }
                if j < b.len() && b[j].is_ascii_digit() { i = j; while i < b.len() && b[i].is_ascii_digit() { i += 1; } }
            }
            out.push(Tok::Num(s[st..i].parse().map_err(|_| format!("bad number {:?}", &s[st..i]))?));
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' || c == b'$' {
            let st = i;
            i += 1;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') { i += 1; }
            out.push(Tok::Id(s[st..i].to_string()));
            continue;
        }
        let two = s.get(i..i + 2).unwrap_or("");
        let op = ["<=", ">=", "==", "!=", "&&", "||"].into_iter().find(|o| *o == two)
            .or_else(|| ["+", "-", "*", "/", "^", "~", "!", "<", ">", "(", ")", ","].into_iter().find(|o| o.as_bytes()[0] == c));
        match op {
            Some(o) => { out.push(Tok::Op(o)); i += o.len(); }
            None => return Err(format!("unexpected character {:?}", s[i..].chars().next().unwrap())),
        }
    }
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stat { Med, Mean, Sdev }

#[derive(Clone, Debug)]
enum Node {
    Num(f32),
    /// Operand index (0 = target).
    Var(usize),
    Un(&'static str, Box<Node>),
    Bin(&'static str, Box<Node>, Box<Node>),
    Call(&'static str, Vec<Node>),
    /// Whole-image statistic of an operand, folded to a per-channel constant before the pixel loop.
    Stat(Stat, usize),
}

struct Parser<'a> { t: Vec<Tok>, i: usize, names: &'a [&'a str], depth: usize }

impl Parser<'_> {
    fn peek(&self) -> Option<&Tok> { self.t.get(self.i) }
    fn eat(&mut self, op: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Op(o)) if *o == op) { self.i += 1; true } else { false }
    }
    fn enter(&mut self) -> R<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH { Err("expression nested too deeply".into()) } else { Ok(()) }
    }
    fn bin(&mut self, ops: &[&'static str], next: fn(&mut Self) -> R<Node>) -> R<Node> {
        let mut l = next(self)?;
        'outer: loop {
            for &o in ops {
                if self.eat(o) { l = Node::Bin(o, Box::new(l), Box::new(next(self)?)); continue 'outer; }
            }
            return Ok(l);
        }
    }
    fn or(&mut self) -> R<Node> { self.enter()?; let r = self.bin(&["||"], Self::and); self.depth -= 1; r }
    fn and(&mut self) -> R<Node> { self.bin(&["&&"], Self::cmp) }
    fn cmp(&mut self) -> R<Node> { self.bin(&["<=", ">=", "==", "!=", "<", ">"], Self::add) }
    fn add(&mut self) -> R<Node> { self.bin(&["+", "-"], Self::mul) }
    fn mul(&mut self) -> R<Node> { self.bin(&["*", "/"], Self::unary) }
    fn unary(&mut self) -> R<Node> {
        for o in ["-", "+", "!", "~"] {
            if self.eat(o) {
                self.enter()?;
                let x = self.unary()?;
                self.depth -= 1;
                return Ok(if o == "+" { x } else { Node::Un(o, Box::new(x)) });
            }
        }
        self.pow()
    }
    /// `^` binds tighter than unary minus and is right-associative: -2^2 = -4, 2^3^2 = 512.
    fn pow(&mut self) -> R<Node> {
        let b = self.primary()?;
        if self.eat("^") {
            self.enter()?;
            let e = self.unary()?;
            self.depth -= 1;
            return Ok(Node::Bin("^", Box::new(b), Box::new(e)));
        }
        Ok(b)
    }
    fn primary(&mut self) -> R<Node> {
        match self.t.get(self.i).cloned() {
            Some(Tok::Num(v)) => { self.i += 1; Ok(Node::Num(v)) }
            Some(Tok::Op("(")) => {
                self.i += 1;
                let e = self.or()?;
                if !self.eat(")") { return Err("missing ')'".into()); }
                Ok(e)
            }
            Some(Tok::Id(name)) => {
                self.i += 1;
                if self.eat("(") {
                    let mut args = vec![];
                    if !self.eat(")") {
                        loop {
                            args.push(self.or()?);
                            if self.eat(")") { break; }
                            if !self.eat(",") { return Err(format!("expected ',' or ')' in {name}(…)")); }
                        }
                    }
                    return self.call(&name, args);
                }
                if name == "pi" { return Ok(Node::Num(std::f32::consts::PI)); }
                self.names.iter().position(|n| *n == name).map(Node::Var).ok_or_else(|| format!("unknown name {name:?}"))
            }
            Some(t) => Err(format!("unexpected {t:?}")),
            None => Err("unexpected end of expression".into()),
        }
    }
    fn call(&self, name: &str, args: Vec<Node>) -> R<Node> {
        let stat = match name { "med" => Some(Stat::Med), "mean" => Some(Stat::Mean), "sdev" => Some(Stat::Sdev), _ => None };
        if let Some(s) = stat {
            return match args.as_slice() {
                [Node::Var(k)] => Ok(Node::Stat(s, *k)),
                _ => Err(format!("{name}() takes one image name, e.g. {name}($T)")),
            };
        }
        let (f, ok): (&'static str, bool) = match name {
            "abs" => ("abs", args.len() == 1), "sqrt" => ("sqrt", args.len() == 1), "exp" => ("exp", args.len() == 1),
            "ln" => ("ln", args.len() == 1), "log" => ("log", args.len() == 1),
            "min" => ("min", args.len() >= 2), "max" => ("max", args.len() >= 2),
            "iif" => ("iif", args.len() == 3), "mtf" => ("mtf", args.len() == 2), "clamp" => ("clamp", args.len() == 3),
            _ => return Err(format!("unknown function {name}()")),
        };
        if !ok { return Err(format!("wrong number of arguments to {name}()")); }
        Ok(Node::Call(f, args))
    }
}

fn parse(src: &str, names: &[&str]) -> R<Node> {
    let mut p = Parser { t: lex(src)?, i: 0, names, depth: 0 };
    if p.t.is_empty() { return Err("empty expression".into()); }
    if p.t.len() > MAX_TOKENS { return Err(format!("expression too long (over {MAX_TOKENS} tokens)")); }
    let n = p.or()?;
    if let Some(t) = p.peek() { return Err(format!("unexpected {t:?} after expression")); }
    Ok(n)
}

/// Operand indices referenced; `pixels_only` skips those used only through statistics.
fn uses(n: &Node, out: &mut Vec<usize>, pixels_only: bool) {
    match n {
        Node::Var(k) => out.push(*k),
        Node::Stat(_, k) => if !pixels_only { out.push(*k) },
        Node::Un(_, a) => uses(a, out, pixels_only),
        Node::Bin(_, a, b) => { uses(a, out, pixels_only); uses(b, out, pixels_only); }
        Node::Call(_, a) => a.iter().for_each(|x| uses(x, out, pixels_only)),
        Node::Num(_) => {}
    }
}

fn plane(img: &Image, c: usize) -> &[f32] { img.plane(if img.channels == 1 { 0 } else { c }) }

/// Replace statistics with channel-`c` constants.
fn fold(n: &Node, c: usize, ops: &[&Image]) -> Node {
    match n {
        Node::Stat(s, k) => {
            let p = plane(ops[*k], c);
            let fin = || p.iter().copied().filter(|v| v.is_finite());
            let cnt = fin().count().max(1) as f64;
            let mean = fin().map(f64::from).sum::<f64>() / cnt;
            Node::Num(match s {
                Stat::Med => median(p),
                Stat::Mean => mean as f32,
                Stat::Sdev => (fin().map(|v| (v as f64 - mean).powi(2)).sum::<f64>() / cnt).sqrt() as f32,
            })
        }
        Node::Un(o, a) => Node::Un(o, Box::new(fold(a, c, ops))),
        Node::Bin(o, a, b) => Node::Bin(o, Box::new(fold(a, c, ops)), Box::new(fold(b, c, ops))),
        Node::Call(f, a) => Node::Call(f, a.iter().map(|x| fold(x, c, ops)).collect()),
        _ => n.clone(),
    }
}

fn eval(n: &Node, px: &[&[f32]], i: usize) -> f32 {
    let t = |b: bool| if b { 1.0 } else { 0.0 };
    match n {
        Node::Num(v) => *v,
        Node::Var(k) => px[*k][i],
        Node::Stat(..) => unreachable!("folded before evaluation"),
        Node::Un(o, a) => {
            let x = eval(a, px, i);
            match *o { "-" => -x, "!" => t(x == 0.0), _ => 1.0 - x } // "~"
        }
        Node::Bin(o, a, b) => {
            let (x, y) = (eval(a, px, i), eval(b, px, i));
            match *o {
                "+" => x + y, "-" => x - y, "*" => x * y, "/" => x / y, "^" => x.powf(y),
                "<" => t(x < y), "<=" => t(x <= y), ">" => t(x > y), ">=" => t(x >= y),
                "==" => t(x == y), "!=" => t(x != y), "&&" => t(x != 0.0 && y != 0.0), _ => t(x != 0.0 || y != 0.0),
            }
        }
        Node::Call(f, a) => {
            let v = |j: usize| eval(&a[j], px, i);
            match *f {
                "abs" => v(0).abs(), "sqrt" => v(0).sqrt(), "exp" => v(0).exp(), "ln" => v(0).ln(), "log" => v(0).log10(),
                "min" => (1..a.len()).fold(v(0), |m, j| m.min(v(j))),
                "max" => (1..a.len()).fold(v(0), |m, j| m.max(v(j))),
                "iif" => if v(0) != 0.0 { v(1) } else { v(2) },
                "mtf" => crate::process::mtf(v(0), v(1)),
                _ => v(0).clamp(v(1), v(2).max(v(1))), // clamp
            }
        }
    }
}

/// Evaluate one expression (all channels) or three (R, G, B) against `target` (`$T`) and named operands.
/// Single-channel operands broadcast to every output channel. Results are clamped to [0,1].
/// No-data wins: the output is NaN wherever any operand the expression reads per pixel is NaN
/// (otherwise `max($T, 0)` or `iif($T > a, …)` would silently turn no-data into data).
pub fn run(exprs: &[&str], target: &Image, operands: &[(&str, &Image)]) -> R<Image> {
    if exprs.len() != 1 && exprs.len() != 3 { return Err("give one expression, or three (R, G, B)".into()); }
    let names: Vec<&str> = std::iter::once("$T").chain(operands.iter().map(|(n, _)| *n)).collect();
    let imgs: Vec<&Image> = std::iter::once(target).chain(operands.iter().map(|(_, i)| *i)).collect();
    let trees = exprs.iter().enumerate()
        .map(|(k, e)| parse(e, &names).map_err(|m| if exprs.len() == 3 { format!("{}: {m}", ["R", "G", "B"][k]) } else { m }))
        .collect::<R<Vec<_>>>()?;
    let mut used = vec![];
    trees.iter().for_each(|t| uses(t, &mut used, false));
    used.sort_unstable();
    used.dedup();
    for &k in &used {
        let i = imgs[k];
        if (i.width, i.height) != (target.width, target.height) {
            return Err(format!("{} is {}×{}, image is {}×{}", names[k], i.width, i.height, target.width, target.height));
        }
        if i.cfa.is_some() { return Err(format!("{} is a raw colour mosaic; debayer it first", names[k])); }
    }
    let ch = if exprs.len() == 3 { 3 } else { used.iter().map(|&k| imgs[k].channels).max().unwrap_or(target.channels) };
    if let Some(&k) = used.iter().find(|&&k| imgs[k].channels != 1 && imgs[k].channels != ch) {
        return Err(format!("{} has {} channels; output has {ch}", names[k], imgs[k].channels));
    }
    let n = target.width * target.height;
    let mut out = target.clone();
    out.channels = ch;
    out.data = vec![0.0; n * ch];
    out.cfa = None;
    out.data.par_chunks_mut(n).enumerate().for_each(|(c, dst)| {
        let tree = fold(&trees[if trees.len() == 3 { c } else { 0 }], c, &imgs);
        let px: Vec<&[f32]> = imgs.iter().map(|i| plane(i, c)).collect();
        let mut read = vec![];
        uses(&tree, &mut read, true);
        read.sort_unstable();
        read.dedup();
        dst.par_iter_mut().enumerate().for_each(|(i, d)| {
            *d = if read.iter().any(|&k| px[k][i].is_nan()) { f32::NAN } else { eval(&tree, &px, i).clamp(0.0, 1.0) };
        });
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn img(ch: usize, vals: &[f32]) -> Image {
        let mut i = Image::new(vals.len() / ch, 1, ch);
        i.data = vals.to_vec();
        i
    }
    fn one(e: &str, t: &Image, ops: &[(&str, &Image)]) -> R<Vec<f32>> { run(&[e], t, ops).map(|i| i.data) }

    #[test]
    fn precedence_and_functions() {
        let t = img(1, &[0.5]);
        let ok = |e: &str, want: f32| { let v = one(e, &t, &[]).unwrap()[0]; assert!((v - want).abs() < 1e-6, "{e}: {v} want {want}"); };
        ok("0.1 + 0.2 * 2", 0.5);
        ok("(0.1 + 0.2) * 2", 0.6);
        ok("-2^2 + 4.5", 0.5); // ^ binds tighter than unary minus
        ok("2^3^2 / 1024", 0.5); // right-assoc: 512/1024
        ok("$T * 2 - 0.25", 0.75);
        ok("~$T * 0.5", 0.25);
        ok("iif($T > 0.4 && $T < 0.6, 0.9, 0.1)", 0.9);
        ok("iif(!($T == 0.5) || 0, 1, 0.3)", 0.3);
        ok("min(0.7, $T, 0.9) + max(0, -1)", 0.5);
        ok("clamp(3, 0, 0.25)", 0.25);
        ok("mtf(0.5, $T)", 0.5);
        ok("sqrt(0.25) * abs(-1) + ln(1) + log(1) + exp(0) - 1", 0.5);
        ok("1.5e-1 + .35", 0.5);
        ok("pi / pi", 1.0);
        ok("5", 1.0); // clamped
        ok("-5", 0.0);
    }

    #[test]
    fn screen_blend_recombines_stars() {
        let starless = img(1, &[0.2, 0.2]);
        let stars = img(1, &[0.0, 0.5]);
        let v = one("~(~$T*~stars)", &starless, &[("stars", &stars)]).unwrap();
        assert!((v[0] - 0.2).abs() < 1e-6 && (v[1] - 0.6).abs() < 1e-6, "{v:?}"); // 1-(0.8·0.5)
    }

    #[test]
    fn statistics_are_per_channel_constants() {
        let t = img(3, &[0.1, 0.2, 0.9, 0.4, 0.5, 0.6, 0.0, 0.0, 0.3]); // 3 px × RGB planes
        let v = run(&["$T - med($T) + 0.5"], &t, &[]).unwrap().data;
        let want = [0.4, 0.5, 1.0, 0.4, 0.5, 0.6, 0.5, 0.5, 0.8];
        for (a, b) in v.iter().zip(want) { assert!((a - b).abs() < 1e-6, "{v:?}"); }
        let m = one("mean($T) + sdev($T)", &img(1, &[0.0, 0.5]), &[]).unwrap();
        assert!((m[0] - 0.5).abs() < 1e-6);
    }

    #[test]
    fn channels_broadcast_and_palette() {
        let ha = img(1, &[0.8, 0.4]);
        let o3 = img(1, &[0.2, 0.1]);
        let rgb = img(3, &[0.1, 0.1, 0.2, 0.2, 0.3, 0.3]);
        // mono operand broadcast against an RGB target
        let v = run(&["$T + Ha*0"], &rgb, &[("Ha", &ha)]).unwrap();
        assert_eq!((v.channels, v.data.clone()), (3, rgb.data.clone()));
        // HOO from a mono target: three expressions make RGB
        let v = run(&["Ha", "O3", "O3"], &ha, &[("Ha", &ha), ("O3", &o3)]).unwrap();
        assert_eq!(v.channels, 3);
        assert_eq!(v.data, vec![0.8, 0.4, 0.2, 0.1, 0.2, 0.1]);
        // one expression on mono operands only stays mono even if the target is RGB
        assert_eq!(run(&["Ha"], &rgb, &[("Ha", &ha)]).unwrap().channels, 1);
    }

    #[test]
    fn nan_propagates_and_inf_clamps() {
        let v = one("$T / 0", &img(1, &[f32::NAN, 0.5, 0.0]), &[]).unwrap();
        assert!(v[0].is_nan());
        assert_eq!(v[1], 1.0);
        assert!(v[2].is_nan()); // 0/0
        let t = img(1, &[f32::NAN, 0.5]);
        for e in ["max($T, 0)", "min($T, 0.7)", "iif($T > 0.3, 1, 0.2)", "$T == $T"] {
            let v = one(e, &t, &[]).unwrap();
            assert!(v[0].is_nan() && v[1].is_finite(), "{e}: {v:?}");
        }
        // a NaN in an operand used only through statistics doesn't blank the output
        let v = one("med(s)", &img(1, &[0.2, 0.2]), &[("s", &t)]).unwrap();
        assert_eq!(v, vec![0.5, 0.5]);
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        let t = img(1, &[0.5, 0.5]);
        let small = img(1, &[0.5]);
        let rgb2 = img(2, &[0.1, 0.2, 0.3, 0.4]);
        let bad = [
            ("", "empty"), ("$T +", "end"), ("($T", "missing ')'"), ("$T)", "after expression"),
            ("foo", "unknown name"), ("bar(1)", "unknown function"), ("iif(1, 2)", "wrong number"),
            ("min(1)", "wrong number"), ("med(0.5)", "one image name"), ("3 # 4", "unexpected character"),
            ("1 2", "after expression"), ("min(1,)", "unexpected"),
        ];
        for (e, want) in bad {
            let err = one(e, &t, &[]).unwrap_err();
            assert!(err.contains(want), "{e:?}: {err}");
        }
        assert!(one("s", &t, &[("s", &small)]).unwrap_err().contains("1×1"));
        assert!(one("x + $T", &img(3, &[0.0; 6]), &[("x", &rgb2)]).unwrap_err().contains("channels"));
        let deep = format!("{}1{}", "(".repeat(500), ")".repeat(500));
        assert!(one(&deep, &t, &[]).unwrap_err().contains("deeply"));
        assert!(one(&"-".repeat(500), &t, &[]).unwrap_err().contains("deeply"));
        let flat = vec!["1"; 50_000].join("+");
        assert!(one(&flat, &t, &[]).unwrap_err().contains("too long"));
        assert!(run(&["1", "2"], &t, &[]).is_err());
    }
}
