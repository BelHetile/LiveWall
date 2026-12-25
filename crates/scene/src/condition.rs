use serde_json::Value;

const COMPARISONS: [&str; 8] = ["===", "!==", "==", "!=", "<=", ">=", "<", ">"];

struct Expression<'a> {
    rest: &'a str,
    find: &'a dyn Fn(&str) -> Option<Value>,
}

pub fn holds(text: &str, find: &dyn Fn(&str) -> Option<Value>) -> bool {
    let mut expression = Expression { rest: text, find };
    let result = expression.either().filter(|_| expression.rest.trim().is_empty());
    return result.is_none_or(|value| truthy(&value));
}

impl Expression<'_> {
    fn eat(&mut self, word: &str) -> bool {
        self.rest = self.rest.trim_start();
        let found = self.rest.strip_prefix(word);
        self.rest = found.unwrap_or(self.rest);
        return found.is_some();
    }

    fn either(&mut self) -> Option<Value> {
        let mut value = self.both()?;
        while self.eat("||") {
            let other = self.both()?;
            value = if truthy(&value) { value } else { other };
        }
        return Some(value);
    }

    fn both(&mut self) -> Option<Value> {
        let mut value = self.comparison()?;
        while self.eat("&&") {
            let other = self.comparison()?;
            value = if truthy(&value) { other } else { value };
        }
        return Some(value);
    }

    fn comparison(&mut self) -> Option<Value> {
        let left = self.single()?;
        let Some(sign) = COMPARISONS.into_iter().find(|sign| self.eat(sign)) else { return Some(left) };
        let right = self.single()?;
        let order = || number(&left)?.partial_cmp(&number(&right)?);
        return Some(Value::Bool(match sign {
            "==" | "===" => equal(&left, &right),
            "!=" | "!==" => !equal(&left, &right),
            "<=" => order().is_some_and(std::cmp::Ordering::is_le),
            ">=" => order().is_some_and(std::cmp::Ordering::is_ge),
            "<" => order().is_some_and(std::cmp::Ordering::is_lt),
            _ => order().is_some_and(std::cmp::Ordering::is_gt),
        }));
    }

    fn single(&mut self) -> Option<Value> {
        if self.eat("!") {
            return self.single().map(|value| Value::Bool(!truthy(&value)));
        }
        if self.eat("(") {
            let value = self.either()?;
            return self.eat(")").then_some(value);
        }
        for quote in ["\"", "'"] {
            if self.eat(quote) {
                let (text, rest) = self.rest.split_once(quote)?;
                self.rest = rest;
                return Some(Value::from(text));
            }
        }
        let end = self.rest.find(|letter: char| !letter.is_alphanumeric() && !"_$.-".contains(letter));
        let (word, rest) = self.rest.split_at(end.unwrap_or(self.rest.len()));
        self.rest = rest;
        return match word {
            "" => None,
            "true" => Some(Value::Bool(true)),
            "false" => Some(Value::Bool(false)),
            _ => match word.parse::<f64>() {
                Ok(number) => Some(Value::from(number)),
                Err(_) => (self.find)(word.strip_suffix(".value").unwrap_or(word)),
            },
        };
    }
}

fn number(value: &Value) -> Option<f64> {
    return match value {
        Value::Bool(on) => Some(f64::from(u8::from(*on))),
        Value::Number(number) => number.as_f64(),
        Value::String(text) if text.trim().is_empty() => Some(0.0),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    };
}

fn equal(left: &Value, right: &Value) -> bool {
    if let (Value::String(left), Value::String(right)) = (left, right) {
        return left == right;
    }
    return match (number(left), number(right)) {
        (Some(left), Some(right)) => (left - right).abs() < f64::EPSILON,
        _ => left == right,
    };
}

fn truthy(value: &Value) -> bool {
    return match value {
        Value::Null => false,
        Value::Bool(on) => *on,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    };
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn check(text: &str) -> bool {
        let values = json!({ "mode": "dual", "cycle": true, "track": "1", "speed": 2.5, "off": false, "none": null });
        return holds(text, &|name| values.get(name).cloned());
    }

    #[test]
    fn conditions_compare_like_the_original() {
        for text in [
            "mode.value == \"dual\"",
            "mode.value == 'dual' && cycle.value",
            "cycle.value == true",
            "cycle.value==1",
            "track.value==1",
            "!off.value",
            "off.value == 0",
            "speed.value > 2 && speed.value <= 2.5",
            "off.value || (mode.value != \"single\" && track.value === \"1\")",
        ] {
            assert!(check(text), "{text}");
        }
        for text in
            ["mode.value == \"single\"", "cycle.value == 0", "off.value", "none.value", "speed.value < -1", "!cycle"]
        {
            assert!(!check(text), "{text}");
        }
    }

    #[test]
    fn unreadable_conditions_hide_nothing() {
        for text in ["", "value==ture", "mode.value ==", "(cycle.value", "cycle.value )", "mode.value = 1", "\"open"] {
            assert!(check(text), "{text}");
        }
    }
}
