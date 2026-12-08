//! Pre-compiled JSON Schema validator for studio tool arguments.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Map, Number, Value};

use crate::regex::{Nfa, compile_pattern};
use crate::{StudioError, ToolDef};

const SUPPORTED_SCHEMA_TYPES: &[&str] = &[
    "string", "boolean", "integer", "number", "object", "array", "null",
];

const ALLOWED_SCHEMA_KEYWORDS: &[&str] = &[
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
    "oneOf",
    "description",
    "default",
    "title",
    "minLength",
    "maxLength",
    "pattern",
    "minimum",
    "maximum",
    "minItems",
    "maxItems",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SchemaType {
    String,
    Boolean,
    Integer,
    Number,
    Object,
    Array,
    Null,
}

impl SchemaType {
    fn parse(raw: &str) -> Result<Self, StudioError> {
        match raw {
            "string" => Ok(Self::String),
            "boolean" => Ok(Self::Boolean),
            "integer" => Ok(Self::Integer),
            "number" => Ok(Self::Number),
            "object" => Ok(Self::Object),
            "array" => Ok(Self::Array),
            "null" => Ok(Self::Null),
            _ => {
                debug_assert!(!SUPPORTED_SCHEMA_TYPES.contains(&raw));
                Err(StudioError::Validation(format!(
                    "unsupported schema `type` `{raw}`"
                )))
            }
        }
    }

    fn matches(self, value: &Value) -> bool {
        match self {
            Self::String => value.is_string(),
            Self::Boolean => value.is_boolean(),
            Self::Integer => value.as_number().is_some_and(|n| {
                n.as_i128().is_some() || n.as_f64().is_some_and(|f| f.fract() == 0.0)
            }),
            Self::Number => value.is_number(),
            Self::Object => value.is_object(),
            Self::Array => value.is_array(),
            Self::Null => value.is_null(),
        }
    }
}

#[derive(Clone, Debug)]
struct CompiledObjectRule {
    types: Option<Vec<SchemaType>>,
    enum_values: Option<Vec<Value>>,
    min_length: Option<u64>,
    max_length: Option<u64>,
    pattern: Option<Arc<Nfa>>,
    minimum: Option<Number>,
    maximum: Option<Number>,
    required: Vec<String>,
    properties: HashMap<String, CompiledToolSchema>,
    additional_properties: Option<Box<CompiledToolSchema>>,
    min_items: Option<u64>,
    max_items: Option<u64>,
    items: Option<Box<CompiledToolSchema>>,
    one_of: Option<Vec<CompiledToolSchema>>,
}

#[derive(Clone, Debug)]
enum CompiledNode {
    Bool(bool),
    Object(Box<CompiledObjectRule>),
}

/// Pre-compiled JSON Schema validator for tool definitions and arguments.
#[derive(Clone, Debug)]
pub struct CompiledToolSchema {
    root: CompiledNode,
}

impl CompiledToolSchema {
    /// Compiles and validates a tool parameter JSON Schema into a reusable validator.
    ///
    /// # Errors
    ///
    /// Returns [`StudioError::Validation`] if `schema` uses unsupported keywords,
    /// invalid constraints, or invalid/unsupported regular expression patterns.
    pub fn compile(schema: &Value) -> Result<Self, StudioError> {
        if let Some(allow) = schema.as_bool() {
            return Ok(Self {
                root: CompiledNode::Bool(allow),
            });
        }
        let Some(obj) = schema.as_object() else {
            return Err(StudioError::Validation(
                "tool schema must be an object or boolean".into(),
            ));
        };

        for (key, value) in obj {
            if !ALLOWED_SCHEMA_KEYWORDS.contains(&key.as_str()) {
                return Err(StudioError::Validation(format!(
                    "unsupported tool schema keyword `{key}`"
                )));
            }
            match key.as_str() {
                "description" | "title" => {
                    if !value.is_string() {
                        return Err(StudioError::Validation(format!(
                            "schema `{key}` must be a string"
                        )));
                    }
                }
                "default" => {}
                _ => {}
            }
        }

        let types = match obj.get("type") {
            None => None,
            Some(Value::String(ty)) => Some(vec![SchemaType::parse(ty)?]),
            Some(Value::Array(types)) if !types.is_empty() => {
                let mut parsed = Vec::with_capacity(types.len());
                for item in types {
                    let Some(ty) = item.as_str() else {
                        return Err(StudioError::Validation(
                            "schema `type` array entries must be strings".into(),
                        ));
                    };
                    parsed.push(SchemaType::parse(ty)?);
                }
                Some(parsed)
            }
            Some(_) => {
                return Err(StudioError::Validation(
                    "schema `type` must be a valid JSON schema type string or non-empty array"
                        .into(),
                ));
            }
        };

        let mut properties = HashMap::new();
        if let Some(value) = obj.get("properties") {
            let Some(props) = value.as_object() else {
                return Err(StudioError::Validation(
                    "schema `properties` must be an object".into(),
                ));
            };
            properties.reserve(props.len());
            for (name, subschema) in props {
                properties.insert(name.clone(), Self::compile(subschema)?);
            }
        }

        let mut required = Vec::new();
        if let Some(value) = obj.get("required") {
            let Some(req) = value.as_array() else {
                return Err(StudioError::Validation(
                    "schema `required` must be an array of strings".into(),
                ));
            };
            required.reserve(req.len());
            for item in req {
                let Some(name) = item.as_str() else {
                    return Err(StudioError::Validation(
                        "schema `required` entries must be strings".into(),
                    ));
                };
                required.push(name.to_owned());
            }
        }

        let additional_properties = match obj.get("additionalProperties") {
            Some(extra) => Some(Box::new(Self::compile(extra)?)),
            None => None,
        };

        let items = match obj.get("items") {
            Some(item_schema) => Some(Box::new(Self::compile(item_schema)?)),
            None => None,
        };

        let enum_values = match obj.get("enum") {
            None => None,
            Some(value) => {
                let Some(choices) = value.as_array() else {
                    return Err(StudioError::Validation(
                        "schema `enum` must be a non-empty array".into(),
                    ));
                };
                if choices.is_empty() {
                    return Err(StudioError::Validation(
                        "schema `enum` must not be empty".into(),
                    ));
                }
                Some(choices.clone())
            }
        };

        let one_of = match obj.get("oneOf") {
            None => None,
            Some(value) => {
                let Some(branches) = value.as_array() else {
                    return Err(StudioError::Validation(
                        "schema `oneOf` must be a non-empty array".into(),
                    ));
                };
                if branches.is_empty() {
                    return Err(StudioError::Validation(
                        "schema `oneOf` must not be empty".into(),
                    ));
                }
                let mut compiled = Vec::with_capacity(branches.len());
                for branch in branches {
                    compiled.push(Self::compile(branch)?);
                }
                Some(compiled)
            }
        };

        let min_length = parse_opt_u64(obj.get("minLength"), "minLength")?;
        let max_length = parse_opt_u64(obj.get("maxLength"), "maxLength")?;
        if let (Some(min_len), Some(max_len)) = (min_length, max_length)
            && min_len > max_len
        {
            return Err(StudioError::Validation(
                "schema `minLength` cannot exceed `maxLength`".into(),
            ));
        }

        let min_items = parse_opt_u64(obj.get("minItems"), "minItems")?;
        let max_items = parse_opt_u64(obj.get("maxItems"), "maxItems")?;
        if let (Some(min_it), Some(max_it)) = (min_items, max_items)
            && min_it > max_it
        {
            return Err(StudioError::Validation(
                "schema `minItems` cannot exceed `maxItems`".into(),
            ));
        }

        let minimum = parse_opt_number(obj.get("minimum"), "minimum")?;
        let maximum = parse_opt_number(obj.get("maximum"), "maximum")?;
        if let (Some(min_num), Some(max_num)) = (&minimum, &maximum)
            && compare_numbers(min_num, max_num) == Some(Ordering::Greater)
        {
            return Err(StudioError::Validation(
                "schema `minimum` cannot exceed `maximum`".into(),
            ));
        }

        let pattern = match obj.get("pattern") {
            None => None,
            Some(value) => {
                let Some(pat) = value.as_str() else {
                    return Err(StudioError::Validation(
                        "schema `pattern` must be a string".into(),
                    ));
                };
                Some(compile_pattern(pat)?)
            }
        };

        Ok(Self {
            root: CompiledNode::Object(Box::new(CompiledObjectRule {
                types,
                enum_values,
                min_length,
                max_length,
                pattern,
                minimum,
                maximum,
                required,
                properties,
                additional_properties,
                min_items,
                max_items,
                items,
                one_of,
            })),
        })
    }

    /// Validates a top-level tool arguments object against this compiled schema.
    ///
    /// # Errors
    ///
    /// Returns [`StudioError::Validation`] if `args` is not a JSON object or fails any constraint.
    pub fn validate_arguments(&self, args: &Value) -> Result<(), StudioError> {
        if !args.is_object() {
            return Err(StudioError::Validation(
                "expected tool arguments object".into(),
            ));
        }
        self.validate_value(args, "arguments")
    }

    fn validate_value(&self, value: &Value, path: &str) -> Result<(), StudioError> {
        let invalid = |reason: &str| {
            StudioError::Validation(format!("invalid tool argument {path}: {reason}"))
        };
        let rule = match &self.root {
            CompiledNode::Bool(true) => return Ok(()),
            CompiledNode::Bool(false) => return Err(invalid("value is not allowed by the schema")),
            CompiledNode::Object(rule) => rule,
        };
        if let Some(types) = &rule.types
            && !types.iter().any(|ty| ty.matches(value))
        {
            return Err(invalid("value is not allowed by the schema"));
        }
        if let Some(choices) = &rule.enum_values
            && !choices.iter().any(|choice| enum_value_eq(choice, value))
        {
            return Err(invalid("value is outside the enum"));
        }
        if let Some(text) = value.as_str() {
            let char_len = text.chars().count() as u64;
            if let Some(min_len) = rule.min_length
                && char_len < min_len
            {
                return Err(invalid("string length is below minLength"));
            }
            if let Some(max_len) = rule.max_length
                && char_len > max_len
            {
                return Err(invalid("string length exceeds maxLength"));
            }
            if let Some(compiled) = &rule.pattern
                && !compiled.is_match(text)
            {
                return Err(invalid("string does not match pattern"));
            }
        }
        if let Some(n) = value.as_number() {
            if let Some(min) = &rule.minimum
                && !compare_numbers(n, min).is_some_and(Ordering::is_ge)
            {
                return Err(invalid("value is below the minimum"));
            }
            if let Some(max) = &rule.maximum
                && !compare_numbers(n, max).is_some_and(Ordering::is_le)
            {
                return Err(invalid("value is above the maximum"));
            }
        }
        if let Some(object) = value.as_object() {
            validate_object(rule, object, path)?;
        }
        if let Some(array) = value.as_array() {
            let len = array.len() as u64;
            if let Some(min_it) = rule.min_items
                && len < min_it
            {
                return Err(invalid("array length is below minItems"));
            }
            if let Some(max_it) = rule.max_items
                && len > max_it
            {
                return Err(invalid("array length exceeds maxItems"));
            }
            if let Some(items) = &rule.items {
                for (index, item) in array.iter().enumerate() {
                    items.validate_value(item, &format!("{path}[{index}]"))?;
                }
            }
        }
        if let Some(branches) = &rule.one_of {
            let matches = branches
                .iter()
                .filter(|branch| branch.validate_value(value, path).is_ok());
            if matches.take(2).count() != 1 {
                return Err(invalid("expected exactly one matching oneOf branch"));
            }
        }
        Ok(())
    }
}

fn parse_opt_u64(val: Option<&Value>, key: &str) -> Result<Option<u64>, StudioError> {
    match val {
        None => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| {
            StudioError::Validation(format!("schema `{key}` must be a non-negative integer"))
        }),
    }
}

fn parse_opt_number(val: Option<&Value>, key: &str) -> Result<Option<Number>, StudioError> {
    match val {
        None => Ok(None),
        Some(v) => v
            .as_number()
            .cloned()
            .map(Some)
            .ok_or_else(|| StudioError::Validation(format!("schema `{key}` must be a number"))),
    }
}

fn validate_object(
    rule: &CompiledObjectRule,
    object: &Map<String, Value>,
    path: &str,
) -> Result<(), StudioError> {
    for key in &rule.required {
        if !object.contains_key(key) {
            return Err(StudioError::Validation(format!(
                "missing tool argument {path}.{key}"
            )));
        }
    }
    for (key, value) in object {
        if let Some(prop_rule) = rule.properties.get(key) {
            prop_rule.validate_value(value, &format!("{path}.{key}"))?;
        } else if let Some(extra) = &rule.additional_properties {
            match &extra.root {
                CompiledNode::Bool(false) => {
                    return Err(StudioError::Validation(format!(
                        "unknown tool argument {path}.{key}"
                    )));
                }
                CompiledNode::Bool(true) => {}
                CompiledNode::Object(_) => {
                    extra.validate_value(value, &format!("{path}.{key}"))?;
                }
            }
        }
    }
    Ok(())
}

fn compare_numbers(left: &Number, right: &Number) -> Option<Ordering> {
    if let (Some(a), Some(b)) = (left.as_i128(), right.as_i128()) {
        return Some(a.cmp(&b));
    }
    let a = left.as_f64()?;
    let b = right.as_f64()?;
    // A 64-bit integer can round to the adjacent float. Break such ties
    // using the original integer and the exact integral value of the float.
    Some(a.partial_cmp(&b)?.then_with(|| {
        left.as_i128()
            .unwrap_or(a as i128)
            .cmp(&right.as_i128().unwrap_or(b as i128))
    }))
}

fn enum_value_eq(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => compare_numbers(a, b) == Some(Ordering::Equal),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| enum_value_eq(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, x)| b.get(k).is_some_and(|y| enum_value_eq(x, y)))
        }
        _ => left == right,
    }
}

/// Validates that a tool's JSON Schema uses only supported structural, metadata, and enforced constraint keywords.
///
/// Rejects unrecognized constraint keywords (such as `exclusiveMinimum`, `uniqueItems`, `allOf`)
/// and invalid/unsupported regex escapes so unsupported constraints are never silently ignored.
///
/// # Errors
///
/// Returns [`StudioError::Validation`] if `schema` contains an unsupported keyword, malformed constraint, or invalid regex.
pub fn validate_tool_schema(schema: &Value) -> Result<(), StudioError> {
    CompiledToolSchema::compile(schema).map(|_| ())
}

/// Validates tool call arguments against a [`ToolDef`]'s JSON Schema.
///
/// # Errors
///
/// Returns [`StudioError::Validation`] if the schema is invalid or `args` violate any constraint.
pub fn validate_tool_arguments(def: &ToolDef, args: &Value) -> Result<(), StudioError> {
    CompiledToolSchema::compile(&def.parameters_schema)?.validate_arguments(args)
}
