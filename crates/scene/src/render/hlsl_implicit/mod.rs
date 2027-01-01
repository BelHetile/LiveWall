mod builtins;
mod lex;
mod parse;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

use self::lex::{Tok, preprocess};
use self::parse::{Expr, Rewriter};

type Res<T> = Result<T, String>;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Kind {
    Bool,
    Int,
    Uint,
    Float,
}

#[derive(Clone, PartialEq, Debug)]
enum Ty {
    Void,
    Num(Kind, u8),
    Mat(u8, u8),
    Array(Box<Ty>, Option<String>),
    Named(String),
    Unknown,
}

const FLOAT: Ty = Ty::Num(Kind::Float, 1);
const INT: Ty = Ty::Num(Kind::Int, 1);
const BOOL: Ty = Ty::Num(Kind::Bool, 1);

impl Ty {
    fn parse(name: &str) -> Option<Self> {
        let vec = |k: Kind, n: &str| match n {
            "2" => return Some(Self::Num(k, 2)),
            "3" => return Some(Self::Num(k, 3)),
            "4" => return Some(Self::Num(k, 4)),
            _ => return None,
        };
        match name {
            "void" => return Some(Self::Void),
            "bool" => return Some(BOOL),
            "int" => return Some(INT),
            "uint" => return Some(Self::Num(Kind::Uint, 1)),
            "float" | "double" | "half" => return Some(FLOAT),
            _ => {}
        }
        if let Some(n) = name.strip_prefix("vec") {
            return vec(Kind::Float, n);
        }
        if let Some(n) = name.strip_prefix("ivec") {
            return vec(Kind::Int, n);
        }
        if let Some(n) = name.strip_prefix("uvec") {
            return vec(Kind::Uint, n);
        }
        if let Some(n) = name.strip_prefix("bvec") {
            return vec(Kind::Bool, n);
        }
        if let Some(dims) = name.strip_prefix("mat") {
            let d = |c: u8| (b'2'..=b'4').contains(&c).then(|| c - b'0');
            return match *dims.as_bytes() {
                [n] => d(n).map(|n| Self::Mat(n, n)),
                [c, b'x', r] => Some(Self::Mat(d(c)?, d(r)?)),
                _ => None,
            };
        }
        return (name.starts_with("sampler")
            || name.starts_with("texture2D")
            || name == "textureCube")
            .then(|| Self::Named(name.to_string()));
    }

    fn glsl(&self) -> String {
        match self {
            Self::Void => return "void".into(),
            Self::Num(Kind::Bool, 1) => return "bool".into(),
            Self::Num(Kind::Int, 1) => return "int".into(),
            Self::Num(Kind::Uint, 1) => return "uint".into(),
            Self::Num(Kind::Float, 1) => return "float".into(),
            Self::Num(Kind::Bool, n) => return format!("bvec{n}"),
            Self::Num(Kind::Int, n) => return format!("ivec{n}"),
            Self::Num(Kind::Uint, n) => return format!("uvec{n}"),
            Self::Num(Kind::Float, n) => return format!("vec{n}"),
            Self::Mat(c, r) if c == r => return format!("mat{c}"),
            Self::Mat(c, r) => return format!("mat{c}x{r}"),
            Self::Array(t, n) => return format!("{}[{}]", t.glsl(), n.as_deref().unwrap_or("")),
            Self::Named(s) => return s.clone(),
            Self::Unknown => return "?".into(),
        }
    }
}

pub(crate) fn legalize(glsl: &str) -> Result<String, String> {
    let (header, toks) = preprocess(glsl)?;
    let (text, mutated) = rewrite(header.clone(), toks.clone(), HashSet::new())?;
    if mutated.is_empty() {
        return Ok(text);
    }
    return rewrite(header, toks, mutated).map(|(text, _)| text);
}

fn rewrite(
    header: String,
    toks: Vec<Tok>,
    mutated: HashSet<String>,
) -> Res<(String, HashSet<String>)> {
    let globals = [
        ("gl_Position", Ty::Num(Kind::Float, 4)),
        ("gl_FragCoord", Ty::Num(Kind::Float, 4)),
        ("gl_PointCoord", Ty::Num(Kind::Float, 2)),
        ("gl_PointSize", FLOAT),
        ("gl_FragDepth", FLOAT),
        ("gl_FrontFacing", BOOL),
        ("gl_VertexIndex", INT),
        ("gl_InstanceIndex", INT),
    ];
    let mut rw = Rewriter {
        t: toks,
        i: 0,
        scopes: vec![
            globals
                .into_iter()
                .map(|(n, t)| (n.to_string(), (t, false)))
                .collect(),
        ],
        funcs: HashMap::new(),
        structs: HashMap::new(),
        ret: Ty::Void,
        out: header,
        inputs: HashSet::new(),
        mutated,
        input_copies: String::new(),
    };
    while rw.i < rw.t.len() {
        rw.top_level()?;
    }
    return Ok((rw.out, rw.mutated));
}

fn cast(e: Expr, to: &Ty) -> Expr {
    if e.ty == *to {
        return e;
    }
    let Expr { s, ty, cst, .. } = e;
    let same = |s: String, ty: Ty| Expr::new(s, ty, cst);
    match (&ty, to) {
        (&Ty::Num(k1, n1), &Ty::Num(k2, n2)) => {
            if n1 > n2 {
                let s = format!("{s}.{}", &"xyzw"[..n2 as usize]);
                return cast(same(s, Ty::Num(k1, n2)), to);
            }
            if n1 < n2 {
                let base = cast(same(s, ty), &Ty::Num(k2, n1));
                if n1 == 1 {
                    return same(format!("{}({})", to.glsl(), base.s), to.clone());
                }
                let zero = match k2 {
                    Kind::Float => "0.0",
                    Kind::Uint => "0u",
                    Kind::Bool => "false",
                    Kind::Int => "0",
                };
                let mut args = base.s;
                for _ in n1..n2 {
                    args.push_str(", ");
                    args.push_str(zero);
                }
                return same(format!("{}({})", to.glsl(), args), to.clone());
            }
            let int_literal = s.bytes().all(|c| c.is_ascii_digit());
            let s = match k2 {
                Kind::Float if int_literal => format!("{s}.0"),
                Kind::Uint if int_literal => format!("{s}u"),
                Kind::Bool if n1 == 1 => match k1 {
                    Kind::Float => format!("({s} != 0.0)"),
                    Kind::Uint => format!("({s} != 0u)"),
                    _ => format!("({s} != 0)"),
                },
                Kind::Bool => {
                    let zero = cast(Expr::new("0", INT, true), &ty).s;
                    format!("notEqual({s}, {zero})")
                }
                _ => format!("{}({s})", to.glsl()),
            };
            return same(s, to.clone());
        }
        (&Ty::Mat(c1, r1), &Ty::Mat(c2, r2)) if c1 >= c2 && r1 >= r2 => {
            return same(format!("{}({s})", to.glsl()), to.clone());
        }
        _ => return same(s, ty),
    }
}

fn cost(from: &Ty, to: &Ty) -> Option<u32> {
    if from == to {
        return Some(0);
    }
    match (from, to) {
        (Ty::Unknown, _) | (_, Ty::Unknown) => return Some(1),
        (&Ty::Num(k1, n1), &Ty::Num(k2, n2)) => {
            let kind = match (k1, k2) {
                (a, b) if a == b => 0,
                (a, b) if a < b => 1,
                _ => 3,
            };
            match (n1, n2) {
                (a, b) if a == b => return Some(kind),
                (1, _) => return Some(kind + 4),
                (a, b) if a > b => return Some(kind + 8 + u32::from(a - b)),
                _ => return None,
            }
        }
        (&Ty::Mat(c1, r1), &Ty::Mat(c2, r2)) if c1 >= c2 && r1 >= r2 => return Some(8),
        (Ty::Array(a, _), Ty::Array(b, _)) if a == b => return Some(1),
        _ => return None,
    }
}

fn unify(tys: &[&Ty]) -> Option<(Kind, u8)> {
    let mut kind = Kind::Bool;
    let mut n = 1;
    for t in tys {
        let &&Ty::Num(k, m) = t else { return None };
        kind = kind.max(k);
        if m > 1 {
            n = if n == 1 { m } else { n.min(m) };
        }
    }
    return Some((kind, n));
}
