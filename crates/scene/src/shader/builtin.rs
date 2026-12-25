use crate::Error;
use crate::shader::emit::{Emitter, Value, convert};
use crate::shader::token::Place;
use crate::shader::types::{BOOL, FLOAT, INT, Scalar, Type, vector};

const FLOATS: &[(&str, &str)] = &[
    ("sin", "sin"),
    ("cos", "cos"),
    ("tan", "tan"),
    ("asin", "asin"),
    ("acos", "acos"),
    ("sinh", "sinh"),
    ("cosh", "cosh"),
    ("tanh", "tanh"),
    ("exp", "exp"),
    ("exp2", "exp2"),
    ("log", "log"),
    ("log2", "log2"),
    ("sqrt", "sqrt"),
    ("inversesqrt", "inverseSqrt"),
    ("rsqrt", "inverseSqrt"),
    ("floor", "floor"),
    ("ceil", "ceil"),
    ("round", "round"),
    ("roundEven", "round"),
    ("trunc", "trunc"),
    ("fract", "fract"),
    ("frac", "fract"),
    ("saturate", "saturate"),
    ("radians", "radians"),
    ("degrees", "degrees"),
];

const INVERSE_2: &str = "fn inverse_2(m: mat2x2<f32>) -> mat2x2<f32> {
  return mat2x2<f32>(m[1][1], -m[0][1], -m[1][0], m[0][0]) * (1.0 / determinant(m));
}
";

const INVERSE_3: &str = "fn inverse_3(m: mat3x3<f32>) -> mat3x3<f32> {
  let a = cross(m[1], m[2]);
  let b = cross(m[2], m[0]);
  let c = cross(m[0], m[1]);
  return transpose(mat3x3<f32>(a, b, c)) * (1.0 / dot(m[2], c));
}
";

const INVERSE_4: &str = "fn inverse_4(source: mat4x4<f32>) -> mat4x4<f32> {
  var left = source;
  var right = mat4x4<f32>(1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0);
  for (var step = 0; step < 4; step++) {
    var best = step;
    for (var other = step + 1; other < 4; other++) {
      if (abs(left[other][step]) > abs(left[best][step])) { best = other; }
    }
    let left_row = left[best];
    let right_row = right[best];
    left[best] = left[step];
    right[best] = right[step];
    let scale = 1.0 / left_row[step];
    left[step] = left_row * scale;
    right[step] = right_row * scale;
    for (var other = 0; other < 4; other++) {
      if (other != step) {
        let factor = left[other][step];
        left[other] = left[other] - left[step] * factor;
        right[other] = right[other] - right[step] * factor;
      }
    }
  }
  return right;
}
";

pub fn helper(name: &str) -> &'static str {
    return match name {
        "inverse_2" => INVERSE_2,
        "inverse_3" => INVERSE_3,
        _ => INVERSE_4,
    };
}

struct Call<'a, 'b> {
    emitter: &'a mut Emitter<'b>,
    name: &'a str,
    place: &'a Place,
}

pub fn call(emitter: &mut Emitter<'_>, name: &str, values: Vec<Value>, place: &Place) -> Result<Value, Error> {
    return Call { emitter, name, place }.run(values);
}

impl Call<'_, '_> {
    fn wrong(&self) -> Error {
        return self.place.error(&format!("“{}” is called with unexpected arguments", self.name));
    }

    fn exactly<const N: usize>(&self, values: Vec<Value>) -> Result<[Value; N], Error> {
        return values.try_into().map_err(|_| self.wrong());
    }

    fn convert(&self, value: Value, kind: &Type) -> Result<Value, Error> {
        return convert(value, kind, self.place);
    }

    fn float(&self, value: Value) -> Result<Value, Error> {
        let kind = value.kind.with_scalar(Scalar::Float);
        return self.convert(value, &kind);
    }

    fn together(&self, values: Vec<Value>, floats: bool) -> Result<Vec<Value>, Error> {
        let sizes: Option<Vec<usize>> = values.iter().map(|value| value.kind.size()).collect();
        let size = sizes.ok_or_else(|| self.wrong())?.into_iter().filter(|size| *size > 1).min().unwrap_or(1);
        let widest = values.iter().filter_map(|value| value.kind.scalar()).max().unwrap_or(Scalar::Float);
        let scalar = if floats { Scalar::Float } else { widest.max(Scalar::Int) };
        let kind = Type::numeric(scalar, size);
        return values.into_iter().map(|value| self.convert(value, &kind)).collect();
    }

    fn plain(&self, function: &str, values: Vec<Value>, floats: bool) -> Result<Value, Error> {
        let values = self.together(values, floats)?;
        let kind = values.first().ok_or_else(|| self.wrong())?.kind.clone();
        let list: Vec<&str> = values.iter().map(|value| value.code.as_str()).collect();
        return Ok(Value::new(format!("{function}({})", list.join(", ")), kind));
    }

    #[allow(clippy::too_many_lines)]
    fn run(mut self, values: Vec<Value>) -> Result<Value, Error> {
        let name = self.name;
        if let Some((_, function)) = FLOATS.iter().find(|(known, _)| *known == name) {
            let [value] = self.exactly(values)?;
            let value = self.float(value)?;
            return Ok(Value::new(format!("{function}({})", value.code), value.kind));
        }
        if let Some(size) = name.strip_prefix("CAST") {
            return self.cast(size, values);
        }
        if name.starts_with("tex") {
            return self.sample(values);
        }
        return match name {
            "abs" | "sign" => self.plain(name, self.exactly::<1>(values)?.into(), false),
            "min" | "max" => self.plain(name, self.exactly::<2>(values)?.into(), false),
            "clamp" => self.plain(name, self.exactly::<3>(values)?.into(), false),
            "step" => self.plain(name, self.exactly::<2>(values)?.into(), true),
            "smoothstep" => self.smoothstep(values),
            "mix" | "lerp" => self.mix(values),
            "mad" | "fma" => self.plain("fma", self.exactly::<3>(values)?.into(), true),
            "pow" => self.power(values),
            "atan" if values.len() == 1 => self.plain("atan", values, true),
            "atan" | "atan2" => self.plain("atan2", self.exactly::<2>(values)?.into(), true),
            "rcp" => {
                let [value] = self.exactly(values)?;
                let value = self.float(value)?;
                Ok(Value::new(format!("(1.0 / {})", value.code), value.kind))
            }
            "log10" => {
                let [value] = self.exactly(values)?;
                let value = self.float(value)?;
                Ok(Value::new(format!("(log({}) * 0.4342945)", value.code), value.kind))
            }
            "mod" => self.remainder(values, "floor"),
            "fmod" => self.remainder(values, "trunc"),
            "mul" => {
                let [left, right] = self.exactly(values)?;
                if left.kind.size().is_some() && right.kind.size().is_some() {
                    if left.kind.size() != Some(1) && right.kind.size() != Some(1) {
                        return self.dot(vec![left, right]);
                    }
                    return self.emitter.binary("*", left, right, self.place);
                }
                self.emitter.binary("*", right, left, self.place)
            }
            "dot" => self.dot(values),
            "cross" => {
                let [left, right] = self.exactly(values)?;
                let (left, right) = (self.convert(left, &vector(3))?, self.convert(right, &vector(3))?);
                Ok(Value::new(format!("cross({}, {})", left.code, right.code), vector(3)))
            }
            "length" => {
                let [value] = self.exactly(values)?;
                let value = self.float(value)?;
                let function = if value.kind == FLOAT { "abs" } else { "length" };
                Ok(Value::new(format!("{function}({})", value.code), FLOAT))
            }
            "distance" => {
                let values = self.together(self.exactly::<2>(values)?.into(), true)?;
                let function = if values[0].kind == FLOAT { "abs" } else { "length" };
                Ok(Value::new(format!("{function}({} - {})", values[0].code, values[1].code), FLOAT))
            }
            "normalize" => {
                let [value] = self.exactly(values)?;
                let value = self.float(value)?;
                let function = if value.kind == FLOAT { "sign" } else { "normalize" };
                Ok(Value::new(format!("{function}({})", value.code), value.kind))
            }
            "reflect" => self.plain("reflect", self.exactly::<2>(values)?.into(), true),
            "refract" => {
                let [incident, normal, ratio] = self.exactly(values)?;
                let pair = self.together(vec![incident, normal], true)?;
                let ratio = self.convert(ratio, &FLOAT)?;
                let code = format!("refract({}, {}, {})", pair[0].code, pair[1].code, ratio.code);
                Ok(Value::new(code, pair[0].kind.clone()))
            }
            "transpose" => {
                let [value] = self.exactly(values)?;
                let Type::Matrix { columns, rows } = value.kind else { return Err(self.wrong()) };
                Ok(Value::new(format!("transpose({})", value.code), Type::Matrix { columns: rows, rows: columns }))
            }
            "determinant" => {
                let [value] = self.exactly(values)?;
                Ok(Value::new(format!("determinant({})", value.code), FLOAT))
            }
            "inverse" => {
                let [value] = self.exactly(values)?;
                let function = match value.kind {
                    Type::Matrix { columns: 2, rows: 2 } => "inverse_2",
                    Type::Matrix { columns: 3, rows: 3 } => "inverse_3",
                    Type::Matrix { columns: 4, rows: 4 } => "inverse_4",
                    _ => return Err(self.wrong()),
                };
                self.emitter.helper(function);
                Ok(Value::new(format!("{function}({})", value.code), value.kind))
            }
            "dFdx" | "ddx" | "dFdy" | "ddy" | "fwidth" => {
                let [value] = self.exactly(values)?;
                let value = self.float(value)?;
                if !self.emitter.fragment() {
                    return Ok(Value::new(format!("{}()", value.kind), value.kind));
                }
                let function = match name {
                    "dFdx" | "ddx" => "dpdx",
                    "fwidth" => "fwidth",
                    _ => "dpdy",
                };
                Ok(Value::new(format!("{function}({})", value.code), value.kind))
            }
            "any" | "all" => {
                let [value] = self.exactly(values)?;
                let kind = value.kind.with_scalar(Scalar::Bool);
                let value = self.convert(value, &kind)?;
                let code = if kind == BOOL { value.code } else { format!("{name}({})", value.code) };
                Ok(Value::new(code, BOOL))
            }
            "not" => {
                let [value] = self.exactly(values)?;
                let kind = value.kind.with_scalar(Scalar::Bool);
                Ok(Value::new(format!("(!{})", self.convert(value, &kind)?.code), kind))
            }
            "lessThan" => self.compare(values, "<"),
            "lessThanEqual" => self.compare(values, "<="),
            "greaterThan" => self.compare(values, ">"),
            "greaterThanEqual" => self.compare(values, ">="),
            "equal" => self.compare(values, "=="),
            "notEqual" => self.compare(values, "!="),
            _ => Err(self.place.error(&format!("the function “{name}” is unknown"))),
        };
    }

    fn compare(&mut self, values: Vec<Value>, symbol: &str) -> Result<Value, Error> {
        let values = self.together(self.exactly::<2>(values)?.into(), false)?;
        let kind = values[0].kind.with_scalar(Scalar::Bool);
        return Ok(Value::new(format!("({} {symbol} {})", values[0].code, values[1].code), kind));
    }

    fn dot(&mut self, values: Vec<Value>) -> Result<Value, Error> {
        let values = self.together(self.exactly::<2>(values)?.into(), true)?;
        let (left, right) = (&values[0], &values[1]);
        if left.kind == FLOAT {
            return Ok(Value::new(format!("({} * {})", left.code, right.code), FLOAT));
        }
        return Ok(Value::new(format!("dot({}, {})", left.code, right.code), FLOAT));
    }

    fn mix(&mut self, values: Vec<Value>) -> Result<Value, Error> {
        let [from, to, amount] = self.exactly(values)?;
        if amount.kind.scalar() == Some(Scalar::Bool) {
            let pair = self.together(vec![from, to], true)?;
            let wide = Type::numeric(Scalar::Bool, pair[0].kind.size().unwrap_or(1));
            let amount = self.convert(amount, &wide)?;
            let code = format!("select({}, {}, {})", pair[0].code, pair[1].code, amount.code);
            return Ok(Value::new(code, pair[0].kind.clone()));
        }
        return self.plain("mix", vec![from, to, amount], true);
    }

    fn smoothstep(&mut self, values: Vec<Value>) -> Result<Value, Error> {
        let values = self.together(self.exactly::<3>(values)?.into(), true)?;
        let [low, high, value] = &values[..] else { return Err(self.wrong()) };
        let kind = value.kind.clone();
        let ratio = format!("saturate(({2} - {0}) / ({1} - {0}))", low.code, high.code, value.code);
        return Ok(Value::new(format!("smoothstep({kind}(0.0), {kind}(1.0), {ratio})"), kind));
    }

    fn power(&mut self, values: Vec<Value>) -> Result<Value, Error> {
        let [base, exponent] = self.exactly(values)?;
        let literal = exponent.literal;
        let values = self.together(vec![base, exponent], true)?;
        let kind = values[0].kind.clone();
        let base = &values[0].code;
        let code = match literal {
            Some(1.0) => base.clone(),
            Some(2.0) => format!("({base} * {base})"),
            Some(3.0) => format!("({base} * {base} * {base})"),
            Some(4.0) => format!("(({base} * {base}) * ({base} * {base}))"),
            _ => format!("pow(max({base}, {kind}(0.0)), {})", values[1].code),
        };
        return Ok(Value::new(code, kind));
    }

    fn remainder(&mut self, values: Vec<Value>, rounding: &str) -> Result<Value, Error> {
        let whole = values.iter().all(|value| value.kind.scalar() < Some(Scalar::Float));
        let values = self.together(self.exactly::<2>(values)?.into(), !whole)?;
        let (left, right) = (&values[0].code, &values[1].code);
        let kind = values[0].kind.clone();
        if whole {
            return Ok(Value::new(format!("({left} % {right})"), kind));
        }
        return Ok(Value::new(format!("({left} - {right} * {rounding}({left} / {right}))"), kind));
    }

    fn cast(&mut self, size: &str, values: Vec<Value>) -> Result<Value, Error> {
        let [value] = self.exactly(values)?;
        let kind = match size {
            "2" => vector(2),
            "3" => vector(3),
            "4" => vector(4),
            "U" => INT,
            "3X3" => Type::Matrix { columns: 3, rows: 3 },
            _ => return Err(self.wrong()),
        };
        if matches!((&value.kind, &kind), (Type::Matrix { .. }, Type::Vector(..))) {
            return Err(self.wrong());
        }
        return self.convert(value, &kind);
    }

    fn sample(&mut self, values: Vec<Value>) -> Result<Value, Error> {
        let mut values = values.into_iter();
        let source = values.next().filter(|value| value.kind == Type::Texture).ok_or_else(|| self.wrong())?.code;
        let place = self.convert(values.next().ok_or_else(|| self.wrong())?, &vector(2))?.code;
        let extra = match values.next() {
            Some(value) => Some(self.convert(value, &FLOAT)?.code),
            None => None,
        };
        let level = self.name.to_ascii_lowercase().ends_with("lod");
        let code = match extra {
            Some(extra) if level => format!("textureSampleLevel(T_{source}, P_{source}, {place}, {extra})"),
            _ if !self.emitter.fragment() => format!("textureSampleLevel(T_{source}, P_{source}, {place}, 0.0)"),
            Some(extra) => format!("textureSampleBias(T_{source}, P_{source}, {place}, {extra})"),
            None => format!("textureSample(T_{source}, P_{source}, {place})"),
        };
        return Ok(Value::new(code, vector(4)));
    }
}
