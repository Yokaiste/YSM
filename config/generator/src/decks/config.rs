use std::collections::{HashMap, HashSet};

use regex::{Regex, RegexBuilder, RegexSet, RegexSetBuilder};
use serde_json::{Map, Value, json};
use ymb_sdk::{Result, ensure, failure};

use super::data::*;

#[derive(Clone, Debug, Default)]
pub struct PatternSet(Option<RegexSet>);

impl PatternSet {
    pub fn is_empty(&self) -> bool {
        self.0.is_none()
    }
    pub fn is_match(&self, value: &str) -> bool {
        self.0.as_ref().is_some_and(|set| set.is_match(value))
    }
}

#[derive(Clone, Copy, Default)]
struct EntityFlags {
    base_ok: bool,
    deck_ok: bool,
    is_mod: bool,
    is_mod_supply: bool,
    div_policy_ignored: u16,
    deck_policy_ignored: u16,
    div_forced: u16,
    deck_forced: u16,
}

/// Precomputed per-entity pattern and country bitmasks so variant planning and
/// premade transport filtering never re-run regexes per division.
pub struct EntityMasks {
    flags: Vec<EntityFlags>,
}

impl EntityMasks {
    pub fn new(entities: &[Entity], config: &Config) -> Self {
        let flags = entities
            .iter()
            .map(|e| {
                let Some(country) = e.country.as_deref().filter(|s| !s.is_empty()) else {
                    return EntityFlags::default();
                };
                let name = e.name.as_str();
                let base_ok = (config.included_units.is_empty()
                    || config.included_units.is_match(name))
                    && !Config::has_country(&config.division_ignored_countries, country)
                    && !config.division_ignored.is_match(name);
                if !base_ok {
                    return EntityFlags::default();
                }
                let deck_ok = !Config::has_country(&config.deck_ignored_countries, country)
                    && !config.deck_ignored.is_match(name);
                let is_mod = Config::has_country(&config.mod_countries, country);
                let is_mod_supply =
                    is_mod && (e.has_supply_module || config.supply_patterns.is_match(name));
                let (
                    mut div_policy_ignored,
                    mut deck_policy_ignored,
                    mut div_forced,
                    mut deck_forced,
                ) = (0u16, 0u16, 0u16, 0u16);
                for v in 0..12 {
                    let bit = 1u16 << v;
                    if config.division_policies[v].ignored.is_match(name) {
                        div_policy_ignored |= bit;
                    }
                    if deck_ok && config.deck_policies[v].ignored.is_match(name) {
                        deck_policy_ignored |= bit;
                    }
                    if config.division_forced[v].is_match(name) {
                        div_forced |= bit;
                    }
                    if config.deck_forced[v].is_match(name) {
                        deck_forced |= bit;
                    }
                }
                EntityFlags {
                    base_ok,
                    deck_ok,
                    is_mod,
                    is_mod_supply,
                    div_policy_ignored,
                    deck_policy_ignored,
                    div_forced,
                    deck_forced,
                }
            })
            .collect();
        Self { flags }
    }

    pub fn includes(
        &self,
        id: EntityId,
        e: &Entity,
        c: &Context,
        m: Mode,
        deck: bool,
        config: &Config,
    ) -> bool {
        let f = self.flags[id];
        let v = Config::variant(c.scope, m);
        let bit = 1u16 << v;
        if !f.base_ok || (f.div_policy_ignored & bit) != 0 {
            return false;
        }
        if deck && (!f.deck_ok || (f.deck_policy_ignored & bit) != 0) {
            return false;
        }
        if (f.deck_forced & bit) != 0 || (!deck && (f.div_forced & bit) != 0) {
            return true;
        }
        if f.is_mod {
            let p = if deck {
                &config.deck_policies[v]
            } else {
                &config.division_policies[v]
            };
            return (p.mod_units || (p.mod_supply && f.is_mod_supply))
                && (p.ignore_context.unwrap_or(c.scope != Scope::Custom) || c.matches(e));
        }
        c.matches(e)
    }
}

const VARIANTS: [&str; 12] = [
    "countryBalanced",
    "countryStaticBalanced",
    "countryUnlimited",
    "sideBalanced",
    "sideStaticBalanced",
    "sideUnlimited",
    "allSideBalanced",
    "allSideStaticBalanced",
    "allSideUnlimited",
    "customBalanced",
    "customStaticBalanced",
    "customUnlimited",
];

const NAMING: [(&str, &str); 13] = [
    ("divisionName", "{modTag} {label} - {mode}"),
    ("deckName", "{modTag} {label} - {mode}"),
    ("countryLabel", "{country}"),
    ("sideLabel", "{coalition}"),
    ("allSideLabel", "All"),
    ("customLabel", "{name}"),
    ("unlimitedLabel", "Unlimited"),
    ("balancedLabel", "Dynamic"),
    ("staticBalancedLabel", "Static"),
    ("description", "{divisionName}"),
    ("unlimitedDescription", ""),
    ("balancedDescription", ""),
    ("staticBalancedDescription", ""),
];

const EMBLEMS: [(&str, &str); 4] = [
    ("natoUnlimited", "Texture{modTag}_Division_NATO"),
    ("natoBalanced", "Texture{modTag}_Division_NATO_Balanced"),
    ("pactUnlimited", "Texture{modTag}_Division_PACT"),
    ("pactBalanced", "Texture{modTag}_Division_PACT_Balanced"),
];

#[derive(Clone, Debug)]
pub struct Policy {
    pub mod_units: bool,
    pub mod_supply: bool,
    pub ignore_context: Option<bool>,
    pub ignored: PatternSet,
}

#[derive(Clone, Debug)]
pub struct Custom {
    pub context: Context,
    pub enabled: bool,
    pub skip_if_empty: bool,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub slots: usize,
    pub unlimited_count: usize,
    pub static_counts: [f64; 4],
    pub veterancy_by_mode: [usize; 3],
    pub modes: Vec<Mode>,
    pub modes_by_scope: [Option<Vec<Mode>>; 4],
    pub horde_modes: Option<Vec<Mode>>,
    pub exclude_hidden: bool,
    pub exclude_strategic_only: bool,
    pub allow_empty_generation: bool,
    pub identity_profile: Option<String>,
    pub export_manifest: bool,
    pub minimum: usize,
    pub require_command: bool,
    pub contexts: [bool; 4],
    pub horde_enabled: bool,
    pub horde_premade: bool,
    pub premade_scopes: [bool; 4],
    pub directives: [String; 3],
    pub naming: HashMap<String, String>,
    pub emblems: HashMap<String, String>,
    pub mod_countries: HashSet<String>,
    pub ignored_rules: Vec<Regex>,
    pub supply_patterns: PatternSet,
    pub custom: Vec<Custom>,
    pub included_coalitions: HashSet<String>,
    pub ignored_coalitions: HashSet<String>,
    pub included_countries: HashSet<String>,
    pub ignored_division_codes: PatternSet,
    pub included_units: PatternSet,
    pub division_ignored_countries: HashSet<String>,
    pub division_ignored: PatternSet,
    pub division_forced: [PatternSet; 12],
    pub division_policies: [Policy; 12],
    pub deck_ignored_countries: HashSet<String>,
    pub deck_ignored: PatternSet,
    pub deck_forced: [PatternSet; 12],
    pub deck_policies: [Policy; 12],
    pub preferred: HashMap<String, Vec<String>>,
    pub transport_cost_ratio: f64,
    pub max_category_cards: Option<usize>,
    pub target_scale: f64,
}

type Obj = Map<String, Value>;

fn invalid(label: &str) -> Box<ymb_sdk::Diagnostic> {
    failure(
        format!("Invalid deckGeneration.{label}."),
        "Check the value and supported fields in the deck-generation patch.",
    )
}
fn obj<'a>(v: Option<&'a Value>, label: &str) -> Result<Option<&'a Obj>> {
    v.map(|v| v.as_object().ok_or_else(|| invalid(label)))
        .transpose()
}
fn known(o: Option<&Obj>, allowed: &[&str], label: &str) -> Result<()> {
    if let Some(o) = o {
        for k in o.keys() {
            ensure(
                allowed.contains(&k.as_str()),
                format!("Unsupported deckGeneration.{label} field: {k}."),
                "Correct or remove the field.",
            )?;
        }
    }
    Ok(())
}
fn get<'a>(o: Option<&'a Obj>, k: &str) -> Option<&'a Value> {
    o.and_then(|o| o.get(k))
}
fn text(v: Option<&Value>, label: &str) -> Result<Option<String>> {
    v.map(|v| {
        v.as_str()
            .ok_or_else(|| invalid(label))
            .map(|s| s.trim().to_owned())
    })
    .transpose()
    .map(|s| s.filter(|s| !s.is_empty()))
}
fn strings(v: Option<&Value>, label: &str) -> Result<Vec<String>> {
    let Some(v) = v else { return Ok(Vec::new()) };
    v.as_array()
        .ok_or_else(|| invalid(label))?
        .iter()
        .map(|x| {
            x.as_str()
                .map(|s| s.trim().to_owned())
                .ok_or_else(|| invalid(label))
        })
        .filter(|r| r.as_ref().is_err() || r.as_ref().is_ok_and(|s| !s.is_empty()))
        .collect()
}
fn boolean(v: Option<&Value>, fallback: bool, label: &str) -> Result<bool> {
    v.map_or(Ok(fallback), |v| v.as_bool().ok_or_else(|| invalid(label)))
}
fn numeric(
    v: Option<&Value>,
    fallback: Option<f64>,
    min: f64,
    integer: bool,
    coerce: bool,
    label: &str,
) -> Result<f64> {
    let n = match v {
        None => fallback,
        Some(v) => v.as_f64().or_else(|| {
            coerce
                .then(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                .flatten()
        }),
    };
    n.filter(|n| {
        n.is_finite()
            && *n >= min
            && (!integer || (n.fract() == 0. && n.abs() <= 9_007_199_254_740_991.))
    })
    .ok_or_else(|| invalid(label))
}
fn pattern_set_from(list: &[String], label: &str) -> Result<PatternSet> {
    if list.is_empty() {
        return Ok(PatternSet::default());
    }
    RegexSetBuilder::new(list)
        .case_insensitive(true)
        .build()
        .map(|set| PatternSet(Some(set)))
        .map_err(|e| {
            failure(
                format!("Invalid {label} pattern: {e}"),
                "Correct the regular expression.",
            )
        })
}
fn pattern_set(v: Option<&Value>, label: &str) -> Result<PatternSet> {
    let list = strings(v, label)?;
    pattern_set_from(&list, label)
}
fn patterns(v: Option<&Value>, label: &str) -> Result<Vec<Regex>> {
    strings(v, label)?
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
fn country_set(v: Option<&Value>, fallback: &[&str], label: &str) -> Result<HashSet<String>> {
    let vals = if v.is_some() {
        strings(v, label)?
    } else {
        fallback.iter().map(|s| (*s).to_owned()).collect()
    };
    Ok(vals.iter().map(|s| s.to_uppercase()).collect())
}
fn parse_mode(s: &str, label: &str) -> Result<Mode> {
    match s.to_ascii_lowercase().as_str() {
        "unlimited" => Ok(Mode::Unlimited),
        "balanced" => Ok(Mode::Balanced),
        "staticbalanced" => Ok(Mode::StaticBalanced),
        _ => Err(invalid(label)),
    }
}
fn parse_modes(v: Option<&Value>) -> Result<Vec<Mode>> {
    if v.is_none() {
        return Ok(Mode::ALL.to_vec());
    }
    let list = strings(v, "modes")?;
    ensure(
        !list.is_empty(),
        "Deck modes cannot be empty.",
        "Choose Unlimited, Balanced or StaticBalanced.",
    )?;
    Ok(unique(
        list.iter()
            .map(|s| parse_mode(s, "modes"))
            .collect::<Result<Vec<_>>>()?,
    ))
}

fn variant_targets(key: &str) -> &'static [usize] {
    match key {
        "default" => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
        "countryBalanced" => &[0, 1],
        "countryStaticBalanced" => &[1],
        "countryUnlimited" => &[2],
        "sideBalanced" => &[3, 4],
        "sideStaticBalanced" => &[4],
        "sideUnlimited" => &[5],
        "allSideBalanced" => &[6, 7],
        "allSideStaticBalanced" => &[7],
        "allSideUnlimited" => &[8],
        "customBalanced" => &[9, 10],
        "customStaticBalanced" => &[10],
        "customUnlimited" => &[11],
        _ => &[],
    }
}

fn parse_policies(v: Option<&Value>, deck: bool) -> Result<[Policy; 12]> {
    let o = obj(v, "policies")?;
    let mut keys = vec!["default"];
    keys.extend(VARIANTS);
    known(o, &keys, "policies")?;
    let mut res = std::array::from_fn(|i| Policy {
        mod_units: i >= 9 || (!deck && i == 8),
        mod_supply: i % 3 == 2 || i >= 9,
        ignore_context: None,
        ignored: PatternSet::default(),
    });
    for key in keys {
        let p = obj(get(o, key), key)?;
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
        let mu = get(p, "includeModUnits")
            .map(|v| boolean(Some(v), false, key))
            .transpose()?;
        let ms = get(p, "includeModSupply")
            .map(|v| boolean(Some(v), false, key))
            .transpose()?;
        let ic = get(p, "modUnitsIgnoreContext")
            .map(|v| boolean(Some(v), false, key))
            .transpose()?;
        let ig = get(p, "ignoredUnitPatterns")
            .map(|v| pattern_set(Some(v), key))
            .transpose()?;
        for &idx in variant_targets(key) {
            if let Some(val) = mu {
                res[idx].mod_units = val;
            }
            if let Some(val) = ms {
                res[idx].mod_supply = val;
            }
            if let Some(val) = ic
                && (key != "default" || idx < 9)
            {
                res[idx].ignore_context = Some(val);
            }
            if let Some(val) = &ig {
                res[idx].ignored = val.clone();
            }
        }
    }
    Ok(res)
}

fn parse_forced(v: Option<&Value>) -> Result<[PatternSet; 12]> {
    let o = obj(v, "forcedUnitPatterns")?;
    let mut keys = vec!["default"];
    keys.extend(VARIANTS);
    known(o, &keys, "forcedUnitPatterns")?;
    let def = pattern_set(get(o, "default"), "forcedUnitPatterns.default")?;
    let mut res = std::array::from_fn(|_| def.clone());
    for k in VARIANTS {
        if let Some(raw) = get(o, k) {
            let list = pattern_set(Some(raw), k)?;
            for &idx in variant_targets(k) {
                res[idx] = list.clone();
            }
        }
    }
    Ok(res)
}

fn parse_templates(
    v: Option<&Value>,
    defaults: &[(&str, &str)],
    label: &str,
) -> Result<HashMap<String, String>> {
    let o = obj(v, label)?;
    known(
        o,
        &defaults.iter().map(|(k, _)| *k).collect::<Vec<_>>(),
        label,
    )?;
    defaults
        .iter()
        .map(|(k, d)| {
            Ok((
                (*k).to_owned(),
                text(get(o, k), k)?.unwrap_or_else(|| (*d).to_owned()),
            ))
        })
        .collect()
}

type ScopeModes = ([Option<Vec<Mode>>; 4], Option<Vec<Mode>>);

fn parse_modes_by_scope(v: Option<&Value>) -> Result<ScopeModes> {
    let mut res: [Option<Vec<Mode>>; 4] = Default::default();
    let mut horde = None;
    let Some(o) = obj(v, "modesByScope")? else {
        return Ok((res, horde));
    };
    known(
        Some(o),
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
            if let Some(raw) = o.get(k) {
                ensure(
                    res[slot].is_none(),
                    format!(
                        "Duplicate scope alias in modesByScope: {}.",
                        keys.join(", ")
                    ),
                    "Keep a single key per scope in modesByScope.",
                )?;
                let list = strings(Some(raw), &format!("modesByScope.{k}"))?;
                res[slot] = Some(unique(
                    list.iter()
                        .map(|s| parse_mode(s, &format!("modesByScope.{k}")))
                        .collect::<Result<Vec<_>>>()?,
                ));
            }
        }
    }
    if let Some(raw) = o.get("horde") {
        let list = strings(Some(raw), "modesByScope.horde")?;
        horde = Some(unique(
            list.iter()
                .map(|s| parse_mode(s, "modesByScope.horde"))
                .collect::<Result<Vec<_>>>()?,
        ));
    }
    Ok((res, horde))
}

fn parse_premade_scopes(v: Option<&Value>) -> Result<([bool; 4], bool)> {
    let Some(raw) = v else {
        return Ok(([true; 4], true));
    };
    if let Some(b) = raw.as_bool() {
        return Ok(([b; 4], b));
    }
    let o = raw
        .as_object()
        .ok_or_else(|| invalid("contextGeneration.premadeDecks"))?;
    known(
        Some(o),
        &["countries", "coalitions", "allSides", "horde", "custom"],
        "contextGeneration.premadeDecks",
    )?;
    Ok((
        [
            boolean(
                o.get("countries"),
                true,
                "contextGeneration.premadeDecks.countries",
            )?,
            boolean(
                o.get("coalitions"),
                true,
                "contextGeneration.premadeDecks.coalitions",
            )?,
            boolean(
                o.get("allSides"),
                true,
                "contextGeneration.premadeDecks.allSides",
            )?,
            boolean(
                o.get("custom"),
                true,
                "contextGeneration.premadeDecks.custom",
            )?,
        ],
        boolean(o.get("horde"), true, "contextGeneration.premadeDecks.horde")?,
    ))
}

fn parse_veterancy_by_mode(v: Option<&Value>, fallback: usize) -> Result<[usize; 3]> {
    let mut res = [fallback; 3];
    let Some(o) = obj(v, "deckVeterancyByMode")? else {
        return Ok(res);
    };
    known(
        Some(o),
        &["Unlimited", "Balanced", "StaticBalanced"],
        "deckVeterancyByMode",
    )?;
    for (k, i) in [("Unlimited", 0), ("Balanced", 1), ("StaticBalanced", 2)] {
        if let Some(raw) = o.get(k) {
            let rank = numeric(
                Some(raw),
                None,
                0.,
                true,
                false,
                &format!("deckVeterancyByMode.{k}"),
            )? as usize;
            ensure(
                rank <= 3,
                format!("deckVeterancyByMode.{k} must be 0 through 3."),
                "Choose a supported veterancy rank.",
            )?;
            res[i] = rank;
        }
    }
    Ok(res)
}

impl Config {
    pub fn parse(raw: &Value, tag: &str) -> Result<Self> {
        let o = obj(Some(raw), "configuration")?;
        known(
            o,
            &[
                "deckSlotCount",
                "compatibility",
                "exportManifest",
                "allowEmptyGeneration",
                "unlimitedPackUnitCount",
                "staticPackCounts",
                "deckVeterancy",
                "deckVeterancyByMode",
                "modes",
                "modesByScope",
                "excludeHidden",
                "minimumContextUnitCount",
                "requireCommandUnitInContext",
                "contextGeneration",
                "commentDirectives",
                "naming",
                "emblems",
                "modCountryIds",
                "ignoredDivisionRuleNamePatterns",
                "extraSupplyUnitPatterns",
                "customDivisions",
                "includedCoalitions",
                "ignoredCoalitions",
                "includedCountryIds",
                "ignoredCountryIds",
                "ignoredDivisionCodes",
                "includedUnitPatterns",
                "ignoredUnitPatterns",
                "divisionIgnoredCountryIds",
                "divisionIgnoredUnitPatterns",
                "divisionForcedUnitPatterns",
                "divisionPolicies",
                "deckIgnoredCountryIds",
                "deckIgnoredUnitPatterns",
                "deckForcedUnitPatterns",
                "deckPolicies",
                "deckPreferredCountryIdsByCoalition",
                "deckMaxTransportCostRatio",
                "deckMaxCategoryCards",
                "deckTargetScale",
            ],
            "configuration",
        )?;
        let val = |k| get(o, k);
        let compat = obj(val("compatibility"), "compatibility")?;
        known(
            compat,
            &["identityProfile", "excludeStrategicOnly"],
            "compatibility",
        )?;
        let identity_profile = ymb_sdk::values::optional_string(
            get(compat, "identityProfile"),
            "compatibility.identityProfile",
        )?
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
        if let Some(p) = &identity_profile {
            ymb_sdk::paths::identifier(p)?;
        }
        let ctx_o = obj(val("contextGeneration"), "contextGeneration")?;
        known(
            ctx_o,
            &[
                "countries",
                "coalitions",
                "allSides",
                "horde",
                "custom",
                "premadeDecks",
            ],
            "contextGeneration",
        )?;
        let d_o = obj(val("commentDirectives"), "commentDirectives")?;
        known(
            d_o,
            &["ignore", "everythingBelow", "forceInclude"],
            "commentDirectives",
        )?;
        let directives: [String; 3] = [
            ("ignore", "ignore"),
            ("everythingBelow", "ignore-everything-below"),
            ("forceInclude", "force-include"),
        ]
        .map(|(k, suf)| {
            text(get(d_o, k), k).map(|t| {
                t.unwrap_or_else(|| format!("{tag}-{suf}"))
                    .to_ascii_lowercase()
            })
        })
        .into_iter()
        .collect::<Result<Vec<_>>>()?
        .try_into()
        .unwrap();
        ensure(
            directives.iter().collect::<HashSet<_>>().len() == 3,
            "Deck comment directives must differ.",
            "Choose a distinct marker for each action.",
        )?;

        let mut static_counts = [10., 6., 3., 1.];
        if let Some(v) = val("staticPackCounts") {
            let arr = v
                .as_array()
                .filter(|a| a.len() == 4)
                .ok_or_else(|| invalid("staticPackCounts"))?;
            for (i, n) in arr.iter().enumerate() {
                static_counts[i] = numeric(Some(n), None, 0., true, false, "staticPackCounts")?;
            }
            ensure(
                static_counts.iter().any(|n| *n > 0.),
                "Static pack counts cannot all be zero.",
                "Enable at least one veterancy rank.",
            )?;
        }
        let vet = numeric(
            val("deckVeterancy"),
            Some(1.),
            0.,
            true,
            false,
            "deckVeterancy",
        )? as usize;
        ensure(
            vet <= 3,
            "Deck veterancy must be 0 through 3.",
            "Choose a supported rank.",
        )?;
        let veterancy_by_mode = parse_veterancy_by_mode(val("deckVeterancyByMode"), vet)?;

        let mut preferred = HashMap::from([
            ("NATO".into(), vec!["US".into()]),
            ("PACT".into(), vec!["SOV".into()]),
        ]);
        if let Some(p) = obj(
            val("deckPreferredCountryIdsByCoalition"),
            "deckPreferredCountryIdsByCoalition",
        )? {
            for (k, v) in p {
                preferred.insert(
                    k.trim().to_ascii_uppercase(),
                    strings(Some(v), k)?
                        .into_iter()
                        .map(|s| s.to_ascii_uppercase())
                        .collect(),
                );
            }
        }

        let mut custom = Vec::new();
        if let Some(raw) = val("customDivisions") {
            let items: Vec<(Option<&str>, &Value)> = if let Some(a) = raw.as_array() {
                a.iter().map(|v| (None, v)).collect()
            } else {
                raw.as_object()
                    .ok_or_else(|| invalid("customDivisions"))?
                    .iter()
                    .map(|(k, v)| (Some(k.as_str()), v))
                    .collect()
            };
            for (key, item) in items {
                let c = obj(Some(item), "customDivisions")?;
                known(
                    c,
                    &[
                        "code",
                        "name",
                        "coalition",
                        "countryId",
                        "unitPatterns",
                        "tags",
                        "modes",
                        "enabled",
                        "skipIfEmpty",
                        "emblemTexture",
                        "divisionName",
                        "deckName",
                        "description",
                        "interfaceOrder",
                    ],
                    "customDivisions",
                )?;
                if let (Some(key), Some(authored)) = (key, get(c, "code")) {
                    ensure(
                        authored.as_str() == Some(key),
                        "Custom division code differs from its object key.",
                        "Use the same code.",
                    )?;
                }
                let code = key
                    .map(str::to_owned)
                    .or(text(get(c, "code"), "customDivisions.code")?)
                    .ok_or_else(|| invalid("customDivisions.code"))?;
                let sanitized = sanitize(&code);
                ensure(
                    !sanitized.is_empty(),
                    format!("Custom division code {code:?} contains no letters or digits."),
                    "Use at least one alphanumeric character in customDivisions.code.",
                )?;
                let name = text(get(c, "name"), "customDivisions.name")?
                    .ok_or_else(|| invalid("customDivisions.name"))?;
                let pats = patterns(get(c, "unitPatterns"), "customDivisions.unitPatterns")?;
                ensure(
                    !pats.is_empty(),
                    "Custom division has no unit patterns.",
                    "Add at least one nonempty pattern.",
                )?;
                let interface_order = get(c, "interfaceOrder")
                    .map(|v| {
                        numeric(
                            Some(v),
                            None,
                            -9_007_199_254_740_991.,
                            true,
                            false,
                            "interfaceOrder",
                        )
                    })
                    .transpose()?;
                custom.push(Custom {
                    context: Context {
                        code: sanitized,
                        scope: Scope::Custom,
                        coalition: text(get(c, "coalition"), "coalition")?.unwrap_or("NATO".into()),
                        country_id: text(get(c, "countryId"), "countryId")?.unwrap_or(tag.into()),
                        name_label: Some(name),
                        division_name: text(get(c, "divisionName"), "divisionName")?,
                        deck_name: text(get(c, "deckName"), "deckName")?,
                        description: text(get(c, "description"), "description")?,
                        interface_order,
                        tags: if get(c, "tags").is_some() {
                            strings(get(c, "tags"), "tags")?
                        } else {
                            vec!["CUSTOM".into()]
                        },
                        allowed_modes: if get(c, "modes").is_some() {
                            parse_modes(get(c, "modes"))?
                        } else {
                            Vec::new()
                        },
                        emblem_texture: text(get(c, "emblemTexture"), "emblemTexture")?,
                        filter: Filter::Patterns(pats),
                    },
                    enabled: boolean(get(c, "enabled"), true, "enabled")?,
                    skip_if_empty: boolean(get(c, "skipIfEmpty"), true, "skipIfEmpty")?,
                });
            }
        }

        let slots = numeric(val("deckSlotCount"), None, 1., true, true, "deckSlotCount")? as usize;
        let shared_ignored_countries =
            country_set(val("ignoredCountryIds"), &[], "ignoredCountryIds")?;
        let mut division_ignored_countries = country_set(
            val("divisionIgnoredCountryIds"),
            &[],
            "divisionIgnoredCountryIds",
        )?;
        division_ignored_countries.extend(shared_ignored_countries);
        let mut division_ignored_raw = strings(
            val("divisionIgnoredUnitPatterns"),
            "divisionIgnoredUnitPatterns",
        )?;
        division_ignored_raw.extend(strings(val("ignoredUnitPatterns"), "ignoredUnitPatterns")?);
        let division_ignored =
            pattern_set_from(&division_ignored_raw, "divisionIgnoredUnitPatterns")?;

        let max_category_cards = match val("deckMaxCategoryCards") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                (numeric(Some(v), None, 1., true, false, "deckMaxCategoryCards")? as usize)
                    .min(slots),
            ),
        };
        let target_scale = numeric(
            val("deckTargetScale"),
            Some(1.),
            0.25,
            false,
            false,
            "deckTargetScale",
        )?;
        ensure(
            target_scale <= 3.0,
            "deckTargetScale must be between 0.25 and 3.0.",
            "Choose a scale factor within the supported range.",
        )?;
        let (modes_by_scope, horde_modes) = parse_modes_by_scope(val("modesByScope"))?;
        let (premade_scopes, horde_premade) = parse_premade_scopes(get(ctx_o, "premadeDecks"))?;

        Ok(Self {
            slots,
            unlimited_count: numeric(
                val("unlimitedPackUnitCount"),
                None,
                1.,
                true,
                true,
                "unlimitedPackUnitCount",
            )? as usize,
            static_counts,
            veterancy_by_mode,
            modes: parse_modes(val("modes"))?,
            modes_by_scope,
            horde_modes,
            exclude_hidden: boolean(val("excludeHidden"), false, "excludeHidden")?,
            exclude_strategic_only: boolean(
                get(compat, "excludeStrategicOnly"),
                false,
                "compatibility.excludeStrategicOnly",
            )?,
            allow_empty_generation: boolean(
                val("allowEmptyGeneration"),
                false,
                "allowEmptyGeneration",
            )?,
            identity_profile,
            export_manifest: boolean(val("exportManifest"), false, "exportManifest")?,
            minimum: numeric(
                val("minimumContextUnitCount"),
                Some(3.),
                0.,
                true,
                false,
                "minimumContextUnitCount",
            )? as usize,
            require_command: boolean(
                val("requireCommandUnitInContext"),
                true,
                "requireCommandUnitInContext",
            )?,
            contexts: [
                boolean(get(ctx_o, "countries"), true, "countries")?,
                boolean(get(ctx_o, "coalitions"), true, "coalitions")?,
                boolean(get(ctx_o, "allSides"), true, "allSides")?,
                boolean(get(ctx_o, "custom"), true, "custom")?,
            ],
            horde_enabled: boolean(get(ctx_o, "horde"), true, "horde")?,
            horde_premade,
            premade_scopes,
            directives,
            naming: parse_templates(val("naming"), &NAMING, "naming")?,
            emblems: parse_templates(val("emblems"), &EMBLEMS, "emblems")?,
            mod_countries: country_set(val("modCountryIds"), &[tag], "modCountryIds")?,
            ignored_rules: patterns(
                val("ignoredDivisionRuleNamePatterns"),
                "ignoredDivisionRuleNamePatterns",
            )?,
            supply_patterns: pattern_set(
                val("extraSupplyUnitPatterns"),
                "extraSupplyUnitPatterns",
            )?,
            custom,
            included_coalitions: country_set(val("includedCoalitions"), &[], "includedCoalitions")?,
            ignored_coalitions: country_set(val("ignoredCoalitions"), &[], "ignoredCoalitions")?,
            included_countries: country_set(val("includedCountryIds"), &[], "includedCountryIds")?,
            ignored_division_codes: pattern_set(
                val("ignoredDivisionCodes"),
                "ignoredDivisionCodes",
            )?,
            included_units: pattern_set(val("includedUnitPatterns"), "includedUnitPatterns")?,
            division_ignored_countries,
            division_ignored,
            division_forced: parse_forced(val("divisionForcedUnitPatterns"))?,
            division_policies: parse_policies(val("divisionPolicies"), false)?,
            deck_ignored_countries: country_set(
                val("deckIgnoredCountryIds"),
                &[],
                "deckIgnoredCountryIds",
            )?,
            deck_ignored: pattern_set(val("deckIgnoredUnitPatterns"), "deckIgnoredUnitPatterns")?,
            deck_forced: parse_forced(val("deckForcedUnitPatterns"))?,
            deck_policies: parse_policies(val("deckPolicies"), true)?,
            preferred,
            transport_cost_ratio: numeric(
                val("deckMaxTransportCostRatio"),
                Some(1.),
                0.,
                false,
                false,
                "deckMaxTransportCostRatio",
            )?,
            max_category_cards,
            target_scale,
        })
    }

    pub fn variant(scope: Scope, mode: Mode) -> usize {
        let base = match scope {
            Scope::Country => 0,
            Scope::Side => 3,
            Scope::AllSide => 6,
            Scope::Custom => 9,
        };
        base + match mode {
            Mode::Balanced => 0,
            Mode::StaticBalanced => 1,
            Mode::Unlimited => 2,
        }
    }

    pub fn scope_index(scope: Scope) -> usize {
        match scope {
            Scope::Country => 0,
            Scope::Side => 1,
            Scope::AllSide => 2,
            Scope::Custom => 3,
        }
    }

    pub fn mode_veterancy(&self, mode: Mode) -> usize {
        match mode {
            Mode::Unlimited => self.veterancy_by_mode[0],
            Mode::Balanced => self.veterancy_by_mode[1],
            Mode::StaticBalanced => self.veterancy_by_mode[2],
        }
    }

    pub fn modes_for<'a>(&'a self, ctx: &'a Context) -> &'a [Mode] {
        if !ctx.allowed_modes.is_empty() {
            return &ctx.allowed_modes;
        }
        self.modes_by_scope[Self::scope_index(ctx.scope)]
            .as_deref()
            .unwrap_or(&self.modes)
    }

    pub fn needs_balanced(&self) -> bool {
        (0..3).any(|i| {
            self.contexts[i]
                && self.modes_by_scope[i]
                    .as_deref()
                    .unwrap_or(&self.modes)
                    .contains(&Mode::Balanced)
        }) || (self.contexts[3]
            && self
                .custom
                .iter()
                .any(|c| c.enabled && self.modes_for(&c.context).contains(&Mode::Balanced)))
    }

    pub fn premade_enabled(&self, scope: Scope) -> bool {
        self.premade_scopes[Self::scope_index(scope)]
    }

    fn has_country(set: &HashSet<String>, value: &str) -> bool {
        let t = value.trim();
        !t.is_empty() && set.iter().any(|item| item.eq_ignore_ascii_case(t))
    }

    pub fn coalition_allowed(&self, coalition: &str) -> bool {
        let t = coalition.trim();
        !t.is_empty()
            && !Self::has_country(&self.ignored_coalitions, t)
            && (self.included_coalitions.is_empty()
                || Self::has_country(&self.included_coalitions, t))
    }

    pub fn division_code_allowed(&self, code_or_cfg: &str) -> bool {
        !self.ignored_division_codes.is_match(code_or_cfg)
    }

    pub fn is_mod(&self, e: &Entity) -> bool {
        e.country
            .as_deref()
            .is_some_and(|c| Self::has_country(&self.mod_countries, c))
    }

    pub fn country_context(&self, c: &str) -> bool {
        let c = c.trim();
        !c.is_empty()
            && !Self::has_country(&self.mod_countries, c)
            && !Self::has_country(&self.division_ignored_countries, c)
            && (self.included_countries.is_empty()
                || Self::has_country(&self.included_countries, c))
    }

    pub fn forced(&self, e: &Entity, c: &Context, m: Mode) -> bool {
        self.deck_forced[Self::variant(c.scope, m)].is_match(&e.name)
    }

    #[cfg(test)]
    pub fn includes(&self, e: &Entity, c: &Context, m: Mode, deck: bool) -> bool {
        let Some(country) = e.country.as_deref().filter(|s| !s.is_empty()) else {
            return false;
        };
        let v = Self::variant(c.scope, m);
        // Explicit user filters win over the mod's default forced patterns.
        if !self.included_units.is_empty() && !self.included_units.is_match(&e.name) {
            return false;
        }
        if Self::has_country(&self.division_ignored_countries, country)
            || self.division_ignored.is_match(&e.name)
            || self.division_policies[v].ignored.is_match(&e.name)
        {
            return false;
        }
        if deck
            && (Self::has_country(&self.deck_ignored_countries, country)
                || self.deck_ignored.is_match(&e.name)
                || self.deck_policies[v].ignored.is_match(&e.name))
        {
            return false;
        }
        if self.deck_forced[v].is_match(&e.name)
            || (!deck && self.division_forced[v].is_match(&e.name))
        {
            return true;
        }
        if Self::has_country(&self.mod_countries, country) {
            let p = if deck {
                &self.deck_policies[v]
            } else {
                &self.division_policies[v]
            };
            return (p.mod_units
                || (p.mod_supply
                    && (e.has_supply_module || self.supply_patterns.is_match(&e.name))))
                && (p.ignore_context.unwrap_or(c.scope != Scope::Custom) || c.matches(e));
        }
        c.matches(e)
    }

    pub fn country_rank(&self, e: &Entity, coalition: &str) -> usize {
        let key = coalition.trim().to_ascii_uppercase();
        let Some(pref) = self.preferred.get(&key) else {
            return 0;
        };
        let Some(country) = e.country.as_deref() else {
            return pref.len() + 1;
        };
        let trimmed = country.trim();
        pref.iter()
            .position(|s| s.eq_ignore_ascii_case(trimmed))
            .unwrap_or(pref.len())
    }
}

/// Builds the pass-1 Zombie Horde configuration from the shared `deckGeneration` settings.
pub fn horde_config(shared: &Value, primary: &Config, tag: &str) -> Value {
    let mut cfg = Map::new();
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
        "extraSupplyUnitPatterns",
        "deckPreferredCountryIdsByCoalition",
    ] {
        if let Some(v) = shared.get(key) {
            cfg.insert(key.into(), v.clone());
        }
    }
    let horde_modes: Vec<Value> = match &primary.horde_modes {
        Some(ms) => ms.iter().map(|m| Value::String(m.name().into())).collect(),
        None => vec![Value::String("Unlimited".into())],
    };
    let active = primary.horde_enabled && !horde_modes.is_empty();
    // Several horde modes need the mode in their names to stay distinguishable.
    let title = if horde_modes.len() > 1 {
        "{name} - {mode}"
    } else {
        "{name}"
    };
    cfg.insert(
        "modes".into(),
        Value::Array(if horde_modes.is_empty() {
            vec![Value::String("Unlimited".into())]
        } else {
            horde_modes.clone()
        }),
    );
    cfg.insert(
        "contextGeneration".into(),
        json!({
            "countries": false,
            "coalitions": false,
            "allSides": false,
            "horde": primary.horde_enabled,
            "custom": active,
            "premadeDecks": primary.horde_premade
        }),
    );
    let divisions = if active {
        [
            ("NATO", "ZOMBIE_HORDE_BLUE", -45000),
            ("PACT", "ZOMBIE_HORDE_RED", -44990),
        ]
        .into_iter()
        .map(|(coalition, code, order)| {
            json!({
                "code": code,
                "name": format!("{tag} Zombie Horde"),
                "divisionName": title,
                "deckName": title,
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
    cfg.insert("customDivisions".into(), Value::Array(divisions));
    Value::Object(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_parses_defaults_overrides_and_rejects_invalid_values() {
        let base = json!({"deckSlotCount": 12, "unlimitedPackUnitCount": 999});
        let c = Config::parse(&base, "YSM").unwrap();
        assert_eq!(c.static_counts, [10., 6., 3., 1.]);
        assert_eq!(c.modes.len(), 3);
        assert!(c.horde_enabled && c.contexts == [true; 4] && c.premade_scopes == [true; 4]);

        let flex = Config::parse(
            &json!({
                "deckSlotCount": 12,
                "unlimitedPackUnitCount": 999,
                "contextGeneration": { "horde": false, "premadeDecks": { "countries": true, "coalitions": false } },
                "modesByScope": { "countries": ["Unlimited"] },
                "includedCoalitions": ["NATO"],
                "includedCountryIds": ["US"],
                "deckVeterancyByMode": { "Unlimited": 3, "Balanced": 1 },
                "deckMaxCategoryCards": 24,
                "deckTargetScale": 0.85,
                "allowEmptyGeneration": true
            }),
            "YSM",
        )
        .unwrap();
        assert!(
            !flex.horde_enabled
                && flex.premade_enabled(Scope::Country)
                && !flex.premade_enabled(Scope::Side)
        );
        assert_eq!(flex.max_category_cards, Some(12));
        assert_eq!(flex.mode_veterancy(Mode::Unlimited), 3);

        for bad in [
            json!({"modes": []}),
            json!({"deckVeterancyByMode": {"Unlimited": 4}}),
            json!({"deckTargetScale": 0.1}),
            json!({"compatibility": {"identityProfile": "../escape"}}),
            json!({"staticPackCounts": [0, 0, 0, 0]}),
        ] {
            let mut v = base.clone();
            for (k, x) in bad.as_object().unwrap() {
                v[k] = x.clone();
            }
            assert!(Config::parse(&v, "YSM").is_err(), "{v}");
        }
    }

    #[test]
    fn user_ignores_and_includes_override_forced_patterns_and_horde_names_modes() {
        let raw = json!({
            "deckSlotCount": 12,
            "unlimitedPackUnitCount": 999,
            "ignoredUnitPatterns": ["^Descriptor_Unit_YC_"],
            "deckForcedUnitPatterns": {
                "countryUnlimited": ["^Descriptor_Unit_YC_", "^Descriptor_Unit_YN_"]
            },
            "extraSupplyUnitPatterns": ["^Descriptor_Unit_ExtraSupply_"],
            "modesByScope": { "horde": ["Unlimited", "Balanced"] }
        });
        let cfg = Config::parse(&raw, "YSM").unwrap();
        let ctx = Context {
            code: "COUNTRY_US".into(),
            scope: Scope::Country,
            coalition: "NATO".into(),
            country_id: "US".into(),
            name_label: None,
            division_name: None,
            deck_name: None,
            description: None,
            interface_order: None,
            tags: Vec::new(),
            allowed_modes: Vec::new(),
            emblem_texture: None,
            filter: Filter::Country("US".into()),
        };
        let unit = |name: &str, country: &str| Entity {
            name: name.into(),
            country: Some(country.into()),
            coalition: Some("NATO".into()),
            factory_type: Some("Tanks".into()),
            ..Entity::default()
        };
        let entities = vec![
            unit("Descriptor_Unit_YC_Illegal", "YSM"),
            unit("Descriptor_Unit_YN_Nuke", "YSM"),
            unit("Descriptor_Unit_M1_US", "US"),
        ];
        let masks = EntityMasks::new(&entities, &cfg);
        for deck in [false, true] {
            assert!(!cfg.includes(&entities[0], &ctx, Mode::Unlimited, deck));
            assert!(!masks.includes(0, &entities[0], &ctx, Mode::Unlimited, deck, &cfg));
            assert!(cfg.includes(&entities[1], &ctx, Mode::Unlimited, deck));
            assert!(masks.includes(1, &entities[1], &ctx, Mode::Unlimited, deck, &cfg));
        }
        // includedUnitPatterns also overrides default forced patterns.
        let narrow = Config::parse(
            &json!({
                "deckSlotCount": 12,
                "unlimitedPackUnitCount": 999,
                "includedUnitPatterns": ["^Descriptor_Unit_M1_"],
                "deckForcedUnitPatterns": { "countryUnlimited": ["^Descriptor_Unit_YN_"] }
            }),
            "YSM",
        )
        .unwrap();
        let narrow_masks = EntityMasks::new(&entities, &narrow);
        assert!(!narrow.includes(&entities[1], &ctx, Mode::Unlimited, true));
        assert!(!narrow_masks.includes(1, &entities[1], &ctx, Mode::Unlimited, true, &narrow));
        assert!(narrow.includes(&entities[2], &ctx, Mode::Unlimited, true));

        let horde_multi = Config::parse(&horde_config(&raw, &cfg, "YSM"), "YSM").unwrap();
        assert_eq!(
            horde_multi.custom[0].context.division_name.as_deref(),
            Some("{name} - {mode}")
        );
        assert!(
            horde_multi
                .supply_patterns
                .is_match("Descriptor_Unit_ExtraSupply_1")
        );
        let single_raw = json!({"deckSlotCount": 12, "unlimitedPackUnitCount": 999});
        let single = Config::parse(&single_raw, "YSM").unwrap();
        let horde_single =
            Config::parse(&horde_config(&single_raw, &single, "YSM"), "YSM").unwrap();
        assert_eq!(
            horde_single.custom[0].context.division_name.as_deref(),
            Some("{name}")
        );
    }
}
