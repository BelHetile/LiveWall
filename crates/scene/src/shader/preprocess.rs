use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;

use crate::Error;
use crate::shader::token::{self, Kind, Place, Token};

const MAX_INCLUDES: usize = 16;
const MAX_NESTING: usize = 64;
pub(super) const MAX_TOKENS: usize = 1 << 17;
const SOURCE_BUDGET: usize = 4 << 20;

pub type Include<'a> = &'a dyn Fn(&str) -> Option<String>;

struct Macro {
    parameters: Option<Vec<String>>,
    body: Vec<Token>,
}

struct Branch {
    outer: bool,
    live: bool,
    taken: bool,
}

struct Preprocessor<'a> {
    include: Include<'a>,
    included: HashSet<String>,
    macros: HashMap<String, Macro>,
    bytes_left: usize,
    pending: Vec<Token>,
    output: Vec<Token>,
}

pub fn run(
    name: &str,
    source: &str,
    defines: &BTreeMap<String, i64>,
    include: Include<'_>,
) -> Result<Vec<Token>, Error> {
    let origin = Place { file: Rc::from(name), line: 0 };
    let define = |(name, value): (&String, &i64)| {
        return (name.clone(), Macro { parameters: None, body: vec![Token::new(Kind::Integer(*value), &origin)] });
    };
    let mut state = Preprocessor {
        include,
        included: HashSet::new(),
        macros: defines.iter().map(define).collect(),
        bytes_left: SOURCE_BUDGET,
        pending: Vec::new(),
        output: Vec::new(),
    };
    state.file(name, source, 0)?;
    state.flush()?;
    return Ok(state.output);
}

impl Preprocessor<'_> {
    fn file(&mut self, name: &str, source: &str, depth: usize) -> Result<(), Error> {
        self.bytes_left = self
            .bytes_left
            .checked_sub(source.len())
            .ok_or_else(|| Error::Shader("the shader and its includes exceed 4 MiB".into()))?;
        let file: Rc<str> = Rc::from(name);
        let mut branches: Vec<Branch> = Vec::new();
        for (line, text) in logical_lines(&without_comments(source)) {
            let place = Place { file: Rc::clone(&file), line };
            let live = branches.last().is_none_or(|branch| branch.live);
            let Some(directive) = text.trim_start().strip_prefix('#') else {
                if live {
                    let scanned = token::scan(&text, &place)?;
                    if scanned.len() > MAX_TOKENS.saturating_sub(self.pending.len() + self.output.len()) {
                        return Err(place.error("the shader contains too many tokens"));
                    }
                    self.pending.extend(scanned);
                }
                continue;
            };
            let (word, rest) = split_word(directive);
            match word {
                "if" | "ifdef" | "ifndef" => {
                    if branches.len() >= MAX_NESTING {
                        return Err(place.error("the directives are nested too deeply"));
                    }
                    let holds = live && self.holds(word, rest, &place)?;
                    branches.push(Branch { outer: live, live: holds, taken: holds });
                }
                "elif" | "else" => {
                    let open = branches.last_mut().ok_or_else(|| place.error("#else without #if"))?;
                    let holds = open.outer && !open.taken && (word == "else" || self.holds("if", rest, &place)?);
                    open.live = holds;
                    open.taken |= holds;
                }
                "endif" => {
                    branches.pop();
                }
                _ if live => self.directive(word, rest, &place, depth)?,
                _ => {}
            }
        }
        return Ok(());
    }

    fn directive(&mut self, word: &str, rest: &str, place: &Place, depth: usize) -> Result<(), Error> {
        self.flush()?;
        match word {
            "define" => self.define(rest, place)?,
            "undef" => {
                self.macros.remove(rest.trim());
            }
            "include" | "require" => {
                let name = rest.trim().trim_matches(['"', '<', '>']);
                if depth >= MAX_INCLUDES {
                    return Err(place.error("includes are nested too deeply"));
                }
                if self.included.insert(name.to_string()) {
                    let source = (self.include)(name).ok_or_else(|| place.error(&format!("“{name}” is missing")))?;
                    self.file(name, &source, depth + 1)?;
                }
            }
            "error" => return Err(place.error(rest.trim())),
            _ => {}
        }
        return Ok(());
    }

    fn define(&mut self, rest: &str, place: &Place) -> Result<(), Error> {
        let (name, tail) = split_word(rest);
        if name.len() > token::MAX_WORD {
            return Err(place.error("the macro name is too long"));
        }
        let (parameters, body) = match tail.strip_prefix('(').and_then(|tail| tail.split_once(')')) {
            Some((list, body)) => {
                let names = list.split(',').map(str::trim).filter(|name| !name.is_empty()).map(str::to_string);
                (Some(names.collect()), body)
            }
            None => (None, tail),
        };
        self.macros.insert(name.to_string(), Macro { parameters, body: token::scan(body, place)? });
        return Ok(());
    }

    fn flush(&mut self) -> Result<(), Error> {
        let pending = std::mem::take(&mut self.pending);
        let expanded = expand(pending, &self.macros, 0)?;
        if expanded.len() > MAX_TOKENS.saturating_sub(self.output.len()) {
            return Err(Error::Shader("the shader contains too many tokens".into()));
        }
        self.output.extend(expanded);
        return Ok(());
    }

    fn holds(&self, word: &str, rest: &str, place: &Place) -> Result<bool, Error> {
        return match word {
            "ifdef" => Ok(self.macros.contains_key(split_word(rest).0)),
            "ifndef" => Ok(!self.macros.contains_key(split_word(rest).0)),
            _ => Ok(self.condition(rest, place)? != 0),
        };
    }

    fn condition(&self, text: &str, place: &Place) -> Result<i64, Error> {
        let mut tokens = Vec::new();
        let mut input = token::scan(text, place)?.into_iter().peekable();
        while let Some(token) = input.next() {
            if token.word() != Some("defined") {
                tokens.push(token);
                continue;
            }
            let wrapped = input.next_if(|next| next.is("(")).is_some();
            let name = input.next();
            let known = name.as_ref().and_then(Token::word).is_some_and(|word| self.macros.contains_key(word));
            if wrapped {
                let _ = input.next_if(|next| next.is(")"));
            }
            tokens.push(Token::new(Kind::Integer(i64::from(known)), place));
        }
        let tokens = expand(tokens, &self.macros, 0)?;
        return Condition { tokens: &tokens, at: 0, place }.binary(0, 0);
    }
}

struct Condition<'a> {
    tokens: &'a [Token],
    at: usize,
    place: &'a Place,
}

impl Condition<'_> {
    fn operator(&self) -> Option<(&'static str, u8)> {
        let Kind::Symbol(symbol) = self.tokens.get(self.at)?.kind else {
            return None;
        };
        let strength = match symbol {
            "||" => 1,
            "&&" => 2,
            "|" => 3,
            "^" => 4,
            "&" => 5,
            "==" | "!=" => 6,
            "<" | ">" | "<=" | ">=" => 7,
            "<<" | ">>" => 8,
            "+" | "-" => 9,
            "*" | "/" | "%" => 10,
            _ => return None,
        };
        return Some((symbol, strength));
    }

    fn binary(&mut self, minimum: u8, depth: usize) -> Result<i64, Error> {
        let mut left = self.unary(depth)?;
        while let Some((symbol, strength)) = self.operator().filter(|(_, strength)| *strength > minimum) {
            self.at += 1;
            let right = self.binary(strength, depth + 1)?;
            left = combine(symbol, left, right);
        }
        return Ok(left);
    }

    #[allow(clippy::cast_possible_truncation)]
    fn unary(&mut self, depth: usize) -> Result<i64, Error> {
        if depth > MAX_NESTING {
            return Err(self.place.error("the condition is nested too deeply"));
        }
        let Some(token) = self.tokens.get(self.at) else {
            return Ok(0);
        };
        self.at += 1;
        return match &token.kind {
            Kind::Integer(value) => Ok(*value),
            Kind::Number(value) => Ok(*value as i64),
            Kind::Word(_) => Ok(0),
            Kind::Symbol("!") => Ok(i64::from(self.unary(depth + 1)? == 0)),
            Kind::Symbol("-") => Ok(self.unary(depth + 1)?.wrapping_neg()),
            Kind::Symbol("+") => self.unary(depth + 1),
            Kind::Symbol("~") => Ok(!self.unary(depth + 1)?),
            Kind::Symbol("(") => {
                let value = self.binary(0, depth + 1)?;
                self.at += usize::from(self.tokens.get(self.at).is_some_and(|token| token.is(")")));
                Ok(value)
            }
            Kind::Symbol(_) => Err(self.place.error("unreadable condition")),
        };
    }
}

fn combine(symbol: &str, left: i64, right: i64) -> i64 {
    let shift = u32::try_from(right).unwrap_or(u32::MAX);
    return match symbol {
        "||" => i64::from(left != 0 || right != 0),
        "&&" => i64::from(left != 0 && right != 0),
        "|" => left | right,
        "^" => left ^ right,
        "&" => left & right,
        "==" => i64::from(left == right),
        "!=" => i64::from(left != right),
        "<" => i64::from(left < right),
        ">" => i64::from(left > right),
        "<=" => i64::from(left <= right),
        ">=" => i64::from(left >= right),
        "<<" => left.checked_shl(shift).unwrap_or(0),
        ">>" => left.checked_shr(shift).unwrap_or(0),
        "+" => left.wrapping_add(right),
        "-" => left.wrapping_sub(right),
        "*" => left.wrapping_mul(right),
        "/" => left.checked_div(right).unwrap_or(0),
        _ => left.checked_rem(right).unwrap_or(0),
    };
}

fn expand(tokens: Vec<Token>, macros: &HashMap<String, Macro>, depth: usize) -> Result<Vec<Token>, Error> {
    let mut input = VecDeque::from(tokens);
    let mut output = Vec::with_capacity(input.len());
    while let Some(token) = input.pop_front() {
        if depth > MAX_NESTING || input.len() + output.len() > MAX_TOKENS {
            return Err(token.place.error("the macros expand to too much code"));
        }
        let word = token.word().filter(|word| !token.hidden.iter().any(|hidden| hidden.as_ref() == *word));
        let Some((name, found)) = word.and_then(|word| macros.get_key_value(word)) else {
            output.push(token);
            continue;
        };
        let body = match &found.parameters {
            None => found.body.clone(),
            Some(_) if !input.front().is_some_and(|next| next.is("(")) => {
                output.push(token);
                continue;
            }
            Some(parameters) => {
                let given = arguments(&mut input).ok_or_else(|| token.place.error("unfinished macro call"))?;
                let mut arguments = Vec::new();
                let mut budget = MAX_TOKENS;
                for argument in given {
                    let expanded = expand(argument, macros, depth + 1)?;
                    budget = budget
                        .checked_sub(expanded.len())
                        .ok_or_else(|| token.place.error("the macros expand to too much code"))?;
                    arguments.push(expanded);
                }
                substitute(&found.body, parameters, &arguments, &token.place)?
            }
        };
        let hidden_name: Rc<str> = Rc::from(name.as_str());
        for mut piece in paste(body)?.into_iter().rev() {
            piece.place = token.place.clone();
            if piece.hidden.len() + token.hidden.len() >= MAX_NESTING {
                return Err(token.place.error("the macros are nested too deeply"));
            }
            piece.hidden.extend(token.hidden.iter().cloned());
            piece.hidden.push(Rc::clone(&hidden_name));
            input.push_front(piece);
        }
    }
    return Ok(output);
}

fn arguments(input: &mut VecDeque<Token>) -> Option<Vec<Vec<Token>>> {
    input.pop_front();
    let mut depth = 0_usize;
    let mut complete = Vec::new();
    let mut current = Vec::new();
    while let Some(token) = input.pop_front() {
        match token.kind {
            Kind::Symbol(")") if depth == 0 => {
                complete.push(current);
                return Some(complete);
            }
            Kind::Symbol(",") if depth == 0 => {
                complete.push(std::mem::take(&mut current));
                continue;
            }
            Kind::Symbol("(" | "[") => depth += 1,
            Kind::Symbol(")" | "]") => depth = depth.saturating_sub(1),
            _ => {}
        }
        current.push(token);
    }
    return None;
}

fn substitute(body: &[Token], parameters: &[String], given: &[Vec<Token>], place: &Place) -> Result<Vec<Token>, Error> {
    let mut out = Vec::new();
    for token in body {
        match token.word().and_then(|word| parameters.iter().position(|parameter| parameter == word)) {
            Some(position) => {
                let fill = given.get(position).map_or(&[][..], Vec::as_slice);
                if fill.len() > MAX_TOKENS.saturating_sub(out.len()) {
                    return Err(place.error("the macros expand to too much code"));
                }
                out.extend_from_slice(fill);
            }
            None if out.len() < MAX_TOKENS => out.push(token.clone()),
            None => return Err(place.error("the macros expand to too much code")),
        }
    }
    return Ok(out);
}

fn paste(tokens: Vec<Token>) -> Result<Vec<Token>, Error> {
    if !tokens.iter().any(|token| token.is("##")) {
        return Ok(tokens);
    }
    let mut out: Vec<Token> = Vec::with_capacity(tokens.len());
    let mut input = tokens.into_iter();
    while let Some(token) = input.next() {
        if !token.is("##") {
            out.push(token);
            continue;
        }
        let (left, right) = (out.pop(), input.next());
        let joined: String = left.iter().chain(&right).map(|side| side.kind.to_string()).collect();
        out.extend(token::scan(&joined, &token.place)?);
    }
    return Ok(out);
}

fn split_word(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    let end = text.find(|letter: char| !letter.is_ascii_alphanumeric() && letter != '_').unwrap_or(text.len());
    return text.split_at(end);
}

fn without_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(start) = rest.find("//").into_iter().chain(rest.find("/*")).min() {
        out.push_str(&rest[..start]);
        let comment = &rest[start..];
        let length = if comment.starts_with("//") {
            comment.find('\n').unwrap_or(comment.len())
        } else {
            comment[2..].find("*/").map_or(comment.len(), |end| end + 4)
        };
        out.push(' ');
        out.extend(comment[..length].chars().filter(|letter| *letter == '\n'));
        rest = &comment[length..];
    }
    out.push_str(rest);
    return out;
}

fn logical_lines(source: &str) -> Vec<(usize, String)> {
    let mut lines = Vec::new();
    let mut open: Option<(usize, String)> = None;
    for (index, line) in source.lines().enumerate() {
        let (number, mut text) = open.take().unwrap_or((index + 1, String::new()));
        if let Some(head) = line.trim_end().strip_suffix('\\') {
            text.push_str(head);
            text.push(' ');
            open = Some((number, text));
        } else {
            text.push_str(line);
            lines.push((number, text));
        }
    }
    lines.extend(open);
    return lines;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn include(name: &str) -> Option<String> {
        return (name == "shared.h").then(|| "#define TWICE(x) ((x) * 2)\nfloat shared;\n".to_string());
    }

    fn output(source: &str, defines: &[(&str, i64)]) -> String {
        let defines = defines.iter().map(|(name, value)| ((*name).to_string(), *value)).collect();
        let tokens = run("test.frag", source, &defines, &include).expect("preprocess");
        return tokens.iter().map(|token| token.kind.to_string()).collect::<Vec<_>>().join(" ");
    }

    #[test]
    fn combos_choose_the_branch() {
        let source = "#if MASK == 1 && !PLAIN\nmask\n#elif MASK > 1\nmany\n#else\nnone\n#endif\nend";
        assert_eq!(output(source, &[("MASK", 1)]), "mask end");
        assert_eq!(output(source, &[("MASK", 2)]), "many end");
        assert_eq!(output(source, &[("MASK", 1), ("PLAIN", 1)]), "none end");
        assert_eq!(output(source, &[]), "none end");
    }

    #[test]
    fn nested_branches_stay_off_inside_a_skipped_one() {
        let source = "#ifdef A\n#if 1\na\n#else\nb\n#endif\n#else\nc\n#endif";
        assert_eq!(output(source, &[]), "c");
        assert_eq!(output(source, &[("A", 0)]), "a");
        assert_eq!(output("#if defined(A) && defined B\nboth\n#endif", &[("A", 1), ("B", 1)]), "both");
        assert_eq!(output("#ifndef A\nmissing\n#endif", &[]), "missing");
        assert_eq!(output("a\n#endif\nb", &[]), "a b");
    }

    #[test]
    fn conditions_follow_operator_strength() {
        assert_eq!(output("#if 1 + 2 * 3 == 7 && (4 - 1) % 2\nyes\n#endif", &[]), "yes");
        assert_eq!(output("#if 1 / 0\nyes\n#else\nno\n#endif", &[]), "no");
    }

    #[test]
    fn macros_expand_with_arguments_across_lines() {
        let source = "#define ADD(a, b) (a + b)\n#define ONE 1\nx = ADD(ONE,\n ADD(2, f(3, 4)));";
        assert_eq!(output(source, &[]), "x = ( 1 + ( 2 + f ( 3 , 4 ) ) ) ;");
        assert_eq!(output("#define F(n) name##n\nF(3)", &[]), "name3");
        assert_eq!(output("#define LOOP LOOP + 1\nLOOP", &[]), "LOOP + 1");
        assert_eq!(output("#define F(x) x\nfloat F;", &[]), "float F ;");
        assert_eq!(output("#define LONG a + \\\n b\nLONG", &[]), "a + b");
        assert_eq!(output("#define A 1\nA\n#undef A\nA", &[]), "1 A");
    }

    #[test]
    fn includes_are_read_once_and_share_macros() {
        let source = "#include \"shared.h\"\n#include \"shared.h\"\nTWICE(3)";
        assert_eq!(output(source, &[]), "float shared ; ( ( 3 ) * 2 )");
        let error = run("a.frag", "\n#include \"gone.h\"", &BTreeMap::new(), &include).expect_err("missing");
        assert!(error.to_string().contains("a.frag:2") && error.to_string().contains("gone.h"), "{error}");
    }

    #[test]
    fn comments_disappear_and_lines_stay_put() {
        let source = "a /* one\n two */ b // three\n// #if 1\nc";
        let tokens = run("test.frag", source, &BTreeMap::new(), &include).expect("preprocess");
        let lines: Vec<(String, usize)> =
            tokens.iter().map(|token| (token.kind.to_string(), token.place.line)).collect();
        assert_eq!(lines, [("a".to_string(), 1), ("b".to_string(), 2), ("c".to_string(), 4)]);
    }

    #[test]
    fn runaway_macros_are_stopped() {
        let mut source = "#define M0 x x x x x x x x\n".to_string();
        for level in 1..12 {
            let previous = format!("M{} ", level - 1).repeat(8);
            source.extend([format!("#define M{level} {previous}"), "\n".to_string()]);
        }
        source.push_str("M11");
        assert!(run("test.frag", &source, &BTreeMap::new(), &include).is_err());
    }
}
