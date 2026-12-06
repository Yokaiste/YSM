use super::data::*;
use ndf::lexer::{Kind as TokenKind, Lexer};
use regex::Regex;
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};
use ymb_sdk::{Result, ndf, parallel};

pub struct Fields<'a> {
    values: HashMap<&'a str, &'a str>,
}
impl<'a> Fields<'a> {
    pub fn new(text: &'a str) -> Result<Self> {
        let mut values = HashMap::new();
        for f in ndf::read::fields(text)? {
            values.entry(f.name).or_insert(&text[f.value]);
        }
        for f in ndf::read::direct_fields(text)? {
            values.insert(f.name, &text[f.value]);
        }
        Ok(Self { values })
    }
    pub fn direct(text: &'a str) -> Result<Self> {
        let mut values = HashMap::new();
        for f in ndf::read::direct_fields(text)? {
            values.insert(f.name, &text[f.value]);
        }
        Ok(Self { values })
    }
    pub fn get(&self, key: &str) -> Option<&'a str> {
        self.values.get(key).copied().map(str::trim)
    }
    pub fn num(&self, key: &str) -> Option<f64> {
        number(self.get(key))
    }
    pub fn boolean(&self, key: &str) -> Option<bool> {
        match self.get(key)?.to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }
    pub fn string(&self, key: &str) -> Option<String> {
        self.get(key).and_then(ndf::values::unquote)
    }
    pub fn suffix(&self, key: &str, prefix: &str) -> Option<String> {
        self.get(key)?.strip_prefix(prefix).map(str::to_string)
    }
    pub fn list(&self, key: &str) -> Result<Vec<String>> {
        list(self.get(key))
    }
}
// compatibility: decooked references may be local to their cluster.
pub fn reference(value: Option<&str>, cluster: &str) -> Option<String> {
    let clean = ndf::values::strip_comments(value?);
    let raw = clean.trim();
    if raw == "nil" {
        return None;
    }
    let name = raw
        .strip_prefix(cluster)
        .or_else(|| raw.strip_prefix("~/"))
        .unwrap_or(raw);
    let mut chars = name.chars();
    (chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_'))
    .then(|| name.to_owned())
}
pub fn number(value: Option<&str>) -> Option<f64> {
    value?.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}
pub fn list(value: Option<&str>) -> Result<Vec<String>> {
    let Some(v) = value else {
        return Ok(Vec::new());
    };
    let trimmed = v.trim();
    if !trimmed.starts_with('[') || !trimmed.ends_with(']') {
        return Ok(Vec::new());
    }
    Ok(ndf::read::entries(v)?
        .into_iter()
        .map(|e| ndf::values::unquote(e.text.trim()).unwrap_or_else(|| e.text.trim().to_string()))
        .collect())
}
pub fn numbers(value: Option<&str>) -> Result<Vec<f64>> {
    Ok(list(value)?
        .iter()
        .filter_map(|v| number(Some(v)))
        .collect())
}
fn tags(value: Option<&str>) -> Result<Vec<String>> {
    Ok(list(value)?
        .iter()
        .map(|v| {
            v.chars()
                .filter(char::is_ascii_alphanumeric)
                .collect::<String>()
                .to_ascii_lowercase()
        })
        .filter(|v| !v.is_empty())
        .collect())
}
pub fn capture_re(value: Option<&str>, pattern: &Regex) -> Option<String> {
    pattern
        .captures(value?)?
        .get(1)
        .map(|v| v.as_str().to_string())
}
static VISION_ENTRY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\(\s*EVisionRange/([A-Za-z0-9_]+),\s*([-+0-9.eE]+)\s*\)").unwrap()
});
static OPTICS_ENTRY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\(\s*EOpticalStrength/([A-Za-z0-9_]+),\s*([-+0-9.eE]+)\s*\)").unwrap()
});
static RESISTANCE_FAMILY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bFamily\s*=\s*ResistanceFamily_([A-Za-z0-9_]+)").unwrap());
static RESISTANCE_INDEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bIndex\s*=\s*([0-9]+)").unwrap());

fn metric(value: Option<&str>, pattern: &Regex, standard: bool) -> Option<f64> {
    let value = value?;
    let mut best: Option<f64> = None;
    for c in pattern.captures_iter(value) {
        let Ok(v) = c[2].parse::<f64>() else {
            continue;
        };
        let key = &c[1];
        if standard && key == "Standard" {
            return Some(v);
        }
        if standard || key == "LowAltitude" || key == "HighAltitude" {
            best = Some(best.map_or(v, |prev| prev.max(v)));
        }
    }
    best
}
fn resistance(value: Option<&str>) -> Option<Resistance> {
    Some(Resistance {
        family: capture_re(value, &RESISTANCE_FAMILY)?,
        index: capture_re(value, &RESISTANCE_INDEX)?.parse().ok()?,
    })
}
pub fn tokens(source: &str) -> Result<Vec<&str>> {
    let mut lexer = Lexer::new(source, 0);
    let mut result = Vec::new();
    loop {
        let token = lexer.next_token()?;
        if token.kind == TokenKind::Eof {
            break;
        }
        result.push(token.text);
    }
    Ok(result)
}

mod divisions;
mod units;
mod weapons;
pub use divisions::{divisions, infer_coalitions, matrices, rules};
pub use units::{entities, hidden, sellable};
pub use weapons::{ammunition, weapon_data};

#[test]
fn quoted_fields_and_lists_decode_ndf_escapes() {
    let fields =
        Fields::new(r#"Unit is T(Label = 'Pilot\'s \\ kit' Tags = ['air\'s', "a\\b"])"#).unwrap();
    assert_eq!(fields.string("Label").as_deref(), Some("Pilot's \\ kit"));
    assert_eq!(fields.list("Tags").unwrap(), ["air's", "a\\b"]);
    assert_eq!(fields.string("Missing"), None);
}
