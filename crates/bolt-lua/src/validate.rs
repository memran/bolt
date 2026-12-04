use regex::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

static EMAIL_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[^@\s]+@[^@\s]+\.[^@\s]+$").expect("email regex"));

pub struct ValidationResult {
    pub ok: bool,
    pub errors: Value,
}

pub fn validate_object(input: &Value, rules: &Value) -> ValidationResult {
    let mut errors = Map::new();
    let Some(obj) = input.as_object() else {
        return ValidationResult {
            ok: false,
            errors: Value::Object(Map::from_iter([(
                "_base".into(),
                Value::String("expected object".into()),
            )])),
        };
    };
    let Some(rule_map) = rules.as_object() else {
        return ValidationResult {
            ok: true,
            errors: Value::Object(Map::new()),
        };
    };

    for (field, rule_str) in rule_map {
        let Some(rule_str) = rule_str.as_str() else {
            continue;
        };
        let val = obj.get(field);
        if let Err(msg) = apply_rules(field, val, rule_str) {
            errors.insert(field.clone(), Value::String(msg));
        }
    }

    ValidationResult {
        ok: errors.is_empty(),
        errors: Value::Object(errors),
    }
}

fn apply_rules(field: &str, val: Option<&Value>, rule_str: &str) -> Result<(), String> {
    let rules: Vec<&str> = rule_str.split('|').map(str::trim).collect();
    for r in rules {
        if r == "required" {
            if val.is_none() || val == Some(&Value::Null) || val == Some(&Value::String("".into()))
            {
                return Err(format!("{field} is required"));
            }
            continue;
        }
        let Some(v) = val else {
            continue;
        };
        if let Some(rest) = r.strip_prefix("min:") {
            let n: usize = rest.parse().map_err(|_| "invalid min rule".to_string())?;
            let s = as_string_len(v)?;
            if s < n {
                return Err(format!("{field} must be at least {n} characters"));
            }
        } else if let Some(rest) = r.strip_prefix("max:") {
            let n: usize = rest.parse().map_err(|_| "invalid max rule".to_string())?;
            let s = as_string_len(v)?;
            if s > n {
                return Err(format!("{field} must be at most {n} characters"));
            }
        } else if r == "string" {
            if !matches!(v, Value::String(_)) {
                return Err(format!("{field} must be a string"));
            }
        } else if r == "email" {
            let s = v
                .as_str()
                .ok_or_else(|| format!("{field} must be a string"))?;
            if !EMAIL_RE.is_match(s) {
                return Err(format!("{field} must be a valid email"));
            }
        }
    }
    Ok(())
}

fn as_string_len(v: &Value) -> Result<usize, String> {
    match v {
        Value::String(s) => Ok(s.chars().count()),
        Value::Number(n) => Ok(n.to_string().len()),
        _ => Err("invalid type".into()),
    }
}
