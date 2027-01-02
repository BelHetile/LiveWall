use std::fmt;
use std::rc::Rc;

use crate::Error;

pub(super) const MAX_WORD: usize = 1024;

const SYMBOLS: &[&str] = &[
    "<<=", ">>=", "==", "!=", "<=", ">=", "&&", "||", "^^", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=",
    "<<", ">>", "##", "+", "-", "*", "/", "%", "<", ">", "=", "!", "&", "|", "^", "~", "?", ":", ";", ",", ".", "(",
    ")", "[", "]", "{", "}", "#",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub file: Rc<str>,
    pub line: usize,
}

impl Place {
    pub fn error(&self, message: &str) -> Error {
        return Error::Shader(format!("{}:{}: {message}", self.file, self.line));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Word(String),
    Integer(i64),
    Number(f64),
    Symbol(&'static str),
}

impl fmt::Display for Kind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        return match self {
            Self::Word(word) => formatter.write_str(word),
            Self::Integer(value) => write!(formatter, "{value}"),
            Self::Number(value) => write!(formatter, "{value:?}"),
            Self::Symbol(symbol) => formatter.write_str(symbol),
        };
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: Kind,
    pub place: Place,
    pub hidden: Vec<Rc<str>>,
}

impl Token {
    pub fn new(kind: Kind, place: &Place) -> Self {
        return Self { kind, place: place.clone(), hidden: Vec::new() };
    }

    pub fn is(&self, symbol: &str) -> bool {
        return matches!(self.kind, Kind::Symbol(found) if found == symbol);
    }

    pub fn word(&self) -> Option<&str> {
        return match &self.kind {
            Kind::Word(word) => Some(word),
            _ => None,
        };
    }
}

pub fn scan(text: &str, place: &Place) -> Result<Vec<Token>, Error> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut at = 0;
    while let Some(byte) = bytes.get(at).copied() {
        if byte.is_ascii_whitespace() || !byte.is_ascii() {
            at += 1;
            continue;
        }
        let digits = byte.is_ascii_digit() || (byte == b'.' && bytes.get(at + 1).is_some_and(u8::is_ascii_digit));
        if tokens.len() >= super::preprocess::MAX_TOKENS {
            return Err(place.error("the shader contains too many tokens"));
        }
        let (kind, end) = if is_word(byte) && !digits {
            let end = span(bytes, at, is_word);
            if end - at > MAX_WORD {
                return Err(place.error("the identifier is too long"));
            }
            (Kind::Word(text[at..end].to_string()), end)
        } else if digits {
            number(text, at).ok_or_else(|| place.error("unreadable number"))?
        } else {
            let symbol = SYMBOLS.iter().find(|symbol| bytes[at..].starts_with(symbol.as_bytes()));
            let symbol = symbol.ok_or_else(|| place.error(&format!("unexpected “{}”", char::from(byte))))?;
            (Kind::Symbol(symbol), at + symbol.len())
        };
        tokens.push(Token::new(kind, place));
        at = end;
    }
    return Ok(tokens);
}

fn is_word(byte: u8) -> bool {
    return byte.is_ascii_alphanumeric() || byte == b'_';
}

fn is_suffix(byte: u8) -> bool {
    return matches!(byte.to_ascii_lowercase(), b'f' | b'h' | b'u' | b'l');
}

fn span(bytes: &[u8], start: usize, accept: impl Fn(u8) -> bool) -> usize {
    return start + bytes[start..].iter().take_while(|byte| accept(**byte)).count();
}

fn number(text: &str, start: usize) -> Option<(Kind, usize)> {
    let bytes = text.as_bytes();
    if matches!(bytes.get(start..start + 2), Some(b"0x" | b"0X")) {
        let end = span(bytes, start + 2, |byte| byte.is_ascii_hexdigit());
        let value = i64::from_str_radix(&text[start + 2..end], 16).ok()?;
        return Some((Kind::Integer(value), span(bytes, end, is_suffix)));
    }
    let digits = |from: usize| span(bytes, from, |byte| byte.is_ascii_digit());
    let mut end = digits(start);
    let mut whole = true;
    if bytes.get(end) == Some(&b'.') {
        whole = false;
        end = digits(end + 1);
    }
    if matches!(bytes.get(end), Some(b'e' | b'E')) {
        let first = end + 1 + usize::from(matches!(bytes.get(end + 1), Some(b'+' | b'-')));
        let last = digits(first);
        if last > first {
            whole = false;
            end = last;
        }
    }
    let after = span(bytes, end, is_suffix);
    if text[end..after].contains(['f', 'F', 'h', 'H']) {
        whole = false;
    }
    let literal = &text[start..end];
    let kind = match literal.parse::<i64>() {
        Ok(value) if whole => Kind::Integer(value),
        _ => Kind::Number(literal.parse::<f64>().ok()?),
    };
    return Some((kind, after));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<Kind> {
        let place = Place { file: Rc::from("test"), line: 1 };
        return scan(text, &place).expect("scan").into_iter().map(|token| token.kind).collect();
    }

    #[test]
    fn numbers_keep_their_type() {
        assert_eq!(
            kinds("1 1.0 .5 2. 1e-3 3f 4u 0x1F 1.5h"),
            [
                Kind::Integer(1),
                Kind::Number(1.0),
                Kind::Number(0.5),
                Kind::Number(2.0),
                Kind::Number(0.001),
                Kind::Number(3.0),
                Kind::Integer(4),
                Kind::Integer(31),
                Kind::Number(1.5),
            ]
        );
    }

    #[test]
    fn swizzles_and_long_operators_are_split_correctly() {
        let words: Vec<String> = kinds("a.xy+=b1<<=c&&!d").iter().map(ToString::to_string).collect();
        assert_eq!(words, ["a", ".", "xy", "+=", "b1", "<<=", "c", "&&", "!", "d"]);
    }

    #[test]
    fn stray_characters_are_reported_with_their_place() {
        let place = Place { file: Rc::from("a.frag"), line: 7 };
        let error = scan("a @ b", &place).expect_err("stray character");
        assert!(error.to_string().contains("a.frag:7"), "{error}");
    }
}
