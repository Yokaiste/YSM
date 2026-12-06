use std::collections::{HashMap, HashSet};
use ymb_sdk::{Context, Result, TestResult, ensure, ndf};

pub const UNITS: &str = "GameData/Generated/Gameplay/TacticalUnits.ndf";
const WEAPONS: &str = "GameData/Generated/Gameplay/Gfx/WeaponDescriptor.ndf";
const WEAPON_PREFIX: &str = "$/GFX/Weapon/";
pub const BUILDINGS: &str = "GameData/Generated/Gameplay/Gfx/BuildingDescriptors.ndf";
pub const FIRE: &str = "GameData/Generated/Gameplay/Gfx/FireDescriptor.ndf";

struct PendingEntity<'a> {
    name: &'a str,
    entries: Vec<(Option<&'a str>, &'a str)>,
}

struct FileEntities<'a> {
    local: HashMap<&'a str, &'a str>,
    entities: Vec<PendingEntity<'a>>,
}

fn collect_entities<'a>(
    source: &'a str,
    matches: &impl Fn(&str) -> bool,
) -> Result<(FileEntities<'a>, HashSet<&'a str>)> {
    let blocks = ndf::scan(source)?;
    let local: HashMap<_, _> = blocks
        .iter()
        .filter_map(|block| block.name.map(|name| (name, block.type_name)))
        .collect();
    let mut pending = Vec::new();
    let mut weapon_names = HashSet::new();
    for block in blocks
        .iter()
        .filter(|block| matches(block.name.unwrap_or("")))
    {
        let text = &source[block.span.clone()];
        let fields = ndf::read::direct_fields(text)?;
        let Some(field) = fields
            .iter()
            .find(|field| field.name == "ModulesDescriptors")
        else {
            continue;
        };
        let mut entries = Vec::new();
        for entry in ndf::read::entries(&text[field.value.clone()])? {
            let reference = entry.text.trim();
            if entry.type_name.is_none()
                && let Some(weapon_name) = reference.strip_prefix(WEAPON_PREFIX)
            {
                weapon_names.insert(weapon_name);
            }
            entries.push((entry.type_name, reference));
        }
        pending.push(PendingEntity {
            name: block.name.unwrap_or(""),
            entries,
        });
    }
    Ok((
        FileEntities {
            local,
            entities: pending,
        },
        weapon_names,
    ))
}

fn find_duplicates(files: &[FileEntities<'_>], weapons: &HashMap<&str, &str>) -> Vec<String> {
    let mut duplicates = Vec::new();
    for file in files {
        for entity in &file.entities {
            let mut seen = HashSet::new();
            for &(inline_type, reference) in &entity.entries {
                let type_name = inline_type.or_else(|| {
                    if let Some(name) = reference.strip_prefix("~/") {
                        file.local.get(name).copied()
                    } else if let Some(name) = reference.strip_prefix(WEAPON_PREFIX) {
                        weapons.get(name).copied()
                    } else {
                        None
                    }
                });
                let key = type_name
                    .and_then(|name| name.split_whitespace().next())
                    .unwrap_or(reference);
                if !seen.insert(key) {
                    duplicates.push(format!("{}: {key}", entity.name));
                }
            }
        }
    }
    duplicates
}

pub fn validate(ctx: &mut Context, files: &[&str], matches: impl Fn(&str) -> bool) -> Result<()> {
    let sources = ctx.read_targets(files)?;
    let mut all_files = Vec::with_capacity(files.len());
    let mut needed_weapons = HashSet::new();
    for path in files {
        let (file_entities, weapons) = collect_entities(&sources[*path], &matches)?;
        all_files.push(file_entities);
        needed_weapons.extend(weapons);
    }
    let weapon_source;
    let weapons = if needed_weapons.is_empty() {
        HashMap::new()
    } else {
        weapon_source = ctx.read_target(WEAPONS)?;
        ndf::scan(&weapon_source)?
            .into_iter()
            .filter_map(|block| {
                block
                    .name
                    .filter(|name| needed_weapons.contains(name))
                    .map(|name| (name, block.type_name))
            })
            .collect()
    };
    let found = find_duplicates(&all_files, &weapons);
    ensure(
        found.is_empty(),
        format!(
            "Generated entities contain duplicate modules: {}",
            found.join(", ")
        ),
        "Remove the inherited module before adding its replacement.",
    )
}

pub fn check() -> Result<()> {
    let source = r#"
Capacity is TCapaciteModuleDescriptor()
export Entity_Example is TEntityDescriptor(
    ModulesDescriptors = [
        TCapaciteModuleDescriptor(),
        ~/Capacity,
        TDeploymentShiftModuleDescriptor(),
        TDeploymentShiftModuleDescriptor(),
        $/GFX/Weapon/BaseWeapon,
        $/GFX/Weapon/YsmWeapon,
    ]
)
export Descriptor_Unit_Base is TEntityDescriptor(
    ModulesDescriptors = [TCapaciteModuleDescriptor(), TCapaciteModuleDescriptor()]
)
"#;
    let weapons = HashMap::from([
        ("BaseWeapon", "TWeaponManagerModuleDescriptor"),
        ("YsmWeapon", "TWeaponManagerModuleDescriptor"),
    ]);
    let (entities, needed) = collect_entities(source, &|name| name.starts_with("Entity_"))?;
    ensure(
        needed == HashSet::from(["BaseWeapon", "YsmWeapon"]),
        "Weapon reference collection missed a referenced weapon.",
        "Collect only weapon descriptors referenced by matched entities.",
    )?;
    let found = find_duplicates(&[entities], &weapons);
    ensure(
        found
            == [
                "Entity_Example: TCapaciteModuleDescriptor",
                "Entity_Example: TDeploymentShiftModuleDescriptor",
                "Entity_Example: TWeaponManagerModuleDescriptor",
            ],
        "Module uniqueness check missed a resolved reference.",
        "Resolve local and weapon references before comparing types.",
    )?;
    let valid = r#"
export Entity_Valid is TEntityDescriptor(
    ModulesDescriptors = [
        TCapaciteModuleDescriptor(),
        // TCapaciteModuleDescriptor(),
        TDeploymentShiftModuleDescriptor(),
        ~/FacingInfosModuleDescriptor,
    ]
)
"#;
    let (valid_entities, valid_weapons) =
        collect_entities(valid, &|name| name.starts_with("Entity_"))?;
    ensure(
        valid_weapons.is_empty() && find_duplicates(&[valid_entities], &weapons).is_empty(),
        "Comments created a duplicate module.",
        "Use the shared NDF grammar.",
    )
}

pub fn checks(_: &mut Context) -> Result<Vec<TestResult>> {
    check()?;
    Ok(vec![TestResult::passed(
        "Entity module uniqueness includes resolved references",
    )])
}

#[test]
fn resolved_module_uniqueness() {
    check().unwrap();
}
