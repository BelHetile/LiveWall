use std::collections::BTreeMap;

use serde_json::Value;

const MAX_BYTES: usize = 16 * 1024;
const MAX_TOKENS: usize = 512;
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Ident(String),
    Str(String),
    Num(f64),
    True,
    False,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Dot,
    Op(Op),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Eq,
    Ne,
    StrictEq,
    StrictNe,
    Lt,
    Gt,
    Le,
    Ge,
    And,
    Or,
    Not,
}

#[derive(Debug, Clone, PartialEq)]
enum Val {
    Bool(bool),
    Num(f64),
    Str(String),
    Undefined,
}

impl Val {
    fn from_json(value: &Value) -> Self {
        return match value {
            Value::Bool(flag) => Self::Bool(*flag),
            Value::Number(number) => number.as_f64().map_or(Self::Undefined, Self::Num),
            Value::String(text) => Self::Str(text.clone()),
            _ => Self::Undefined,
        };
    }

    fn truthy(&self) -> bool {
        return match self {
            Self::Bool(flag) => *flag,
            Self::Num(number) => *number != 0.0 && !number.is_nan(),
            Self::Str(text) => {
                let trimmed = text.trim();
                !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("false") && trimmed != "0"
            }
            Self::Undefined => false,
        };
    }

    fn number(&self) -> Option<f64> {
        return match self {
            Self::Num(number) => Some(*number),
            Self::Bool(flag) => Some(if *flag { 1.0 } else { 0.0 }),
            Self::Str(text) => text.trim().parse::<f64>().ok().filter(|n| n.is_finite()),
            Self::Undefined => None,
        };
    }
}

fn loose_eq(left: &Val, right: &Val) -> bool {
    return match (left, right) {
        (Val::Undefined, Val::Undefined) => true,
        (Val::Undefined, _) | (_, Val::Undefined) => false,
        (Val::Bool(a), Val::Bool(b)) => a == b,
        (Val::Num(a), Val::Num(b)) => a == b,
        (Val::Str(a), Val::Str(b)) => a == b,
        (Val::Num(_), Val::Str(_)) | (Val::Str(_), Val::Num(_)) => {
            match (left.number(), right.number()) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            }
        }
        _ => match (left.number(), right.number()) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        },
    };
}

fn strict_eq(left: &Val, right: &Val) -> bool {
    return match (left, right) {
        (Val::Undefined, Val::Undefined) => true,
        (Val::Bool(a), Val::Bool(b)) => a == b,
        (Val::Num(a), Val::Num(b)) => a == b,
        (Val::Str(a), Val::Str(b)) => a == b,
        _ => false,
    };
}

fn tokenize(input: &str) -> Result<Vec<Token>, ()> {
    let chars: Vec<char> = input.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        if ch.is_whitespace() {
            index += 1;
            continue;
        }
        if tokens.len() >= MAX_TOKENS {
            return Err(());
        }
        let next = chars.get(index + 1).copied();
        let after = chars.get(index + 2).copied();
        let triple = if after == Some('=') { after } else { None };
        match (ch, next) {
            ('=', Some('=')) => {
                if triple == Some('=') {
                    tokens.push(Token::Op(Op::StrictEq));
                    index += 3;
                } else {
                    tokens.push(Token::Op(Op::Eq));
                    index += 2;
                }
            }
            ('!', Some('=')) => {
                if triple == Some('=') {
                    tokens.push(Token::Op(Op::StrictNe));
                    index += 3;
                } else {
                    tokens.push(Token::Op(Op::Ne));
                    index += 2;
                }
            }
            ('<', Some('=')) => {
                tokens.push(Token::Op(Op::Le));
                index += 2;
            }
            ('>', Some('=')) => {
                tokens.push(Token::Op(Op::Ge));
                index += 2;
            }
            ('&', Some('&')) => {
                tokens.push(Token::Op(Op::And));
                index += 2;
            }
            ('|', Some('|')) => {
                tokens.push(Token::Op(Op::Or));
                index += 2;
            }
            ('!', _) => {
                tokens.push(Token::Op(Op::Not));
                index += 1;
            }
            ('<', _) => {
                tokens.push(Token::Op(Op::Lt));
                index += 1;
            }
            ('>', _) => {
                tokens.push(Token::Op(Op::Gt));
                index += 1;
            }
            ('(', _) => {
                tokens.push(Token::LParen);
                index += 1;
            }
            (')', _) => {
                tokens.push(Token::RParen);
                index += 1;
            }
            ('[', _) => {
                tokens.push(Token::LBracket);
                index += 1;
            }
            (']', _) => {
                tokens.push(Token::RBracket);
                index += 1;
            }
            (',', _) => {
                tokens.push(Token::Comma);
                index += 1;
            }
            ('.', _) if !next.is_some_and(|n| n.is_ascii_digit()) => {
                tokens.push(Token::Dot);
                index += 1;
            }
            ('"' | '\'', _) => {
                let quote = ch;
                let mut text = String::new();
                index += 1;
                let mut closed = false;
                while index < chars.len() {
                    let c = chars[index];
                    if c == '\\' && index + 1 < chars.len() {
                        text.push(chars[index + 1]);
                        index += 2;
                        continue;
                    }
                    if c == quote {
                        closed = true;
                        index += 1;
                        break;
                    }
                    text.push(c);
                    index += 1;
                }
                if !closed {
                    return Err(());
                }
                tokens.push(Token::Str(text));
            }
            _ if ch.is_ascii_digit() || (ch == '-' && next.is_some_and(|n| n.is_ascii_digit())) => {
                let start = index;
                index += 1;
                while index < chars.len() && (chars[index].is_ascii_digit() || chars[index] == '.')
                {
                    index += 1;
                }
                if index < chars.len() && (chars[index] == 'e' || chars[index] == 'E') {
                    index += 1;
                    if index < chars.len() && (chars[index] == '+' || chars[index] == '-') {
                        index += 1;
                    }
                    while index < chars.len() && chars[index].is_ascii_digit() {
                        index += 1;
                    }
                }
                let text: String = chars[start..index].iter().collect();
                tokens.push(Token::Num(text.parse::<f64>().map_err(|_| ())?));
            }
            _ if ch.is_alphabetic() || ch == '_' || ch == '$' => {
                let start = index;
                index += 1;
                while index < chars.len()
                    && (chars[index].is_alphanumeric()
                        || chars[index] == '_'
                        || chars[index] == '$')
                {
                    index += 1;
                }
                let text: String = chars[start..index].iter().collect();
                let lower = text.to_ascii_lowercase();
                tokens.push(match lower.as_str() {
                    "true" => Token::True,
                    "false" => Token::False,
                    _ => Token::Ident(text),
                });
            }
            _ => return Err(()),
        }
    }
    return Ok(tokens);
}

struct Parser<'a> {
    tokens: Vec<Token>,
    at: usize,
    values: &'a BTreeMap<String, Value>,
    depth: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        return self.tokens.get(self.at);
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.at).cloned();
        if token.is_some() {
            self.at += 1;
        }
        return token;
    }

    fn take(&mut self, expected: &Token) -> Result<(), ()> {
        return if self.next().as_ref() == Some(expected) {
            Ok(())
        } else {
            Err(())
        };
    }

    fn parse_or(&mut self) -> Result<bool, ()> {
        let mut value = self.parse_and()?;
        while self.peek() == Some(&Token::Op(Op::Or)) {
            self.at += 1;
            let right = self.parse_and()?;
            value = value || right;
        }
        return Ok(value);
    }

    fn parse_and(&mut self) -> Result<bool, ()> {
        let mut value = self.parse_primary()?;
        while self.peek() == Some(&Token::Op(Op::And)) {
            self.at += 1;
            let right = self.parse_primary()?;
            value = value && right;
        }
        return Ok(value);
    }

    fn parse_primary(&mut self) -> Result<bool, ()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(());
        }
        let result = self.parse_primary_inner();
        self.depth -= 1;
        return result;
    }

    fn parse_primary_inner(&mut self) -> Result<bool, ()> {
        if self.peek() == Some(&Token::Op(Op::Not)) {
            self.at += 1;
            return Ok(!self.parse_primary()?);
        }
        if self.peek() == Some(&Token::LParen) {
            self.at += 1;
            let value = self.parse_or()?;
            self.take(&Token::RParen)?;
            return Ok(value);
        }
        if self.peek() == Some(&Token::LBracket) {
            self.at += 1;
            let mut items = Vec::new();
            loop {
                if self.peek() == Some(&Token::RBracket) {
                    self.at += 1;
                    break;
                }
                items.push(self.parse_operand()?);
                if self.peek() == Some(&Token::Comma) {
                    self.at += 1;
                    continue;
                }
                self.take(&Token::RBracket)?;
                break;
            }
            self.take(&Token::Dot)?;
            let method = self.next();
            let Token::Ident(name) = method.ok_or(())? else {
                return Err(());
            };
            if !name.eq_ignore_ascii_case("includes") {
                return Err(());
            }
            self.take(&Token::LParen)?;
            let needle = self.parse_operand()?;
            self.take(&Token::RParen)?;
            return Ok(items.iter().any(|item| loose_eq(item, &needle)));
        }
        let left = self.parse_operand()?;
        let Some(&Token::Op(op)) = self.peek() else {
            return Ok(left.truthy());
        };
        if !matches!(
            op,
            Op::Eq | Op::Ne | Op::StrictEq | Op::StrictNe | Op::Lt | Op::Gt | Op::Le | Op::Ge
        ) {
            return Ok(left.truthy());
        }
        self.at += 1;
        let right = self.parse_operand()?;
        let result = match op {
            Op::Eq => loose_eq(&left, &right),
            Op::Ne => !loose_eq(&left, &right),
            Op::StrictEq => strict_eq(&left, &right),
            Op::StrictNe => !strict_eq(&left, &right),
            Op::Lt | Op::Gt | Op::Le | Op::Ge => match (left.number(), right.number()) {
                (Some(a), Some(b)) => match op {
                    Op::Lt => a < b,
                    Op::Gt => a > b,
                    Op::Le => a <= b,
                    _ => a >= b,
                },
                _ => false,
            },
            _ => return Err(()),
        };
        return Ok(result);
    }

    fn parse_operand(&mut self) -> Result<Val, ()> {
        if self.peek() == Some(&Token::LParen) {
            self.at += 1;
            let value = self.parse_operand()?;
            self.take(&Token::RParen)?;
            return Ok(value);
        }
        return match self.next() {
            Some(Token::Str(text)) => Ok(Val::Str(text)),
            Some(Token::Num(number)) => Ok(Val::Num(number)),
            Some(Token::True) => Ok(Val::Bool(true)),
            Some(Token::False) => Ok(Val::Bool(false)),
            Some(Token::Ident(name)) => {
                if name.eq_ignore_ascii_case("null") || name.eq_ignore_ascii_case("undefined") {
                    return Ok(Val::Undefined);
                }
                if self.peek() == Some(&Token::Dot) {
                    self.at += 1;
                    let Token::Ident(_) = self.next().ok_or(())? else {
                        return Err(());
                    };
                }
                return Ok(self
                    .values
                    .get(&name)
                    .map_or(Val::Undefined, Val::from_json));
            }
            _ => Err(()),
        };
    }
}

pub fn evaluate(condition: &str, values: &BTreeMap<String, Value>) -> Option<bool> {
    if condition.len() > MAX_BYTES {
        return None;
    }
    let tokens = tokenize(condition).ok()?;
    if tokens.is_empty() {
        return None;
    }
    let mut parser = Parser {
        tokens,
        at: 0,
        values,
        depth: 0,
    };
    let result = parser.parse_or().ok()?;
    return (parser.at == parser.tokens.len()).then_some(result);
}

pub fn visible(condition: Option<&str>, values: &BTreeMap<String, Value>) -> bool {
    let Some(condition) = condition.map(str::trim).filter(|text| !text.is_empty()) else {
        return true;
    };
    return evaluate(condition, values).unwrap_or(true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn values() -> BTreeMap<String, Value> {
        return BTreeMap::from([
            ("flag".to_string(), json!(true)),
            ("off".to_string(), json!(false)),
            ("mode".to_string(), json!("actor")),
            ("size".to_string(), json!(2.5)),
            ("zero".to_string(), json!(0)),
            ("text".to_string(), json!("")),
            ("label".to_string(), json!("hello")),
        ]);
    }

    fn check(condition: &str, expected: Option<bool>) {
        assert_eq!(evaluate(condition, &values()), expected, "{condition}");
    }

    #[test]
    fn boolean_grammar_follows_wallpaper_engine_conditions() {
        check("flag.value", Some(true));
        check("off.value", Some(false));
        check("missing.value", Some(false));
        check("!off.value", Some(true));
        check("!!flag.value", Some(true));
        check("flag.value && mode.value == 'actor'", Some(true));
        check("mode.value == 'actor' || mode.value == 'all'", Some(true));
        check(
            "(mode.value == 'actor' || mode.value == 'all') && flag.value",
            Some(true),
        );
        check(
            "(mode.value == 'snow' || mode.value == 'all') && flag.value",
            Some(false),
        );
        check("mode.value != 'all' && !off.value", Some(true));
        check("flag.value === true", Some(true));
        check("flag.value === 1", Some(false));
        check("size.value > 2", Some(true));
        check("size.value >= 2.5", Some(true));
        check("size.value <= 2", Some(false));
        check("size.value < 0", Some(false));
        check("zero.value", Some(false));
        check("text.value", Some(false));
        check("label.value", Some(true));
        check("flag.value && !missing.value", Some(true));
        check("flag.value && missing.value == false", Some(false));
        check("missing.value == missing2.value", Some(true));
        check("['actor', 'all'].includes(mode.value)", Some(true));
        check("['snow', 'ice'].includes(mode.value)", Some(false));
        check("TRUE", Some(true));
        check("false", Some(false));
    }

    #[test]
    fn invalid_conditions_are_ignored() {
        assert_eq!(evaluate("flag.value &&", &values()), None);
        assert_eq!(evaluate("(flag.value", &values()), None);
        assert_eq!(evaluate("alert('x')", &values()), None);
        assert_eq!(evaluate("flag.value; danger", &values()), None);
        assert!(visible(Some("flag.value &&"), &values()));
        assert!(!visible(Some("off.value"), &values()));
        assert!(visible(None, &values()));
        assert!(visible(Some("   "), &values()));
        assert_eq!(evaluate(&"(".repeat(100), &values()), None);
        assert_eq!(evaluate(&"!".repeat(1000), &values()), None);
        assert_eq!(evaluate(&"flag.value && ".repeat(600), &values()), None);
        let huge = format!("flag.value{}", " ".repeat(MAX_BYTES + 1));
        assert_eq!(evaluate(&huge, &values()), None);
    }
}
