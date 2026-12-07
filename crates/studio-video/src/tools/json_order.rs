//! JSON.stringify preserves object insertion order. serde_json's default map sorts its keys.
//! Keep the wire order alongside the validated Value when hashing or embedding serialized JSON.

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::fmt;

#[derive(Default, Clone)]
pub(super) enum Order {
    #[default]
    Scalar,
    Object(Vec<(String, Order)>),
    Array(Vec<Order>),
}

impl Order {
    pub(super) fn fields(names: &[&str]) -> Self {
        Self::Object(
            names
                .iter()
                .map(|s| (s.to_string(), Self::Scalar))
                .collect(),
        )
    }
    pub(super) fn field(&self, name: &str) -> &Self {
        if let Self::Object(fields) = self
            && let Some((_, child)) = fields.iter().find(|(k, _)| k == name)
        {
            return child;
        }
        &Self::Scalar
    }
    pub(super) fn index(&self, i: usize) -> &Self {
        match self {
            Self::Array(items) => items.get(i).unwrap_or(&Self::Scalar),
            _ => &Self::Scalar,
        }
    }
    pub(super) fn set(&mut self, name: &str, value: Self) {
        if let Self::Object(fields) = self {
            if let Some((_, child)) = fields.iter_mut().find(|(k, _)| k == name) {
                *child = value;
            } else {
                fields.push((name.into(), value));
            }
        }
    }
}

impl<'de> Deserialize<'de> for Order {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Keys;
        impl<'de> Visitor<'de> for Keys {
            type Value = Order;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON value")
            }
            fn visit_unit<E>(self) -> Result<Order, E> {
                Ok(Order::Scalar)
            }
            fn visit_bool<E>(self, _: bool) -> Result<Order, E> {
                Ok(Order::Scalar)
            }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Order, E> {
                Ok(Order::Scalar)
            }
            fn visit_i64<E>(self, _: i64) -> Result<Order, E> {
                Ok(Order::Scalar)
            }
            fn visit_u64<E>(self, _: u64) -> Result<Order, E> {
                Ok(Order::Scalar)
            }
            fn visit_f64<E>(self, _: f64) -> Result<Order, E> {
                Ok(Order::Scalar)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut a: A) -> Result<Order, A::Error> {
                let mut items = Vec::new();
                while let Some(child) = a.next_element()? {
                    items.push(child);
                }
                Ok(Order::Array(items))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut a: A) -> Result<Order, A::Error> {
                let mut fields: Vec<(String, Order)> = Vec::new();
                let mut positions = std::collections::HashMap::new();
                while let Some((key, child)) = a.next_entry::<String, Order>()? {
                    if let Some(&index) = positions.get(&key) {
                        let field: &mut (String, Order) = &mut fields[index];
                        field.1 = child;
                    } else {
                        positions.insert(key.clone(), fields.len());
                        fields.push((key, child));
                    }
                }
                // JS lists array-index property names first, in numeric order.
                fields.sort_by_key(|(k, _)| {
                    k.parse::<u32>()
                        .ok()
                        .filter(|n| *n < u32::MAX && n.to_string() == *k)
                        .unwrap_or(u32::MAX)
                });
                Ok(Order::Object(fields))
            }
        }
        d.deserialize_any(Keys)
    }
}

fn js_number(n: &serde_json::Number) -> String {
    let Some(value) = n.as_f64() else {
        return n.to_string();
    };
    if value == 0.0 {
        return "0".into();
    }
    if (1e-6..1e21).contains(&value.abs()) {
        return value.to_string();
    }
    let exp = format!("{value:e}");
    let Some((mantissa, exponent)) = exp.split_once('e') else {
        return exp;
    };
    if exponent.starts_with('-') {
        exp
    } else {
        format!("{mantissa}e+{exponent}")
    }
}

pub(super) fn stringify(value: &Value, order: &Order, pretty: bool) -> String {
    fn sep(out: &mut String, depth: usize, pretty: bool) {
        if pretty {
            out.push('\n');
            out.extend(std::iter::repeat_n(' ', 2 * depth));
        }
    }
    fn emit(v: &Value, o: &Order, pretty: bool, depth: usize, out: &mut String) {
        match v {
            Value::Object(obj) => {
                let mut remaining = obj.iter().collect::<std::collections::BTreeMap<_, _>>();
                let mut fields = Vec::with_capacity(obj.len());
                if let Order::Object(order) = o {
                    for (key, child) in order {
                        if let Some(v) = remaining.remove(key) {
                            fields.push((key, v, child));
                        }
                    }
                }
                fields.extend(remaining.into_iter().map(|(k, v)| (k, v, &Order::Scalar)));
                out.push('{');
                for (i, (key, val, child)) in fields.into_iter().enumerate() {
                    if i != 0 {
                        out.push(',');
                    }
                    sep(out, depth + 1, pretty);
                    if let Ok(encoded) = serde_json::to_string(key) {
                        out.push_str(&encoded);
                    }
                    out.push_str(if pretty { ": " } else { ":" });
                    emit(val, child, pretty, depth + 1, out);
                }
                if !obj.is_empty() {
                    sep(out, depth, pretty);
                }
                out.push('}');
            }
            Value::Array(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i != 0 {
                        out.push(',');
                    }
                    sep(out, depth + 1, pretty);
                    emit(item, o.index(i), pretty, depth + 1, out);
                }
                if !items.is_empty() {
                    sep(out, depth, pretty);
                }
                out.push(']');
            }
            Value::Number(n) => out.push_str(&js_number(n)),
            _ => out.push_str(&v.to_string()),
        }
    }
    let mut out = String::new();
    emit(value, order, pretty, 0, &mut out);
    out
}
