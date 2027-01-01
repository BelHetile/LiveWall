use std::collections::HashMap;

use super::Res;

#[derive(Clone, PartialEq, Debug)]
pub(super) enum Tok {
    Id(String),
    Num(String),
    P(&'static str),
    Dir(String),
}

const PUNCT: [&str; 46] = [
    "<<=", ">>=", "++", "--", "<=", ">=", "==", "!=", "&&", "||", "^^", "+=", "-=", "*=", "/=",
    "%=", "&=", "|=", "^=", "<<", ">>", "+", "-", "*", "/", "%", "<", ">", "=", "!", "~", "&", "|",
    "^", "?", ":", ";", ",", ".", "(", ")", "{", "}", "[", "]", "\\",
];

fn lex(src: &str) -> Res<Vec<Tok>> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if src[i..].starts_with("//") {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
        } else if src[i..].starts_with("/*") {
            i = src[i + 2..].find("*/").map_or(b.len(), |e| i + 2 + e + 2);
        } else if c == b'#' {
            let mut text = String::new();
            for line in src[i..].split('\n') {
                i += line.len() + 1;
                let line = line.split("//").next().unwrap_or("").trim_end();
                if let Some(head) = line.strip_suffix('\\') {
                    text.push_str(head);
                    text.push(' ');
                } else {
                    text.push_str(line);
                    break;
                }
            }
            out.push(Tok::Dir(text));
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let s = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push(Tok::Id(src[s..i].to_string()));
        } else if c.is_ascii_digit() || (c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit))
        {
            let s = i;
            let hex = src[i..].starts_with("0x") || src[i..].starts_with("0X");
            if hex {
                i += 2;
                while i < b.len() && b[i].is_ascii_hexdigit() {
                    i += 1;
                }
            } else {
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                if i < b.len() && b[i] == b'.' {
                    i += 1;
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                if i < b.len() && matches!(b[i], b'e' | b'E') {
                    let sign = usize::from(matches!(b.get(i + 1), Some(b'+' | b'-')));
                    if b.get(i + 1 + sign).is_some_and(u8::is_ascii_digit) {
                        i += 1 + sign;
                        while i < b.len() && b[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                }
            }
            let mut n = src[s..i].to_string();
            if i < b.len() && matches!(b[i], b'f' | b'F' | b'h' | b'H') {
                i += 1;
                if !n.contains(['.', 'e', 'E']) {
                    n.push_str(".0");
                }
            } else if i < b.len() && matches!(b[i], b'u' | b'U') {
                i += 1;
                n.push('u');
            }
            out.push(Tok::Num(n));
        } else if let Some(p) = PUNCT.iter().find(|p| src[i..].starts_with(**p)) {
            i += p.len();
            if *p != "\\" {
                out.push(Tok::P(p));
            }
        } else {
            return Err(format!("unexpected byte {c:#x}"));
        }
    }
    return Ok(out);
}

struct Macro {
    params: Option<Vec<String>>,
    body: Vec<Tok>,
}

fn parse_define(rest: &str) -> Res<(String, Macro)> {
    let rest = rest.trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let (name, tail) = rest.split_at(end);
    let (params, body) = match tail.strip_prefix('(').and_then(|t| t.split_once(')')) {
        Some((params, body)) => {
            let names = params.split(',').map(|p| p.trim().to_string());
            (Some(names.filter(|p| !p.is_empty()).collect()), body)
        }
        None => (None, tail),
    };
    return Ok((
        name.to_string(),
        Macro {
            params,
            body: lex(body)?,
        },
    ));
}

enum Item {
    Tok(Tok),
    Unhide(String),
}

fn expand(segment: Vec<Tok>, macros: &HashMap<String, Macro>, out: &mut Vec<Tok>) -> Res<()> {
    let mut hidden: Vec<String> = Vec::new();
    let mut stack: Vec<Item> = segment.into_iter().rev().map(Item::Tok).collect();
    let mut budget = 2_000_000usize;
    while let Some(item) = stack.pop() {
        budget = budget.checked_sub(1).ok_or("macro expansion too large")?;
        let tok = match item {
            Item::Unhide(name) => {
                if let Some(pos) = hidden.iter().rposition(|h| *h == name) {
                    hidden.remove(pos);
                }
                continue;
            }
            Item::Tok(tok) => tok,
        };
        let Tok::Id(name) = &tok else {
            out.push(tok);
            continue;
        };
        let Some(mac) = macros.get(name).filter(|_| !hidden.contains(name)) else {
            out.push(tok);
            continue;
        };
        let mut body = mac.body.clone();
        if let Some(params) = &mac.params {
            while let Some(Item::Unhide(h)) = stack.last() {
                let h = h.clone();
                hidden.retain(|x| *x != h);
                stack.pop();
            }
            if !matches!(stack.last(), Some(Item::Tok(Tok::P("(")))) {
                out.push(tok);
                continue;
            }
            stack.pop();
            let mut args: Vec<Vec<Tok>> = vec![Vec::new()];
            let mut depth = 0;
            loop {
                match stack.pop().ok_or("unterminated macro call")? {
                    Item::Unhide(h) => hidden.retain(|x| *x != h),
                    Item::Tok(Tok::P(")")) if depth == 0 => break,
                    Item::Tok(Tok::P(",")) if depth == 0 => args.push(Vec::new()),
                    Item::Tok(t) => {
                        match t {
                            Tok::P("(" | "[" | "{") => depth += 1,
                            Tok::P(")" | "]" | "}") => depth -= 1,
                            _ => {}
                        }
                        if let Some(a) = args.last_mut() {
                            a.push(t);
                        }
                    }
                }
            }
            let mut expanded_args = Vec::with_capacity(args.len());
            for a in args {
                let mut e = Vec::new();
                expand(a, macros, &mut e)?;
                expanded_args.push(e);
            }
            body = body
                .into_iter()
                .flat_map(|t| match &t {
                    Tok::Id(p) => match params.iter().position(|x| x == p) {
                        Some(i) => return expanded_args.get(i).cloned().unwrap_or_default(),
                        None => return vec![t],
                    },
                    _ => return vec![t],
                })
                .collect();
        }
        hidden.push(name.clone());
        stack.push(Item::Unhide(name.clone()));
        stack.extend(body.into_iter().rev().map(Item::Tok));
    }
    return Ok(());
}

pub(super) fn preprocess(src: &str) -> Res<(String, Vec<Tok>)> {
    let mut header = String::new();
    let mut macros: HashMap<String, Macro> = HashMap::new();
    let mut out = Vec::new();
    let mut segment = Vec::new();
    for tok in lex(src)? {
        let Tok::Dir(text) = tok else {
            segment.push(tok);
            continue;
        };
        expand(std::mem::take(&mut segment), &macros, &mut out)?;
        let body = text[1..].trim_start();
        if let Some(rest) = body.strip_prefix("define") {
            let (name, mac) = parse_define(rest)?;
            macros.insert(name, mac);
        } else if let Some(rest) = body.strip_prefix("undef") {
            macros.remove(rest.trim());
        } else if body.starts_with("version") || body.starts_with("extension") {
            header.push_str(&text);
            header.push('\n');
        } else if body.starts_with("if") || body.starts_with("el") {
            return Err(format!("unresolved directive `{text}`"));
        }
    }
    expand(segment, &macros, &mut out)?;
    return Ok((header, out));
}
