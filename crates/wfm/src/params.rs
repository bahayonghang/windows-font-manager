//! Shared Agent parameter hygiene and pagination validation (`ADR-0004` / Issue #11).
//!
//! - Regular boolean toggles accept JSON booleans, case-insensitive string flags
//!   (`"true"`, `"false"`, `"1"`, `"0"`, `"yes"`, `"no"`, `"on"`, `"off"`), and integer `1`/`0`.
//! - Dangerous L2 `confirm` NEVER uses lenient parsing: [`parse_strict_confirm`] delegates to
//!   [`crate::policy::parse_strict_confirm`] and accepts ONLY JSON boolean `true`.
//! - Integer fields accept JSON integers or exact digit strings and explicitly reject floats
//!   (`50.5`, `"50.5"`) and non-numeric strings (`"abc"`).
//! - Pagination limits default to 50 and fail explicitly with `invalid_limit` when `0` or `> 200`
//!   (never silently clamped).

use serde_json::{Map, Value};

use crate::service::{PageParams, ServiceError};

/// Parse a regular (non-`confirm`) boolean toggle leniently from JSON.
///
/// Accepts JSON `true`/`false`, integers `1`/`0`, and case-insensitive strings
/// `"true"`, `"false"`, `"1"`, `"0"`, `"yes"`, `"no"`, `"on"`, `"off"`.
pub fn parse_lenient_bool(val: &Value, field: &str) -> Result<bool, ServiceError> {
    match val {
        Value::Bool(b) => Ok(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "on" => Ok(true),
            "false" | "0" | "no" | "off" => Ok(false),
            other => Err(ServiceError::InvalidArgument(format!(
                "invalid boolean for '{field}': '{other}' (expected true/false, 1/0, yes/no, or on/off)"
            ))),
        },
        Value::Number(n) => {
            if n.as_i64() == Some(1) || n.as_u64() == Some(1) {
                Ok(true)
            } else if n.as_i64() == Some(0) || n.as_u64() == Some(0) {
                Ok(false)
            } else {
                Err(ServiceError::InvalidArgument(format!(
                    "invalid boolean number for '{field}': {n} (expected 0 or 1)"
                )))
            }
        }
        other => Err(ServiceError::InvalidArgument(format!(
            "invalid boolean for '{field}': expected boolean, 0/1, or yes/no string, got {other}"
        ))),
    }
}

/// Strictly validate an L2 `confirm` parameter.
///
/// Delegates to [`crate::policy::parse_strict_confirm`] and accepts ONLY JSON `Value::Bool(true)`.
pub fn parse_strict_confirm(val: Option<&Value>) -> Result<bool, ServiceError> {
    parse_strict_confirm_for_action(val, "confirm")
}

/// Strictly validate an L2 `confirm` parameter with an explicit action name for error guidance.
pub fn parse_strict_confirm_for_action(
    val: Option<&Value>,
    action: &str,
) -> Result<bool, ServiceError> {
    Ok(crate::policy::parse_strict_confirm(val, action)?)
}

/// Parse a non-negative `usize` from a JSON integer or exact integer string.
///
/// Explicitly rejects floating-point numbers (`50.5`, `50.0`), negative values, and
/// non-numeric strings (`"abc"`, `"50.5"`).
pub fn parse_lenient_usize(val: &Value, field: &str) -> Result<usize, ServiceError> {
    match val {
        Value::Number(n) => {
            let Some(u) = n.as_u64() else {
                return Err(ServiceError::InvalidArgument(format!(
                    "invalid integer for '{field}': {n} (expected a non-negative integer, not float or negative)"
                )));
            };
            usize::try_from(u).map_err(|_| {
                ServiceError::InvalidArgument(format!("integer out of range for '{field}': {u}"))
            })
        }
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ServiceError::InvalidArgument(format!(
                    "invalid integer string for '{field}': '{s}' (expected a non-negative integer, not float or text)"
                )));
            }
            trimmed.parse::<usize>().map_err(|_| {
                ServiceError::InvalidArgument(format!(
                    "integer out of range for '{field}': '{trimmed}'"
                ))
            })
        }
        other => Err(ServiceError::InvalidArgument(format!(
            "invalid integer for '{field}': expected non-negative integer or integer string, got {other}"
        ))),
    }
}

/// Parse a `u8` from a JSON integer or exact integer string (rejects floats and text).
pub fn parse_lenient_u8(val: &Value, field: &str) -> Result<u8, ServiceError> {
    let raw = parse_lenient_usize(val, field)?;
    u8::try_from(raw).map_err(|_| {
        ServiceError::InvalidArgument(format!(
            "integer out of range for '{field}': {raw} (expected 0..=255)"
        ))
    })
}

/// Parse a `u32` from a JSON integer or exact integer string (rejects floats and text).
pub fn parse_lenient_u32(val: &Value, field: &str) -> Result<u32, ServiceError> {
    let raw = parse_lenient_usize(val, field)?;
    u32::try_from(raw).map_err(|_| {
        ServiceError::InvalidArgument(format!(
            "integer out of range for '{field}': {raw} (expected 0..={})",
            u32::MAX
        ))
    })
}

/// Parse a finite `f32` from a JSON number or numeric string.
pub fn parse_lenient_f32(val: &Value, field: &str) -> Result<f32, ServiceError> {
    match val {
        Value::Number(n) => {
            let Some(f) = n.as_f64() else {
                return Err(ServiceError::InvalidArgument(format!(
                    "invalid number for '{field}': {n}"
                )));
            };
            let v = f as f32;
            if !v.is_finite() {
                return Err(ServiceError::InvalidArgument(format!(
                    "non-finite number for '{field}': {n}"
                )));
            }
            Ok(v)
        }
        Value::String(s) => {
            let trimmed = s.trim();
            let v = trimmed.parse::<f32>().map_err(|_| {
                ServiceError::InvalidArgument(format!("invalid number string for '{field}': '{s}'"))
            })?;
            if !v.is_finite() {
                return Err(ServiceError::InvalidArgument(format!(
                    "non-finite number string for '{field}': '{s}'"
                )));
            }
            Ok(v)
        }
        other => Err(ServiceError::InvalidArgument(format!(
            "invalid number for '{field}': expected number or numeric string, got {other}"
        ))),
    }
}

/// Borrow a JSON value as an argument object (treating `Value::Null` as an empty object).
pub fn as_args_object<'a>(
    args: &'a Value,
    empty: &'a Map<String, Value>,
) -> Result<&'a Map<String, Value>, ServiceError> {
    match args {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(empty),
        other => Err(ServiceError::InvalidArgument(format!(
            "tool arguments must be a JSON object, got {other}"
        ))),
    }
}

/// Extract and validate pagination parameters (`limit` default 50, max 200; never clamped).
pub fn parse_page_params(obj: &Map<String, Value>) -> Result<PageParams, ServiceError> {
    let limit = opt_lenient_usize(obj, "limit")?;
    let offset = opt_lenient_usize(obj, "offset")?;
    let page = PageParams::new(limit, offset);
    page.resolve()?;
    Ok(page)
}

pub fn opt_string(obj: &Map<String, Value>, field: &str) -> Result<Option<String>, ServiceError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(other) => Err(ServiceError::InvalidArgument(format!(
            "field '{field}' must be a string, got {other}"
        ))),
    }
}

pub fn req_string(obj: &Map<String, Value>, field: &str) -> Result<String, ServiceError> {
    let Some(s) = opt_string(obj, field)? else {
        return Err(ServiceError::InvalidArgument(format!(
            "missing required string field '{field}'"
        )));
    };
    if s.trim().is_empty() {
        return Err(ServiceError::InvalidArgument(format!(
            "field '{field}' must not be empty"
        )));
    }
    Ok(s)
}

pub fn opt_lenient_bool(
    obj: &Map<String, Value>,
    field: &str,
) -> Result<Option<bool>, ServiceError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => Ok(Some(parse_lenient_bool(val, field)?)),
    }
}

pub fn opt_lenient_usize(
    obj: &Map<String, Value>,
    field: &str,
) -> Result<Option<usize>, ServiceError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => Ok(Some(parse_lenient_usize(val, field)?)),
    }
}

pub fn opt_lenient_u8(obj: &Map<String, Value>, field: &str) -> Result<Option<u8>, ServiceError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => Ok(Some(parse_lenient_u8(val, field)?)),
    }
}

pub fn opt_lenient_u32(obj: &Map<String, Value>, field: &str) -> Result<Option<u32>, ServiceError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => Ok(Some(parse_lenient_u32(val, field)?)),
    }
}

pub fn opt_lenient_f32(obj: &Map<String, Value>, field: &str) -> Result<Option<f32>, ServiceError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => Ok(Some(parse_lenient_f32(val, field)?)),
    }
}

pub fn opt_string_vec(
    obj: &Map<String, Value>,
    field: &str,
) -> Result<Option<Vec<String>>, ServiceError> {
    match obj.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for (idx, item) in items.iter().enumerate() {
                let Value::String(s) = item else {
                    return Err(ServiceError::InvalidArgument(format!(
                        "field '{field}[{idx}]' must be a string, got {item}"
                    )));
                };
                out.push(s.clone());
            }
            Ok(Some(out))
        }
        Some(other) => Err(ServiceError::InvalidArgument(format!(
            "field '{field}' must be an array of strings, got {other}"
        ))),
    }
}

pub fn req_string_vec(obj: &Map<String, Value>, field: &str) -> Result<Vec<String>, ServiceError> {
    let Some(items) = opt_string_vec(obj, field)? else {
        return Err(ServiceError::InvalidArgument(format!(
            "missing required string array field '{field}'"
        )));
    };
    if items.is_empty() {
        return Err(ServiceError::InvalidArgument(format!(
            "field '{field}' must contain at least one item"
        )));
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, json};

    use super::{
        parse_lenient_bool, parse_lenient_f32, parse_lenient_u8, parse_lenient_usize,
        parse_page_params, parse_strict_confirm,
    };
    use crate::service::{DEFAULT_LIMIT, MAX_LIMIT, ServiceError};

    #[test]
    fn lenient_bool_accepts_toggles_and_rejects_garbage() {
        for truthy in [
            json!(true),
            json!("true"),
            json!("TRUE"),
            json!(" 1 "),
            json!("yes"),
            json!("Yes"),
            json!("on"),
            json!("ON"),
            json!(1),
        ] {
            assert!(
                parse_lenient_bool(&truthy, "full").unwrap(),
                "expected true for {truthy}"
            );
        }
        for falsy in [
            json!(false),
            json!("false"),
            json!("FALSE"),
            json!("0"),
            json!("no"),
            json!("No"),
            json!("off"),
            json!("OFF"),
            json!(0),
        ] {
            assert!(
                !parse_lenient_bool(&falsy, "full").unwrap(),
                "expected false for {falsy}"
            );
        }
        for bad in [
            json!("maybe"),
            json!(""),
            json!(2),
            json!(-1),
            json!(1.0),
            json!(null),
            json!([]),
        ] {
            assert_eq!(
                parse_lenient_bool(&bad, "full").unwrap_err().code(),
                "invalid_argument",
                "expected error for {bad}"
            );
        }
    }

    #[test]
    fn strict_confirm_accepts_only_json_bool_true() {
        assert!(parse_strict_confirm(Some(&json!(true))).unwrap());

        assert_eq!(
            parse_strict_confirm(None).unwrap_err().code(),
            "confirm_required"
        );
        assert_eq!(
            parse_strict_confirm(Some(&json!(false)))
                .unwrap_err()
                .code(),
            "confirm_required"
        );
        for non_bool in [
            json!("true"),
            json!("yes"),
            json!("1"),
            json!(1),
            json!(0),
            json!(null),
        ] {
            assert_eq!(
                parse_strict_confirm(Some(&non_bool)).unwrap_err().code(),
                "invalid_confirm",
                "expected invalid_confirm for {non_bool}"
            );
        }
    }

    #[test]
    fn lenient_integers_accept_int_or_string_and_reject_floats_and_text() {
        assert_eq!(parse_lenient_usize(&json!(50), "limit").unwrap(), 50);
        assert_eq!(parse_lenient_usize(&json!("50"), "limit").unwrap(), 50);
        assert_eq!(parse_lenient_usize(&json!(" 0 "), "offset").unwrap(), 0);

        for bad in [
            json!(50.5),
            json!(50.0),
            json!("50.5"),
            json!(-1),
            json!("-1"),
            json!("abc"),
            json!(""),
            json!(true),
        ] {
            assert_eq!(
                parse_lenient_usize(&bad, "limit").unwrap_err().code(),
                "invalid_argument",
                "expected invalid_argument for {bad}"
            );
        }

        assert_eq!(parse_lenient_u8(&json!("5"), "rating").unwrap(), 5);
        assert_eq!(
            parse_lenient_u8(&json!(256), "rating").unwrap_err().code(),
            "invalid_argument"
        );
        assert_eq!(
            parse_lenient_u8(&json!("3.5"), "rating")
                .unwrap_err()
                .code(),
            "invalid_argument"
        );

        assert!((parse_lenient_f32(&json!(36), "size_px").unwrap() - 36.0).abs() < 1e-6);
        assert!((parse_lenient_f32(&json!("42.5"), "size_px").unwrap() - 42.5).abs() < 1e-6);
        assert_eq!(
            parse_lenient_f32(&json!("abc"), "size_px")
                .unwrap_err()
                .code(),
            "invalid_argument"
        );
    }

    #[test]
    fn pagination_validation_defaults_and_rejects_out_of_bounds_without_clamping() {
        let empty = Map::new();
        let (limit, offset) = parse_page_params(&empty).unwrap().resolve().unwrap();
        assert_eq!((limit, offset), (DEFAULT_LIMIT, 0));

        let mut ok_str = Map::new();
        ok_str.insert("limit".into(), json!("200"));
        ok_str.insert("offset".into(), json!("10"));
        assert_eq!(
            parse_page_params(&ok_str).unwrap().resolve().unwrap(),
            (MAX_LIMIT, 10)
        );

        let mut too_large = Map::new();
        too_large.insert("limit".into(), json!(201));
        assert!(matches!(
            parse_page_params(&too_large).unwrap_err(),
            ServiceError::InvalidLimit {
                requested: 201,
                max: 200
            }
        ));

        let mut zero = Map::new();
        zero.insert("limit".into(), json!("0"));
        assert!(matches!(
            parse_page_params(&zero).unwrap_err(),
            ServiceError::InvalidLimit {
                requested: 0,
                max: 200
            }
        ));
    }
}
