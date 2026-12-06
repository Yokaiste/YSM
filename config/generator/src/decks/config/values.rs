use super::*;
use regex::RegexBuilder;

pub(super) fn invalid(label: &str) -> Box<ymb_sdk::Diagnostic> {
    failure(
        format!("Invalid deckGeneration.{label}."),
        "Check the value and supported fields in the deck-generation patch.",
    )
}
pub(super) fn object<'a>(value: Option<&'a Value>, label: &str) -> Result<Option<&'a Object>> {
    value
        .map(|v| v.as_object().ok_or_else(|| invalid(label)))
        .transpose()
}
pub(super) fn known(obj: Option<&Object>, allowed: &[&str], label: &str) -> Result<()> {
    if let Some(obj) = obj {
        for key in obj.keys() {
            ensure(
                allowed.contains(&key.as_str()),
                format!("Unsupported deckGeneration.{label} field: {key}."),
                "Correct or remove the field.",
            )?;
        }
    }
    Ok(())
}
pub(super) fn get<'a>(obj: Option<&'a Object>, key: &str) -> Option<&'a Value> {
    obj.and_then(|o| o.get(key))
}
pub(super) fn text(value: Option<&Value>, label: &str) -> Result<Option<String>> {
    value
        .map(|v| {
            v.as_str()
                .ok_or_else(|| invalid(label))
                .map(str::trim)
                .map(str::to_string)
        })
        .transpose()
        .map(|s| s.filter(|s| !s.is_empty()))
}
pub(super) fn strings(value: Option<&Value>, label: &str) -> Result<Vec<String>> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    value
        .as_array()
        .ok_or_else(|| invalid(label))?
        .iter()
        .map(|v| {
            v.as_str()
                .map(|v| v.trim().to_string())
                .ok_or_else(|| invalid(label))
        })
        .filter(|s| s.as_ref().is_err() || s.as_ref().is_ok_and(|v| !v.is_empty()))
        .collect()
}
pub(super) fn boolean(value: Option<&Value>, fallback: bool, label: &str) -> Result<bool> {
    value.map_or(Ok(fallback), |v| v.as_bool().ok_or_else(|| invalid(label)))
}
pub(super) fn numeric(
    value: Option<&Value>,
    fallback: Option<f64>,
    min: f64,
    integer: bool,
    coerce: bool,
    label: &str,
) -> Result<f64> {
    let n = match value {
        None => fallback,
        Some(v) => v.as_f64().or_else(|| {
            if coerce {
                v.as_str().and_then(|s| s.trim().parse().ok())
            } else {
                None
            }
        }),
    };
    n.filter(|n| {
        n.is_finite()
            && *n >= min
            && (!integer || (n.fract() == 0. && n.abs() <= 9_007_199_254_740_991.))
    })
    .ok_or_else(|| invalid(label))
}
pub fn patterns(value: Option<&Value>, label: &str) -> Result<Vec<Regex>> {
    strings(value, label)?
        .iter()
        .map(|p| {
            RegexBuilder::new(p)
                .case_insensitive(true)
                .build()
                .map_err(|e| {
                    failure(
                        format!("Invalid {label} pattern {p:?}: {e}"),
                        "Correct the regular expression.",
                    )
                })
        })
        .collect()
}
pub(super) fn country_set(
    value: Option<&Value>,
    fallback: &[&str],
    label: &str,
) -> Result<HashSet<String>> {
    let values = if value.is_some() {
        strings(value, label)?
    } else {
        fallback.iter().map(|s| s.to_string()).collect()
    };
    Ok(values.iter().map(|s| s.to_uppercase()).collect())
}
pub(super) fn parse_mode(s: &str, label: &str) -> Result<Mode> {
    match s.to_lowercase().as_str() {
        "unlimited" => Ok(Mode::Unlimited),
        "balanced" => Ok(Mode::Balanced),
        "staticbalanced" => Ok(Mode::StaticBalanced),
        _ => Err(invalid(label)),
    }
}
pub(super) fn modes(value: Option<&Value>) -> Result<Vec<Mode>> {
    if value.is_none() {
        return Ok(Mode::ALL.to_vec());
    }
    let modes = strings(value, "modes")?;
    ensure(
        !modes.is_empty(),
        "Deck modes cannot be empty.",
        "Choose Unlimited, Balanced or StaticBalanced.",
    )?;
    Ok(unique(
        modes
            .iter()
            .map(|s| parse_mode(s, "modes"))
            .collect::<Result<Vec<_>>>()?,
    ))
}
pub(super) type ScopeModes = ([Option<Vec<Mode>>; 4], Option<Vec<Mode>>);

pub(super) fn modes_by_scope(value: Option<&Value>) -> Result<ScopeModes> {
    let mut result: [Option<Vec<Mode>>; 4] = Default::default();
    let mut horde = None;
    let Some(obj) = object(value, "modesByScope")? else {
        return Ok((result, horde));
    };
    known(
        Some(obj),
        &[
            "countries",
            "country",
            "coalitions",
            "side",
            "allSides",
            "allSide",
            "custom",
            "horde",
        ],
        "modesByScope",
    )?;
    for (keys, slot) in [
        (&["countries", "country"][..], 0usize),
        (&["coalitions", "side"][..], 1),
        (&["allSides", "allSide"][..], 2),
        (&["custom"][..], 3),
    ] {
        for &k in keys {
            if let Some(raw) = obj.get(k) {
                ensure(
                    result[slot].is_none(),
                    format!(
                        "Duplicate scope alias in modesByScope: use only one of {}.",
                        keys.join(", ")
                    ),
                    "Keep a single key per scope in modesByScope.",
                )?;
                let list = strings(Some(raw), &format!("modesByScope.{k}"))?;
                let parsed = unique(
                    list.iter()
                        .map(|s| parse_mode(s, &format!("modesByScope.{k}")))
                        .collect::<Result<Vec<_>>>()?,
                );
                result[slot] = Some(parsed);
            }
        }
    }
    if let Some(raw) = obj.get("horde") {
        let list = strings(Some(raw), "modesByScope.horde")?;
        horde = Some(unique(
            list.iter()
                .map(|s| parse_mode(s, "modesByScope.horde"))
                .collect::<Result<Vec<_>>>()?,
        ));
    }
    Ok((result, horde))
}
pub(super) fn premade_scopes(value: Option<&Value>) -> Result<([bool; 4], bool)> {
    let Some(raw) = value else {
        return Ok(([true; 4], true));
    };
    if let Some(flag) = raw.as_bool() {
        return Ok(([flag; 4], flag));
    }
    let obj = raw
        .as_object()
        .ok_or_else(|| invalid("contextGeneration.premadeDecks"))?;
    known(
        Some(obj),
        &["countries", "coalitions", "allSides", "horde", "custom"],
        "contextGeneration.premadeDecks",
    )?;
    Ok((
        [
            boolean(
                obj.get("countries"),
                true,
                "contextGeneration.premadeDecks.countries",
            )?,
            boolean(
                obj.get("coalitions"),
                true,
                "contextGeneration.premadeDecks.coalitions",
            )?,
            boolean(
                obj.get("allSides"),
                true,
                "contextGeneration.premadeDecks.allSides",
            )?,
            boolean(
                obj.get("custom"),
                true,
                "contextGeneration.premadeDecks.custom",
            )?,
        ],
        boolean(
            obj.get("horde"),
            true,
            "contextGeneration.premadeDecks.horde",
        )?,
    ))
}
pub(super) fn veterancy_by_mode(value: Option<&Value>, fallback: usize) -> Result<[usize; 3]> {
    let mut result = [fallback; 3];
    let Some(obj) = object(value, "deckVeterancyByMode")? else {
        return Ok(result);
    };
    known(
        Some(obj),
        &["Unlimited", "Balanced", "StaticBalanced"],
        "deckVeterancyByMode",
    )?;
    for (key, idx) in [("Unlimited", 0), ("Balanced", 1), ("StaticBalanced", 2)] {
        if let Some(raw) = obj.get(key) {
            let v = numeric(
                Some(raw),
                None,
                0.,
                true,
                false,
                &format!("deckVeterancyByMode.{key}"),
            )? as usize;
            ensure(
                v <= 3,
                format!("deckVeterancyByMode.{key} must be 0 through 3."),
                "Choose a supported veterancy rank.",
            )?;
            result[idx] = v;
        }
    }
    Ok(result)
}
pub(super) fn variant_targets(key: &str) -> Vec<usize> {
    if key == "default" {
        return (0..VARIANTS.len()).collect();
    }
    // Setting `*Balanced` also populates `*StaticBalanced` unless `*StaticBalanced` overrides later.
    match key {
        "countryBalanced" => vec![0, 1],
        "countryStaticBalanced" => vec![1],
        "countryUnlimited" => vec![2],
        "sideBalanced" => vec![3, 4],
        "sideStaticBalanced" => vec![4],
        "sideUnlimited" => vec![5],
        "allSideBalanced" => vec![6, 7],
        "allSideStaticBalanced" => vec![7],
        "allSideUnlimited" => vec![8],
        "customBalanced" => vec![9, 10],
        "customStaticBalanced" => vec![10],
        "customUnlimited" => vec![11],
        _ => Vec::new(),
    }
}
pub(super) fn policies(value: Option<&Value>, deck: bool) -> Result<[Policy; 12]> {
    let obj = object(value, "policies")?;
    let mut keys = vec!["default"];
    keys.extend(VARIANTS);
    known(obj, &keys, "policies")?;
    let mut result = std::array::from_fn(|i| {
        let is_custom = i >= 9;
        let is_unlimited = i % 3 == 2;
        Policy {
            mod_units: is_custom || (!deck && i == 8),
            mod_supply: is_unlimited || is_custom,
            ignore_context: None,
            ignored: Vec::new(),
        }
    });
    for key in keys {
        let p = object(get(obj, key), key)?;
        known(
            p,
            &[
                "includeModUnits",
                "includeModSupply",
                "modUnitsIgnoreContext",
                "ignoredUnitPatterns",
            ],
            key,
        )?;
        let mod_units = get(p, "includeModUnits")
            .map(|v| boolean(Some(v), false, key))
            .transpose()?;
        let mod_supply = get(p, "includeModSupply")
            .map(|v| boolean(Some(v), false, key))
            .transpose()?;
        let ignore_context = get(p, "modUnitsIgnoreContext")
            .map(|v| boolean(Some(v), false, key))
            .transpose()?;
        let ignored = get(p, "ignoredUnitPatterns")
            .map(|v| patterns(Some(v), key))
            .transpose()?;
        for idx in variant_targets(key) {
            let item = &mut result[idx];
            if let Some(value) = mod_units {
                item.mod_units = value;
            }
            if let Some(value) = mod_supply {
                item.mod_supply = value;
            }
            if let Some(value) = ignore_context {
                // Keep custom divisions scoped to their own unitPatterns unless overridden by a custom* policy.
                if key != "default" || idx < 9 {
                    item.ignore_context = Some(value);
                }
            }
            if let Some(value) = &ignored {
                item.ignored = value.clone();
            }
        }
    }
    Ok(result)
}
pub(super) fn forced(value: Option<&Value>) -> Result<[Vec<Regex>; 12]> {
    let obj = object(value, "forcedUnitPatterns")?;
    let mut keys = vec!["default"];
    keys.extend(VARIANTS);
    known(obj, &keys, "forcedUnitPatterns")?;
    let default = patterns(get(obj, "default"), "forcedUnitPatterns.default")?;
    let mut result = std::array::from_fn(|_| default.clone());
    for k in VARIANTS {
        if get(obj, k).is_some() {
            let list = patterns(get(obj, k), k)?;
            for idx in variant_targets(k) {
                result[idx] = list.clone();
            }
        }
    }
    Ok(result)
}
pub(super) fn templates(
    value: Option<&Value>,
    defaults: &[(&str, &str)],
    label: &str,
) -> Result<HashMap<String, String>> {
    let obj = object(value, label)?;
    known(
        obj,
        &defaults.iter().map(|(k, _)| *k).collect::<Vec<_>>(),
        label,
    )?;
    defaults
        .iter()
        .map(|(k, v)| {
            Ok((
                k.to_string(),
                text(get(obj, k), k)?.unwrap_or_else(|| v.to_string()),
            ))
        })
        .collect()
}
