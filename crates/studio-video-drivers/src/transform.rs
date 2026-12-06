//! Data-only transforms. Pointers in an expansion are relative to the current item.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transform {
    Pointer(String),
    Fields(BTreeMap<String, Transform>),
    /// Interpolate scalar JSON pointers written as {{/path/to/field}}.
    Template(String),
    Expand {
        pointer: String,
        each: Box<Transform>,
    },
    Literal(Value),
}

#[derive(Debug, PartialEq, Eq, Error)]
pub enum TransformError {
    #[error("invalid JSON pointer or missing field")]
    Pointer,
    #[error("invalid template or non-scalar substitution")]
    Template,
    #[error("expansion requires an array")]
    Array,
    #[error("transform exceeds its depth, work or output limit")]
    Limit,
}

struct Budget {
    nodes: usize,
    bytes: usize,
}
impl Budget {
    fn node(&mut self, depth: usize) -> Result<(), TransformError> {
        if depth > 32 {
            return Err(TransformError::Limit);
        }
        self.nodes = self.nodes.checked_sub(1).ok_or(TransformError::Limit)?;
        Ok(())
    }
    fn bytes(&mut self, size: usize) -> Result<(), TransformError> {
        self.bytes = self.bytes.checked_sub(size).ok_or(TransformError::Limit)?;
        Ok(())
    }
    // Charge before cloning a subtree, including copies selected by repeated pointers.
    fn value(&mut self, value: &Value, depth: usize) -> Result<(), TransformError> {
        self.node(depth)?;
        match value {
            Value::Object(map) => {
                for (k, v) in map {
                    self.bytes(k.len())?;
                    self.value(v, depth + 1)?;
                }
            }
            Value::Array(items) => {
                for v in items {
                    self.value(v, depth + 1)?;
                }
            }
            Value::String(s) => self.bytes(s.len())?,
            _ => self.bytes(1)?,
        }
        Ok(())
    }
}

fn select<'a>(value: &'a Value, pointer: &str) -> Result<&'a Value, TransformError> {
    if pointer.len() > 4096 {
        return Err(TransformError::Limit);
    }
    let mut bytes = pointer.bytes();
    while let Some(b) = bytes.next() {
        if b == b'~' && !matches!(bytes.next(), Some(b'0' | b'1')) {
            return Err(TransformError::Pointer);
        }
    }
    value.pointer(pointer).ok_or(TransformError::Pointer)
}

impl Transform {
    pub fn apply(&self, input: &Value) -> Result<Value, TransformError> {
        self.evaluate(
            input,
            0,
            &mut Budget {
                nodes: 32768,
                bytes: 2 * 1024 * 1024,
            },
        )
    }

    fn evaluate(
        &self,
        input: &Value,
        depth: usize,
        budget: &mut Budget,
    ) -> Result<Value, TransformError> {
        budget.node(depth)?;
        match self {
            Self::Pointer(pointer) => {
                let value = select(input, pointer)?;
                budget.value(value, depth)?;
                Ok(value.clone())
            }
            Self::Literal(value) => {
                budget.value(value, depth)?;
                Ok(value.clone())
            }
            Self::Fields(fields) => {
                let mut map = Map::new();
                for (key, expr) in fields {
                    budget.bytes(key.len())?;
                    map.insert(key.clone(), expr.evaluate(input, depth + 1, budget)?);
                }
                Ok(Value::Object(map))
            }
            Self::Expand { pointer, each } => {
                let items = select(input, pointer)?
                    .as_array()
                    .ok_or(TransformError::Array)?;
                if items.len() > budget.nodes {
                    return Err(TransformError::Limit);
                }
                items
                    .iter()
                    .map(|item| each.evaluate(item, depth + 1, budget))
                    .collect::<Result<Vec<_>, _>>()
                    .map(Value::Array)
            }
            Self::Template(template) => {
                let mut rest = template.as_str();
                let mut out = String::new();
                while let Some((literal, tail)) = rest.split_once("{{") {
                    budget.node(depth)?;
                    let (pointer, suffix) =
                        tail.split_once("}}").ok_or(TransformError::Template)?;
                    let value = select(input, pointer.trim())?;
                    budget.bytes(literal.len())?;
                    out.push_str(literal);
                    match value {
                        Value::String(s) => {
                            budget.bytes(s.len())?;
                            out.push_str(s);
                        }
                        Value::Null | Value::Number(_) | Value::Bool(_) => {
                            let s = value.to_string();
                            budget.bytes(s.len())?;
                            out.push_str(&s);
                        }
                        _ => return Err(TransformError::Template),
                    }
                    rest = suffix;
                }
                budget.bytes(rest.len())?;
                out.push_str(rest);
                Ok(Value::String(out))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn fields_template_array_and_escaped_pointer() {
        let spec: Transform = serde_json::from_value(json!({"fields":{
            "id":{"pointer":"/a~1b/~0job"},
            "outputs":{"expand":{"pointer":"/rows","each":{"fields":{"url":{"template":"https://media/{{/file}}"},"size":{"pointer":"/size"}}}}},
            "flag":{"literal":false}
        }})).unwrap();
        let input = json!({"a/b":{"~job":12},"rows":[{"file":"a","size":4},{"file":"b","size":3}]});
        assert_eq!(
            spec.apply(&input).unwrap(),
            json!({"id":12,"outputs":[{"url":"https://media/a","size":4},{"url":"https://media/b","size":3}],"flag":false})
        );
    }
    #[test]
    fn invalid_and_missing_paths_fail_closed() {
        for path in ["bare", "/missing", "/bad~2", "/bad~"] {
            assert_eq!(
                Transform::Pointer(path.into()).apply(&Value::Null),
                Err(TransformError::Pointer)
            );
        }
        assert_eq!(
            Transform::Template("{{/x".into()).apply(&Value::Null),
            Err(TransformError::Template)
        );
        assert_eq!(
            Transform::Template("{{}}".into()).apply(&json!({})),
            Err(TransformError::Template)
        );
        assert_eq!(
            Transform::Expand {
                pointer: String::new(),
                each: Box::new(Transform::Pointer(String::new()))
            }
            .apply(&Value::Null),
            Err(TransformError::Array)
        );
    }
    #[test]
    fn rejects_executable_specifications_and_bounds_expansion() {
        assert!(serde_json::from_value::<Transform>(json!({"script":"return 1"})).is_err());
        let spec: Transform =
            serde_json::from_value(json!({"expand":{"pointer":"","each":{"pointer":""}}})).unwrap();
        assert_eq!(
            spec.apply(&json!(vec!["x".repeat(1024); 2049])),
            Err(TransformError::Limit)
        );
    }
}
