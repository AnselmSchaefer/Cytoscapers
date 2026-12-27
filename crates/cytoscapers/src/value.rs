//! Property values and borrowed typed column views.

use std::collections::BTreeMap;

/// Arbitrary application data value stored on a node or edge.
///
/// Distinct variants preserve the difference between missing keys, explicit
/// `null`, integer `0`, floating-point `0.0`, strings, arrays, and objects
/// across JSON round trips.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Explicit JSON `null`.
    Null,
    /// Boolean value.
    Bool(bool),
    /// Signed 64-bit integer.
    Int(i64),
    /// IEEE-754 floating-point number.
    Float(f64),
    /// UTF-8 string.
    String(String),
    /// Ordered sequence of values.
    Array(Vec<Value>),
    /// Key-ordered map of values.
    Object(BTreeMap<String, Value>),
}

impl Value {
    /// Returns the value as `f64` if it is numeric (`Int` or `Float`).
    #[inline]
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Float(v) => Some(*v),
            Value::Int(v) => Some(*v as f64),
            _ => None,
        }
    }

    /// Returns the value as `i64` if it is [`Value::Int`].
    #[inline]
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(v) => Some(*v),
            _ => None,
        }
    }

    /// Returns the value as `u32` if it is a non-negative integer fitting in `u32`.
    #[inline]
    pub fn as_u32(&self) -> Option<u32> {
        match self {
            Value::Int(v) => u32::try_from(*v).ok(),
            _ => None,
        }
    }

    /// Returns the value as `bool` if it is [`Value::Bool`].
    #[inline]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(v) => Some(*v),
            _ => None,
        }
    }

    /// Returns the value as `&str` if it is [`Value::String`].
    #[inline]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns `true` if the value is [`Value::Null`].
    #[inline]
    pub const fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }
}

impl From<bool> for Value {
    #[inline]
    fn from(v: bool) -> Self {
        Value::Bool(v)
    }
}

impl From<u32> for Value {
    #[inline]
    fn from(v: u32) -> Self {
        Value::Int(i64::from(v))
    }
}

impl From<i64> for Value {
    #[inline]
    fn from(v: i64) -> Self {
        Value::Int(v)
    }
}

impl From<f64> for Value {
    #[inline]
    fn from(v: f64) -> Self {
        Value::Float(v)
    }
}

impl From<String> for Value {
    #[inline]
    fn from(v: String) -> Self {
        Value::String(v)
    }
}

impl From<&str> for Value {
    #[inline]
    fn from(v: &str) -> Self {
        Value::String(v.to_owned())
    }
}

#[cfg(feature = "json")]
impl Value {
    /// Converts a `serde_json::Value` into a [`Value`].
    pub fn from_json(json: &serde_json::Value) -> Self {
        match json {
            serde_json::Value::Null => Value::Null,
            serde_json::Value::Bool(b) => Value::Bool(*b),
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Value::Int(i)
                } else if let Some(f) = n.as_f64() {
                    Value::Float(f)
                } else {
                    Value::Null
                }
            }
            serde_json::Value::String(s) => Value::String(s.clone()),
            serde_json::Value::Array(items) => {
                Value::Array(items.iter().map(Value::from_json).collect())
            }
            serde_json::Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), Value::from_json(v)))
                    .collect(),
            ),
        }
    }

    /// Converts this [`Value`] into a `serde_json::Value`.
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Value::Null => serde_json::Value::Null,
            Value::Bool(b) => serde_json::Value::Bool(*b),
            Value::Int(i) => serde_json::Value::Number((*i).into()),
            Value::Float(f) => serde_json::Number::from_f64(*f)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null),
            Value::String(s) => serde_json::Value::String(s.clone()),
            Value::Array(items) => {
                serde_json::Value::Array(items.iter().map(Value::to_json).collect())
            }
            Value::Object(map) => {
                let mut out = serde_json::Map::with_capacity(map.len());
                for (k, v) in map {
                    out.insert(k.clone(), v.to_json());
                }
                serde_json::Value::Object(out)
            }
        }
    }
}

/// Borrowed view of a dense, typed property column with per-row presence flags.
///
/// Dense row indices are valid only for the lifetime of the enclosing
/// [`crate::GraphRead`] borrow.
#[derive(Debug, Clone, Copy)]
pub struct TypedColumnRef<'a, T> {
    values: &'a [T],
    present: &'a [bool],
}

impl<'a, T> TypedColumnRef<'a, T> {
    #[inline]
    pub(crate) const fn new(values: &'a [T], present: &'a [bool]) -> Self {
        Self { values, present }
    }

    /// Number of dense rows in the column.
    #[inline]
    pub const fn len(&self) -> usize {
        self.values.len()
    }

    /// Returns `true` when there are no rows.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.values.len() == 0
    }

    /// Contiguous slice of raw column values indexed by dense row.
    ///
    /// Entries where `present()[row]` is `false` hold a placeholder default value.
    #[inline]
    pub const fn values(&self) -> &'a [T] {
        self.values
    }

    /// Contiguous slice of presence flags indexed by dense row.
    #[inline]
    pub const fn present(&self) -> &'a [bool] {
        self.present
    }

    /// Returns `Some(&value)` if `row` is in bounds and marked present.
    #[inline]
    pub fn get(&self, row: usize) -> Option<&'a T> {
        if *self.present.get(row)? {
            self.values.get(row)
        } else {
            None
        }
    }

    /// Returns `true` if every row in the column has a value present.
    #[inline]
    pub fn all_present(&self) -> bool {
        self.present.iter().all(|&p| p)
    }
}
