use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scalar {
    Bool,
    Int,
    Uint,
    Float,
}

impl fmt::Display for Scalar {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        return formatter.write_str(match self {
            Self::Bool => "bool",
            Self::Int => "i32",
            Self::Uint => "u32",
            Self::Float => "f32",
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Type {
    Void,
    Scalar(Scalar),
    Vector(Scalar, usize),
    Matrix { columns: usize, rows: usize },
    Texture,
    Array(Box<Type>, usize),
    Struct(String),
}

pub const FLOAT: Type = Type::Scalar(Scalar::Float);
pub const INT: Type = Type::Scalar(Scalar::Int);
pub const BOOL: Type = Type::Scalar(Scalar::Bool);

pub fn vector(size: usize) -> Type {
    return Type::numeric(Scalar::Float, size);
}

impl Type {
    pub fn numeric(scalar: Scalar, size: usize) -> Self {
        return if size == 1 { Self::Scalar(scalar) } else { Self::Vector(scalar, size) };
    }

    pub fn named(name: &str) -> Option<Self> {
        let fixed = match name {
            "void" => Self::Void,
            "bool" => BOOL,
            "int" => INT,
            "uint" => Self::Scalar(Scalar::Uint),
            "float" | "half" | "double" | "fixed" => FLOAT,
            _ if name.starts_with("sampler") => Self::Texture,
            _ => return sized(name),
        };
        return Some(fixed);
    }

    pub fn scalar(&self) -> Option<Scalar> {
        return match self {
            Self::Scalar(scalar) | Self::Vector(scalar, _) => Some(*scalar),
            Self::Matrix { .. } => Some(Scalar::Float),
            _ => None,
        };
    }

    pub fn size(&self) -> Option<usize> {
        return match self {
            Self::Scalar(_) => Some(1),
            Self::Vector(_, size) => Some(*size),
            _ => None,
        };
    }

    pub fn components(&self) -> Option<usize> {
        return match self {
            Self::Matrix { columns, rows } => Some(columns * rows),
            _ => self.size(),
        };
    }

    #[must_use]
    pub fn with_scalar(&self, scalar: Scalar) -> Self {
        return self.size().map_or_else(|| self.clone(), |size| Self::numeric(scalar, size));
    }

    pub fn uniform_size(&self) -> usize {
        return match self {
            Self::Void | Self::Texture | Self::Struct(_) => 0,
            Self::Scalar(_) => 4,
            Self::Vector(_, size) => size * 4,
            Self::Matrix { columns, rows: 2 } => columns * 8,
            Self::Matrix { columns, .. } => columns * 16,
            Self::Array(item, count) => item.uniform_size().next_multiple_of(16) * count,
        };
    }
}

fn sized(name: &str) -> Option<Type> {
    let digits = name.find(|letter: char| letter.is_ascii_digit())?;
    let (word, rest) = name.split_at(digits);
    let side = |text: &str| text.parse::<usize>().ok().filter(|count| (2..=4).contains(count));
    let scalar = match word {
        "vec" | "float" | "half" | "fixed" | "mat" => Scalar::Float,
        "ivec" | "int" => Scalar::Int,
        "uvec" | "uint" => Scalar::Uint,
        "bvec" | "bool" => Scalar::Bool,
        _ => return None,
    };
    if let Some((first, second)) = rest.split_once('x') {
        let (first, second) = (side(first)?, side(second)?);
        let (columns, rows) = if word == "mat" { (first, second) } else { (second, first) };
        return (scalar == Scalar::Float).then_some(Type::Matrix { columns, rows });
    }
    let count = side(rest)?;
    return Some(if word == "mat" {
        Type::Matrix { columns: count, rows: count }
    } else {
        Type::Vector(scalar, count)
    });
}

impl fmt::Display for Type {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        return match self {
            Self::Void => formatter.write_str("void"),
            Self::Scalar(scalar) => write!(formatter, "{scalar}"),
            Self::Vector(scalar, size) => write!(formatter, "vec{size}<{scalar}>"),
            Self::Matrix { columns, rows } => write!(formatter, "mat{columns}x{rows}<f32>"),
            Self::Texture => formatter.write_str("texture_2d<f32>"),
            Self::Array(item, count) => write!(formatter, "array<{item}, {count}>"),
            Self::Struct(name) => write!(formatter, "S_{name}"),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_naming_schemes_are_known() {
        assert_eq!(Type::named("vec3"), Some(vector(3)));
        assert_eq!(Type::named("float3"), Some(vector(3)));
        assert_eq!(Type::named("ivec2"), Some(Type::Vector(Scalar::Int, 2)));
        assert_eq!(Type::named("mat4"), Some(Type::Matrix { columns: 4, rows: 4 }));
        assert_eq!(Type::named("mat4x3"), Some(Type::Matrix { columns: 4, rows: 3 }));
        assert_eq!(Type::named("float3x4"), Some(Type::Matrix { columns: 4, rows: 3 }));
        assert_eq!(Type::named("sampler2D"), Some(Type::Texture));
        assert_eq!(Type::named("vec5"), None);
        assert_eq!(Type::named("color1"), None);
    }

    #[test]
    fn uniform_sizes_follow_the_buffer_layout() {
        assert_eq!(vector(3).uniform_size(), 12);
        assert_eq!(Type::Array(Box::new(FLOAT), 16).uniform_size(), 256);
        assert_eq!(Type::Matrix { columns: 4, rows: 3 }.uniform_size(), 64);
        assert_eq!(Type::Matrix { columns: 2, rows: 2 }.uniform_size(), 16);
    }
}
