use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

use regex::Regex;
use ymb_sdk::{Result, ndf, parallel};

use super::{config::Config, data::*};

static VISION_ENTRY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\(\s*EVisionRange/([A-Za-z0-9_]+)\s*,\s*([-+0-9.eE]+)\s*\)").unwrap()
});
static OPTICS_ENTRY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\(\s*EOpticalStrength/([A-Za-z0-9_]+)\s*,\s*([-+0-9.eE]+)\s*\)").unwrap()
});
static COMMAND_POINTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"Resource_CommandPoints\s*,\s*([-+]?[0-9]+(?:\.[0-9]+)?(?:[eE][-+]?[0-9]+)?)")
        .unwrap()
});
static FACTORY_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Factory/([A-Za-z0-9_]+)").unwrap());
static MATRIX_ROW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\[[^\[\]]*\])").unwrap());
static HIT_MODIFIER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\(\s*EBaseHitValueModifier/(Base|Idling|Moving)\s*,\s*([-+0-9.eE]+)\s*\)").unwrap()
});

struct Fields<'a>(HashMap<&'a str, &'a str>);

impl<'a> Fields<'a> {
    fn new(text: &'a str) -> Result<Self> {
        let mut fields = Self::deep(text)?;
        for f in ndf::read::direct_fields(text)? {
            fields.0.insert(f.name, &text[f.value]);
        }
        Ok(fields)
    }
    /// First occurrence of every field at any depth, in one parse.
    fn deep(text: &'a str) -> Result<Self> {
        let mut map = HashMap::new();
        for f in ndf::read::fields(text)? {
            map.entry(f.name).or_insert(&text[f.value]);
        }
        Ok(Self(map))
    }
    fn direct(text: &'a str) -> Result<Self> {
        let mut map = HashMap::new();
        for f in ndf::read::direct_fields(text)? {
            map.insert(f.name, &text[f.value]);
        }
        Ok(Self(map))
    }
    fn get(&self, key: &str) -> Option<&'a str> {
        self.0.get(key).copied().map(str::trim)
    }
    fn num(&self, key: &str) -> Option<f64> {
        self.get(key)?.parse::<f64>().ok().filter(|v| v.is_finite())
    }
    fn boolean(&self, key: &str) -> Option<bool> {
        match self.get(key)?.to_ascii_lowercase().as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }
    fn string(&self, key: &str) -> Option<String> {
        self.get(key).and_then(ndf::values::unquote)
    }
    fn suffix(&self, key: &str, prefix: &str) -> Option<String> {
        self.get(key)?.strip_prefix(prefix).map(str::to_owned)
    }
    fn list(&self, key: &str) -> Result<Vec<String>> {
        list(self.get(key))
    }
}

pub fn tokens(source: &str) -> Result<Vec<&str>> {
    let mut lexer = ndf::Lexer::new(source, 0);
    let mut out = Vec::new();
    loop {
        let tok = lexer.next_token()?;
        if tok.kind == ndf::Kind::Eof {
            break;
        }
        out.push(tok.text);
    }
    Ok(out)
}

fn reference(value: Option<&str>, cluster: &str) -> Option<String> {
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

fn list(value: Option<&str>) -> Result<Vec<String>> {
    let Some(v) = value else {
        return Ok(Vec::new());
    };
    let t = v.trim();
    if !t.starts_with('[') || !t.ends_with(']') {
        return Ok(Vec::new());
    }
    Ok(ndf::read::entries(v)?
        .into_iter()
        .map(|e| ndf::values::unquote(e.text.trim()).unwrap_or_else(|| e.text.trim().to_owned()))
        .collect())
}

fn numbers(value: Option<&str>) -> Result<Vec<f64>> {
    Ok(list(value)?
        .iter()
        .filter_map(|v| v.trim().parse::<f64>().ok().filter(|n| n.is_finite()))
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

fn capture(value: Option<&str>, re: &Regex) -> Option<String> {
    re.captures(value?)?.get(1).map(|m| m.as_str().to_owned())
}

fn metric(value: Option<&str>, re: &Regex, standard: bool) -> Option<f64> {
    let value = value?;
    let mut best: Option<f64> = None;
    for c in re.captures_iter(value) {
        let Ok(v) = c[2].parse::<f64>() else { continue };
        let key = &c[1];
        if standard && key == "Standard" {
            return Some(v);
        }
        if standard || key == "LowAltitude" || key == "HighAltitude" {
            best = Some(best.map_or(v, |p| p.max(v)));
        }
    }
    best
}

fn armor(value: Option<&str>) -> Option<f64> {
    let v = value?;
    if !v.contains("ResistanceFamily_") {
        return None;
    }
    // Read named fields so their order and spacing do not matter.
    let f = Fields::direct(v).ok();
    let blindage = f
        .as_ref()
        .and_then(|f| f.get("Family"))
        .is_some_and(|family| family.ends_with("ResistanceFamily_blindage"));
    Some(if blindage {
        f.and_then(|f| f.num("Index")).unwrap_or(0.)
    } else {
        0.
    })
}

fn line_comment(line: &str) -> Option<&str> {
    let bytes = line.as_bytes();
    let (mut q, mut i) = (0u8, 0);
    while i < bytes.len() {
        let b = bytes[i];
        if q != 0 {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                q = 0;
            }
        } else if b == b'\'' || b == b'"' {
            q = b;
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            return Some(line[i + 2..].trim());
        }
        i += 1;
    }
    None
}

/// Whether a line's comment names the directive as a whole word, so that
/// `ysm-ignore` never matches inside `ysm-ignore-everything-below`.
fn comment_has(line: &str, directive_lower: &str) -> bool {
    let Some(comment) = line_comment(line) else {
        return false;
    };
    let (hay, needle) = (comment.as_bytes(), directive_lower.as_bytes());
    if needle.is_empty() || hay.len() < needle.len() {
        return false;
    }
    let word = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-');
    (0..=hay.len() - needle.len()).any(|i| {
        hay[i..i + needle.len()].eq_ignore_ascii_case(needle)
            && (i == 0 || !word(hay[i - 1]))
            && hay.get(i + needle.len()).is_none_or(|b| !word(*b))
    })
}

fn standalone_comment(line: &str) -> bool {
    line.trim_start().starts_with("//")
}

pub fn entities(
    source: &str,
    blocks: &[ndf::Block<'_>],
    kind: Kind,
    directives: &[String; 3],
) -> Result<Vec<Entity>> {
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let below = lines
        .iter()
        .position(|l| standalone_comment(l) && comment_has(l, &directives[1]));
    let (mut li, mut ls) = (0, 0);
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    for b in blocks
        .iter()
        .filter(|b| b.type_name.split_whitespace().next() == Some("TEntityDescriptor"))
    {
        let Some(name) = b.name else { continue };
        while li + 1 < lines.len() && ls + lines[li].len() <= b.span.start {
            ls += lines[li].len();
            li += 1;
        }
        let here = |d: &str| {
            lines.get(li).is_some_and(|l| comment_has(l, d))
                || li
                    .checked_sub(1)
                    .and_then(|i| lines.get(i))
                    // A trailing comment belongs only to the descriptor on that line.
                    .filter(|l| standalone_comment(l))
                    .is_some_and(|l| comment_has(l, d))
        };
        if !here(&directives[2]) && (below.is_some_and(|i| li >= i) || here(&directives[0])) {
            continue;
        }
        if seen.insert(name) {
            selected.push((name, &source[b.span.clone()]));
        }
    }
    parallel::map(
        &selected,
        parallel::Limits::from_env(),
        |(_, text)| text.len().saturating_mul(8),
        |(name, text)| parse_entity(name, text, kind),
    )
    .into_iter()
    .collect()
}

fn parse_entity(name: &str, text: &str, kind: Kind) -> Result<Entity> {
    // Entity descriptors only declare ModulesDescriptors at the top level, so
    // the first deep occurrence of each field is the right one.
    let f = Fields::deep(text)?;
    let vision = f.get("VisionRange").or(f.get("VisionRangesGRU"));
    let optics = f.get("OpticalStrength").or(f.get("OpticalStrengths"));
    let mut e = Entity {
        name: name.to_owned(),
        kind,
        tags: tags(f.get("TagSet"))?,
        specialties: tags(f.get("SpecialtiesList"))?,
        transportable_tags: tags(f.get("TransportableTagSet"))?,
        country: f.string("MotherCountry"),
        coalition: f.suffix("Coalition", "TWargameCoalition/"),
        factory_type: f.suffix("FactoryType", "Factory/"),
        unit_role: f.string("UnitRole"),
        strategic_type: f.suffix("TypeStrategicCount", "ETypeStrategicDetailedCount/"),
        spawn_type: f.suffix("SpawnType", "EShowroomSpawnType/"),
        pathfind_type: f.suffix("PathfindType", "$/Pathfind/PathfindTypes/"),
        moving_type: f.suffix("UnitMovingType", "EUnitMovingType/"),
        order_availability_name: crate::entities::order_ref(f.get("ValidOrders")),
        cost: capture(f.get("ProductionRessourcesNeeded"), &COMMAND_POINTS)
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(0.),
        concealment_bonus: f.num("UnitConcealmentBonus"),
        hit_roll_ecm: f.num("HitRollECM"),
        max_physical_damages: f.num("MaxPhysicalDamages"),
        max_speed_kmph: f.num("MaxSpeedInKmph"),
        speed_bonus_factor_on_road: f.num("SpeedBonusFactorOnRoad"),
        deployment_shift_gru: f.num("DeploymentShiftGRU"),
        vision_range: metric(vision, &VISION_ENTRY, true),
        optical_strength: metric(optics, &OPTICS_ENTRY, true),
        air_optical_strength: metric(optics, &OPTICS_ENTRY, false),
        front_armor: armor(f.get("ResistanceFront")),
        side_armor: armor(f.get("ResistanceSides")),
        top_armor: armor(f.get("ResistanceTop")),
        supply_capacity: f.num("SupplyCapacity"),
        ..Entity::default()
    };
    if let Some(modules) = f.get("ModulesDescriptors") {
        e.weapon_descriptor_names = unique(ndf::read::entries(modules)?.iter().filter_map(|ent| {
            let stripped = ndf::values::strip_comments(ent.text);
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
                .map(str::to_owned)
        }));
    }
    let (mut auto_sell, mut manual_sell) = (false, false);
    for tok in tokens(text)? {
        match tok {
            "TTransportableModuleDescriptor" => e.is_transportable = true,
            "TSupplyModuleDescriptor" => e.has_supply_module = true,
            "TCommanderModuleDescriptor" | "TInfluenceMapModuleDescriptor" => {
                e.is_command_unit = true;
            }
            "TSellModuleDescriptor" | "~/SellModuleDescriptor" => auto_sell = true,
            "~/SellNoAutoSellModuleDescriptor" => manual_sell = true,
            t if t.ends_with("/SellModuleDescriptor") => auto_sell = true,
            t if t.ends_with("/SellNoAutoSellModuleDescriptor") => manual_sell = true,
            _ => {}
        }
    }
    e.manual_sell_only = manual_sell && !auto_sell;
    Ok(e)
}

pub fn weapon_data(source: &str, blocks: &[ndf::Block<'_>]) -> Result<(Weapons, Ammunition)> {
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    let mut top_ammo = Vec::new();
    for b in blocks {
        let Some(name) = b.name else { continue };
        match b.type_name {
            "TWeaponManagerModuleDescriptor" if seen.insert(name) => {
                selected.push((name, &source[b.span.clone()]));
            }
            "TAmmunitionDescriptor" => top_ammo.push((name, &source[b.span.clone()])),
            _ => {}
        }
    }
    let mut weapons = HashMap::new();
    let mut inline = HashMap::new();
    for (name, text) in top_ammo {
        if !inline.contains_key(name) {
            inline.insert(name.to_owned(), parse_ammo(name, text)?);
        }
    }
    for res in parallel::map(
        &selected,
        parallel::Limits::from_env(),
        |(_, t)| t.len().saturating_mul(8),
        |(name, t)| parse_weapon(name, t),
    ) {
        let (w, ammos) = res?;
        weapons.insert(w.name.clone(), w);
        inline.extend(ammos);
    }
    Ok((weapons, inline))
}

fn parse_weapon(name: &str, source: &str) -> Result<(Weapon, Ammunition)> {
    let mut inline = HashMap::new();
    let f = Fields::direct(source)?;
    let mut weapon = Weapon {
        name: name.into(),
        salves: numbers(f.get("Salves"))?,
        mounted_weapons: Vec::new(),
    };
    for (ti, turret) in ndf::read::entries(f.get("TurretDescriptorList").unwrap_or("[]"))?
        .into_iter()
        .enumerate()
    {
        let t = Fields::direct(turret.text)?;
        for (mi, mount) in ndf::read::entries(t.get("MountedWeaponDescriptorList").unwrap_or("[]"))?
            .into_iter()
            .enumerate()
        {
            let m = Fields::direct(mount.text)?;
            let value = m.get("Ammunition");
            let ammo_name = if let Some(val) = value
                && let Ok(blocks) = ndf::scan(val)
                && let Some(blk) = blocks.into_iter().next()
                && blk.type_name == "TAmmunitionDescriptor"
            {
                let aname = blk
                    .name
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("{name}__inline_{ti}_{mi}"));
                inline.insert(aname.clone(), parse_ammo(&aname, &val[blk.span])?);
                Some(aname)
            } else {
                reference(value, "$/GFX/Weapon/")
            };
            if let Some(ammunition_name) = ammo_name {
                weapon.mounted_weapons.push(Mount {
                    ammunition_name,
                    ammo_box_index: m.num("AmmoBoxIndex").unwrap_or(0.).max(0.) as usize,
                    weapon_count: m.num("NbWeapons").unwrap_or(1.),
                    traits: m
                        .list("TraitsToken")?
                        .iter()
                        .map(|v| v.to_ascii_lowercase())
                        .collect(),
                });
            }
        }
    }
    Ok((weapon, inline))
}

pub fn ammunition(source: &str) -> Result<Ammunition> {
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    for b in ndf::read::objects(source)?
        .into_iter()
        .filter(|b| b.type_name == "TAmmunitionDescriptor")
    {
        if let Some(name) = b.name
            && seen.insert(name)
        {
            selected.push((name, &source[b.span]));
        }
    }
    parallel::map(
        &selected,
        parallel::Limits::from_env(),
        |(_, t)| t.len().saturating_mul(8),
        |(name, t)| Ok(((*name).to_owned(), parse_ammo(name, t)?)),
    )
    .into_iter()
    .collect()
}

pub fn is_armor_piercing_family(fam: &str) -> bool {
    let f = fam.trim().to_ascii_lowercase();
    matches!(f.as_str(), "ap" | "cluster" | "heat" | "atgm")
        || f.starts_with("ap_")
        || f.ends_with("_ap")
}

fn parse_ammo(name: &str, source: &str) -> Result<Ammo> {
    let f = Fields::new(source)?;
    let arme = f.get("Arme").map(Fields::direct).transpose()?;
    let damage_index = arme.as_ref().and_then(|a| a.num("Index"));
    let damage_family = arme.as_ref().and_then(|a| a.get("Family")).map(|raw| {
        let tail = raw.trim().rsplit('/').next().unwrap();
        tail.strip_prefix("DamageFamily_")
            .unwrap_or(tail)
            .to_owned()
    });
    let piercing_weapon = f.boolean("PiercingWeapon");
    let tandem_charge = f.boolean("TandemCharge");
    let is_ap = piercing_weapon.unwrap_or(false)
        || tandem_charge.unwrap_or(false)
        || damage_family
            .as_deref()
            .is_some_and(is_armor_piercing_family);
    let mut a = Ammo {
        name: name.into(),
        damage_family,
        armor_penetration: if is_ap { damage_index } else { None },
        maximum_range_gru: f.num("MaximumRangeGRU"),
        maximum_range_helicopter_gru: f.num("MaximumRangeHelicopterGRU"),
        maximum_range_airplane_gru: f.num("MaximumRangeAirplaneGRU"),
        physical_damages: f.num("PhysicalDamages"),
        suppress_damages: f.num("SuppressDamages"),
        radius_splash_physical_damages_gru: f.num("RadiusSplashPhysicalDamagesGRU"),
        shots_count_per_salvo: f.num("ShotsCountPerSalvo"),
        time_between_two_salvos: f.num("TimeBetweenTwoSalvos"),
        has_smoke: Some(!ndf::values::is_nil(
            f.get("SmokeDescriptor").unwrap_or("nil"),
        )),
        can_shoot_on_position: f.boolean("CanShootOnPosition"),
        tir_indirect: f.boolean("TirIndirect"),
        piercing_weapon,
        tandem_charge,
        is_fire_and_forget: f.boolean("IsFireAndForget"),
        ..Ammo::default()
    };
    if let Some(mods) = f.get("BaseHitValueModifiers") {
        let (mut base, mut idling, mut moving) = (None, None, None);
        for c in HIT_MODIFIER.captures_iter(mods) {
            let Ok(v) = c[2].parse::<f64>() else { continue };
            match &c[1] {
                "Base" if base.is_none() => base = Some(v),
                "Idling" if idling.is_none() => idling = Some(v),
                "Moving" if moving.is_none() => moving = Some(v),
                _ => {}
            }
        }
        let b = base.unwrap_or(0.);
        a.accuracy_stationary = Some(b + idling.unwrap_or(0.));
        a.accuracy_moving = Some(b + moving.unwrap_or(0.));
    }
    if let (Some(min), Some(max)) = (
        f.num("TimeBetweenTwoSalvos_Min"),
        f.num("TimeBetweenTwoSalvos_Max"),
    ) && min >= 0.
        && max >= min
    {
        a.time_between_two_salvos = Some((min + max) / 2.);
    }
    Ok(a)
}

fn cost_matrix(value: Option<&str>) -> Result<Matrix> {
    let mut res = Matrix::new();
    for e in ndf::read::entries(value.unwrap_or("[]"))? {
        if let Some(fac) = capture(Some(e.text), &FACTORY_NAME) {
            res.insert(fac, numbers(capture(Some(e.text), &MATRIX_ROW).as_deref())?);
        }
    }
    Ok(res)
}

fn unit_rules(value: Option<&str>) -> Result<Vec<(Rule, Vec<String>)>> {
    let mut out = Vec::new();
    for entry in ndf::read::entries_of_type(value.unwrap_or("[]"), "TDeckUniteRule")? {
        let f = Fields::direct(entry.text)?;
        let Some(unit_name) = reference(f.get("UnitDescriptor"), "$/GFX/Unit/") else {
            continue;
        };
        let mut mults = numbers(f.get("NumberOfUnitInPackXPMultiplier"))?;
        if mults.is_empty() {
            mults = Rule::fallback().multipliers;
        }
        let transports = f
            .list("AvailableTransportList")?
            .iter()
            .filter_map(|v| reference(Some(v), "$/GFX/Unit/"))
            .collect();
        out.push((
            Rule {
                unit_name,
                max_pack_number: f.num("MaxPackNumber").unwrap_or(0.).max(0.) as usize,
                number_of_unit_in_pack: f.num("NumberOfUnitInPack").unwrap_or(0.),
                multipliers: mults,
            },
            transports,
        ));
    }
    Ok(out)
}

type RuleSet<'a> = (&'a str, Vec<(Rule, Vec<String>)>);

/// Every named `TDeckDivisionRule` in a rules file, parsed once and shared by
/// division membership and Balanced reserve lookups.
pub struct RuleSets<'a> {
    sets: Vec<RuleSet<'a>>,
    by_name: HashMap<&'a str, usize>,
}

pub fn rule_sets<'a>(source: &'a str, blocks: &[ndf::Block<'a>]) -> Result<RuleSets<'a>> {
    let mut sets = Vec::new();
    let mut by_name = HashMap::new();
    for b in blocks.iter().filter(|b| b.type_name == "TDeckDivisionRule") {
        let Some(name) = b.name else { continue };
        if let Some(list) = Fields::direct(&source[b.span.clone()])?.get("UnitRuleList") {
            by_name.insert(name, sets.len());
            sets.push((name, unit_rules(Some(list))?));
        }
    }
    Ok(RuleSets { sets, by_name })
}

pub fn divisions(
    source: &str,
    blocks: &[ndf::Block<'_>],
    named: &RuleSets<'_>,
    ignored: &[Regex],
    track_strategic: bool,
) -> Result<(Vec<Division>, HashSet<String>)> {
    let mut coalitions = HashMap::new();
    let mut parsed_blocks = Vec::new();
    for b in blocks
        .iter()
        .filter(|b| b.type_name == "TDeckDivisionDescriptor")
    {
        let f = Fields::direct(&source[b.span.clone()])?;
        if let Some(c) = f.suffix("DivisionCoalition", "TWargameCoalition/") {
            coalitions.insert(c.to_ascii_lowercase(), c);
        }
        if let Some(name) = b.name {
            parsed_blocks.push((name, f));
        }
    }
    let mut result = Vec::new();
    let mut memberships = HashMap::new();
    for (name, f) in parsed_blocks {
        let div_rule = f.get("DivisionRule").filter(|r| !ndf::values::is_nil(r));
        let ref_rule = div_rule
            .filter(|s| !s.contains('('))
            .map(|r| r.strip_prefix("~/").unwrap_or(r));
        let skip = ref_rule.is_some_and(|r| matches(ignored, r))
            || matches(ignored, &format!("{name}_Rule"));
        if skip && !track_strategic {
            continue;
        }
        let div_tags = tags(f.get("DivisionTags"))?;
        let coalition = f
            .suffix("DivisionCoalition", "TWargameCoalition/")
            .or_else(|| div_tags.iter().find_map(|t| coalitions.get(t).cloned()));
        let inline = div_rule
            .filter(|s| s.contains('('))
            .map(Fields::direct)
            .transpose()?;
        let inline_list = inline.as_ref().and_then(|f| f.get("UnitRuleList"));
        let inline_entries;
        let entries: Option<&[(Rule, Vec<String>)]> = if inline_list.is_some() {
            inline_entries = unit_rules(inline_list)?;
            Some(inline_entries.as_slice())
        } else {
            ref_rule
                .and_then(|r| named.by_name.get(r))
                .map(|&i| named.sets[i].1.as_slice())
        };
        if track_strategic {
            ymb_sdk::ensure(
                entries.is_some() || div_rule.is_none(),
                format!("Could not read roster membership for division {name}."),
                "Check its division rule before excluding strategic-only units.",
            )?;
            let strat = div_tags.iter().any(|t| t == "strat");
            for u in entries
                .unwrap_or_default()
                .iter()
                .flat_map(|(r, t)| std::iter::once(&r.unit_name).chain(t))
            {
                *memberships.entry(u.clone()).or_insert(true) &= strat;
            }
        }
        if skip {
            continue;
        }
        let entries = entries.unwrap_or_default();
        let raw_mat = f.get("CostMatrix").unwrap_or("");
        let mat = raw_mat.strip_prefix("~/").unwrap_or(raw_mat);
        let cost_matrix_name = (!mat.is_empty()
            && mat.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .then(|| mat.to_owned());
        result.push(Division {
            coalition,
            max_activation_points: f.num("MaxActivationPoints"),
            inline_cost_matrix: if cost_matrix_name.is_none() {
                cost_matrix(Some(raw_mat))?
            } else {
                Matrix::new()
            },
            cost_matrix_name,
            members: entries
                .iter()
                .map(|(r, t)| (r.unit_name.clone(), t.clone()))
                .collect(),
            inline_rules: if inline.is_some() {
                entries.iter().map(|(r, _)| r.clone()).collect()
            } else {
                Vec::new()
            },
        });
    }
    Ok((
        result,
        memberships
            .into_iter()
            .filter_map(|(u, s)| s.then_some(u))
            .collect(),
    ))
}

pub fn matrices(source: &str, blocks: &[ndf::Block<'_>]) -> Result<HashMap<String, Matrix>> {
    blocks
        .iter()
        .filter_map(|b| (b.type_name == "MAP").then_some((b.name?, b)))
        .map(|(name, b)| Ok((name.to_owned(), cost_matrix(Some(&source[b.span.clone()]))?)))
        .collect()
}

/// Strictly orders candidate reserves so the choice never depends on file order.
fn reserve_order(a: &Rule, b: &Rule) -> std::cmp::Ordering {
    b.peak()
        .cmp(&a.peak())
        .then(b.max_pack_number.cmp(&a.max_pack_number))
        .then(
            b.number_of_unit_in_pack
                .total_cmp(&a.number_of_unit_in_pack),
        )
        .then_with(|| {
            let counts = |r: &Rule| {
                (0..r.multipliers.len().max(4))
                    .map(|xp| r.count(xp))
                    .collect::<Vec<_>>()
            };
            counts(b).cmp(&counts(a))
        })
        .then_with(|| {
            b.multipliers
                .iter()
                .zip(&a.multipliers)
                .map(|(x, y)| x.total_cmp(y))
                .find(|o| o.is_ne())
                .unwrap_or_else(|| b.multipliers.len().cmp(&a.multipliers.len()))
        })
}

pub fn rules(
    named: &RuleSets<'_>,
    descriptors: &[Division],
    ignored: &[Regex],
) -> HashMap<String, Rule> {
    let mut cands: HashMap<String, Vec<Rule>> = HashMap::new();
    for (name, entries) in &named.sets {
        if matches(ignored, name) {
            continue;
        }
        for (r, _) in entries {
            cands
                .entry(r.unit_name.clone())
                .or_default()
                .push(r.clone());
        }
    }
    for d in descriptors {
        for r in &d.inline_rules {
            cands
                .entry(r.unit_name.clone())
                .or_default()
                .push(r.clone());
        }
    }
    cands
        .into_iter()
        .filter_map(|(name, mut rs)| {
            rs.retain(|r| {
                r.max_pack_number < 50 && r.number_of_unit_in_pack < 50. && r.peak() < 50
            });
            rs.into_iter().min_by(reserve_order).map(|r| (name, r))
        })
        .collect()
}

pub fn infer_coalitions(entities: &mut [Entity], divisions: &[Division]) {
    let winner = |votes: &HashMap<String, usize>| -> Option<String> {
        votes
            .iter()
            .min_by(|(a, av), (b, bv)| bv.cmp(av).then_with(|| name_cmp(a, b)))
            .map(|(k, _)| k.clone())
    };
    let mut by_country: HashMap<String, HashMap<String, usize>> = HashMap::new();
    for e in entities.iter() {
        if let (Some(country), Some(coal)) = (&e.country, &e.coalition) {
            *by_country
                .entry(country.clone())
                .or_default()
                .entry(coal.clone())
                .or_default() += 1;
        }
    }
    let mut seeded: HashMap<String, String> = by_country
        .iter()
        .filter_map(|(k, v)| winner(v).map(|w| (k.clone(), w)))
        .collect();
    let mut by_unit: HashMap<&str, HashMap<String, usize>> = HashMap::new();
    for d in divisions {
        if let Some(coal) = &d.coalition {
            for (u, ts) in &d.members {
                for n in std::iter::once(u).chain(ts) {
                    *by_unit
                        .entry(n)
                        .or_default()
                        .entry(coal.clone())
                        .or_default() += 1;
                }
            }
        }
    }
    by_country.clear();
    for e in entities.iter() {
        if let Some(country) = e.country.as_ref().filter(|c| !seeded.contains_key(*c))
            && let Some(c) = by_unit.get(e.name.as_str()).and_then(&winner)
        {
            *by_country
                .entry(country.clone())
                .or_default()
                .entry(c)
                .or_default() += 1;
        }
    }
    seeded.extend(
        by_country
            .iter()
            .filter_map(|(k, v)| winner(v).map(|w| (k.clone(), w))),
    );
    for e in entities {
        if e.coalition.is_none() {
            e.coalition = e.country.as_ref().and_then(|c| seeded.get(c)).cloned();
        }
    }
}

pub fn hidden(
    entities: &[Entity],
    divisions: &[Division],
    matrices: &HashMap<String, Matrix>,
    config: &Config,
) -> HashSet<EntityId> {
    let index: HashMap<_, _> = entities.iter().map(|e| (e.name.as_str(), e)).collect();
    let (mut visible, mut shelved) = (HashSet::new(), HashSet::new());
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

pub fn sellable(entities: &mut [Entity], source: &str, blocks: &[ndf::Block<'_>]) -> Result<()> {
    let mut names = HashSet::new();
    for b in blocks {
        if let Some(name) = b.name
            && tokens(&source[b.span.clone()])?.contains(&"EOrderType/Sell")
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

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_units(source: &str, directives: [&str; 3]) -> Vec<Entity> {
        let blocks = ndf::scan(source).unwrap();
        entities(source, &blocks, Kind::Unit, &directives.map(str::to_owned)).unwrap()
    }

    #[test]
    fn inline_directives_do_not_leak_or_match_longer_directives() {
        let source = "Skip is TEntityDescriptor() // ignore
Keep is TEntityDescriptor()
    // ignore
AlsoSkip is TEntityDescriptor()
// stop
Forced is TEntityDescriptor() // force
Below is TEntityDescriptor()
// force
Leading is TEntityDescriptor()";
        let names = |units: Vec<Entity>| units.into_iter().map(|e| e.name).collect::<Vec<_>>();
        assert_eq!(
            names(parse_units(source, ["ignore", "stop", "force"])),
            ["Keep", "Forced", "Leading"]
        );

        // A trailing "everything below" marker is not a standalone line, and
        // "ysm-ignore" must not match inside it.
        let source = "Trailing is TEntityDescriptor() // YSM-ignore-everything-below
Next is TEntityDescriptor()";
        let directives = [
            "ysm-ignore",
            "ysm-ignore-everything-below",
            "ysm-force-include",
        ];
        assert_eq!(names(parse_units(source, directives)), ["Trailing", "Next"]);
    }

    #[test]
    fn parses_cost_reversed_armor_inline_ammo_and_strategic_only() {
        let units = r#"
Keep is TEntityDescriptor(
    MotherCountry = 'US'
    Label = "https://example.com/skip"
    ProductionRessourcesNeeded = MAP [($/GFX/Resources/Resource_CommandPoints , 125.5)]
    ResistanceFront = TResistanceTypeRTTI(Index = 5 Family = ResistanceFamily_blindage)
    ResistanceSides = TResistanceTypeRTTI(Family = ResistanceFamily_infanterie Index = 2)
)
"#;
        let parsed = parse_units(units, ["skip", "below", "keep"]);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].cost, 125.5);
        assert_eq!(parsed[0].front_armor, Some(5.));
        assert_eq!(parsed[0].side_armor, Some(0.));

        let w = "Gun is TWeaponManagerModuleDescriptor(Salves = [4] TurretDescriptorList = [TTurret(MountedWeaponDescriptorList = [TMountedWeaponDescriptor(AmmoBoxIndex = 0 Ammunition = TAmmunitionDescriptor(Arme = TDamageTypeRTTI(Family = DamageFamily_ap Index = 12) PhysicalDamages = 3.0)), TMountedWeaponDescriptor(AmmoBoxIndex = 0 Ammunition = TAmmunitionDescriptor(Arme = TDamageTypeRTTI(Family = DamageFamily_he Index = 20) PhysicalDamages = 8.0))])])";
        let (ws, ammos) = weapon_data(w, &ndf::scan(w).unwrap()).unwrap();
        let ap_name = &ws["Gun"].mounted_weapons[0].ammunition_name;
        let he_name = &ws["Gun"].mounted_weapons[1].ammunition_name;
        assert_eq!(ammos[ap_name].armor_penetration, Some(12.));
        assert_eq!(ammos[he_name].armor_penetration, None);

        let rules_ndf = "AG is TDeckDivisionRule(UnitRuleList = [TDeckUniteRule(UnitDescriptor = $/GFX/Unit/Strat AvailableTransportList = [$/GFX/Unit/Truck]), TDeckUniteRule(UnitDescriptor = $/GFX/Unit/Shared)])\nSkirmish is TDeckDivisionRule(UnitRuleList = [TDeckUniteRule(UnitDescriptor = $/GFX/Unit/Shared)])";
        let divs_ndf = "Camp is TDeckDivisionDescriptor(DivisionTags = ['STRAT'] DivisionRule = ~/AG)\nMulti is TDeckDivisionDescriptor(DivisionRule = Skirmish)";
        let rule_blocks = ndf::scan(rules_ndf).unwrap();
        let sets = rule_sets(rules_ndf, &rule_blocks).unwrap();
        let (_, strat) =
            divisions(divs_ndf, &ndf::scan(divs_ndf).unwrap(), &sets, &[], true).unwrap();
        assert_eq!(strat, HashSet::from(["Strat".into(), "Truck".into()]));
    }

    #[test]
    fn balanced_reserve_choice_ignores_rule_order() {
        let rule = |multipliers: Vec<f64>| Rule {
            unit_name: "U".into(),
            max_pack_number: 4,
            number_of_unit_in_pack: 10.,
            multipliers,
        };
        let (a, b) = (rule(vec![1., 0.6, 0.4, 0.]), rule(vec![1., 0.4, 0.6, 0.]));
        assert_ne!(reserve_order(&a, &b), std::cmp::Ordering::Equal);
        let first = [a.clone(), b.clone()].into_iter().min_by(reserve_order);
        let second = [b, a].into_iter().min_by(reserve_order);
        assert_eq!(first, second);
    }
}
