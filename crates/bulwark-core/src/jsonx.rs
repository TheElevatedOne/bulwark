//! Small serde_json helpers that give the profile code nlohmann-like access: mutable paths that create what is
//! missing, lenient integer reads and numeric equality (5 == 5.0).

use serde_json::{Map, Value};

pub type Json = Value;

pub trait JsonExt {
    /// Mutable member access; turns a non-object into an empty object and inserts `null` for a missing key.
    fn at(&mut self, key: &str) -> &mut Value;
    /// Mutable element access; turns a non-array into an array and pads it with `null`.
    fn at_i(&mut self, index: usize) -> &mut Value;
}

impl JsonExt for Value {
    fn at(&mut self, key: &str) -> &mut Value {
        if !self.is_object() {
            *self = Value::Object(Map::new());
        }
        match self {
            Value::Object(m) => m.entry(key.to_string()).or_insert(Value::Null),
            _ => unreachable!(),
        }
    }

    fn at_i(&mut self, index: usize) -> &mut Value {
        if !self.is_array() {
            *self = Value::Array(Vec::new());
        }
        match self {
            Value::Array(a) => {
                if a.len() <= index {
                    a.resize(index + 1, Value::Null);
                }
                &mut a[index]
            }
            _ => unreachable!(),
        }
    }
}

/// The integer value of a JSON number (floats truncate, like nlohmann's get<int>), `None` for anything else.
pub fn as_int(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_u64().map(|u| u as i64)).or_else(|| n.as_f64().map(|f| f as i64)),
        _ => None,
    }
}

/// Number -> its value, bool -> 0/1, anything else -> `fallback`.
pub fn iv(v: &Value, fallback: i64) -> i64 {
    match v {
        Value::Bool(b) => *b as i64,
        _ => as_int(v).unwrap_or(fallback),
    }
}

pub fn str_of(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// Structural equality that compares numbers by value (like nlohmann's operator==).
pub fn json_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_i64(), y.as_i64(), x.as_u64(), y.as_u64()) {
            (Some(i), Some(j), _, _) => i == j,
            (_, _, Some(i), Some(j)) => i == j,
            _ => x.as_f64() == y.as_f64(),
        },
        (Value::Array(x), Value::Array(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| json_eq(p, q)),
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, v)| y.get(k).is_some_and(|w| json_eq(v, w)))
        }
        _ => a == b,
    }
}

/// Compact JSON text, like nlohmann's dump().
pub fn dump(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

/// Indented JSON text, like nlohmann's dump(2).
pub fn dump_pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}
