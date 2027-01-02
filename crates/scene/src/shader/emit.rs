use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use crate::Error;
use crate::shader::builtin;
use crate::shader::parse::{Case, Expr, Function, Node, Statement, Storage, TypeName, Unit, Variable};
use crate::shader::token::Place;
use crate::shader::types::{BOOL, FLOAT, INT, Scalar, Type, vector};

const UNIFORM_ALIGNMENT: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Vertex,
    Fragment,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uniform {
    pub name: String,
    pub kind: Type,
    pub offset: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub location: u32,
    pub name: String,
    pub kind: Type,
}

#[derive(Debug, Clone, Default)]
pub struct Module {
    pub code: String,
    pub(crate) projected_quad: bool,
    pub(crate) uniform_pixels: bool,
    pub uniforms: Vec<Uniform>,
    pub uniform_size: usize,
    pub textures: Vec<String>,
    pub attributes: Vec<Slot>,
    pub varyings: Vec<Slot>,
}

#[derive(Debug, Clone)]
pub struct Value {
    pub code: String,
    pub kind: Type,
    pub literal: Option<f64>,
}

impl Value {
    pub fn new(code: String, kind: Type) -> Self {
        return Self { code, kind, literal: None };
    }
}

#[derive(Debug, Clone)]
struct Target {
    code: String,
    kind: Type,
    swizzle: Option<Vec<usize>>,
    boxed: bool,
}

impl Target {
    fn shape(&self) -> Type {
        return match &self.swizzle {
            Some(places) => Type::numeric(self.kind.scalar().unwrap_or(Scalar::Float), places.len()),
            None => self.kind.clone(),
        };
    }

    fn load(&self) -> Value {
        return match &self.swizzle {
            Some(places) => Value::new(format!("{}.{}", self.code, swizzle_letters(places)), self.shape()),
            None => Value::new(self.code.clone(), self.shape()),
        };
    }
}

#[derive(Debug, Clone)]
struct Local {
    code: String,
    kind: Type,
    constant: Option<i64>,
}

struct Argument {
    value: Value,
    target: Option<Target>,
    lines: Vec<String>,
}

pub struct Emitter<'a> {
    unit: &'a Unit,
    stage: Stage,
    scopes: Vec<HashMap<String, Local>>,
    lines: Vec<String>,
    counter: usize,
    reads_position: bool,
    result: Type,
    wanted: Vec<usize>,
    done: BTreeMap<usize, String>,
    uniforms: BTreeSet<String>,
    copied: BTreeSet<String>,
    textures: BTreeSet<String>,
    globals: Vec<usize>,
    varyings: BTreeSet<String>,
    attributes: BTreeSet<String>,
    structures: BTreeSet<String>,
    helpers: BTreeSet<&'static str>,
}

pub fn run(unit: &Unit, stage: Stage, inputs: Option<&[Slot]>) -> Result<Module, Error> {
    let mut emitter = Emitter {
        unit,
        stage,
        scopes: Vec::new(),
        lines: Vec::new(),
        counter: 0,
        reads_position: false,
        result: Type::Void,
        wanted: Vec::new(),
        done: BTreeMap::new(),
        uniforms: BTreeSet::new(),
        copied: BTreeSet::new(),
        textures: BTreeSet::new(),
        globals: Vec::new(),
        varyings: BTreeSet::new(),
        attributes: BTreeSet::new(),
        structures: BTreeSet::new(),
        helpers: BTreeSet::new(),
    };
    return emitter.module(inputs);
}

#[cfg(test)]
std::thread_local! { pub(super) static OVERLOAD_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

// Only certify the ordinary, unmodified projection. Custom vertex displacement must keep its full bounds.
fn projected_quad(unit: &Unit, main: usize) -> bool {
    fn named(node: &Node, name: &str) -> bool {
        matches!(&node.expr, Expr::Name(found) if found == name)
    }
    fn position(node: &Node) -> bool {
        let Expr::Construct(kind, items) = &node.expr else { return false };
        let [attribute, w] = items.as_slice() else { return false };
        kind.name == "vec4"
            && kind.sizes.is_empty()
            && named(attribute, "a_Position")
            && matches!(w.expr, Expr::Integer(1) | Expr::Number(1.0))
    }
    fn root(node: &Node) -> Option<&str> {
        match &node.expr {
            Expr::Name(name) => Some(name),
            Expr::Member(base, _) => root(base),
            _ => None,
        }
    }
    fn pure(node: &Node) -> bool {
        match &node.expr {
            Expr::Name(_) | Expr::Integer(_) | Expr::Number(_) | Expr::Bool(_) => true,
            Expr::Unary(_, base) | Expr::Member(base, _) => pure(base),
            Expr::Binary(_, left, right) | Expr::Index(left, right) => pure(left) && pure(right),
            Expr::Construct(_, args) => args.iter().all(pure),
            _ => false,
        }
    }
    let declared = |name, storage, kind| {
        let mut matches = unit.variables.iter().filter(|(_, variable)| variable.name == name);
        matches.next().is_some_and(|(s, v)| *s == storage && v.kind.name == kind && v.kind.sizes.is_empty())
            && matches.next().is_none()
    };
    if !unit.functions[main].parameters.is_empty()
        || !declared("a_Position", Storage::Attribute, "vec3")
        || !declared("g_ModelViewProjectionMatrix", Storage::Uniform, "mat4")
        || unit.functions.iter().any(|function| function.name == "mul")
    {
        return false;
    }
    let mut placed = false;
    for line in &unit.functions[main].body {
        let Statement::Express(Node { expr: Expr::Assign(None, left, right), .. }) = line else { return false };
        if named(left, "gl_Position") {
            if placed {
                return false;
            }
            placed = match &right.expr {
                Expr::Call(name, args) if name == "mul" => {
                    matches!(args.as_slice(), [p, m] if position(p) && named(m, "g_ModelViewProjectionMatrix"))
                }
                Expr::Binary("*", m, p) => named(m, "g_ModelViewProjectionMatrix") && position(p),
                _ => false,
            };
            if !placed {
                return false;
            }
        } else if !unit
            .variables
            .iter()
            .any(|(storage, var)| *storage == Storage::Varying && root(left) == Some(var.name.as_str()))
            || !pure(right)
        {
            return false;
        }
    }
    placed
}

fn swizzle_letters(places: &[usize]) -> String {
    return places.iter().map(|place| ['x', 'y', 'z', 'w'][*place]).collect();
}

fn swizzle(member: &str, size: usize) -> Option<Vec<usize>> {
    if member.is_empty() || member.len() > 4 {
        return None;
    }
    for letters in ["xyzw", "rgba", "stpq"] {
        let places: Option<Vec<usize>> =
            member.chars().map(|letter| letters.find(letter).filter(|place| *place < size)).collect();
        if places.is_some() {
            return places;
        }
    }
    return None;
}

pub fn number(value: f64) -> String {
    #[allow(clippy::cast_possible_truncation)]
    let single = value.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) as f32;
    return format!("{single:?}");
}

fn identifier(name: &str) -> String {
    return name
        .trim_start_matches('_')
        .chars()
        .filter(|letter| letter.is_ascii_alphanumeric() || *letter == '_')
        .collect();
}

fn uniform_kind(kind: &Type) -> String {
    return match kind {
        Type::Scalar(Scalar::Bool) => "i32".to_string(),
        Type::Vector(Scalar::Bool, size) => format!("vec{size}<i32>"),
        Type::Array(item, count) => match &**item {
            Type::Scalar(scalar) | Type::Vector(scalar, 2) => format!("array<vec4<{scalar}>, {count}>"),
            item => format!("array<{item}, {count}>"),
        },
        kind => kind.to_string(),
    };
}

fn uniform_item(kind: &Type) -> &'static str {
    return match kind {
        Type::Scalar(_) => ".x",
        Type::Vector(_, 2) => ".xy",
        _ => "",
    };
}

impl Emitter<'_> {
    fn module(&mut self, inputs: Option<&[Slot]>) -> Result<Module, Error> {
        let main = self.unit.functions.iter().rposition(|function| function.name == "main");
        let main = main.ok_or_else(|| Error::Shader("the shader has no main function".to_string()))?;
        self.want(main);
        let mut functions = String::new();
        while let Some(index) = self.wanted.pop() {
            let code = self.function(index)?;
            functions.push_str(&code);
        }
        let start = self.globals_code()?;
        while let Some(index) = self.wanted.pop() {
            let code = self.function(index)?;
            functions.push_str(&code);
        }
        let mut module = Module {
            projected_quad: self.stage == Stage::Vertex && projected_quad(self.unit, main),
            uniform_pixels: self.stage == Stage::Fragment && self.varyings.is_empty() && !self.reads_position,
            ..Module::default()
        };
        let mut code = String::new();
        self.structures_code(&mut code)?;
        self.uniforms_code(&mut module, &mut code)?;
        let group = if self.stage == Stage::Vertex { 2 } else { 1 };
        for (index, name) in self.textures.iter().enumerate() {
            let _ = writeln!(code, "@group({group}) @binding({}) var T_{name}: texture_2d<f32>;", index * 2);
            let _ = writeln!(code, "@group({group}) @binding({}) var P_{name}: sampler;", index * 2 + 1);
        }
        module.textures = self.textures.iter().cloned().collect();
        for index in &self.globals {
            let (_, variable) = &self.unit.variables[*index];
            let kind = self.resolve(&variable.kind, variable.value.as_ref())?;
            let _ = writeln!(code, "var<private> G_{}: {kind};", variable.name);
        }
        for helper in &self.helpers {
            code.push_str(builtin::helper(helper));
        }
        code.push_str(&functions);
        match self.stage {
            Stage::Vertex => self.vertex_entry(&mut module, &mut code, &start)?,
            Stage::Fragment => self.fragment_entry(&mut module, &mut code, &start, inputs.unwrap_or_default())?,
        }
        module.code = code;
        return Ok(module);
    }

    fn structures_code(&mut self, code: &mut String) -> Result<(), Error> {
        for structure in &self.unit.structures {
            if !self.structures.contains(&structure.name) {
                continue;
            }
            let _ = writeln!(code, "struct S_{} {{", structure.name);
            for field in &structure.fields {
                let kind = self.resolve(&field.kind, None)?;
                let _ = writeln!(code, "  m_{}: {kind},", field.name);
            }
            code.push_str("}\n");
        }
        return Ok(());
    }

    fn uniforms_code(&mut self, module: &mut Module, code: &mut String) -> Result<(), Error> {
        if self.uniforms.is_empty() {
            return Ok(());
        }
        code.push_str("struct Uniforms {\n");
        let mut offset = 0;
        for name in self.uniforms.clone() {
            let kind = self.declared(Storage::Uniform, &name)?;
            let _ = writeln!(code, "  @align({UNIFORM_ALIGNMENT}) {name}: {},", uniform_kind(&kind));
            let size = kind.uniform_size();
            module.uniforms.push(Uniform { name, kind, offset });
            offset = (offset + size).next_multiple_of(UNIFORM_ALIGNMENT);
            if offset > 65_536 {
                return Err(Error::Shader("the shader uniforms exceed 64 KiB".into()));
            }
        }
        code.push_str("}\n@group(0) @binding(");
        code.push(if self.stage == Stage::Vertex { '0' } else { '1' });
        code.push_str(") var<uniform> U: Uniforms;\n");
        module.uniform_size = offset;
        for name in &self.copied {
            let kind = self.declared(Storage::Uniform, name)?;
            let _ = writeln!(code, "var<private> C_{name}: {kind};");
        }
        return Ok(());
    }

    fn declared(&self, storage: Storage, name: &str) -> Result<Type, Error> {
        let found = self.unit.variables.iter().find(|(kind, variable)| *kind == storage && variable.name == name);
        let (_, variable) = found.ok_or_else(|| Error::Shader(format!("“{name}” is not declared")))?;
        return self.resolve(&variable.kind, variable.value.as_ref());
    }

    fn vertex_entry(&mut self, module: &mut Module, code: &mut String, start: &str) -> Result<(), Error> {
        let mut fields = String::new();
        let mut load = String::new();
        for (name, location) in self.attributes.iter().zip(0..) {
            let kind = self.declared(Storage::Attribute, name)?;
            let _ = writeln!(code, "var<private> A_{name}: {kind};");
            let _ = writeln!(fields, "  @location({location}) {name}: {kind},");
            let _ = writeln!(load, "  A_{name} = input.{name};");
            module.attributes.push(Slot { location, name: name.clone(), kind });
        }
        let mut outputs = String::from("  @builtin(position) position: vec4<f32>,\n");
        let mut store = String::from("  output.position = V_position;\n");
        let declared: Vec<String> = self
            .unit
            .variables
            .iter()
            .filter(|(storage, _)| *storage == Storage::Varying)
            .map(|(_, variable)| variable.name.clone())
            .collect();
        let mut location = 0;
        for name in declared {
            if !self.varyings.contains(&name) || module.varyings.iter().any(|slot| slot.name == name) {
                continue;
            }
            let kind = self.declared(Storage::Varying, &name)?;
            let _ = writeln!(code, "var<private> V_{name}: {kind};");
            module.varyings.push(Slot { location, name: name.clone(), kind: kind.clone() });
            for (index, (field, part)) in parts(&format!("V_{name}"), &kind).into_iter().enumerate() {
                let _ = writeln!(outputs, "  @location({location}) {name}_{index}: {part},");
                let _ = writeln!(store, "  output.{name}_{index} = {part}({field});");
                location += 1;
            }
        }
        code.push_str("var<private> V_position: vec4<f32>;\n");
        if fields.is_empty() {
            code.push_str("struct Output {\n");
            code.push_str(&outputs);
            code.push_str("}\n@vertex fn vertex_main() -> Output {\n");
        } else {
            let _ = writeln!(code, "struct Input {{\n{fields}}}\nstruct Output {{\n{outputs}}}");
            code.push_str("@vertex fn vertex_main(input: Input) -> Output {\n");
        }
        code.push_str(&load);
        code.push_str(start);
        code.push_str("  F_main();\n  var output: Output;\n");
        code.push_str(&store);
        code.push_str("  return output;\n}\n");
        return Ok(());
    }

    fn fragment_entry(
        &mut self,
        module: &mut Module,
        code: &mut String,
        start: &str,
        inputs: &[Slot],
    ) -> Result<(), Error> {
        let mut fields = String::from("  @builtin(position) position: vec4<f32>,\n");
        let mut load = String::from("  V_position = input.position;\n");
        for name in &self.varyings.clone() {
            let kind = self.declared(Storage::Varying, name)?;
            let _ = writeln!(code, "var<private> V_{name}: {kind};");
            let Some(source) = inputs.iter().find(|slot| slot.name == *name) else {
                continue;
            };
            let wanted = parts(&format!("V_{name}"), &kind);
            for (index, (_, given)) in parts("", &source.kind).into_iter().enumerate() {
                let location = source.location as usize + index;
                let _ = writeln!(fields, "  @location({location}) {name}_{index}: {given},");
                let Some((field, _)) = wanted.get(index) else {
                    continue;
                };
                let have = Value::new(format!("input.{name}_{index}"), float_part(&source.kind));
                let target = if wanted.len() == 1 { kind.clone() } else { item_kind(&kind) };
                let converted = convert(have, &target, &Place { file: "varying".into(), line: 0 })?;
                let _ = writeln!(load, "  {field} = {};", converted.code);
            }
        }
        code.push_str("var<private> V_position: vec4<f32>;\nvar<private> V_color: vec4<f32>;\n");
        let _ = writeln!(code, "struct Input {{\n{fields}}}");
        code.push_str("@fragment fn fragment_main(input: Input) -> @location(0) vec4<f32> {\n");
        code.push_str(&load);
        code.push_str(start);
        code.push_str("  F_main();\n  return V_color;\n}\n");
        module.varyings = inputs.to_vec();
        return Ok(());
    }

    fn globals_code(&mut self) -> Result<String, Error> {
        let mut start = String::new();
        let mut order: Vec<usize> = Vec::new();
        let mut known = 0;
        let mut pieces: BTreeMap<usize, String> = BTreeMap::new();
        while known < self.globals.len() {
            let index = self.globals[known];
            known += 1;
            let (_, variable) = &self.unit.variables[index];
            order.push(index);
            let Some(value) = &variable.value else {
                continue;
            };
            let kind = self.resolve(&variable.kind, Some(value))?;
            self.lines.clear();
            self.scopes.clear();
            let value = self.initial(value, &kind)?;
            let mut code = String::new();
            for line in self.lines.drain(..) {
                let _ = writeln!(code, "  {line}");
            }
            let _ = writeln!(code, "  G_{} = {};", variable.name, value.code);
            pieces.insert(index, code);
        }
        for name in &self.copied {
            let Type::Array(item, count) = self.declared(Storage::Uniform, name)? else {
                continue;
            };
            let part = uniform_item(&item);
            let _ = writeln!(start, "  for (var i = 0; i < {count}; i++) {{ C_{name}[i] = U.{name}[i]{part}; }}");
        }
        start.extend(pieces.into_values());
        return Ok(start);
    }

    fn want(&mut self, index: usize) -> String {
        if let Some(name) = self.done.get(&index) {
            return name.clone();
        }
        let name = &self.unit.functions[index].name;
        let name = if name == "main" { "F_main".to_string() } else { format!("F_{}_{index}", identifier(name)) };
        self.done.insert(index, name.clone());
        self.wanted.push(index);
        return name;
    }

    fn function(&mut self, index: usize) -> Result<String, Error> {
        let unit = self.unit;
        let function: &Function = &unit.functions[index];
        self.result = self.resolve(&function.result, None)?;
        self.scopes = vec![HashMap::new()];
        self.lines.clear();
        let mut parameters = Vec::new();
        for parameter in &function.parameters {
            let kind = self.resolve(&parameter.kind, None)?;
            self.counter += 1;
            let name = format!("{}_{}", identifier(&parameter.name), self.counter);
            let code = if kind == Type::Texture {
                parameters.push(format!("T_{name}: texture_2d<f32>, P_{name}: sampler"));
                name
            } else if parameter.writes {
                parameters.push(format!("{name}: ptr<function, {kind}>"));
                if !parameter.reads {
                    self.lines.push(format!("(*{name}) = {kind}();"));
                }
                format!("(*{name})")
            } else {
                parameters.push(format!("{name}_in: {kind}"));
                self.lines.push(format!("var {name} = {name}_in;"));
                name
            };
            self.bind(&parameter.name, Local { code, kind, constant: None });
        }
        self.statements(&function.body)?;
        if self.result != Type::Void && !matches!(function.body.last(), Some(Statement::Return(..))) {
            self.lines.push(format!("return {}();", self.result));
        }
        let result = if self.result == Type::Void { String::new() } else { format!(" -> {}", self.result) };
        let name = self.done.get(&index).cloned().unwrap_or_default();
        let mut code = format!("fn {name}({}){result} {{\n", parameters.join(", "));
        for line in self.lines.drain(..) {
            let _ = writeln!(code, "  {line}");
        }
        code.push_str("}\n");
        return Ok(code);
    }

    fn bind(&mut self, name: &str, local: Local) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), local);
        }
    }

    fn local(&self, name: &str) -> Option<&Local> {
        return self.scopes.iter().rev().find_map(|scope| scope.get(name));
    }

    fn fresh(&mut self, name: &str) -> String {
        self.counter += 1;
        return format!("{name}_{}", self.counter);
    }

    fn resolve(&self, name: &TypeName, value: Option<&Node>) -> Result<Type, Error> {
        let mut kind = match Type::named(&name.name) {
            Some(kind) => kind,
            None => Type::Struct(name.name.clone()),
        };
        let mut elements = 1_usize;
        for size in name.sizes.iter().rev() {
            let count = match size {
                Some(size) => self.constant(size).ok_or_else(|| size.place.error("the array size is not constant"))?,
                None => match value.map(|value| &value.expr) {
                    Some(Expr::List(items) | Expr::Construct(_, items)) => i64::try_from(items.len()).unwrap_or(0),
                    _ => return Err(Error::Shader("an array has no size".to_string())),
                },
            };
            let count = usize::try_from(count).ok().filter(|count| (1..=4096).contains(count));
            let count = count.ok_or_else(|| Error::Shader("a bad array size".to_string()))?;
            elements = elements
                .checked_mul(count)
                .filter(|n| *n <= 16_384)
                .ok_or_else(|| Error::Shader("the shader array is too large".into()))?;
            kind = Type::Array(Box::new(kind), count);
        }
        return Ok(kind);
    }

    fn constant(&self, node: &Node) -> Option<i64> {
        return self.constant_at(node, 0, &mut HashMap::new());
    }

    fn constant_at(&self, node: &Node, depth: usize, known: &mut HashMap<String, Option<i64>>) -> Option<i64> {
        if depth >= 64 {
            return None;
        }
        let mut child = |node: &Node| self.constant_at(node, depth + 1, known);
        return match &node.expr {
            Expr::Integer(value) => Some(*value),
            #[allow(clippy::cast_possible_truncation)]
            Expr::Number(value) => Some(*value as i64),
            Expr::Unary("-", value) => child(value)?.checked_neg(),
            Expr::Binary(symbol, left, right) => {
                let (left, right) = (child(left)?, child(right)?);
                match *symbol {
                    "+" => left.checked_add(right),
                    "-" => left.checked_sub(right),
                    "*" => left.checked_mul(right),
                    "/" => left.checked_div(right),
                    "%" => left.checked_rem(right),
                    _ => None,
                }
            }
            Expr::Construct(_, items) if items.len() == 1 => child(&items[0]),
            Expr::Name(name) => {
                if let Some(local) = self.local(name) {
                    return local.constant;
                }
                let found = self.unit.variables.iter().find(|(storage, variable)| {
                    return *storage == Storage::Global && variable.name == *name;
                });
                if let Some(value) = known.get(name) {
                    return *value;
                }
                known.insert(name.clone(), None);
                let result = found
                    .and_then(|(_, variable)| variable.value.as_ref())
                    .and_then(|value| self.constant_at(value, depth + 1, known));
                known.insert(name.clone(), result);
                result
            }
            _ => None,
        };
    }

    fn statements(&mut self, list: &[Statement]) -> Result<(), Error> {
        self.scopes.push(HashMap::new());
        for statement in list {
            self.statement(statement)?;
            if matches!(statement, Statement::Return(..) | Statement::Break | Statement::Continue | Statement::Discard)
            {
                break;
            }
        }
        self.scopes.pop();
        return Ok(());
    }

    fn captured(&mut self, work: impl FnOnce(&mut Self) -> Result<(), Error>) -> Result<Vec<String>, Error> {
        let outer = std::mem::take(&mut self.lines);
        let result = work(self);
        let inner = std::mem::replace(&mut self.lines, outer);
        return result.map(|()| inner);
    }

    fn append(&mut self, lines: Vec<String>) {
        self.lines.extend(lines.into_iter().map(|line| format!("  {line}")));
    }

    fn statement(&mut self, statement: &Statement) -> Result<(), Error> {
        match statement {
            Statement::Declare(list) => {
                for variable in list {
                    self.declare(variable)?;
                }
            }
            Statement::Express(node) => self.effect(node)?,
            Statement::Block(list) => {
                let body = self.captured(|emitter| emitter.statements(list))?;
                self.lines.push("{".to_string());
                self.append(body);
                self.lines.push("}".to_string());
            }
            Statement::If(condition, then, other) => {
                let condition = self.truth(condition)?;
                let then = self.captured(|emitter| emitter.statements(then))?;
                let other = self.captured(|emitter| emitter.statements(other))?;
                self.lines.push(format!("if ({condition}) {{"));
                self.append(then);
                if !other.is_empty() {
                    self.lines.push("} else {".to_string());
                    self.append(other);
                }
                self.lines.push("}".to_string());
            }
            Statement::For { first, condition, step, body } => {
                let code = self.captured(|emitter| emitter.looped(first, condition.as_ref(), step.as_ref(), body))?;
                self.lines.push("{".to_string());
                self.append(code);
                self.lines.push("}".to_string());
            }
            Statement::Until { condition, body } => {
                let body = self.captured(|emitter| emitter.statements(body))?;
                let check = self.captured(|emitter| {
                    let condition = emitter.truth(condition)?;
                    emitter.lines.push(format!("break if !({condition});"));
                    return Ok(());
                })?;
                self.lines.push("loop {".to_string());
                self.append(body);
                self.lines.push("  continuing {".to_string());
                self.append(check);
                self.lines.push("  }".to_string());
                self.lines.push("}".to_string());
            }
            Statement::Switch(value, cases) => self.switch(value, cases)?,
            Statement::Return(value, place) => {
                let Some(value) = value else {
                    self.lines.push("return;".to_string());
                    return Ok(());
                };
                let value = self.value(value)?;
                let value = convert(value, &self.result.clone(), place)?;
                self.lines.push(format!("return {};", value.code));
            }
            Statement::Break => self.lines.push("break;".to_string()),
            Statement::Continue => self.lines.push("continue;".to_string()),
            Statement::Discard => self.lines.push("discard;".to_string()),
        }
        return Ok(());
    }

    fn looped(
        &mut self,
        first: &[Statement],
        condition: Option<&Node>,
        step: Option<&Node>,
        body: &[Statement],
    ) -> Result<(), Error> {
        self.scopes.push(HashMap::new());
        for statement in first {
            self.statement(statement)?;
        }
        let inner = self.captured(|emitter| {
            if let Some(condition) = condition {
                let condition = emitter.truth(condition)?;
                emitter.lines.push(format!("if (!({condition})) {{ break; }}"));
            }
            return emitter.statements(body);
        })?;
        let step = self.captured(|emitter| step.map_or(Ok(()), |step| emitter.effect(step)))?;
        self.scopes.pop();
        self.lines.push("loop {".to_string());
        self.append(inner);
        if !step.is_empty() {
            self.lines.push("  continuing {".to_string());
            self.append(step);
            self.lines.push("  }".to_string());
        }
        self.lines.push("}".to_string());
        return Ok(());
    }

    fn switch(&mut self, value: &Node, cases: &[Case]) -> Result<(), Error> {
        let place = value.place.clone();
        let value = self.value(value)?;
        let value = convert(value, &INT, &place)?;
        self.lines.push(format!("switch ({}) {{", value.code));
        let mut fallback = false;
        for (index, case) in cases.iter().enumerate() {
            let mut labels = Vec::new();
            for label in &case.labels {
                labels.push(match label {
                    Some(label) => {
                        let value = self.constant(label);
                        value.ok_or_else(|| label.place.error("a case label is not constant"))?.to_string()
                    }
                    None => "default".to_string(),
                });
            }
            fallback |= labels.iter().any(|label| label == "default");
            let mut body: Vec<Statement> = Vec::new();
            for following in &cases[index..] {
                body.extend(following.body.iter().cloned());
                if matches!(following.body.last(), Some(Statement::Break | Statement::Return(..) | Statement::Discard))
                {
                    break;
                }
            }
            let body = self.captured(|emitter| emitter.statements(&body))?;
            self.lines.push(format!("  case {}: {{", labels.join(", ")));
            self.append(body);
            self.lines.push("  }".to_string());
        }
        if !fallback {
            self.lines.push("  default: {}".to_string());
        }
        self.lines.push("}".to_string());
        return Ok(());
    }

    fn declare(&mut self, variable: &Variable) -> Result<(), Error> {
        let kind = self.resolve(&variable.kind, variable.value.as_ref())?;
        self.note(&kind);
        let value = match &variable.value {
            Some(value) => Some(self.initial(value, &kind)?),
            None => None,
        };
        let code = self.fresh(&identifier(&variable.name));
        self.lines.push(match &value {
            Some(value) => format!("var {code}: {kind} = {};", value.code),
            None => format!("var {code}: {kind};"),
        });
        let constant = variable.value.as_ref().and_then(|value| self.constant(value));
        self.bind(&variable.name, Local { code, kind, constant });
        return Ok(());
    }

    fn note(&mut self, kind: &Type) {
        match kind {
            Type::Struct(name) => {
                self.structures.insert(name.clone());
            }
            Type::Array(item, _) => self.note(item),
            _ => {}
        }
    }

    fn initial(&mut self, node: &Node, kind: &Type) -> Result<Value, Error> {
        let Expr::List(items) = &node.expr else {
            let value = self.value(node)?;
            return convert(value, kind, &node.place);
        };
        return self.initial_list(items, kind, &node.place);
    }

    fn initial_list(&mut self, items: &[Node], kind: &Type, place: &Place) -> Result<Value, Error> {
        if let Type::Array(item, count) = kind {
            let mut list = Vec::new();
            for index in 0..*count {
                list.push(match items.get(index) {
                    Some(node) => self.initial(node, item)?.code,
                    None => format!("{item}()"),
                });
            }
            return Ok(Value::new(format!("{kind}({})", list.join(", ")), kind.clone()));
        }
        if let Type::Struct(name) = kind {
            let structure = self.unit.structures.iter().find(|structure| structure.name == *name);
            let fields = structure.map(|structure| structure.fields.clone()).unwrap_or_default();
            let mut list = Vec::new();
            for (field, node) in fields.iter().zip(items) {
                let kind = self.resolve(&field.kind, None)?;
                list.push(self.initial(node, &kind)?.code);
            }
            return Ok(Value::new(format!("{kind}({})", list.join(", ")), kind.clone()));
        }
        let mut values = Vec::new();
        for node in items {
            values.push(self.value(node)?);
        }
        return construct(kind, values, place);
    }

    fn effect(&mut self, node: &Node) -> Result<(), Error> {
        match &node.expr {
            Expr::Comma(items) => {
                for item in items {
                    self.effect(item)?;
                }
            }
            Expr::Assign(..) | Expr::Step { .. } => {
                self.side_effect(node)?;
            }
            Expr::Call(name, arguments) => {
                let value = self.call(name, arguments, &node.place)?;
                if value.kind != Type::Void {
                    self.lines.push(format!("_ = {};", value.code));
                } else if !value.code.is_empty() {
                    self.lines.push(format!("{};", value.code));
                }
            }
            _ => {
                self.value(node)?;
            }
        }
        return Ok(());
    }

    fn side_effect(&mut self, node: &Node) -> Result<Target, Error> {
        match &node.expr {
            Expr::Assign(operator, target, value) => {
                let target = self.target(target)?;
                let kind = target.shape();
                let value = match (&value.expr, operator) {
                    (Expr::List(_), None) => self.initial(value, &kind)?,
                    _ => self.value(value)?,
                };
                let value = match operator {
                    Some(operator) => {
                        let current = target.load();
                        self.binary(operator, current, value, &node.place)?
                    }
                    None => value,
                };
                let value = convert(value, &kind, &node.place)?;
                self.store(&target, &value);
                return Ok(target);
            }
            Expr::Step { up, target, .. } => {
                let target = self.target(target)?;
                let current = target.load();
                let kind = current.kind.clone();
                let one = Value { code: "1".to_string(), kind: INT, literal: Some(1.0) };
                let value = self.binary(if *up { "+" } else { "-" }, current, one, &node.place)?;
                let value = convert(value, &kind, &node.place)?;
                self.store(&target, &value);
                return Ok(target);
            }
            _ => return Err(node.place.error("this cannot be assigned")),
        }
    }

    fn store(&mut self, target: &Target, value: &Value) {
        let Some(places) = &target.swizzle else {
            self.lines.push(format!("{} = {};", target.code, value.code));
            return;
        };
        if let [place] = places[..] {
            self.lines.push(format!("{}.{} = {};", target.code, swizzle_letters(&[place]), value.code));
            return;
        }
        let holder = self.fresh("t");
        self.lines.push(format!("let {holder} = {};", value.code));
        for (from, to) in places.iter().enumerate() {
            let (to, from) = (swizzle_letters(&[*to]), swizzle_letters(&[from]));
            self.lines.push(format!("{}.{to} = {holder}.{from};", target.code));
        }
    }

    fn target(&mut self, node: &Node) -> Result<Target, Error> {
        match &node.expr {
            Expr::Name(name) => {
                let value = self.name(name, &node.place)?;
                return Ok(Target { code: value.code, kind: value.kind, swizzle: None, boxed: false });
            }
            Expr::Member(base, member) => {
                let base = self.target(base)?;
                return self.member_target(base, member, &node.place);
            }
            Expr::Index(base, index) => {
                let uniform = self.uniform_array(base)?;
                let index = self.value(index)?;
                let index = convert(index, &INT, &node.place)?;
                if let Some((name, item)) = uniform {
                    let code = format!("U.{name}[{}]{}", index.code, uniform_item(&item));
                    return Ok(Target { code, kind: item, swizzle: None, boxed: true });
                }
                let base = self.target(base)?;
                if base.shape().size() == Some(1) {
                    return Ok(base);
                }
                let base = match base.swizzle {
                    Some(_) => {
                        let value = base.load();
                        let holder = self.fresh("h");
                        self.lines.push(format!("var {holder} = {};", value.code));
                        Target { code: holder, kind: value.kind, swizzle: None, boxed: false }
                    }
                    None => base,
                };
                let kind = match &base.kind {
                    Type::Array(item, _) => (**item).clone(),
                    Type::Vector(scalar, _) => Type::Scalar(*scalar),
                    Type::Matrix { rows, .. } => vector(*rows),
                    _ => return Err(node.place.error("this has no elements")),
                };
                return Ok(Target {
                    code: format!("{}[{}]", base.code, index.code),
                    kind,
                    swizzle: None,
                    boxed: false,
                });
            }
            _ => {
                let value = self.value(node)?;
                let holder = self.fresh("h");
                self.lines.push(format!("var {holder} = {};", value.code));
                return Ok(Target { code: holder, kind: value.kind, swizzle: None, boxed: false });
            }
        }
    }

    fn member_target(&self, base: Target, member: &str, place: &Place) -> Result<Target, Error> {
        if let Type::Struct(name) = &base.kind {
            let structure = self.unit.structures.iter().find(|structure| structure.name == *name);
            let field = structure.and_then(|structure| structure.fields.iter().find(|field| field.name == member));
            let field = field.ok_or_else(|| place.error(&format!("“{name}” has no field “{member}”")))?;
            let kind = self.resolve(&field.kind, None)?;
            return Ok(Target { code: format!("{}.m_{member}", base.code), kind, swizzle: None, boxed: base.boxed });
        }
        let size = base.shape().size();
        let places = size.and_then(|size| swizzle(member, size));
        let places = places.ok_or_else(|| place.error(&format!("“.{member}” does not fit the value")))?;
        if let Some(outer) = &base.swizzle {
            let composed = places.iter().map(|place| outer[*place]).collect();
            return Ok(Target { swizzle: Some(composed), ..base });
        }
        if size == Some(1) {
            if places.len() == 1 {
                return Ok(base);
            }
            let code = format!("vec{}({})", places.len(), base.code);
            let kind = base.kind.scalar().map_or(FLOAT, |scalar| Type::numeric(scalar, places.len()));
            return Ok(Target { code, kind, swizzle: None, boxed: true });
        }
        return Ok(Target { swizzle: Some(places), ..base });
    }

    fn uniform_array(&mut self, node: &Node) -> Result<Option<(String, Type)>, Error> {
        let Expr::Name(name) = &node.expr else {
            return Ok(None);
        };
        if self.local(name).is_some() || !self.has(Storage::Uniform, name) {
            return Ok(None);
        }
        let Type::Array(item, _) = self.declared(Storage::Uniform, name)? else {
            return Ok(None);
        };
        self.uniforms.insert(name.clone());
        return Ok(Some((name.clone(), *item)));
    }

    fn has(&self, storage: Storage, name: &str) -> bool {
        return self.unit.variables.iter().any(|(kind, variable)| *kind == storage && variable.name == name);
    }

    fn name(&mut self, name: &str, place: &Place) -> Result<Value, Error> {
        if let Some(local) = self.local(name) {
            return Ok(Value::new(local.code.clone(), local.kind.clone()));
        }
        match name {
            "gl_Position" | "gl_FragCoord" => {
                self.reads_position = true;
                return Ok(Value::new("V_position".to_string(), vector(4)));
            }
            "gl_FragColor" => return Ok(Value::new("V_color".to_string(), vector(4))),
            _ => {}
        }
        let found = self.unit.variables.iter().position(|(_, variable)| variable.name == name);
        let Some(index) = found else {
            return Err(place.error(&format!("“{name}” is not declared")));
        };
        let (storage, variable) = &self.unit.variables[index];
        let kind = self.resolve(&variable.kind, variable.value.as_ref())?;
        if kind == Type::Texture {
            self.textures.insert(name.to_string());
            return Ok(Value::new(name.to_string(), kind));
        }
        let code = match storage {
            Storage::Uniform => {
                self.uniforms.insert(name.to_string());
                match &kind {
                    Type::Array(..) => {
                        self.copied.insert(name.to_string());
                        format!("C_{name}")
                    }
                    Type::Scalar(Scalar::Bool) => format!("(U.{name} != 0)"),
                    Type::Vector(Scalar::Bool, size) => format!("(U.{name} != vec{size}<i32>())"),
                    _ => format!("U.{name}"),
                }
            }
            Storage::Varying => {
                self.varyings.insert(name.to_string());
                format!("V_{name}")
            }
            Storage::Attribute => {
                self.attributes.insert(name.to_string());
                format!("A_{name}")
            }
            Storage::Global => {
                if !self.globals.contains(&index) {
                    self.globals.push(index);
                    self.note(&kind);
                }
                format!("G_{name}")
            }
        };
        return Ok(Value::new(code, kind));
    }

    fn truth(&mut self, node: &Node) -> Result<String, Error> {
        let value = self.value(node)?;
        return Ok(convert(value, &BOOL, &node.place)?.code);
    }

    fn value(&mut self, node: &Node) -> Result<Value, Error> {
        let place = &node.place;
        match &node.expr {
            Expr::Integer(value) => {
                let value = i32::try_from(*value).unwrap_or(i32::MAX);
                return Ok(Value { code: value.to_string(), kind: INT, literal: Some(f64::from(value)) });
            }
            Expr::Number(value) => return Ok(Value { code: number(*value), kind: FLOAT, literal: Some(*value) }),
            Expr::Bool(value) => return Ok(Value::new(value.to_string(), BOOL)),
            Expr::Name(name) => return self.name(name, place),
            Expr::Unary(symbol, inner) => {
                let value = self.value(inner)?;
                return unary(symbol, value, place);
            }
            Expr::Binary(symbol, left, right) => {
                let left = self.value(left)?;
                let right = self.value(right)?;
                return self.binary(symbol, left, right, place);
            }
            Expr::Assign(..) => {
                let target = self.side_effect(node)?;
                return Ok(target.load());
            }
            Expr::Step { prefix, target, .. } => {
                if *prefix {
                    let target = self.side_effect(node)?;
                    return Ok(target.load());
                }
                let before = self.value(target)?;
                let holder = self.fresh("o");
                self.lines.push(format!("let {holder} = {};", before.code));
                self.side_effect(node)?;
                return Ok(Value::new(holder, before.kind));
            }
            Expr::Choose(condition, then, other) => return self.choose(condition, then, other, place),
            Expr::Call(name, arguments) => {
                let value = self.call(name, arguments, place)?;
                if value.kind == Type::Void {
                    return Err(place.error(&format!("“{name}” returns nothing")));
                }
                return Ok(value);
            }
            Expr::Construct(name, arguments) => {
                let kind = self.resolve(name, Some(node))?;
                self.note(&kind);
                if matches!(kind, Type::Array(..) | Type::Struct(_)) {
                    return self.initial_list(arguments, &kind, place);
                }
                let mut values = Vec::new();
                for argument in arguments {
                    values.push(self.value(argument)?);
                }
                return construct(&kind, values, place);
            }
            Expr::Index(..) => {
                let target = self.target(node)?;
                return Ok(target.load());
            }
            Expr::Member(base, member) => {
                let base = self.value(base)?;
                let target = Target { code: base.code, kind: base.kind, swizzle: None, boxed: true };
                let target = self.member_target(target, member, place)?;
                return Ok(target.load());
            }
            Expr::List(_) => return Err(place.error("a list is only allowed as a starting value")),
            Expr::Comma(items) => {
                let (last, first) = items.split_last().ok_or_else(|| place.error("an empty expression"))?;
                for item in first {
                    self.effect(item)?;
                }
                return self.value(last);
            }
        }
    }

    pub fn unify(&mut self, left: Value, right: Value, place: &Place) -> Result<(Value, Value), Error> {
        let (Some(first), Some(second)) = (left.kind.size(), right.kind.size()) else {
            return Err(place.error(&format!("{} and {} do not fit together", left.kind, right.kind)));
        };
        let scalar = left.kind.scalar().max(right.kind.scalar()).unwrap_or(Scalar::Float).max(Scalar::Int);
        let size = match (first, second) {
            (1, other) | (other, 1) => other,
            (first, second) => first.min(second),
        };
        let kind = Type::numeric(scalar, size);
        return Ok((convert(left, &kind, place)?, convert(right, &kind, place)?));
    }

    pub fn binary(&mut self, symbol: &str, left: Value, right: Value, place: &Place) -> Result<Value, Error> {
        if matches!(symbol, "&&" | "||" | "^^") {
            let left = convert(left, &BOOL, place)?;
            let right = convert(right, &BOOL, place)?;
            let symbol = if symbol == "^^" { "!=" } else { symbol };
            return Ok(Value::new(format!("({} {symbol} {})", left.code, right.code), BOOL));
        }
        if matches!(left.kind, Type::Matrix { .. }) || matches!(right.kind, Type::Matrix { .. }) {
            return matrix(symbol, left, right, place);
        }
        if matches!(symbol, "<<" | ">>") {
            let count = right.kind.with_scalar(Scalar::Uint);
            let right = convert(right, &count, place)?;
            return Ok(Value::new(format!("({} {symbol} {})", left.code, right.code), left.kind));
        }
        if matches!(symbol, "&" | "|" | "^") && left.kind == BOOL && right.kind == BOOL {
            let symbol = if symbol == "^" { "!=" } else { symbol };
            return Ok(Value::new(format!("({} {symbol} {})", left.code, right.code), BOOL));
        }
        let (left, right) = self.unify(left, right, place)?;
        let code = format!("({} {symbol} {})", left.code, right.code);
        let kind = left.kind;
        return Ok(match symbol {
            "==" | "!=" => {
                let gather = if symbol == "==" { "all" } else { "any" };
                Value::new(if kind.size() == Some(1) { code } else { format!("{gather}{code}") }, BOOL)
            }
            "<" | ">" | "<=" | ">=" => Value::new(code, kind.with_scalar(Scalar::Bool)),
            "/" if kind == INT && right.literal == Some(0.0) => Value::new("0".to_string(), kind),
            _ => Value::new(code, kind),
        });
    }

    fn choose(&mut self, condition: &Node, then: &Node, other: &Node, place: &Place) -> Result<Value, Error> {
        let condition = self.value(condition)?;
        let mut first = None;
        let mut second = None;
        let before = self.captured(|emitter| {
            first = Some(emitter.value(then)?);
            return Ok(());
        })?;
        let after = self.captured(|emitter| {
            second = Some(emitter.value(other)?);
            return Ok(());
        })?;
        let (Some(first), Some(second)) = (first, second) else {
            return Err(place.error("an empty expression"));
        };
        let (first, second) =
            if first.kind == second.kind { (first, second) } else { self.unify(first, second, place)? };
        let kind = first.kind.clone();
        if before.is_empty() && after.is_empty() && kind.size().is_some() {
            let wide = condition.kind.size().filter(|size| Some(*size) == kind.size());
            let truth = wide.map_or(BOOL, |size| Type::numeric(Scalar::Bool, size));
            let condition = convert(condition, &truth, place)?;
            return Ok(Value::new(format!("select({}, {}, {})", second.code, first.code, condition.code), kind));
        }
        let condition = convert(condition, &BOOL, place)?;
        let holder = self.fresh("c");
        self.lines.push(format!("var {holder}: {kind};"));
        self.lines.push(format!("if ({}) {{", condition.code));
        self.append(before);
        self.lines.push(format!("  {holder} = {};", first.code));
        self.lines.push("} else {".to_string());
        self.append(after);
        self.lines.push(format!("  {holder} = {};", second.code));
        self.lines.push("}".to_string());
        return Ok(Value::new(holder, kind));
    }

    fn call(&mut self, name: &str, arguments: &[Node], place: &Place) -> Result<Value, Error> {
        if let Some((index, prepared)) = self.overload(name, arguments)? {
            return self.invoke(index, prepared, place);
        }
        let mut values = Vec::new();
        for argument in arguments {
            values.push(self.value(argument)?);
        }
        if name == "sincos" && arguments.len() == 3 {
            for (function, target) in [("sin", &arguments[1]), ("cos", &arguments[2])] {
                let value = Value::new(format!("{function}({})", values[0].code), values[0].kind.clone());
                let target = self.target(target)?;
                let value = convert(value, &target.shape(), place)?;
                self.store(&target, &value);
            }
            return Ok(Value::new(String::new(), Type::Void));
        }
        return builtin::call(self, name, values, place);
    }

    fn overload(&mut self, name: &str, arguments: &[Node]) -> Result<Option<(usize, Vec<Argument>)>, Error> {
        let candidates: Vec<usize> = self
            .unit
            .functions
            .iter()
            .enumerate()
            .filter(|(_, function)| function.name == name && function.parameters.len() == arguments.len())
            .map(|(index, _)| index)
            .collect();
        if candidates.is_empty() {
            return Ok(None);
        }
        let mut prepared = Vec::new();
        for (slot, node) in arguments.iter().enumerate() {
            let writes = candidates.iter().any(|index| self.unit.functions[*index].parameters[slot].writes);
            let outer = std::mem::take(&mut self.lines);
            let result = if writes {
                self.target(node).map(|target| (target.load(), Some(target)))
            } else {
                self.value(node).map(|value| (value, None))
            };
            let lines = std::mem::replace(&mut self.lines, outer);
            let (value, target) = result?;
            prepared.push(Argument { value, target, lines });
        }
        if candidates.len() == 1 {
            return Ok(Some((candidates[0], prepared)));
        }
        #[cfg(test)]
        OVERLOAD_CALLS.with(|count| count.set(count.get() + 1));
        let mut best: Option<(usize, usize)> = None;
        for index in candidates {
            let mut distance = 0;
            for (parameter, argument) in self.unit.functions[index].parameters.iter().zip(&prepared) {
                let wanted = self.resolve(&parameter.kind, None)?;
                distance += mismatch(&argument.value.kind, &wanted);
            }
            if best.is_none_or(|(_, lowest)| distance <= lowest) {
                best = Some((index, distance));
            }
        }
        return Ok(best.map(|(index, _)| (index, prepared)));
    }

    fn invoke(&mut self, index: usize, arguments: Vec<Argument>, place: &Place) -> Result<Value, Error> {
        let unit = self.unit;
        let function = &unit.functions[index];
        let name = self.want(index);
        let result = self.resolve(&function.result, None)?;
        self.note(&result);
        let mut list = Vec::new();
        let mut returned: Vec<(Target, String, Type)> = Vec::new();
        for (parameter, argument) in function.parameters.iter().zip(arguments) {
            self.lines.extend(argument.lines);
            let kind = self.resolve(&parameter.kind, None)?;
            if !parameter.writes {
                let value = convert(argument.value, &kind, place)?;
                list.push(if kind == Type::Texture { format!("T_{0}, P_{0}", value.code) } else { value.code });
                continue;
            }
            let target = argument.target.ok_or_else(|| place.error("a writable argument is needed"))?;
            let holder = self.fresh("r");
            let current = convert(argument.value, &kind, place)?;
            self.lines.push(format!("var {holder}: {kind} = {};", current.code));
            list.push(format!("&{holder}"));
            returned.push((target, holder, kind));
        }
        let code = format!("{name}({})", list.join(", "));
        if returned.is_empty() {
            return Ok(Value::new(code, result));
        }
        let value = if result == Type::Void {
            self.lines.push(format!("{code};"));
            Value::new(String::new(), Type::Void)
        } else {
            let holder = self.fresh("v");
            self.lines.push(format!("let {holder} = {code};"));
            Value::new(holder, result)
        };
        for (target, holder, kind) in returned {
            let wanted = target.shape();
            let back = convert(Value::new(holder, kind), &wanted, place)?;
            self.store(&target, &back);
        }
        return Ok(value);
    }

    pub fn helper(&mut self, name: &'static str) {
        self.helpers.insert(name);
    }

    pub fn fragment(&self) -> bool {
        return self.stage == Stage::Fragment;
    }
}

pub fn convert(value: Value, kind: &Type, place: &Place) -> Result<Value, Error> {
    if value.kind == *kind {
        return Ok(value);
    }
    let mismatch = || place.error(&format!("{} cannot become {kind}", value.kind));
    if let (Type::Matrix { columns, rows }, Type::Matrix { columns: across, rows: down }) = (&value.kind, kind) {
        if across > columns || down > rows {
            return Err(mismatch());
        }
        let letters = if down < rows { format!(".{}", &"xyzw"[..*down]) } else { String::new() };
        let list: Vec<String> = (0..*across).map(|column| format!("{}[{column}]{letters}", value.code)).collect();
        return Ok(Value::new(format!("{kind}({})", list.join(", ")), kind.clone()));
    }
    let (Some(have), Some(want), Some(from), Some(to)) =
        (value.kind.size(), kind.size(), value.kind.scalar(), kind.scalar())
    else {
        return Err(mismatch());
    };
    if let Some(literal) = value.literal.filter(|_| have == 1) {
        let code = match to {
            Scalar::Float => number(literal),
            #[allow(clippy::cast_possible_truncation)]
            Scalar::Int => (literal as i32).to_string(),
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            Scalar::Uint => format!("{}u", literal as u32),
            Scalar::Bool => (literal != 0.0).to_string(),
        };
        let code = if literal < 0.0 && want == 1 { format!("({code})") } else { code };
        return Ok(if want == 1 {
            Value { code, kind: kind.clone(), literal: (to != Scalar::Bool).then_some(literal) }
        } else {
            Value::new(format!("{kind}({code})"), kind.clone())
        });
    }
    let cut = if have > want { format!("{}.{}", value.code, &"xyzw"[..want]) } else { value.code.clone() };
    if have > 1 && want > have {
        let zeros = vec![format!("{to}()"); want - have].join(", ");
        let inner = convert(value, &Type::numeric(to, have), place)?;
        return Ok(Value::new(format!("{kind}({}, {zeros})", inner.code), kind.clone()));
    }
    if have == 1 && want > 1 {
        let inner = if from == to { cut } else { format!("{to}({cut})") };
        return Ok(Value::new(format!("{kind}({inner})"), kind.clone()));
    }
    return Ok(Value::new(if from == to { cut } else { format!("{kind}({cut})") }, kind.clone()));
}

fn construct(kind: &Type, values: Vec<Value>, place: &Place) -> Result<Value, Error> {
    if let Type::Matrix { columns, rows } = kind {
        return construct_matrix(kind, *columns, *rows, values, place);
    }
    let (Some(size), Some(scalar)) = (kind.size(), kind.scalar()) else {
        return Err(place.error(&format!("{kind} cannot be built like this")));
    };
    if values.len() == 1 {
        let value = values.into_iter().next().ok_or_else(|| place.error("an empty expression"))?;
        if let Type::Matrix { .. } = value.kind {
            let column = Value::new(format!("{}[0]", value.code), vector(4));
            return convert(column, kind, place);
        }
        return convert(value, kind, place);
    }
    let mut list = Vec::new();
    let mut filled = 0;
    for value in values {
        if filled >= size {
            break;
        }
        let have = value.kind.size().ok_or_else(|| place.error(&format!("{} does not fit here", value.kind)))?;
        let take = have.min(size - filled);
        list.push(convert(value, &Type::numeric(scalar, take), place)?.code);
        filled += take;
    }
    list.extend(std::iter::repeat_n(format!("{scalar}()"), size.saturating_sub(filled)));
    return Ok(Value::new(format!("{kind}({})", list.join(", ")), kind.clone()));
}

fn construct_matrix(
    kind: &Type,
    columns: usize,
    rows: usize,
    values: Vec<Value>,
    place: &Place,
) -> Result<Value, Error> {
    if let [value] = &values[..] {
        if let Type::Matrix { columns: across, rows: down } = value.kind {
            let list: Vec<String> = (0..columns)
                .map(|column| {
                    let filler = |row: usize| if row == column { "1.0" } else { "0.0" };
                    let cells: Vec<String> = (0..rows)
                        .map(|row| {
                            if column < across && row < down {
                                return format!("{}[{column}][{row}]", value.code);
                            }
                            return filler(row).to_string();
                        })
                        .collect();
                    return format!("vec{rows}<f32>({})", cells.join(", "));
                })
                .collect();
            return Ok(Value::new(format!("{kind}({})", list.join(", ")), kind.clone()));
        }
        let value = convert(value.clone(), &FLOAT, place)?;
        let cells: Vec<String> = (0..columns * rows)
            .map(|cell| if cell / rows == cell % rows { value.code.clone() } else { "0.0".to_string() })
            .collect();
        return Ok(Value::new(format!("{kind}({})", cells.join(", ")), kind.clone()));
    }
    let mut cells = Vec::new();
    for value in values {
        let size = value.kind.size().ok_or_else(|| place.error(&format!("{} does not fit here", value.kind)))?;
        let value = convert(value, &vector(size), place)?;
        if size == 1 {
            cells.push(value.code);
        } else {
            cells.extend((0..size).map(|index| format!("{}.{}", value.code, swizzle_letters(&[index]))));
        }
    }
    if cells.len() < columns * rows {
        return Err(place.error("the matrix is missing values"));
    }
    cells.truncate(columns * rows);
    return Ok(Value::new(format!("{kind}({})", cells.join(", ")), kind.clone()));
}

fn mismatch(given: &Type, wanted: &Type) -> usize {
    if given == wanted {
        return 0;
    }
    let (Some(have), Some(want)) = (given.size(), wanted.size()) else {
        return 100;
    };
    return match (have, want) {
        (have, want) if have == want => 1,
        (1, _) => 4,
        (have, want) if have > want => 6 + have - want,
        _ => 20,
    };
}

fn float_part(kind: &Type) -> Type {
    return match item_kind(kind) {
        Type::Matrix { rows, .. } => vector(rows),
        item => item.with_scalar(Scalar::Float),
    };
}

fn item_kind(kind: &Type) -> Type {
    return match kind {
        Type::Array(item, _) => match &**item {
            Type::Matrix { rows, .. } => vector(*rows),
            item => item.clone(),
        },
        Type::Matrix { rows, .. } => vector(*rows),
        kind => kind.clone(),
    };
}

fn parts(code: &str, kind: &Type) -> Vec<(String, Type)> {
    return match kind {
        Type::Array(item, count) => (0..*count).flat_map(|index| parts(&format!("{code}[{index}]"), item)).collect(),
        Type::Matrix { columns, rows } => {
            (0..*columns).map(|column| (format!("{code}[{column}]"), vector(*rows))).collect()
        }
        kind => vec![(code.to_string(), kind.with_scalar(Scalar::Float))],
    };
}

fn unary(symbol: &str, value: Value, place: &Place) -> Result<Value, Error> {
    if symbol == "!" {
        let kind = value.kind.with_scalar(Scalar::Bool);
        let value = convert(value, &kind, place)?;
        return Ok(Value::new(format!("(!{})", value.code), kind));
    }
    let value = if value.kind.scalar() == Some(Scalar::Bool) {
        let kind = value.kind.with_scalar(Scalar::Int);
        convert(value, &kind, place)?
    } else {
        value
    };
    return Ok(match symbol {
        "+" => value,
        _ => Value {
            code: format!("({symbol}{})", value.code),
            kind: value.kind,
            literal: value.literal.filter(|_| symbol == "-").map(|literal| -literal),
        },
    });
}

fn matrix(symbol: &str, left: Value, right: Value, place: &Place) -> Result<Value, Error> {
    let code = |left: &Value, right: &Value| format!("({} {symbol} {})", left.code, right.code);
    match (left.kind.clone(), right.kind.clone()) {
        (Type::Matrix { columns, rows }, Type::Matrix { columns: across, rows: down }) => {
            if symbol != "*" {
                let right = convert(right, &left.kind.clone(), place)?;
                return Ok(Value::new(code(&left, &right), left.kind));
            }
            let shared = columns.min(down);
            let left = convert(left, &Type::Matrix { columns: shared, rows }, place)?;
            let right = convert(right, &Type::Matrix { columns: across, rows: shared }, place)?;
            return Ok(Value::new(code(&left, &right), Type::Matrix { columns: across, rows }));
        }
        (Type::Matrix { columns, rows }, Type::Vector(..)) if symbol == "*" => {
            let right = convert(right, &vector(columns), place)?;
            return Ok(Value::new(code(&left, &right), vector(rows)));
        }
        (Type::Vector(..), Type::Matrix { columns, rows }) if symbol == "*" => {
            let left = convert(left, &vector(rows), place)?;
            return Ok(Value::new(code(&left, &right), vector(columns)));
        }
        (Type::Matrix { columns, rows }, Type::Scalar(_)) => {
            let right = convert(right, &FLOAT, place)?;
            let kind = Type::Matrix { columns, rows };
            if symbol == "/" {
                return Ok(Value::new(format!("({} * (1.0 / {}))", left.code, right.code), kind));
            }
            return Ok(Value::new(code(&left, &right), kind));
        }
        (Type::Scalar(_), Type::Matrix { columns, rows }) if symbol == "*" => {
            let left = convert(left, &FLOAT, place)?;
            return Ok(Value::new(code(&left, &right), Type::Matrix { columns, rows }));
        }
        (left, right) => return Err(place.error(&format!("{left} {symbol} {right} is not defined"))),
    }
}
