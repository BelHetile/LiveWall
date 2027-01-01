use super::parse::{Expr, join};
use super::{BOOL, FLOAT, Kind, Ty, cast, unify};

pub(super) fn binary_op(op: &str, a: Expr, b: Expr) -> Expr {
    let cst = a.cst && b.cst;
    let plain = |a: &Expr, b: &Expr, ty: Ty| Expr::new(format!("({} {op} {})", a.s, b.s), ty, cst);
    if matches!(op, "&&" | "||" | "^^") {
        return plain(&cast(a, &BOOL), &cast(b, &BOOL), BOOL);
    }
    let Some((k, n)) = unify(&[&a.ty, &b.ty]) else {
        let float_vec = |n: u8| Ty::Num(Kind::Float, n);
        let compare = matches!(op, "==" | "!=" | "<" | ">" | "<=" | ">=");
        return match (a.ty.clone(), b.ty.clone()) {
            _ if compare => plain(&a, &b, BOOL),
            (m @ Ty::Mat(..), Ty::Num(_, 1)) => plain(&a, &cast(b, &FLOAT), m),
            (Ty::Num(_, 1), m @ Ty::Mat(..)) => plain(&cast(a, &FLOAT), &b, m),
            (Ty::Mat(c, r), Ty::Num(..)) if op == "*" => {
                plain(&a, &cast(b, &float_vec(c)), float_vec(r))
            }
            (Ty::Num(..), Ty::Mat(c, r)) if op == "*" => {
                plain(&cast(a, &float_vec(r)), &b, float_vec(c))
            }
            (Ty::Mat(_, r), Ty::Mat(c, _)) if op == "*" => plain(&a, &b, Ty::Mat(c, r)),
            (m @ Ty::Mat(..), Ty::Mat(..)) => plain(&a, &b, m),
            _ => plain(&a, &b, Ty::Unknown),
        };
    };
    let full = Ty::Num(k, n);
    match op {
        "==" | "!=" => {
            let (a, b) = (cast(a, &full), cast(b, &full));
            return plain(&a, &b, BOOL);
        }
        "<" | ">" | "<=" | ">=" => {
            let full = Ty::Num(k.max(Kind::Int), n);
            let (a, b) = (cast(a, &full), cast(b, &full));
            if n == 1 {
                return plain(&a, &b, BOOL);
            }
            let f = match op {
                "<" => "lessThan",
                ">" => "greaterThan",
                "<=" => "lessThanEqual",
                _ => "greaterThanEqual",
            };
            return Expr::new(
                format!("{f}({}, {})", a.s, b.s),
                Ty::Num(Kind::Bool, n),
                cst,
            );
        }
        "%" | "&" | "|" | "^" | "<<" | ">>" => {
            let k = k.max(Kind::Int);
            if k == Kind::Float && op == "%" {
                let full = Ty::Num(k, n);
                let (a, b) = (cast(a, &full).s, cast(b, &full).s);
                return Expr::new(format!("({a} - {b} * trunc({a} / {b}))"), full, cst);
            }
            let full = Ty::Num(if k == Kind::Float { Kind::Int } else { k }, n);
            return plain(&cast(a, &full), &cast(b, &full), full);
        }
        _ => {
            let k = k.max(Kind::Int);
            let fit = |e: Expr| {
                let m = if matches!(e.ty, Ty::Num(_, 1)) { 1 } else { n };
                return cast(e, &Ty::Num(k, m));
            };
            return plain(&fit(a), &fit(b), Ty::Num(k, n));
        }
    }
}

pub(super) fn builtin(name: &str, args: &[Expr]) -> Option<Expr> {
    let cst = args.iter().all(|a| a.cst);
    let float_vec = |n: u8| Ty::Num(Kind::Float, n);
    let build = |args: &[Expr], ty: Ty| Expr::new(format!("{name}({})", join(args)), ty, cst);
    let all = |args: &[Expr], ty: &Ty| -> Vec<Expr> {
        return args.iter().map(|a| cast(a.clone(), ty)).collect();
    };

    if name.starts_with("texture") || name == "texelFetch" {
        let sampler = args.first()?;
        let Ty::Named(kind) = &sampler.ty else {
            return None;
        };
        let dims = if kind.contains("Cube") || kind.contains("Shadow") {
            3
        } else {
            2
        };
        let ints = matches!(name, "texelFetch" | "textureSize");
        let mut out = vec![sampler.clone()];
        for (i, a) in args.iter().enumerate().skip(1) {
            let k = if ints { Kind::Int } else { Kind::Float };
            let coord = (i == 1 && name != "textureSize") || (name == "textureGrad" && i > 1);
            out.push(cast(a.clone(), &Ty::Num(k, if coord { dims } else { 1 })));
        }
        let ret = match name {
            "textureSize" => Ty::Num(Kind::Int, 2),
            _ if kind.contains("Shadow") => FLOAT,
            _ => float_vec(4),
        };
        return Some(build(&out, ret));
    }

    let tys: Vec<&Ty> = args.iter().map(|a| &a.ty).collect();
    let arity = match name {
        "sin" | "cos" | "tan" | "asin" | "acos" | "sinh" | "cosh" | "tanh" | "asinh" | "acosh"
        | "atanh" | "exp" | "log" | "exp2" | "log2" | "sqrt" | "inversesqrt" | "abs" | "sign"
        | "floor" | "ceil" | "trunc" | "round" | "fract" | "degrees" | "radians" | "dFdx"
        | "dFdy" | "fwidth" => 1..=1,
        "atan" => 1..=2,
        "pow" | "mod" | "min" | "max" | "step" => 2..=2,
        "clamp" | "mix" | "smoothstep" | "fma" => 3..=3,
        _ => 0..=0,
    };
    if arity.contains(&args.len()) && !args.is_empty() {
        let (k, n) = unify(&tys)?;
        let int_ok = matches!(name, "abs" | "sign" | "min" | "max" | "clamp");
        let k = if int_ok && k != Kind::Float {
            k.max(Kind::Int)
        } else {
            Kind::Float
        };
        let ty = Ty::Num(k, n);
        return Some(build(&all(args, &ty), ty));
    }

    match (name, args.len()) {
        ("mul", 2) if tys.iter().any(|t| matches!(t, Ty::Num(_, 1))) => {
            return Some(binary_op("*", args[0].clone(), args[1].clone()));
        }
        ("mul", 2) if tys.iter().all(|t| matches!(t, Ty::Num(..))) => return builtin("dot", args),
        ("length" | "normalize", 1) | ("distance" | "dot" | "reflect", 2) => {
            let (_, n) = unify(&tys)?;
            let a = all(args, &float_vec(n));
            if n == 1 {
                let s = match name {
                    "length" => format!("abs({})", a[0].s),
                    "normalize" => format!("sign({})", a[0].s),
                    "distance" => format!("abs({} - {})", a[0].s, a[1].s),
                    "dot" => format!("({} * {})", a[0].s, a[1].s),
                    _ => return None,
                };
                return Some(Expr::new(s, FLOAT, cst));
            }
            let ty = if matches!(name, "normalize" | "reflect") {
                float_vec(n)
            } else {
                FLOAT
            };
            return Some(build(&a, ty));
        }
        ("refract", 3) => {
            let (_, n) = unify(&tys[..2])?;
            let mut a = all(&args[..2], &float_vec(n));
            a.push(cast(args[2].clone(), &FLOAT));
            return Some(build(&a, float_vec(n)));
        }
        ("cross", 2) => return Some(build(&all(args, &float_vec(3)), float_vec(3))),
        (
            "lessThan" | "lessThanEqual" | "greaterThan" | "greaterThanEqual" | "equal"
            | "notEqual",
            2,
        ) => {
            let (k, n) = unify(&tys)?;
            return Some(build(&all(args, &Ty::Num(k, n)), Ty::Num(Kind::Bool, n)));
        }
        ("any" | "all", 1) => match args[0].ty {
            Ty::Num(_, 1) => return Some(cast(args[0].clone(), &BOOL)),
            Ty::Num(_, n) => return Some(build(&all(args, &Ty::Num(Kind::Bool, n)), BOOL)),
            _ => return None,
        },
        ("not" | "inverse", 1) => return Some(build(args, args[0].ty.clone())),
        ("isnan" | "isinf", 1) => match args[0].ty {
            Ty::Num(_, n) => return Some(build(args, Ty::Num(Kind::Bool, n))),
            _ => return None,
        },
        ("transpose", 1) => match args[0].ty {
            Ty::Mat(c, r) => return Some(build(args, Ty::Mat(r, c))),
            _ => return None,
        },
        ("determinant", 1) => return Some(build(args, FLOAT)),
        ("floatBitsToInt" | "floatBitsToUint" | "intBitsToFloat" | "uintBitsToFloat", 1) => {
            let &Ty::Num(_, n) = &args[0].ty else {
                return None;
            };
            let k = match name {
                "floatBitsToInt" => Kind::Int,
                "floatBitsToUint" => Kind::Uint,
                _ => Kind::Float,
            };
            return Some(build(args, Ty::Num(k, n)));
        }
        _ => return None,
    }
}
