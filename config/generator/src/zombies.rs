use crate::{entities, localisation};
use serde_json::Value;
use ymb_sdk::{Context, GeneratedFile, Result, TestResult, ensure};

const ZOMBIE_UNITS: &[(&str, bool)] = &[
    ("zombieHealthMultiplier", true),
    ("zombieSpeedMultiplier", true),
    ("zombieCostMultiplier", false),
];
const ZOMBIE_AMMUNITION: &[(&str, bool)] = &[
    ("zombieDamageMultiplier", false),
    ("zombieRangeMultiplier", false),
];

fn tuning(variables: &Value, settings: &[(&str, bool)]) -> Result<()> {
    for &(key, positive) in settings {
        let valid = variables
            .get(key)
            .and_then(Value::as_f64)
            .is_some_and(|value| value.is_finite() && value >= 0.0 && (!positive || value > 0.0));
        ensure(
            valid,
            format!("Invalid zombie setting: {key}."),
            if positive {
                "Use a finite number greater than zero."
            } else {
                "Use a finite number zero or greater."
            },
        )?;
    }
    Ok(())
}

pub fn units(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    tuning(&ctx.variables, ZOMBIE_UNITS)?;
    entities::validate(ctx, &[entities::UNITS], |name| {
        name.starts_with("Descriptor_Unit_YZ_")
    })?;
    localisation::merge_feature(ctx, "UNITS")
}

pub fn ammunition(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    tuning(&ctx.variables, ZOMBIE_AMMUNITION)?;
    localisation::merge_feature(ctx, "UNITS")
}

fn check_tuning(settings: &[(&str, bool)]) -> Result<()> {
    let mut variables = serde_json::json!({});
    for &(key, _) in settings {
        variables[key] = serde_json::json!(1);
    }
    tuning(&variables, settings)?;
    for &(key, positive) in settings {
        for invalid in [
            Value::Null,
            serde_json::json!(-1),
            serde_json::json!("1"),
            serde_json::json!(true),
        ] {
            let mut sample = variables.clone();
            sample[key] = invalid;
            ensure(
                tuning(&sample, settings).is_err(),
                format!("Invalid {key} accepted."),
                "Require a finite numeric multiplier.",
            )?;
        }
        let mut sample = variables.clone();
        sample[key] = serde_json::json!(0);
        ensure(
            tuning(&sample, settings).is_ok() != positive,
            format!("Wrong zero boundary for {key}."),
            "Keep positive and nonnegative settings distinct.",
        )?;
    }
    Ok(())
}

pub fn unit_checks(ctx: &mut Context) -> Result<Vec<TestResult>> {
    check_tuning(ZOMBIE_UNITS)?;
    let mut results = entities::checks(ctx)?;
    results.push(TestResult::passed(
        "Zombie health, speed, and cost boundaries",
    ));
    Ok(results)
}

pub fn ammunition_checks(_: &mut Context) -> Result<Vec<TestResult>> {
    check_tuning(ZOMBIE_AMMUNITION)?;
    Ok(vec![TestResult::passed(
        "Zombie damage and range boundaries",
    )])
}

#[test]
fn zombie_multiplier_boundaries() {
    check_tuning(ZOMBIE_UNITS).unwrap();
    check_tuning(ZOMBIE_AMMUNITION).unwrap();
}

pub fn deck_config(shared: &Value, primary: &crate::decks::config::Config, tag: &str) -> Value {
    let mut config = serde_json::Map::new();
    for key in [
        "deckSlotCount",
        "unlimitedPackUnitCount",
        "staticPackCounts",
        "deckVeterancy",
        "deckVeterancyByMode",
        "minimumContextUnitCount",
        "requireCommandUnitInContext",
        "excludeHidden",
        "compatibility",
        "commentDirectives",
        "deckMaxTransportCostRatio",
        "deckMaxCategoryCards",
        "deckTargetScale",
        "naming",
        "emblems",
        "modCountryIds",
        "ignoredDivisionRuleNamePatterns",
        "includedCoalitions",
        "ignoredCoalitions",
        "ignoredDivisionCodes",
        "includedUnitPatterns",
        "ignoredUnitPatterns",
        "divisionIgnoredUnitPatterns",
        "deckPreferredCountryIdsByCoalition",
    ] {
        if let Some(v) = shared.get(key) {
            config.insert(key.into(), v.clone());
        }
    }
    let horde_enabled = primary.horde_enabled;
    let horde_premade = primary.horde_premade;
    let horde_modes: Vec<Value> = match &primary.horde_modes {
        Some(modes) => modes
            .iter()
            .map(|mode| Value::String(mode.name().into()))
            .collect(),
        None => vec![Value::String("Unlimited".into())],
    };
    config.insert(
        "modes".into(),
        Value::Array(if horde_modes.is_empty() {
            vec![Value::String("Unlimited".into())]
        } else {
            horde_modes.clone()
        }),
    );
    config.insert(
        "contextGeneration".into(),
        serde_json::json!({
            "countries": false,
            "coalitions": false,
            "allSides": false,
            "horde": horde_enabled,
            "custom": horde_enabled && !horde_modes.is_empty(),
            "premadeDecks": horde_premade
        }),
    );
    let divisions: Vec<_> = if horde_enabled && !horde_modes.is_empty() {
        [
            ("NATO", "ZOMBIE_HORDE_BLUE", -45000),
            ("PACT", "ZOMBIE_HORDE_RED", -44990),
        ]
        .into_iter()
        .map(|(coalition, code, order)| {
            serde_json::json!({
                "code": code,
                "name": format!("{tag} Zombie Horde"),
                "divisionName": "{name}",
                "deckName": "{name}",
                "description": "Overrun the front with an undead army. Keep the pressure on and close the distance.",
                "countryId": tag,
                "coalition": coalition,
                "interfaceOrder": order,
                "skipIfEmpty": true,
                "tags": ["ZOMBIES", "HORDE"],
                "modes": horde_modes,
                "emblemTexture": format!("Texture{tag}_Division_HORDE"),
                "unitPatterns": ["^Descriptor_Unit_YZ_"],
            })
        })
        .collect()
    } else {
        Vec::new()
    };
    config.insert("customDivisions".into(), Value::Array(divisions));
    Value::Object(config)
}
