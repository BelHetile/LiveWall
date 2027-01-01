use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use super::builtins::{binary_op, builtin};
use super::lex::Tok;
use super::{BOOL, FLOAT, INT, Kind, Res, Ty, cast, cost, unify};

#[derive(Clone)]
pub(super) struct Expr {
    pub(super) s: String,
    pub(super) ty: Ty,
    pub(super) cst: bool,
    elem: Option<(String, String)>,
}

impl Expr {
    pub(super) fn new(s: impl Into<String>, ty: Ty, cst: bool) -> Self {
        return Self {
            s: s.into(),
            ty,
            cst,
            elem: None,
        };
    }
}

struct Param {
    ty: Ty,
    out: bool,
}

pub(super) struct Sig {
    ret: Ty,
    params: Vec<Param>,
}

pub(super) struct Rewriter {
    pub(super) t: Vec<Tok>,
    pub(super) i: usize,
    pub(super) scopes: Vec<HashMap<String, (Ty, bool)>>,
    pub(super) funcs: HashMap<String, Vec<Sig>>,
    pub(super) structs: HashMap<String, Vec<(String, Ty)>>,
    pub(super) ret: Ty,
    pub(super) out: String,
    pub(super) inputs: HashSet<String>,
    pub(super) mutated: HashSet<String>,
    pub(super) input_copies: String,
}

fn is_qualifier(s: &str) -> bool {
    return matches!(
        s,
        "const"
            | "highp"
            | "mediump"
            | "lowp"
            | "static"
            | "precise"
            | "in"
            | "out"
            | "inout"
            | "uniform"
            | "buffer"
            | "readonly"
            | "flat"
            | "smooth"
            | "noperspective"
            | "centroid"
            | "invariant"
    );
}

impl Rewriter {
    fn peek(&self) -> Option<&Tok> {
        return self.t.get(self.i);
    }

    fn is(&self, p: &str) -> bool {
        return matches!(self.peek(), Some(Tok::P(x)) if *x == p);
    }

    fn is_id(&self, id: &str) -> bool {
        return matches!(self.peek(), Some(Tok::Id(x)) if x == id);
    }

    fn eat(&mut self, p: &str) -> bool {
        let hit = self.is(p);
        self.i += usize::from(hit);
        return hit;
    }

    fn eat_id(&mut self, id: &str) -> bool {
        let hit = self.is_id(id);
        self.i += usize::from(hit);
        return hit;
    }

    fn expect(&mut self, p: &str) -> Res<()> {
        if self.eat(p) {
            return Ok(());
        }
        let near: Vec<_> = self.t[self.i.saturating_sub(6)..self.t.len().min(self.i + 4)]
            .iter()
            .map(|t| match t {
                Tok::Id(s) | Tok::Num(s) | Tok::Dir(s) => return s.as_str(),
                Tok::P(p) => return p,
            })
            .collect();
        return Err(format!("expected `{p}` near `{}`", near.join(" ")));
    }

    fn ident(&mut self) -> Res<String> {
        match self.peek() {
            Some(Tok::Id(s)) => {
                let s = s.clone();
                self.i += 1;
                return Ok(s);
            }
            other => return Err(format!("expected identifier, found {other:?}")),
        }
    }

    fn type_of_name(&self, name: &str) -> Option<Ty> {
        if self.structs.contains_key(name) {
            return Some(Ty::Named(name.to_string()));
        }
        return Ty::parse(name);
    }

    fn declare(&mut self, name: &str, ty: Ty, cst: bool) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), (ty, cst));
        }
    }

    fn lookup(&self, name: &str) -> (Ty, bool) {
        return self
            .scopes
            .iter()
            .rev()
            .find_map(|s| s.get(name).cloned())
            .unwrap_or((Ty::Unknown, false));
    }

    fn raw_parens(&mut self) -> Res<String> {
        let mut s = String::new();
        let mut depth = 0;
        loop {
            let tok = self.peek().ok_or("unterminated group")?.clone();
            self.i += 1;
            match &tok {
                Tok::P(p) => {
                    depth += i32::from(*p == "(") - i32::from(*p == ")");
                    s.push_str(p);
                }
                Tok::Id(x) | Tok::Num(x) => {
                    s.push_str(x);
                    s.push(' ');
                }
                Tok::Dir(_) => {}
            }
            if depth == 0 {
                return Ok(s);
            }
        }
    }

    fn array_suffixes(&mut self, mut ty: Ty) -> Res<Ty> {
        while self.eat("[") {
            let size = if self.is("]") {
                None
            } else {
                Some(cast(self.ternary()?, &INT).s)
            };
            self.expect("]")?;
            ty = Ty::Array(Box::new(ty), size);
        }
        return Ok(ty);
    }

    pub(super) fn top_level(&mut self) -> Res<()> {
        if self.eat(";") {
            return Ok(());
        }
        if self.eat_id("precision") {
            while !self.eat(";") {
                self.i += 1;
                if self.i >= self.t.len() {
                    return Err("unterminated precision statement".into());
                }
            }
            return Ok(());
        }
        if self.is_id("struct") {
            return self.struct_decl();
        }
        let mut quals = String::new();
        if self.eat_id("layout") {
            quals = format!("layout{} ", self.raw_parens()?);
        }
        let start = self.i;
        while matches!(self.peek(), Some(Tok::Id(q)) if is_qualifier(q)) {
            self.i += 1;
        }
        if self.i > start && matches!(self.t.get(self.i + 1), Some(Tok::P("{"))) {
            for q in &self.t[start..self.i] {
                if let Tok::Id(q) = q {
                    let _ = write!(quals, "{q} ");
                }
            }
            let name = self.ident()?;
            self.expect("{")?;
            let mut body = String::new();
            while !self.eat("}") {
                let (member, ty) = self.member()?;
                let _ = writeln!(body, "    {}", decl_text(&member, &ty, true));
                self.declare(&member, ty, false);
            }
            self.expect(";")?;
            let _ = writeln!(self.out, "{quals}{name} {{\n{body}}};");
            return Ok(());
        }
        self.i = start;
        let is_function = {
            let mut j = start;
            while matches!(self.t.get(j), Some(Tok::Id(q)) if is_qualifier(q)) {
                j += 1;
            }
            matches!(self.t.get(j + 1), Some(Tok::Id(_)))
                && matches!(self.t.get(j + 2), Some(Tok::P("(")))
        };
        if is_function {
            return self.function();
        }
        let is_input = matches!(self.peek(), Some(Tok::Id(q)) if q == "in");
        let decl = self.declaration(true)?;
        self.expect(";")?;
        if is_input
            && let Some(name) = decl.rsplit(' ').next().map(ToString::to_string)
            && !name.contains('[')
        {
            if self.mutated.contains(&name) {
                let ty = self.lookup(&name).0.glsl();
                let _ = writeln!(self.out, "{quals}in {ty} _we_in_{name};\n{ty} {name};");
                let _ = writeln!(self.input_copies, "{name} = _we_in_{name};");
                return Ok(());
            }
            self.inputs.insert(name);
        }
        let _ = writeln!(self.out, "{quals}{decl};");
        return Ok(());
    }

    fn note_write(&mut self, lvalue: &str) {
        let root = lvalue.split(['.', '[']).next().unwrap_or("");
        let shadowed = self.scopes.iter().skip(1).any(|s| s.contains_key(root));
        if !shadowed && self.inputs.contains(root) {
            self.mutated.insert(root.to_string());
        }
    }

    fn member(&mut self) -> Res<(String, Ty)> {
        while matches!(self.peek(), Some(Tok::Id(q)) if is_qualifier(q)) {
            self.i += 1;
        }
        let tn = self.ident()?;
        let base = self
            .type_of_name(&tn)
            .ok_or_else(|| format!("unknown type `{tn}`"))?;
        let name = self.ident()?;
        let ty = self.array_suffixes(base)?;
        self.expect(";")?;
        return Ok((name, ty));
    }

    fn struct_decl(&mut self) -> Res<()> {
        self.i += 1;
        let name = self.ident()?;
        self.expect("{")?;
        let mut fields = Vec::new();
        let mut body = String::new();
        while !self.eat("}") {
            let (member, ty) = self.member()?;
            let _ = writeln!(body, "    {}", decl_text(&member, &ty, true));
            fields.push((member, ty));
        }
        self.expect(";")?;
        let _ = writeln!(self.out, "struct {name} {{\n{body}}};");
        self.structs.insert(name, fields);
        return Ok(());
    }

    fn function(&mut self) -> Res<()> {
        while matches!(self.peek(), Some(Tok::Id(q)) if is_qualifier(q)) {
            self.i += 1;
        }
        let tn = self.ident()?;
        let ret = self
            .type_of_name(&tn)
            .ok_or_else(|| format!("unknown return type `{tn}`"))?;
        let name = self.ident()?;
        self.expect("(")?;
        let mut params = Vec::new();
        let mut texts = Vec::new();
        let mut scope = HashMap::new();
        if self.is_id("void") {
            self.i += 1;
        }
        while !self.eat(")") {
            let mut quals = String::new();
            let mut out = false;
            while let Some(Tok::Id(q)) = self
                .peek()
                .filter(|t| matches!(t, Tok::Id(q) if is_qualifier(q)))
            {
                out |= matches!(q.as_str(), "out" | "inout");
                if matches!(q.as_str(), "in" | "out" | "inout") {
                    let _ = write!(quals, "{q} ");
                }
                self.i += 1;
            }
            let tn = self.ident()?;
            let base = self
                .type_of_name(&tn)
                .ok_or_else(|| format!("unknown parameter type `{tn}`"))?;
            let base = self.array_suffixes(base)?;
            let pname = match self.peek() {
                Some(Tok::Id(_)) => self.ident()?,
                _ => format!("_we_unused{}", params.len()),
            };
            let ty = self.array_suffixes(base)?;
            texts.push(format!("{quals}{}", decl_text(&pname, &ty, false)));
            scope.insert(pname, (ty.clone(), false));
            params.push(Param { ty, out });
            if !self.eat(",") && !self.is(")") {
                return self.expect(")");
            }
        }
        let head = format!("{} {name}({})", ret.glsl(), texts.join(", "));
        let is_main = name == "main";
        self.funcs.entry(name).or_default().push(Sig {
            ret: ret.clone(),
            params,
        });
        if self.eat(";") {
            let _ = writeln!(self.out, "{head};");
            return Ok(());
        }
        self.scopes.push(scope);
        self.ret = ret;
        let _ = write!(self.out, "{head} ");
        if is_main && !self.input_copies.is_empty() {
            let _ = write!(self.out, "{{\n{}", self.input_copies);
            self.block()?;
            self.out.push_str("}\n");
        } else {
            self.block()?;
        }
        self.scopes.pop();
        return Ok(());
    }

    fn block(&mut self) -> Res<()> {
        self.expect("{")?;
        self.out.push_str("{\n");
        self.scopes.push(HashMap::new());
        while !self.eat("}") {
            if self.i >= self.t.len() {
                return Err("unterminated block".into());
            }
            self.statement()?;
        }
        self.scopes.pop();
        self.out.push_str("}\n");
        return Ok(());
    }

    fn at_declaration(&self) -> bool {
        match (self.peek(), self.t.get(self.i + 1)) {
            (Some(Tok::Id(q)), _) if is_qualifier(q) => return true,
            (Some(Tok::Id(t)), Some(Tok::Id(_))) => return self.type_of_name(t).is_some(),
            (Some(Tok::Id(t)), Some(Tok::P("["))) => {
                let mut j = self.i + 1;
                while j < self.t.len() && self.t[j] != Tok::P("]") {
                    j += 1;
                }
                return self.type_of_name(t).is_some()
                    && matches!(self.t.get(j + 1), Some(Tok::Id(_)));
            }
            _ => return false,
        }
    }

    fn condition(&mut self) -> Res<String> {
        self.expect("(")?;
        let c = cast(self.expression()?, &BOOL);
        self.expect(")")?;
        return Ok(c.s);
    }

    fn statement(&mut self) -> Res<()> {
        if self.is("{") {
            return self.block();
        }
        if self.eat(";") {
            return Ok(());
        }
        let keyword = match self.peek() {
            Some(Tok::Id(k)) => k.clone(),
            _ => String::new(),
        };
        match keyword.as_str() {
            "if" => {
                self.i += 1;
                let c = self.condition()?;
                let _ = write!(self.out, "if ({c}) ");
                self.nested()?;
                if self.eat_id("else") {
                    self.out.push_str("else ");
                    self.nested()?;
                }
            }
            "while" => {
                self.i += 1;
                let c = self.condition()?;
                let _ = write!(self.out, "while ({c}) ");
                self.nested()?;
            }
            "do" => {
                self.i += 1;
                self.out.push_str("do ");
                self.nested()?;
                if !self.eat_id("while") {
                    return Err("expected `while` after `do` body".into());
                }
                let c = self.condition()?;
                self.expect(";")?;
                let _ = writeln!(self.out, "while ({c});");
            }
            "for" => {
                self.i += 1;
                self.expect("(")?;
                self.scopes.push(HashMap::new());
                let init = if self.is(";") {
                    String::new()
                } else if self.at_declaration() {
                    self.declaration(false)?
                } else {
                    self.expression()?.s
                };
                self.expect(";")?;
                let cond = if self.is(";") {
                    "true".to_string()
                } else {
                    cast(self.expression()?, &BOOL).s
                };
                self.expect(";")?;
                let step = if self.is(")") {
                    String::new()
                } else {
                    self.expression()?.s
                };
                self.expect(")")?;
                let _ = write!(self.out, "for ({init}; {cond}; {step}) ");
                self.nested()?;
                self.scopes.pop();
            }
            "switch" => {
                self.i += 1;
                self.expect("(")?;
                let e = cast(self.expression()?, &INT);
                self.expect(")")?;
                let _ = write!(self.out, "switch ({}) ", e.s);
                self.block()?;
            }
            "case" => {
                self.i += 1;
                let e = self.ternary()?;
                self.expect(":")?;
                let _ = writeln!(self.out, "case {}:", e.s);
            }
            "default" => {
                self.i += 1;
                self.expect(":")?;
                self.out.push_str("default:\n");
            }
            "return" => {
                self.i += 1;
                if self.eat(";") {
                    self.out.push_str("return;\n");
                } else {
                    let ret = self.ret.clone();
                    let e = cast(self.expression()?, &ret);
                    self.expect(";")?;
                    let _ = writeln!(self.out, "return {};", e.s);
                }
            }
            "break" | "continue" | "discard" => {
                self.i += 1;
                self.expect(";")?;
                let _ = writeln!(self.out, "{keyword};");
            }
            _ => {
                let s = if self.at_declaration() {
                    self.declaration(true)?
                } else {
                    self.expression()?.s
                };
                self.expect(";")?;
                let _ = writeln!(self.out, "{s};");
            }
        }
        return Ok(());
    }

    fn nested(&mut self) -> Res<()> {
        if self.is("{") {
            return self.block();
        }
        self.out.push_str("{\n");
        self.scopes.push(HashMap::new());
        self.statement()?;
        self.scopes.pop();
        self.out.push_str("}\n");
        return Ok(());
    }

    fn declaration(&mut self, split: bool) -> Res<String> {
        let mut quals = String::new();
        let mut is_const = false;
        while let Some(Tok::Id(q)) = self.peek() {
            if !is_qualifier(q) {
                break;
            }
            match q.as_str() {
                "const" => is_const = true,
                "static" | "precise" | "highp" | "mediump" | "lowp" | "invariant" => {}
                _ => {
                    let _ = write!(quals, "{q} ");
                }
            }
            self.i += 1;
        }
        let tn = self.ident()?;
        let base = self
            .type_of_name(&tn)
            .ok_or_else(|| format!("unknown type `{tn}`"))?;
        let base = self.array_suffixes(base)?;
        let mut parts: Vec<(String, Ty, Option<Expr>)> = Vec::new();
        loop {
            let name = self.ident()?;
            let mut ty = self.array_suffixes(base.clone())?;
            let mut init = None;
            if self.eat("=") {
                let e = if self.is("{") {
                    self.init_list(&mut ty)?
                } else {
                    self.assignment()?
                };
                if let (Ty::Array(_, size @ None), Ty::Array(_, Some(n))) = (&mut ty, &e.ty) {
                    *size = Some(n.clone());
                }
                init = Some(cast(e, &ty));
            }
            let cst = is_const && init.as_ref().is_some_and(|e| e.cst);
            self.declare(&name, ty.clone(), cst);
            parts.push((name, ty, init));
            if !self.eat(",") {
                break;
            }
        }
        if is_const && parts.iter().all(|p| p.2.as_ref().is_some_and(|e| e.cst)) {
            quals.insert_str(0, "const ");
        }
        let mut text = quals.clone();
        for (i, (name, ty, init)) in parts.iter().enumerate() {
            let full = decl_text(name, ty, false);
            if i == 0 {
                text.push_str(&full);
            } else if split {
                let _ = write!(text, ";\n{quals}{full}");
            } else {
                let bare = full.split_once(' ').map_or(full.as_str(), |x| x.1);
                let _ = write!(text, ", {bare}");
            }
            if let Some(e) = init {
                let _ = write!(text, " = {}", e.s);
            }
        }
        return Ok(text);
    }

    fn init_list(&mut self, ty: &mut Ty) -> Res<Expr> {
        self.expect("{")?;
        let mut items = Vec::new();
        while !self.eat("}") {
            let e = if self.is("{") {
                let mut inner = match ty {
                    Ty::Array(t, _) => (**t).clone(),
                    _ => Ty::Unknown,
                };
                self.init_list(&mut inner)?
            } else {
                self.assignment()?
            };
            items.push(e);
            if !self.eat(",") && !self.is("}") {
                self.expect("}")?;
            }
        }
        if let Ty::Array(_, size @ None) = ty {
            *size = Some(items.len().to_string());
        }
        return Ok(self.construct(ty, items));
    }

    fn expression(&mut self) -> Res<Expr> {
        let mut e = self.assignment()?;
        while self.eat(",") {
            let r = self.assignment()?;
            e = Expr::new(format!("{}, {}", e.s, r.s), r.ty, false);
        }
        return Ok(e);
    }

    fn assignment(&mut self) -> Res<Expr> {
        let lhs = self.ternary()?;
        let Some(&Tok::P(op)) = self.peek() else {
            return Ok(lhs);
        };
        if op == "=" {
            self.i += 1;
            self.note_write(&lhs.s);
            let rhs = cast(self.assignment()?, &lhs.ty);
            return Ok(Expr::new(format!("{} = {}", lhs.s, rhs.s), lhs.ty, false));
        }
        let Some(bin) = op
            .strip_suffix('=')
            .filter(|b| !b.is_empty() && !matches!(*b, "=" | "!" | "<" | ">"))
        else {
            return Ok(lhs);
        };
        self.i += 1;
        self.note_write(&lhs.s);
        let rhs = self.assignment()?;
        let direct = match (&lhs.ty, &rhs.ty) {
            (&Ty::Num(k1, n1), &Ty::Num(_, n2)) => {
                (k1 == Kind::Float && bin != "%" && (n1 > 1 || n2 == 1))
                    .then(|| cast(rhs.clone(), &Ty::Num(k1, n2.min(n1))))
            }
            _ => Some(rhs.clone()),
        };
        let ty = lhs.ty.clone();
        let s = if let Some(r) = direct {
            format!("{} {op} {}", lhs.s, r.s)
        } else {
            let value = cast(binary_op(bin, lhs.clone(), rhs), &ty);
            format!("{} = {}", lhs.s, value.s)
        };
        return Ok(Expr::new(s, ty, false));
    }

    fn ternary(&mut self) -> Res<Expr> {
        let c = self.binary(0)?;
        if !self.eat("?") {
            return Ok(c);
        }
        let mut a = self.assignment()?;
        self.expect(":")?;
        let mut b = self.assignment()?;
        if let Some((k, n)) = unify(&[&a.ty, &b.ty]) {
            a = cast(a, &Ty::Num(k, n));
            b = cast(b, &Ty::Num(k, n));
        }
        let c = cast(c, &BOOL);
        let cst = c.cst && a.cst && b.cst;
        return Ok(Expr::new(
            format!("({} ? {} : {})", c.s, a.s, b.s),
            a.ty,
            cst,
        ));
    }

    fn binary(&mut self, min: u8) -> Res<Expr> {
        let mut lhs = self.unary()?;
        while let Some(&Tok::P(op)) = self.peek() {
            let prec = match op {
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
                _ => break,
            };
            if prec <= min {
                break;
            }
            self.i += 1;
            let rhs = self.binary(prec)?;
            lhs = binary_op(op, lhs, rhs);
        }
        return Ok(lhs);
    }

    fn unary(&mut self) -> Res<Expr> {
        if let Some(&Tok::P(op @ ("+" | "-" | "!" | "~" | "++" | "--"))) = self.peek() {
            self.i += 1;
            let mut e = self.unary()?;
            match op {
                "+" => return Ok(e),
                "!" => e = cast(e, &BOOL),
                "-" => {
                    if let Ty::Num(Kind::Bool, n) = e.ty {
                        e = cast(e, &Ty::Num(Kind::Int, n));
                    }
                }
                _ => {}
            }
            let s = match op {
                "++" | "--" => format!("{op}{}", e.s),
                _ => format!("({op}{})", e.s),
            };
            return Ok(Expr::new(s, e.ty, e.cst && !matches!(op, "++" | "--")));
        }
        let e = self.primary()?;
        return self.postfix(e);
    }

    fn postfix(&mut self, mut e: Expr) -> Res<Expr> {
        loop {
            if self.eat("[") {
                let idx = cast(self.expression()?, &INT);
                self.expect("]")?;
                let cst = e.cst && idx.cst;
                e = match &e.ty {
                    Ty::Array(t, _) => {
                        let mut r = Expr::new(format!("{}[{}]", e.s, idx.s), (**t).clone(), cst);
                        r.elem = Some((e.s.clone(), idx.s));
                        r
                    }
                    &Ty::Num(k, n) if n > 1 => {
                        Expr::new(format!("{}[{}]", e.s, idx.s), Ty::Num(k, 1), cst)
                    }
                    Ty::Num(k, _) if e.elem.is_some() => {
                        let (arr, i) = e.elem.clone().unwrap_or_default();
                        Expr::new(format!("{arr}[({i} * 4 + {})]", idx.s), Ty::Num(*k, 1), cst)
                    }
                    &Ty::Mat(_, r) => {
                        Expr::new(format!("{}[{}]", e.s, idx.s), Ty::Num(Kind::Float, r), cst)
                    }
                    _ => Expr::new(format!("{}[{}]", e.s, idx.s), Ty::Unknown, false),
                };
            } else if self.eat(".") {
                let field = self.ident()?;
                if self.is("(") {
                    let args = self.raw_parens()?;
                    e = Expr::new(format!("{}.{field}{args}", e.s), INT, false);
                    continue;
                }
                e = match &e.ty {
                    Ty::Num(k, 1) => {
                        let n = field.len().min(4) as u8;
                        cast(Expr::new(e.s.clone(), e.ty.clone(), e.cst), &Ty::Num(*k, n))
                    }
                    Ty::Num(k, _) => {
                        let ty = Ty::Num(*k, field.len().min(4) as u8);
                        Expr::new(format!("{}.{field}", e.s), ty, e.cst)
                    }
                    Ty::Named(st) => {
                        let ty = self
                            .structs
                            .get(st)
                            .and_then(|f| f.iter().find(|(n, _)| *n == field))
                            .map_or(Ty::Unknown, |(_, t)| t.clone());
                        Expr::new(format!("{}.{field}", e.s), ty, false)
                    }
                    _ => Expr::new(format!("{}.{field}", e.s), Ty::Unknown, false),
                };
            } else if self.is("++") || self.is("--") {
                let op = if self.is("++") { "++" } else { "--" };
                self.i += 1;
                e = Expr::new(format!("{}{op}", e.s), e.ty, false);
            } else {
                return Ok(e);
            }
        }
    }

    fn arguments(&mut self) -> Res<Vec<Expr>> {
        self.expect("(")?;
        let mut args = Vec::new();
        if self.eat(")") {
            return Ok(args);
        }
        if self.is_id("void") {
            self.i += 1;
        }
        while !self.is(")") {
            args.push(self.assignment()?);
            if !self.eat(",") {
                break;
            }
        }
        self.expect(")")?;
        return Ok(args);
    }

    fn primary(&mut self) -> Res<Expr> {
        let tok = self.peek().ok_or("unexpected end of shader")?.clone();
        self.i += 1;
        match tok {
            Tok::Num(n) => {
                let ty = if n.ends_with('u') {
                    Ty::Num(Kind::Uint, 1)
                } else if !n.starts_with("0x")
                    && !n.starts_with("0X")
                    && n.contains(['.', 'e', 'E'])
                {
                    FLOAT
                } else {
                    INT
                };
                return Ok(Expr::new(n, ty, true));
            }
            Tok::P("(") => {
                if let (Some(Tok::Id(t)), Some(Tok::P(")"))) = (self.peek(), self.t.get(self.i + 1))
                    && let Some(ty) = Ty::parse(t)
                {
                    self.i += 2;
                    let e = self.unary()?;
                    return Ok(self.construct(&ty, vec![e]));
                }
                let e = self.expression()?;
                self.expect(")")?;
                return Ok(Expr::new(format!("({})", e.s), e.ty, e.cst));
            }
            Tok::Id(id) => {
                if id == "true" || id == "false" {
                    return Ok(Expr::new(id, BOOL, true));
                }
                if self.is("(") {
                    if let Some(ty) = self.type_of_name(&id) {
                        let args = self.arguments()?;
                        return Ok(self.construct(&ty, args));
                    }
                    let args = self.arguments()?;
                    return Ok(self.call(&id, args));
                }
                if self.is("[")
                    && self.lookup(&id).0 == Ty::Unknown
                    && let Some(base) = self.type_of_name(&id)
                {
                    let mut ty = self.array_suffixes(base)?;
                    let args = self.arguments()?;
                    if let Ty::Array(_, size @ None) = &mut ty {
                        *size = Some(args.len().to_string());
                    }
                    return Ok(self.construct(&ty, args));
                }
                let (ty, cst) = self.lookup(&id);
                return Ok(Expr::new(id, ty, cst));
            }
            other => return Err(format!("unexpected token {other:?}")),
        }
    }

    fn construct(&self, ty: &Ty, args: Vec<Expr>) -> Expr {
        let cst = args.iter().all(|a| a.cst);
        let args: Vec<Expr> = match ty {
            &Ty::Num(_, _) if args.len() == 1 && matches!(args[0].ty, Ty::Num(..)) => {
                let e = args.into_iter().next();
                let Some(e) = e else {
                    return Expr::new(String::new(), Ty::Unknown, false);
                };
                let grown =
                    matches!((&e.ty, ty), (Ty::Num(_, a), Ty::Num(_, b)) if a > &1 && a < b);
                if !grown {
                    return cast(e, ty);
                }
                vec![e]
            }
            &Ty::Num(k, n) => {
                let mut room = n;
                args.into_iter()
                    .map(|a| match a.ty {
                        Ty::Num(_, m) if room > 0 => {
                            let take = m.min(room);
                            room -= take;
                            return cast(a, &Ty::Num(k, take));
                        }
                        _ => return a,
                    })
                    .collect()
            }
            Ty::Mat(..) => args
                .into_iter()
                .map(|a| match a.ty {
                    Ty::Num(_, m) => return cast(a, &Ty::Num(Kind::Float, m)),
                    _ => return a,
                })
                .collect(),
            Ty::Array(t, _) => args.into_iter().map(|a| cast(a, t)).collect(),
            Ty::Named(st) => match self.structs.get(st) {
                Some(fields) => args
                    .into_iter()
                    .zip(fields)
                    .map(|(a, (_, t))| cast(a, t))
                    .collect(),
                None => args,
            },
            _ => args,
        };
        return Expr::new(format!("{}({})", ty.glsl(), join(&args)), ty.clone(), cst);
    }

    fn call(&self, name: &str, args: Vec<Expr>) -> Expr {
        let best = self
            .funcs
            .get(name)
            .into_iter()
            .flatten()
            .filter(|s| s.params.len() == args.len())
            .filter_map(|s| {
                let total: Option<u32> = s
                    .params
                    .iter()
                    .zip(&args)
                    .map(|(p, a)| cost(&a.ty, &p.ty))
                    .sum();
                return total.map(|c| (c, s));
            })
            .min_by_key(|(c, _)| *c);
        if !matches!(best, Some((0, _)))
            && let Some(e) = builtin(name, &args)
        {
            return e;
        }
        if let Some((_, sig)) = best {
            let args: Vec<Expr> = args
                .into_iter()
                .zip(&sig.params)
                .map(|(a, p)| {
                    if p.out {
                        return a;
                    }
                    return cast(a, &p.ty);
                })
                .collect();
            return Expr::new(format!("{name}({})", join(&args)), sig.ret.clone(), false);
        }
        return Expr::new(format!("{name}({})", join(&args)), Ty::Unknown, false);
    }
}

pub(super) fn join(args: &[Expr]) -> String {
    return args
        .iter()
        .map(|a| a.s.as_str())
        .collect::<Vec<_>>()
        .join(", ");
}

fn decl_text(name: &str, ty: &Ty, member: bool) -> String {
    let mut suffix = String::new();
    let mut base = ty;
    while let Ty::Array(t, n) = base {
        let _ = write!(suffix, "[{}]", n.as_deref().unwrap_or(""));
        base = t;
    }
    let end = if member { ";" } else { "" };
    return format!("{} {name}{suffix}{end}", base.glsl());
}
