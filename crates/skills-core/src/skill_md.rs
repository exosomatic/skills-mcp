//! Parsing of the YAML frontmatter at the top of `SKILL.md`.

use std::fmt;

use serde::Deserialize;
use serde::de::{self, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use thiserror::Error;

/// Frontmatter larger than this is refused before YAML parsing. YAML parsing time grows faster
/// than the input, so the cap bounds the work any single upload can cause.
pub const MAX_FRONTMATTER_BYTES: usize = 16 * 1024;
/// Longest allowed `name`, in characters.
pub const MAX_NAME_CHARS: usize = 64;
/// Longest allowed `description`, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 1024;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum FrontmatterError {
    #[error("SKILL.md must start with a '---' frontmatter block")]
    Missing,
    #[error("frontmatter is not closed with a '---' line")]
    Unclosed,
    #[error("frontmatter is larger than {MAX_FRONTMATTER_BYTES} bytes")]
    TooLarge,
    #[error("frontmatter is not valid YAML: {0}")]
    InvalidYaml(String),
    #[error("frontmatter must be a mapping")]
    NotAMapping,
    #[error("frontmatter field {0:?} is required and must be a non-empty string")]
    MissingField(&'static str),
    #[error("frontmatter field {field:?} is longer than {max} characters")]
    TooLong { field: &'static str, max: usize },
    #[error("frontmatter field {0:?} must be a string")]
    InvalidField(&'static str),
    #[error(
        "frontmatter field \"name\" must contain only lowercase ASCII letters, digits, and single hyphens, and may not start or end with a hyphen"
    )]
    InvalidName,
    #[error("frontmatter field \"metadata\" must be a mapping of string keys to string values")]
    InvalidMetadata,
}

/// Parsed frontmatter. `value` is the full mapping, passed through verbatim.
#[derive(Debug, Clone, PartialEq)]
pub struct Frontmatter {
    pub name: String,
    pub description: String,
    pub value: Value,
}

pub fn parse(content: &str) -> Result<Frontmatter, FrontmatterError> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut lines = content.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Err(FrontmatterError::Missing);
    }
    let mut yaml = String::new();
    let mut closed = false;
    for line in lines {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
        yaml.push_str(line);
        yaml.push('\n');
        if yaml.len() > MAX_FRONTMATTER_BYTES {
            return Err(FrontmatterError::TooLarge);
        }
    }
    if !closed {
        return Err(FrontmatterError::Unclosed);
    }

    // Duplicate keys and merge keys are refused by the parser, so the visitor below sees only
    // plain mappings. The parser's budget limits how much work a hostile document can cause.
    let mut options = serde_saphyr::Options::default();
    options.duplicate_keys = serde_saphyr::DuplicateKeyPolicy::Error;
    options.merge_keys = serde_saphyr::MergeKeyPolicy::Error;
    let Strict(value) = serde_saphyr::from_str_with_options(&yaml, options)
        .map_err(|e| FrontmatterError::InvalidYaml(e.to_string()))?;
    let map = value.as_object().ok_or(FrontmatterError::NotAMapping)?;
    let required = |key: &'static str, max: usize| -> Result<String, FrontmatterError> {
        let text = map
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or(FrontmatterError::MissingField(key))?;
        if text.chars().count() > max {
            return Err(FrontmatterError::TooLong { field: key, max });
        }
        Ok(text.to_string())
    };
    let name = required("name", MAX_NAME_CHARS)?;
    if name.starts_with('-')
        || name.ends_with('-')
        || name.contains("--")
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(FrontmatterError::InvalidName);
    }
    let description = required("description", MAX_DESCRIPTION_CHARS)?;
    if let Some(compatibility) = map.get("compatibility") {
        let text = compatibility
            .as_str()
            .ok_or(FrontmatterError::InvalidField("compatibility"))?;
        if text.trim().is_empty() {
            return Err(FrontmatterError::MissingField("compatibility"));
        }
        if text.chars().count() > 500 {
            return Err(FrontmatterError::TooLong {
                field: "compatibility",
                max: 500,
            });
        }
    }
    for field in ["license", "allowed-tools"] {
        if map.get(field).is_some_and(|value| !value.is_string()) {
            return Err(FrontmatterError::InvalidField(field));
        }
    }
    if let Some(metadata) = map.get("metadata") {
        let valid = metadata.as_object().is_some_and(|obj| {
            obj.iter()
                .all(|(key, value)| !key.is_empty() && value.is_string())
        });
        if !valid {
            return Err(FrontmatterError::InvalidMetadata);
        }
    }
    Ok(Frontmatter {
        name,
        description,
        value,
    })
}

/// A YAML document converted to JSON. Rejects duplicate keys, which YAML parsers otherwise
/// resolve silently to the last one, and YAML merge keys (`<<`), which are not supported.
struct Strict(Value);

impl<'de> Deserialize<'de> for Strict {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(StrictVisitor).map(Strict)
    }
}

struct StrictVisitor;

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a YAML value")
    }

    fn visit_bool<E>(self, v: bool) -> Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> Result<Value, E> {
        Ok(Value::from(v))
    }

    fn visit_u64<E>(self, v: u64) -> Result<Value, E> {
        Ok(Value::from(v))
    }

    fn visit_f64<E>(self, v: f64) -> Result<Value, E> {
        Ok(Number::from_f64(v).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E>(self, v: &str) -> Result<Value, E> {
        Ok(Value::String(v.to_string()))
    }

    fn visit_string<E>(self, v: String) -> Result<Value, E> {
        Ok(Value::String(v))
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        Strict::deserialize(deserializer).map(|Strict(v)| v)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut out = Vec::new();
        while let Some(Strict(value)) = seq.next_element()? {
            out.push(value);
        }
        Ok(Value::Array(out))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut out = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if key == "<<" {
                return Err(de::Error::custom("YAML merge keys (<<) are not supported"));
            }
            if out.contains_key(&key) {
                return Err(de::Error::custom(format!("duplicate key {key:?}")));
            }
            let Strict(value) = map.next_value()?;
            out.insert(key, value);
        }
        Ok(Value::Object(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_name_description_and_extra_keys() {
        let doc = "---\nname: git\ndescription: Git workflow help.\nlicense: MIT\n---\n# Body\n";
        let fm = parse(doc).unwrap();
        assert_eq!(fm.name, "git");
        assert_eq!(fm.description, "Git workflow help.");
        assert_eq!(fm.value["license"], "MIT");
    }

    #[test]
    fn rejects_missing_or_unclosed_frontmatter() {
        assert_eq!(parse("# no frontmatter"), Err(FrontmatterError::Missing));
        assert_eq!(
            parse("---\nname: git\ndescription: x\n"),
            Err(FrontmatterError::Unclosed)
        );
    }

    #[test]
    fn rejects_duplicate_keys_at_any_depth() {
        assert!(matches!(
            parse("---\nname: git\nname: other\ndescription: d\n---\n"),
            Err(FrontmatterError::InvalidYaml(msg)) if msg.contains("duplicate mapping key")
        ));
        assert!(matches!(
            parse("---\nname: git\ndescription: d\nmeta:\n  a: 1\n  a: 2\n---\n"),
            Err(FrontmatterError::InvalidYaml(_))
        ));
    }

    #[test]
    fn rejects_merge_keys() {
        let doc = "---\nbase: &b {name: git}\n<<: *b\ndescription: d\n---\n";
        assert!(matches!(
            parse(doc),
            Err(FrontmatterError::InvalidYaml(msg)) if msg.contains("merge keys")
        ));
    }

    #[test]
    fn caps_frontmatter_size_before_parsing() {
        let padding = "x".repeat(MAX_FRONTMATTER_BYTES);
        let doc = format!("---\nname: git\ndescription: d\nbig: {padding}\n---\n");
        assert_eq!(parse(&doc), Err(FrontmatterError::TooLarge));
    }

    #[test]
    fn caps_name_and_description_length() {
        let long_name = "a".repeat(MAX_NAME_CHARS + 1);
        assert_eq!(
            parse(&format!("---\nname: {long_name}\ndescription: d\n---\n")),
            Err(FrontmatterError::TooLong {
                field: "name",
                max: MAX_NAME_CHARS
            })
        );
        let long_desc = "d".repeat(MAX_DESCRIPTION_CHARS + 1);
        assert_eq!(
            parse(&format!("---\nname: git\ndescription: {long_desc}\n---\n")),
            Err(FrontmatterError::TooLong {
                field: "description",
                max: MAX_DESCRIPTION_CHARS
            })
        );
    }

    #[test]
    fn accepts_nested_values_and_lists() {
        let doc = "---\nname: git\ndescription: d\ntags: [a, b]\nmeta: {owner: me}\n---\n";
        let fm = parse(doc).unwrap();
        assert_eq!(fm.value["tags"], serde_json::json!(["a", "b"]));
        assert_eq!(fm.value["meta"]["owner"], "me");
    }

    #[test]
    fn requires_name_and_description() {
        assert_eq!(
            parse("---\nname: git\n---\n"),
            Err(FrontmatterError::MissingField("description"))
        );
        assert_eq!(
            parse("---\nname: \"\"\ndescription: x\n---\n"),
            Err(FrontmatterError::MissingField("name"))
        );
    }
}
