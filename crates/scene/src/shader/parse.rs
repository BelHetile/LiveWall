use std::collections::HashSet;

use crate::Error;
use crate::shader::token::{Kind, Place, Token};
use crate::shader::types::Type;

const MAX_DEPTH: usize = 40;
const QUALIFIERS: &[&str] = &[
    "const",
    "static",
    "in",
    "out",
    "inout",
    "uniform",
    "varying",
    "attribute",
    "lowp",
    "mediump",
    "highp",
    "flat",
    "smooth",
    "noperspective",
    "centroid",
    "precise",
    "inline",
    "row_major",
    "column_major",
];

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Integer(i64),
    Number(f64),
    Bool(bool),
    Name(String),
    Unary(&'static str, Box<Node>),
    Binary(&'static str, Box<Node>, Box<Node>),
    Assign(Option<&'static str>, Box<Node>, Box<Node>),
    Step { up: bool, prefix: bool, target: Box<Node> },
    Choose(Box<Node>, Box<Node>, Box<Node>),
    Call(String, Vec<Node>),
    Construct(TypeName, Vec<Node>),
    Index(Box<Node>, Box<Node>),
    Member(Box<Node>, String),
    List(Vec<Node>),
    Comma(Vec<Node>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    pub expr: Expr,
    pub place: Place,
    height: usize,
}

impl Node {
    fn new(expr: Expr, place: Place) -> Result<Self, Error> {
        let tallest = |nodes: &[Node]| nodes.iter().map(|node| node.height).max().unwrap_or(0);
        let height = 1 + match &expr {
            Expr::Unary(_, node) | Expr::Step { target: node, .. } | Expr::Member(node, _) => node.height,
            Expr::Binary(_, left, right) | Expr::Assign(_, left, right) | Expr::Index(left, right) => {
                left.height.max(right.height)
            }
            Expr::Choose(test, left, right) => test.height.max(left.height).max(right.height),
            Expr::Construct(kind, nodes) => {
                tallest(nodes).max(kind.sizes.iter().flatten().map(|node| node.height).max().unwrap_or(0))
            }
            Expr::Call(_, nodes) | Expr::List(nodes) | Expr::Comma(nodes) => tallest(nodes),
            _ => 0,
        };
        if height > MAX_DEPTH {
            return Err(place.error("the expression is too deeply nested"));
        }
        return Ok(Self { expr, place, height });
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeName {
    pub name: String,
    pub sizes: Vec<Option<Node>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Variable {
    pub name: String,
    pub kind: TypeName,
    pub value: Option<Node>,
    pub place: Place,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Statement {
    Declare(Vec<Variable>),
    Express(Node),
    If(Node, Vec<Statement>, Vec<Statement>),
    For { first: Vec<Statement>, condition: Option<Node>, step: Option<Node>, body: Vec<Statement> },
    Until { condition: Node, body: Vec<Statement> },
    Switch(Node, Vec<Case>),
    Return(Option<Node>, Place),
    Break,
    Continue,
    Discard,
    Block(Vec<Statement>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Case {
    pub labels: Vec<Option<Node>>,
    pub body: Vec<Statement>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Parameter {
    pub name: String,
    pub kind: TypeName,
    pub writes: bool,
    pub reads: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    pub name: String,
    pub result: TypeName,
    pub parameters: Vec<Parameter>,
    pub body: Vec<Statement>,
    pub place: Place,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Storage {
    Uniform,
    Varying,
    Attribute,
    Global,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Structure {
    pub name: String,
    pub fields: Vec<Variable>,
}

#[derive(Debug, Default)]
pub struct Unit {
    pub variables: Vec<(Storage, Variable)>,
    pub functions: Vec<Function>,
    pub structures: Vec<Structure>,
}

struct Parser {
    tokens: Vec<Token>,
    at: usize,
    depth: usize,
    structures: HashSet<String>,
    end: Place,
}

pub fn run(tokens: Vec<Token>) -> Result<Unit, Error> {
    let end = tokens.last().map_or_else(|| Place { file: "shader".into(), line: 0 }, |token| token.place.clone());
    let mut parser = Parser { tokens, at: 0, depth: 0, structures: HashSet::new(), end };
    let mut unit = Unit::default();
    while parser.at < parser.tokens.len() {
        parser.top(&mut unit)?;
    }
    return Ok(unit);
}

impl Parser {
    fn peek(&self, ahead: usize) -> Option<&Token> {
        return self.tokens.get(self.at + ahead);
    }

    fn place(&self) -> Place {
        return self.peek(0).map_or_else(|| self.end.clone(), |token| token.place.clone());
    }

    fn sees(&self, symbol: &str) -> bool {
        return self.peek(0).is_some_and(|token| token.is(symbol));
    }

    fn sees_word(&self, word: &str) -> bool {
        return self.peek(0).and_then(Token::word) == Some(word);
    }

    fn accept(&mut self, symbol: &str) -> bool {
        let found = self.sees(symbol);
        self.at += usize::from(found);
        return found;
    }

    fn accept_word(&mut self, word: &str) -> bool {
        let found = self.sees_word(word);
        self.at += usize::from(found);
        return found;
    }

    fn expect(&mut self, symbol: &str) -> Result<(), Error> {
        if self.accept(symbol) {
            return Ok(());
        }
        let found = self.peek(0).map_or_else(|| "the end of the file".to_string(), |token| format!("“{}”", token.kind));
        return Err(self.place().error(&format!("expected “{symbol}”, found {found}")));
    }

    fn word(&mut self) -> Result<String, Error> {
        let word = self.peek(0).and_then(Token::word).map(str::to_string);
        self.at += usize::from(word.is_some());
        return word.ok_or_else(|| self.place().error("expected a name"));
    }

    fn is_type(&self, ahead: usize) -> bool {
        return self
            .peek(ahead)
            .and_then(Token::word)
            .is_some_and(|word| Type::named(word).is_some() || self.structures.contains(word));
    }

    fn starts_declaration(&self) -> bool {
        let mut ahead = 0;
        while self.peek(ahead).and_then(Token::word).is_some_and(|word| QUALIFIERS.contains(&word)) {
            ahead += 1;
        }
        if ahead > 0 {
            return true;
        }
        return self.is_type(0) && self.peek(1).is_some_and(|next| next.word().is_some() || next.is("["));
    }

    fn qualifiers(&mut self) -> Vec<String> {
        let mut found = Vec::new();
        while let Some(word) = self.peek(0).and_then(Token::word).filter(|word| QUALIFIERS.contains(word)) {
            found.push(word.to_string());
            self.at += 1;
        }
        return found;
    }

    fn sizes(&mut self) -> Result<Vec<Option<Node>>, Error> {
        let mut sizes = Vec::new();
        while self.accept("[") {
            if sizes.len() >= MAX_DEPTH {
                return Err(self.place().error("the array has too many dimensions"));
            }
            sizes.push(if self.sees("]") { None } else { Some(self.expression()?) });
            self.expect("]")?;
        }
        return Ok(sizes);
    }

    fn type_name(&mut self) -> Result<TypeName, Error> {
        if !self.is_type(0) {
            let found = self.peek(0).map(|token| token.kind.to_string()).unwrap_or_default();
            return Err(self.place().error(&format!("“{found}” is not a type")));
        }
        let name = self.word()?;
        return Ok(TypeName { name, sizes: self.sizes()? });
    }

    fn top(&mut self, unit: &mut Unit) -> Result<(), Error> {
        if self.accept(";") {
            return Ok(());
        }
        if self.accept_word("precision") {
            while !self.accept(";") {
                if self.peek(0).is_none() {
                    return Err(self.place().error("unfinished declaration"));
                }
                self.at += 1;
            }
            return Ok(());
        }
        if self.sees_word("layout") && self.peek(1).is_some_and(|next| next.is("(")) {
            while !self.accept(")") {
                if self.peek(0).is_none() {
                    return Err(self.place().error("unfinished declaration"));
                }
                self.at += 1;
            }
        }
        if self.sees_word("struct") {
            return self.structure(unit);
        }
        let qualifiers = self.qualifiers();
        let has = |word: &str| qualifiers.iter().any(|found| found == word);
        let storage = if has("uniform") {
            Storage::Uniform
        } else if has("varying") {
            Storage::Varying
        } else if has("attribute") {
            Storage::Attribute
        } else {
            Storage::Global
        };
        let place = self.place();
        let kind = self.type_name()?;
        if storage == Storage::Global && self.peek(1).is_some_and(|next| next.is("(")) {
            return self.function(kind, place, unit);
        }
        let list = self.variables(&kind)?;
        self.expect(";")?;
        unit.variables.extend(list.into_iter().map(|variable| (storage, variable)));
        return Ok(());
    }

    fn structure(&mut self, unit: &mut Unit) -> Result<(), Error> {
        self.at += 1;
        let name = self.word()?;
        self.structures.insert(name.clone());
        self.expect("{")?;
        let mut fields = Vec::new();
        while !self.accept("}") {
            self.qualifiers();
            let kind = self.type_name()?;
            fields.extend(self.variables(&kind)?);
            self.expect(";")?;
        }
        unit.structures.push(Structure { name, fields });
        self.accept(";");
        return Ok(());
    }

    fn function(&mut self, result: TypeName, place: Place, unit: &mut Unit) -> Result<(), Error> {
        let name = self.word()?;
        self.expect("(")?;
        let mut parameters = Vec::new();
        while !self.accept(")") {
            if self.sees_word("void") && self.peek(1).is_some_and(|next| next.is(")")) {
                self.at += 1;
                continue;
            }
            let qualifiers = self.qualifiers();
            let has = |word: &str| qualifiers.iter().any(|found| found == word);
            let mut kind = self.type_name()?;
            let named = self.peek(0).is_some_and(|token| token.word().is_some());
            let name = if named { self.word()? } else { format!("unused{}", parameters.len()) };
            kind.sizes.extend(self.sizes()?);
            parameters.push(Parameter {
                name,
                kind,
                writes: has("out") || has("inout"),
                reads: !has("out") || has("in") || has("inout"),
            });
            if !self.sees(")") {
                self.expect(",")?;
            }
        }
        if self.accept(";") {
            return Ok(());
        }
        self.expect("{")?;
        let body = self.block()?;
        unit.functions.push(Function { name, result, parameters, body, place });
        return Ok(());
    }

    fn variables(&mut self, kind: &TypeName) -> Result<Vec<Variable>, Error> {
        let mut list = Vec::new();
        loop {
            let place = self.place();
            let name = self.word()?;
            let mut kind = kind.clone();
            let sizes = self.sizes()?;
            kind.sizes.splice(0..0, sizes);
            let value = if self.accept("=") { Some(self.initializer()?) } else { None };
            list.push(Variable { name, kind, value, place });
            if !self.accept(",") {
                return Ok(list);
            }
        }
    }

    fn initializer(&mut self) -> Result<Node, Error> {
        return self.deeper(Self::initializer_inner);
    }

    fn initializer_inner(&mut self) -> Result<Node, Error> {
        let place = self.place();
        if !self.accept("{") {
            return self.assignment();
        }
        let mut items = Vec::new();
        while !self.accept("}") {
            items.push(self.initializer()?);
            if !self.sees("}") {
                self.expect(",")?;
            }
        }
        return Node::new(Expr::List(items), place);
    }

    fn block(&mut self) -> Result<Vec<Statement>, Error> {
        let mut statements = Vec::new();
        while !self.accept("}") {
            if self.peek(0).is_none() {
                return Err(self.place().error("a block is not closed"));
            }
            statements.extend(self.statement()?);
        }
        return Ok(statements);
    }

    fn body(&mut self) -> Result<Vec<Statement>, Error> {
        return match self.statement()? {
            Some(Statement::Block(statements)) => Ok(statements),
            other => Ok(other.into_iter().collect()),
        };
    }

    fn deeper<T>(&mut self, work: impl FnOnce(&mut Self) -> Result<T, Error>) -> Result<T, Error> {
        if self.depth >= MAX_DEPTH {
            return Err(self.place().error("the code is nested too deeply"));
        }
        self.depth += 1;
        let result = work(self);
        self.depth -= 1;
        return result;
    }

    fn statement(&mut self) -> Result<Option<Statement>, Error> {
        return self.deeper(Self::statement_inner);
    }

    fn statement_inner(&mut self) -> Result<Option<Statement>, Error> {
        let place = self.place();
        if self.accept(";") {
            return Ok(None);
        }
        if self.accept("{") {
            return Ok(Some(Statement::Block(self.block()?)));
        }
        let word = self.peek(0).and_then(Token::word).unwrap_or_default().to_string();
        match word.as_str() {
            "if" => {
                self.at += 1;
                let condition = self.condition()?;
                let then = self.body()?;
                let other = if self.accept_word("else") { self.body()? } else { Vec::new() };
                return Ok(Some(Statement::If(condition, then, other)));
            }
            "for" => {
                self.at += 1;
                return self.for_loop().map(Some);
            }
            "while" => {
                self.at += 1;
                let condition = self.condition()?;
                let body = self.body()?;
                return Ok(Some(Statement::For { first: Vec::new(), condition: Some(condition), step: None, body }));
            }
            "do" => {
                self.at += 1;
                let body = self.body()?;
                if !self.accept_word("while") {
                    return Err(self.place().error("“do” without “while”"));
                }
                let condition = self.condition()?;
                self.expect(";")?;
                return Ok(Some(Statement::Until { condition, body }));
            }
            "switch" => {
                self.at += 1;
                return self.switch().map(Some);
            }
            "return" => {
                self.at += 1;
                let value = if self.sees(";") { None } else { Some(self.expression()?) };
                self.expect(";")?;
                return Ok(Some(Statement::Return(value, place)));
            }
            "break" | "continue" | "discard" => {
                self.at += 1;
                self.expect(";")?;
                return Ok(Some(match word.as_str() {
                    "break" => Statement::Break,
                    "continue" => Statement::Continue,
                    _ => Statement::Discard,
                }));
            }
            _ => {}
        }
        let statement = self.simple()?;
        self.expect(";")?;
        return Ok(Some(statement));
    }

    fn simple(&mut self) -> Result<Statement, Error> {
        if self.starts_declaration() {
            self.qualifiers();
            let kind = self.type_name()?;
            return Ok(Statement::Declare(self.variables(&kind)?));
        }
        return Ok(Statement::Express(self.expression()?));
    }

    fn condition(&mut self) -> Result<Node, Error> {
        self.expect("(")?;
        let condition = self.expression()?;
        self.expect(")")?;
        return Ok(condition);
    }

    fn for_loop(&mut self) -> Result<Statement, Error> {
        self.expect("(")?;
        let mut first = Vec::new();
        if !self.sees(";") {
            first.push(self.simple()?);
        }
        self.expect(";")?;
        let condition = if self.sees(";") { None } else { Some(self.expression()?) };
        self.expect(";")?;
        let step = if self.sees(")") { None } else { Some(self.expression()?) };
        self.expect(")")?;
        return Ok(Statement::For { first, condition, step, body: self.body()? });
    }

    fn switch(&mut self) -> Result<Statement, Error> {
        let value = self.condition()?;
        self.expect("{")?;
        let mut cases: Vec<Case> = Vec::new();
        while !self.accept("}") {
            let mut labels = Vec::new();
            loop {
                if self.accept_word("case") {
                    labels.push(Some(self.expression()?));
                } else if self.accept_word("default") {
                    labels.push(None);
                } else {
                    break;
                }
                self.expect(":")?;
            }
            if labels.is_empty() {
                return Err(self.place().error("expected “case”"));
            }
            let mut body = Vec::new();
            while !self.sees_word("case") && !self.sees_word("default") && !self.sees("}") {
                if self.peek(0).is_none() {
                    return Err(self.place().error("a block is not closed"));
                }
                body.extend(self.statement()?);
            }
            cases.push(Case { labels, body });
        }
        return Ok(Statement::Switch(value, cases));
    }

    fn expression(&mut self) -> Result<Node, Error> {
        let place = self.place();
        let first = self.assignment()?;
        if !self.sees(",") {
            return Ok(first);
        }
        let mut items = vec![first];
        while self.accept(",") {
            items.push(self.assignment()?);
        }
        return Node::new(Expr::Comma(items), place);
    }

    fn assignment(&mut self) -> Result<Node, Error> {
        return self.deeper(|parser| {
            let place = parser.place();
            let target = parser.choice()?;
            let Some(Kind::Symbol(symbol)) = parser.peek(0).map(|token| token.kind.clone()) else {
                return Ok(target);
            };
            let operator = match symbol {
                "=" => None,
                "+=" => Some("+"),
                "-=" => Some("-"),
                "*=" => Some("*"),
                "/=" => Some("/"),
                "%=" => Some("%"),
                "&=" => Some("&"),
                "|=" => Some("|"),
                "^=" => Some("^"),
                "<<=" => Some("<<"),
                ">>=" => Some(">>"),
                _ => return Ok(target),
            };
            parser.at += 1;
            let value = parser.assignment()?;
            return Node::new(Expr::Assign(operator, Box::new(target), Box::new(value)), place);
        });
    }

    fn choice(&mut self) -> Result<Node, Error> {
        let place = self.place();
        let condition = self.binary(0)?;
        if !self.accept("?") {
            return Ok(condition);
        }
        let then = self.assignment()?;
        self.expect(":")?;
        let other = self.assignment()?;
        return Node::new(Expr::Choose(Box::new(condition), Box::new(then), Box::new(other)), place);
    }

    fn operator(&self) -> Option<(&'static str, u8)> {
        let Kind::Symbol(symbol) = self.peek(0)?.kind else {
            return None;
        };
        let strength = match symbol {
            "||" => 1,
            "^^" => 2,
            "&&" => 3,
            "|" => 4,
            "^" => 5,
            "&" => 6,
            "==" | "!=" => 7,
            "<" | ">" | "<=" | ">=" => 8,
            "<<" | ">>" => 9,
            "+" | "-" => 10,
            "*" | "/" | "%" => 11,
            _ => return None,
        };
        return Some((symbol, strength));
    }

    fn binary(&mut self, minimum: u8) -> Result<Node, Error> {
        let mut left = self.unary()?;
        while let Some((symbol, strength)) = self.operator().filter(|(_, strength)| *strength > minimum) {
            let place = self.place();
            self.at += 1;
            let right = self.binary(strength)?;
            left = Node::new(Expr::Binary(symbol, Box::new(left), Box::new(right)), place)?;
        }
        return Ok(left);
    }

    fn unary(&mut self) -> Result<Node, Error> {
        return self.deeper(|parser| {
            let place = parser.place();
            for symbol in ["-", "+", "!", "~"] {
                if parser.accept(symbol) {
                    let value = parser.unary()?;
                    return Node::new(Expr::Unary(symbol, Box::new(value)), place);
                }
            }
            for (symbol, up) in [("++", true), ("--", false)] {
                if parser.accept(symbol) {
                    let target = Box::new(parser.unary()?);
                    return Node::new(Expr::Step { up, prefix: true, target }, place);
                }
            }
            let cast = parser.sees("(") && parser.is_type(1) && parser.peek(2).is_some_and(|next| next.is(")"));
            if cast {
                parser.at += 1;
                let kind = parser.type_name()?;
                parser.expect(")")?;
                let value = parser.unary()?;
                return Node::new(Expr::Construct(kind, vec![value]), place);
            }
            return parser.postfix();
        });
    }

    fn arguments(&mut self) -> Result<Vec<Node>, Error> {
        self.expect("(")?;
        let mut list = Vec::new();
        while !self.accept(")") {
            if self.sees_word("void") && self.peek(1).is_some_and(|next| next.is(")")) {
                self.at += 1;
                continue;
            }
            list.push(self.assignment()?);
            if !self.sees(")") {
                self.expect(",")?;
            }
        }
        return Ok(list);
    }

    fn primary(&mut self) -> Result<Node, Error> {
        let place = self.place();
        if self.accept("(") {
            let inner = self.expression()?;
            self.expect(")")?;
            return Ok(inner);
        }
        if self.is_type(0) {
            let kind = self.type_name()?;
            let arguments = self.arguments()?;
            return Node::new(Expr::Construct(kind, arguments), place);
        }
        let Some(token) = self.peek(0).cloned() else {
            return Err(place.error("the expression is not finished"));
        };
        self.at += 1;
        let expr = match token.kind {
            Kind::Integer(value) => Expr::Integer(value),
            Kind::Number(value) => Expr::Number(value),
            Kind::Word(word) if word == "true" || word == "false" => Expr::Bool(word == "true"),
            Kind::Word(word) if self.sees("(") => Expr::Call(word, self.arguments()?),
            Kind::Word(word) => Expr::Name(word),
            Kind::Symbol(symbol) => return Err(place.error(&format!("unexpected “{symbol}”"))),
        };
        return Node::new(expr, place);
    }

    fn postfix(&mut self) -> Result<Node, Error> {
        let mut value = self.primary()?;
        loop {
            let place = self.place();
            let expr = if self.accept(".") {
                Expr::Member(Box::new(value), self.word()?)
            } else if self.accept("[") {
                let index = self.expression()?;
                self.expect("]")?;
                Expr::Index(Box::new(value), Box::new(index))
            } else if self.accept("++") {
                Expr::Step { up: true, prefix: false, target: Box::new(value) }
            } else if self.accept("--") {
                Expr::Step { up: false, prefix: false, target: Box::new(value) }
            } else {
                return Ok(value);
            };
            value = Node::new(expr, place)?;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::shader::preprocess;

    fn unit(source: &str) -> Result<Unit, Error> {
        return run(preprocess::run("test.frag", source, &BTreeMap::new(), &|_| None).expect("tokens"));
    }

    fn value(source: &str) -> Expr {
        let unit = unit(&format!("void main() {{ x = {source}; }}")).expect("unit");
        let Statement::Express(Node { expr: Expr::Assign(None, _, value), .. }) = &unit.functions[0].body[0] else {
            panic!("an assignment was expected");
        };
        return value.expr.clone();
    }

    #[test]
    fn declarations_keep_their_storage() {
        let source = "uniform float g_Time;\nvarying vec4 v_A, v_B;\nattribute vec3 a_P;\nconst float PI = 3.0;\n";
        let unit = unit(source).expect("unit");
        let names: Vec<(Storage, &str)> =
            unit.variables.iter().map(|(storage, variable)| (*storage, variable.name.as_str())).collect();
        assert_eq!(
            names,
            [
                (Storage::Uniform, "g_Time"),
                (Storage::Varying, "v_A"),
                (Storage::Varying, "v_B"),
                (Storage::Attribute, "a_P"),
                (Storage::Global, "PI"),
            ]
        );
    }

    #[test]
    fn functions_list_directions_of_their_parameters() {
        let unit =
            unit("vec2 turn(in vec2 p, inout float a, out vec3 b[2]) { return p; }\nvoid main(void) {}").expect("unit");
        let flags: Vec<(bool, bool)> =
            unit.functions[0].parameters.iter().map(|parameter| (parameter.reads, parameter.writes)).collect();
        assert_eq!(flags, [(true, false), (true, true), (false, true)]);
        assert_eq!(unit.functions[0].parameters[2].kind.sizes.len(), 1);
        assert!(unit.functions[1].parameters.is_empty());
    }

    #[test]
    fn a_flat_chain_has_a_bounded_expression_height() {
        let place = Place { file: "arithmetic".into(), line: 1 };
        let number = || Node::new(Expr::Integer(1), place.clone()).unwrap();
        let mut sum = number();
        for _ in 1..MAX_DEPTH {
            sum = Node::new(Expr::Binary("+", Box::new(sum), Box::new(number())), place.clone()).unwrap();
        }
        assert!(Node::new(Expr::Member(Box::new(sum), "x".into()), place).is_err());
    }

    #[test]
    fn operators_bind_like_in_c() {
        let Expr::Binary("+", _, right) = value("a + b * c") else { panic!("sum expected") };
        assert!(matches!(right.expr, Expr::Binary("*", ..)));
        let Expr::Binary("-", left, _) = value("a - b - c") else { panic!("difference expected") };
        assert!(matches!(left.expr, Expr::Binary("-", ..)));
        assert!(matches!(value("a < b ? c : d"), Expr::Choose(..)));
        assert!(matches!(value("(float)a"), Expr::Construct(..)));
        assert!(matches!(value("(a)"), Expr::Name(_)));
        assert!(matches!(value("-a.xy"), Expr::Unary("-", _)));
    }

    #[test]
    fn loops_and_branches_nest() {
        let source = "void main() { for (int i = 0, j = 1; i < 4; i++, j++) if (i == j) continue; else { break; } \
                      while (true) { discard; } do { ; } while (false); switch (1) { case 0: case 1: break; default: } }";
        let unit = unit(source).expect("unit");
        assert_eq!(unit.functions[0].body.len(), 4);
        assert!(matches!(&unit.functions[0].body[3], Statement::Switch(_, cases) if cases[0].labels.len() == 2));
    }

    #[test]
    fn mistakes_name_the_line() {
        let error = unit("void main() {\n float a = ;\n}").expect_err("broken");
        assert!(error.to_string().contains("test.frag:2"), "{error}");
        assert!(unit("void main() {").is_err());
        assert!(unit(&format!("void main() {{ x = {}1; }}", "(".repeat(5000))).is_err());
    }
}
