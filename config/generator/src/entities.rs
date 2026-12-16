use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use serde_json::Value;
use ymb_sdk::{Context, GeneratedFile, Result, ensure, ndf};

pub const UNITS: &str = "GameData/Generated/Gameplay/TacticalUnits.ndf";
pub const BUILDINGS: &str = "GameData/Generated/Gameplay/Gfx/BuildingDescriptors.ndf";
pub const WEAPONS: &str = "GameData/Generated/Gameplay/Gfx/WeaponDescriptor.ndf";
const FIRES: &str = "GameData/Generated/Gameplay/Gfx/FireDescriptor.ndf";
const WEAPON_PREFIX: &str = "$/GFX/Weapon/";

const PREFIXES: [&str; 5] = [
    "Descriptor_Unit_YC_",
    "Descriptor_Unit_YS_",
    "Descriptor_Unit_YN_",
    "Descriptor_Unit_YZ_",
    "Descriptor_Fire_YN_",
];

pub fn optional_target(ctx: &mut Context, path: &str) -> Result<Option<(String, String)>> {
    match ctx.read_targets_with_hashes(&[path]) {
        Ok(mut sources) => Ok(sources.remove(path)),
        Err(e) if e.category == "MissingTarget" => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn order_ref(value: Option<&str>) -> Option<String> {
    let clean = ndf::values::strip_comments(value?);
    let raw = clean.trim().trim_end_matches(',');
    if raw.is_empty() || raw == "nil" {
        return None;
    }
    let name = raw
        .strip_prefix("~/")
        .or_else(|| raw.rsplit_once('/').map(|(_, tail)| tail))
        .unwrap_or(raw);
    let mut chars = name.chars();
    (chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_'))
    .then(|| name.to_owned())
}

pub fn reindent_region(source: &str, existing: Range<usize>, block: &str) -> String {
    let indent: String = source[existing]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    block
        .lines()
        .map(|l| format!("{indent}{l}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

type ModuleRef<'a> = (Option<&'a str>, &'a str);

struct FileEntities<'a> {
    local: HashMap<&'a str, &'a str>,
    entities: Vec<(&'a str, Vec<ModuleRef<'a>>)>,
}

fn collect(source: &str) -> Result<(FileEntities<'_>, HashSet<&str>)> {
    let blocks = ndf::scan(source)?;
    let local = blocks
        .iter()
        .filter_map(|b| b.name.map(|n| (n, b.type_name)))
        .collect();
    let mut entities = Vec::new();
    let mut needed_weapons = HashSet::new();
    for b in blocks.iter().filter(|b| {
        b.name
            .is_some_and(|name| PREFIXES.iter().any(|p| name.starts_with(p)))
    }) {
        let text = &source[b.span.clone()];
        let Some(field) = ndf::read::direct_fields(text)?
            .into_iter()
            .find(|f| f.name == "ModulesDescriptors")
        else {
            continue;
        };
        let mut entries = Vec::new();
        for e in ndf::read::entries(&text[field.value])? {
            let reference = e.text.trim();
            if e.type_name.is_none()
                && let Some(weapon) = reference.strip_prefix(WEAPON_PREFIX)
            {
                needed_weapons.insert(weapon);
            }
            entries.push((e.type_name, reference));
        }
        entities.push((b.name.unwrap_or(""), entries));
    }
    Ok((FileEntities { local, entities }, needed_weapons))
}

fn find_duplicates(files: &[FileEntities<'_>], weapons: &HashMap<&str, &str>) -> Vec<String> {
    let mut dupes = Vec::new();
    for file in files {
        for (name, entries) in &file.entities {
            let mut seen = HashSet::new();
            for &(inline_type, reference) in entries {
                let resolved = inline_type.or_else(|| {
                    reference
                        .strip_prefix("~/")
                        .and_then(|n| file.local.get(n).copied())
                        .or_else(|| {
                            reference
                                .strip_prefix(WEAPON_PREFIX)
                                .and_then(|n| weapons.get(n).copied())
                        })
                });
                let key = resolved
                    .and_then(|t| t.split_whitespace().next())
                    .unwrap_or(reference);
                if !seen.insert(key) {
                    dupes.push(format!("{name}: {key}"));
                }
            }
        }
    }
    dupes
}

fn validate_sources(
    units: &str,
    buildings: &str,
    fires: &str,
    read_weapons: impl FnOnce() -> Result<String>,
) -> Result<()> {
    let (u, mut needed) = collect(units)?;
    let (b, b_needed) = collect(buildings)?;
    let (f, f_needed) = collect(fires)?;
    needed.extend(b_needed);
    needed.extend(f_needed);
    let weapons_src;
    let weapons: HashMap<_, _> = if needed.is_empty() {
        HashMap::new()
    } else {
        weapons_src = read_weapons()?;
        ndf::scan(&weapons_src)?
            .into_iter()
            .filter_map(|blk| {
                blk.name
                    .filter(|n| needed.contains(n))
                    .map(|n| (n, blk.type_name))
            })
            .collect()
    };
    let found = find_duplicates(&[u, b, f], &weapons);
    ensure(
        found.is_empty(),
        format!(
            "Generated entities contain duplicate modules: {}",
            found.join(", ")
        ),
        "Remove the inherited module before adding its replacement.",
    )
}

/// All declarative patches have already run here. Check each source once
/// regardless of how many sandbox features are active or whether decks run.
pub fn validate(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    let mut source = |path| -> Result<String> {
        Ok(optional_target(ctx, path)?
            .map(|(text, _)| text)
            .filter(|text| PREFIXES.iter().any(|prefix| text.contains(prefix)))
            .unwrap_or_default())
    };
    let units = source(UNITS)?;
    let buildings = source(BUILDINGS)?;
    let fires = source(FIRES)?;
    validate_sources(&units, &buildings, &fires, || ctx.read_target(WEAPONS))?;
    Ok(Vec::new())
}

fn validate_tuning(variables: &Value, settings: &[(&str, bool)]) -> Result<()> {
    for &(key, positive) in settings {
        let valid = variables
            .get(key)
            .and_then(Value::as_f64)
            .is_some_and(|n| n.is_finite() && if positive { n > 0.0 } else { n >= 0.0 });
        ensure(
            valid,
            format!("Invalid zombie setting {key}."),
            if positive {
                "Use a finite number greater than zero."
            } else {
                "Use a finite non-negative number."
            },
        )?;
    }
    Ok(())
}

const UNIT_SETTINGS: &[(&str, bool)] = &[
    ("zombieHealthMultiplier", true),
    ("zombieSpeedMultiplier", true),
    ("zombieCostMultiplier", false),
];
const AMMO_SETTINGS: &[(&str, bool)] = &[
    ("zombieDamageMultiplier", false),
    ("zombieRangeMultiplier", false),
];

pub fn zombie_units(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    validate_tuning(&ctx.variables, UNIT_SETTINGS)?;
    Ok(Vec::new())
}

pub fn zombie_ammunition(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    validate_tuning(&ctx.variables, AMMO_SETTINGS)?;
    Ok(Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zombie_tuning_rejects_wrong_types_and_invalid_bounds() {
        use serde_json::json;
        for settings in [UNIT_SETTINGS, AMMO_SETTINGS] {
            let mut vars = json!({});
            for &(key, _) in settings {
                vars[key] = json!(1);
            }
            validate_tuning(&vars, settings).unwrap();
            for &(key, positive) in settings {
                for bad in [json!(-1), json!("1"), Value::Null, json!(true)] {
                    vars[key] = bad;
                    assert!(validate_tuning(&vars, settings).is_err(), "{key}");
                }
                vars[key] = json!(0);
                assert_eq!(validate_tuning(&vars, settings).is_err(), positive, "{key}");
                vars[key] = json!(1);
            }
        }
    }

    #[test]
    fn resolved_module_uniqueness_catches_duplicates_and_ignores_comments() {
        let bad = r#"
Capacity is TCapaciteModuleDescriptor()
export Descriptor_Unit_YZ_Test is TEntityDescriptor(
    ModulesDescriptors = [
        TCapaciteModuleDescriptor(),
        ~/Capacity,
        $/GFX/Weapon/BaseWeapon,
        $/GFX/Weapon/YsmWeapon,
    ]
)
"#;
        let weapons = "BaseWeapon is TWeaponManagerModuleDescriptor()\nYsmWeapon is TWeaponManagerModuleDescriptor()";
        let err = validate_sources(bad, "", "", || Ok(weapons.into())).unwrap_err();
        assert!(err.reason.contains("TCapaciteModuleDescriptor"));
        assert!(err.reason.contains("TWeaponManagerModuleDescriptor"));

        let bad_fire = r#"
export Descriptor_Fire_YN_Test is TEntityDescriptor(
    ModulesDescriptors = [
        TFireModuleDescriptor(),
        TFireModuleDescriptor(),
    ]
)
"#;
        assert!(validate_sources("", "", bad_fire, || panic!("unexpected read")).is_err());

        let good = r#"
export Descriptor_Unit_YZ_Ok is TEntityDescriptor(
    ModulesDescriptors = [
        TCapaciteModuleDescriptor(),
        // TCapaciteModuleDescriptor(),
        $/GFX/Weapon/YsmWeapon,
    ]
)
"#;
        assert!(validate_sources(good, "", "", || Ok(weapons.into())).is_ok());
    }
}
