use super::*;

static COMMAND_POINTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"Resource_CommandPoints,\s*([-+]?[0-9]+(?:\.[0-9]+)?(?:[eE][-+]?[0-9]+)?)").unwrap()
});

/// Extract trailing `//` comment text outside single/double-quoted string literals.
fn line_comment(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let mut quote = 0u8;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if quote != 0 {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == quote {
                quote = 0;
            }
        } else if b == b'\'' || b == b'"' {
            quote = b;
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            return Some(line[i + 2..].trim());
        }
        i += 1;
    }
    None
}

fn comment_has(line: &str, directive_lower: &str) -> bool {
    !directive_lower.is_empty()
        && line_comment(line).is_some_and(|c| c.to_ascii_lowercase().contains(directive_lower))
}

pub fn entities(source: &str, kind: Kind, directives: &[String; 3]) -> Result<Vec<Entity>> {
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let below = lines
        .iter()
        .position(|line| comment_has(line, &directives[1]));
    let mut line_index = 0;
    let mut line_start = 0;
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    for b in ndf::scan(source)?
        .into_iter()
        .filter(|b| b.type_name.split_whitespace().next() == Some("TEntityDescriptor"))
    {
        let Some(name) = b.name else { continue };
        while line_index + 1 < lines.len() && line_start + lines[line_index].len() <= b.span.start {
            line_start += lines[line_index].len();
            line_index += 1;
        }
        let here = |d: &str| {
            lines.get(line_index).is_some_and(|l| comment_has(l, d))
                || line_index
                    .checked_sub(1)
                    .and_then(|i| lines.get(i))
                    .is_some_and(|l| comment_has(l, d))
        };
        if !here(&directives[2]) && (below.is_some_and(|i| line_index >= i) || here(&directives[0]))
        {
            continue;
        }
        if !seen.insert(name) {
            continue;
        }
        selected.push((name, &source[b.span]));
    }
    parallel::map(
        &selected,
        parallel::Limits::from_env(),
        |(_, text)| text.len().saturating_mul(8),
        |(name, text)| entity(name, text, kind),
    )
    .into_iter()
    .collect()
}

fn armor_value(r: Option<&Resistance>) -> Option<f64> {
    r.map(|r| {
        if r.family == "blindage" {
            r.index as f64
        } else {
            0.
        }
    })
}

fn order_ref(value: Option<&str>) -> Option<String> {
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

fn entity(name: &str, text: &str, kind: Kind) -> Result<Entity> {
    let f = Fields::new(text)?;
    let mut e = Entity {
        name: name.to_string(),
        kind,
        tags: tags(f.get("TagSet"))?,
        specialties: tags(f.get("SpecialtiesList"))?,
        transportable_tags: tags(f.get("TransportableTagSet"))?,
        country: f.string("MotherCountry"),
        coalition: f.suffix("Coalition", "TWargameCoalition/"),
        factory_type: f.suffix("FactoryType", "Factory/"),
        unit_role: f.string("UnitRole"),
        strategic_type: f.suffix("TypeStrategicCount", "ETypeStrategicDetailedCount/"),
        menu_icon_texture: f.string("MenuIconTexture"),
        spawn_type: f.suffix("SpawnType", "EShowroomSpawnType/"),
        pathfind_type: f.suffix("PathfindType", "$/Pathfind/PathfindTypes/"),
        moving_type: f.suffix("UnitMovingType", "EUnitMovingType/"),
        order_availability_name: order_ref(f.get("ValidOrders")),
        cost: capture_re(f.get("ProductionRessourcesNeeded"), &COMMAND_POINTS)
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(0.),
        can_assist: f.boolean("CanAssist"),
        ..Entity::default()
    };
    e.concealment_bonus = f.num("UnitConcealmentBonus");
    e.identify_base_probability = f.num("IdentifyBaseProbability");
    e.hit_roll_ecm = f.num("HitRollECM");
    e.max_physical_damages = f.num("MaxPhysicalDamages");
    e.max_speed_kmph = f.num("MaxSpeedInKmph");
    e.speed_bonus_factor_on_road = f.num("SpeedBonusFactorOnRoad");
    e.fuel_capacity = f.num("FuelCapacity");
    e.fuel_move_duration = f.num("FuelMoveDuration");
    e.deployment_shift_gru = f.num("DeploymentShiftGRU");
    e.weapon_deployment_time = f.num("TimeForWeaponDeployment");
    e.travel_duration = f.num("TravelDuration");
    e.evacuation_time = f.num("EvacuationTime");
    e.agility_radius_gru = f.num("AgilityRadiusGRU");
    e.supply_capacity = f.num("SupplyCapacity");
    e.supply_priority = f.num("SupplyPriority");
    let vision = f.get("VisionRange").or(f.get("VisionRangesGRU"));
    let optics = f.get("OpticalStrength").or(f.get("OpticalStrengths"));
    e.vision_range = metric(vision, &VISION_ENTRY, true);
    e.air_vision_range = metric(vision, &VISION_ENTRY, false);
    e.optical_strength = metric(optics, &OPTICS_ENTRY, true);
    e.air_optical_strength = metric(optics, &OPTICS_ENTRY, false);
    e.front_resistance = resistance(f.get("ResistanceFront"));
    e.top_resistance = resistance(f.get("ResistanceTop"));
    e.front_armor = armor_value(e.front_resistance.as_ref());
    e.side_armor = armor_value(resistance(f.get("ResistanceSides")).as_ref());
    e.rear_armor = armor_value(resistance(f.get("ResistanceRear")).as_ref());
    e.top_armor = armor_value(e.top_resistance.as_ref());
    if let Some(modules) = f.get("ModulesDescriptors") {
        e.weapon_descriptor_names = unique(ndf::read::entries(modules)?.iter().filter_map(|e| {
            let stripped = ndf::values::strip_comments(e.text);
            let trimmed = stripped.trim();
            trimmed
                .strip_prefix("$/GFX/Weapon/")
                .or_else(|| trimmed.strip_prefix("~/"))
                .filter(|n| {
                    !n.is_empty()
                        && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                        && (trimmed.starts_with("$/GFX/Weapon/")
                            || n.starts_with("WeaponDescriptor"))
                })
                .map(str::to_string)
        }));
    }
    let mut has_auto_sell = false;
    let mut has_manual_sell = false;
    for token in tokens(text)? {
        if token == "TTransportableModuleDescriptor" {
            e.is_transportable = true;
        }
        if token == "TSupplyModuleDescriptor" {
            e.has_supply_module = true;
        }
        if matches!(
            token,
            "TCommanderModuleDescriptor" | "TInfluenceMapModuleDescriptor"
        ) {
            e.is_command_unit = true;
        }
        if token == "TSellModuleDescriptor"
            || token == "~/SellModuleDescriptor"
            || token.ends_with("/SellModuleDescriptor")
        {
            has_auto_sell = true;
        }
        if token == "~/SellNoAutoSellModuleDescriptor"
            || token.ends_with("/SellNoAutoSellModuleDescriptor")
        {
            has_manual_sell = true;
        }
        if let Some(n) = token.strip_prefix("$/GFX/EffectCapacity/") {
            e.capacity_names.push(n.to_string());
        }
    }
    e.manual_sell_only = has_manual_sell && !has_auto_sell;
    e.capacity_names = unique(e.capacity_names);
    Ok(e)
}
pub fn hidden(
    entities: &[Entity],
    divisions: &[Division],
    matrices: &HashMap<String, Matrix>,
    config: &super::super::config::Config,
) -> HashSet<EntityId> {
    let index: HashMap<_, _> = entities.iter().map(|e| (e.name.as_str(), e)).collect();
    let mut visible = HashSet::new();
    let mut shelved = HashSet::new();
    for d in divisions {
        let matrix = d
            .cost_matrix_name
            .as_ref()
            .and_then(|n| matrices.get(n))
            .unwrap_or(&d.inline_cost_matrix);
        for (unit, transports) in &d.members {
            let costs = index
                .get(unit.as_str())
                .and_then(|e| e.factory_type.as_ref())
                .and_then(|f| matrix.get(f));
            let offers = costs.is_none_or(|c| {
                !c.is_empty()
                    && (d.max_activation_points.unwrap_or(0.) < 90. || c.iter().any(|v| *v != 0.))
            });
            let target = if offers { &mut visible } else { &mut shelved };
            target.insert(unit.as_str());
            target.extend(transports.iter().map(String::as_str));
        }
    }
    entities
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            !config.is_mod(e)
                && !visible.contains(e.name.as_str())
                && (config.exclude_hidden || shelved.contains(e.name.as_str()))
        })
        .map(|(id, _)| id)
        .collect()
}
pub fn sellable(entities: &mut [Entity], source: &str) -> Result<()> {
    let mut names = HashSet::new();
    for b in ndf::scan(source)? {
        if let Some(name) = b.name
            && tokens(&source[b.span])?.contains(&"EOrderType/Sell")
        {
            names.insert(name);
        }
    }
    for e in entities {
        e.is_sellable = !e.manual_sell_only
            && e.order_availability_name
                .as_deref()
                .is_some_and(|n| names.contains(n));
    }
    Ok(())
}

#[test]
fn string_literals_do_not_trigger_comment_directives_and_float_costs_parse() {
    let source = r#"
Keep is TEntityDescriptor(
    MotherCountry = 'US'
    Label = "https://example.com/skip"
    ProductionRessourcesNeeded = MAP [($/GFX/Resources/Resource_CommandPoints, 125.5)]
)
Sci is TEntityDescriptor(
    MotherCountry = 'US'
    ProductionRessourcesNeeded = MAP [($/GFX/Resources/Resource_CommandPoints, 1.5e2)]
)
Skip is TEntityDescriptor(MotherCountry = 'US') // skip
"#;
    let parsed = entities(
        source,
        Kind::Unit,
        &["skip".into(), "below".into(), "keep".into()],
    )
    .unwrap();
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].name, "Keep");
    assert_eq!(parsed[0].cost, 125.5);
    assert_eq!(parsed[1].name, "Sci");
    assert_eq!(parsed[1].cost, 150.0);
}
