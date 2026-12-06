use super::data::*;
use regex::Regex;
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use ymb_sdk::{Context as Host, Result, TestResult, ensure, failure};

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
pub const NAMING: [(&str, &str); 13] = [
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
    pub ignored: Vec<Regex>,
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
    /// `[countries, coalitions, allSides, custom]`
    pub contexts: [bool; 4],
    /// Whether Zombie Horde pass is enabled.
    pub horde_enabled: bool,
    /// Whether Zombie Horde premade decks are enabled.
    pub horde_premade: bool,
    /// Premade deck generation per scope `[countries, coalitions, allSides, custom]`.
    pub premade_scopes: [bool; 4],
    pub directives: [String; 3],
    pub naming: HashMap<String, String>,
    pub emblems: HashMap<String, String>,
    pub mod_countries: HashSet<String>,
    pub ignored_rules: Vec<Regex>,
    pub supply_patterns: Vec<Regex>,
    pub custom: Vec<Custom>,
    pub included_coalitions: HashSet<String>,
    pub ignored_coalitions: HashSet<String>,
    pub included_countries: HashSet<String>,
    pub ignored_division_codes: Vec<Regex>,
    pub included_units: Vec<Regex>,
    pub division_ignored_countries: HashSet<String>,
    pub division_ignored: Vec<Regex>,
    pub division_forced: [Vec<Regex>; 12],
    pub division_policies: [Policy; 12],
    pub deck_ignored_countries: HashSet<String>,
    pub deck_ignored: Vec<Regex>,
    pub deck_forced: [Vec<Regex>; 12],
    pub deck_policies: [Policy; 12],
    pub preferred: HashMap<String, Vec<String>>,
    pub transport_cost_ratio: f64,
    pub max_category_cards: Option<usize>,
    pub target_scale: f64,
}
type Object = Map<String, Value>;
impl Config {
    pub fn parse(raw: &Value, tag: &str) -> Result<Self> {
        let obj = object(Some(raw), "configuration")?;
        known(
            obj,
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
        let value = |key| get(obj, key);
        let compatibility = object(value("compatibility"), "compatibility")?;
        known(
            compatibility,
            &["identityProfile", "excludeStrategicOnly"],
            "compatibility",
        )?;
        let identity_profile = ymb_sdk::values::optional_string(
            get(compatibility, "identityProfile"),
            "compatibility.identityProfile",
        )?
        .filter(|profile| !profile.is_empty())
        .map(str::to_owned);
        if let Some(profile) = &identity_profile {
            ymb_sdk::core::paths::identifier(profile)?;
        }
        let contexts_obj = object(value("contextGeneration"), "contextGeneration")?;
        known(
            contexts_obj,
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
        let d = object(value("commentDirectives"), "commentDirectives")?;
        known(
            d,
            &["ignore", "everythingBelow", "forceInclude"],
            "commentDirectives",
        )?;
        let mut directives = Vec::new();
        for (key, suffix) in [
            ("ignore", "ignore"),
            ("everythingBelow", "ignore-everything-below"),
            ("forceInclude", "force-include"),
        ] {
            directives.push(
                text(get(d, key), key)?
                    .unwrap_or_else(|| format!("{tag}-{suffix}"))
                    .to_lowercase(),
            );
        }
        ensure(
            directives.iter().collect::<HashSet<_>>().len() == 3,
            "Deck comment directives must differ.",
            "Choose a distinct marker for each action.",
        )?;
        let mut counts = [10., 6., 3., 1.];
        if let Some(v) = value("staticPackCounts") {
            let values = v
                .as_array()
                .filter(|v| v.len() == 4)
                .ok_or_else(|| invalid("staticPackCounts"))?;
            for (i, n) in values.iter().enumerate() {
                counts[i] = numeric(Some(n), None, 0., true, false, "staticPackCounts")?;
            }
            ensure(
                counts.iter().any(|n| *n > 0.),
                "Static pack counts cannot all be zero.",
                "Enable at least one veterancy rank.",
            )?;
        }
        let veterancy = numeric(
            value("deckVeterancy"),
            Some(1.),
            0.,
            true,
            false,
            "deckVeterancy",
        )? as usize;
        ensure(
            veterancy <= 3,
            "Deck veterancy must be 0 through 3.",
            "Choose a supported rank.",
        )?;
        let veterancy_by_mode = veterancy_by_mode(value("deckVeterancyByMode"), veterancy)?;
        let mut preferred = HashMap::from([
            ("NATO".into(), vec!["US".into()]),
            ("PACT".into(), vec!["SOV".into()]),
        ]);
        if let Some(p) = object(
            value("deckPreferredCountryIdsByCoalition"),
            "deckPreferredCountryIdsByCoalition",
        )? {
            for (key, v) in p {
                preferred.insert(
                    key.trim().to_ascii_uppercase(),
                    strings(Some(v), key)?
                        .iter()
                        .map(|s| s.trim().to_ascii_uppercase())
                        .collect(),
                );
            }
        }
        let mut custom = Vec::new();
        if let Some(raw) = value("customDivisions") {
            let entries: Vec<(Option<&str>, &Value)> = if let Some(a) = raw.as_array() {
                a.iter().map(|v| (None, v)).collect()
            } else {
                raw.as_object()
                    .ok_or_else(|| invalid("customDivisions"))?
                    .iter()
                    .map(|(k, v)| (Some(k.as_str()), v))
                    .collect()
            };
            for (key, raw) in entries {
                let c = object(Some(raw), "customDivisions")?;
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
                    .map(str::to_string)
                    .or(text(get(c, "code"), "customDivisions.code")?)
                    .ok_or_else(|| invalid("customDivisions.code"))?;
                let sanitized_code = sanitize(&code);
                ensure(
                    !sanitized_code.is_empty(),
                    format!("Custom division code {code:?} contains no letters or digits."),
                    "Use at least one alphanumeric character in customDivisions.code.",
                )?;
                let name = text(get(c, "name"), "customDivisions.name")?
                    .ok_or_else(|| invalid("customDivisions.name"))?;
                let patterns = patterns(get(c, "unitPatterns"), "customDivisions.unitPatterns")?;
                ensure(
                    !patterns.is_empty(),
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
                        code: sanitized_code,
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
                            modes(get(c, "modes"))?
                        } else {
                            Vec::new()
                        },
                        emblem_texture: text(get(c, "emblemTexture"), "emblemTexture")?,
                        filter: Filter::Patterns(patterns),
                    },
                    enabled: boolean(get(c, "enabled"), true, "enabled")?,
                    skip_if_empty: boolean(get(c, "skipIfEmpty"), true, "skipIfEmpty")?,
                });
            }
        }
        let slots = numeric(
            value("deckSlotCount"),
            None,
            1.,
            true,
            true,
            "deckSlotCount",
        )? as usize;
        let shared_ignored_countries =
            country_set(value("ignoredCountryIds"), &[], "ignoredCountryIds")?;
        let mut division_ignored_countries = country_set(
            value("divisionIgnoredCountryIds"),
            &[],
            "divisionIgnoredCountryIds",
        )?;
        division_ignored_countries.extend(shared_ignored_countries.iter().cloned());
        let deck_ignored_countries =
            country_set(value("deckIgnoredCountryIds"), &[], "deckIgnoredCountryIds")?;

        let shared_ignored_units = patterns(value("ignoredUnitPatterns"), "ignoredUnitPatterns")?;
        let mut division_ignored = patterns(
            value("divisionIgnoredUnitPatterns"),
            "divisionIgnoredUnitPatterns",
        )?;
        division_ignored.extend(shared_ignored_units);
        let deck_ignored = patterns(value("deckIgnoredUnitPatterns"), "deckIgnoredUnitPatterns")?;

        let max_category_cards = match value("deckMaxCategoryCards") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let n = numeric(Some(v), None, 1., true, false, "deckMaxCategoryCards")? as usize;
                Some(n.min(slots))
            }
        };
        let target_scale = numeric(
            value("deckTargetScale"),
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

        let (modes_by_scope, horde_modes) = modes_by_scope(value("modesByScope"))?;
        let (premade_scopes, horde_premade) = premade_scopes(get(contexts_obj, "premadeDecks"))?;
        Ok(Self {
            slots,
            unlimited_count: numeric(
                value("unlimitedPackUnitCount"),
                None,
                1.,
                true,
                true,
                "unlimitedPackUnitCount",
            )? as usize,
            static_counts: counts,
            veterancy_by_mode,
            modes: modes(value("modes"))?,
            modes_by_scope,
            horde_modes,
            exclude_hidden: boolean(value("excludeHidden"), false, "excludeHidden")?,
            exclude_strategic_only: boolean(
                get(compatibility, "excludeStrategicOnly"),
                false,
                "compatibility.excludeStrategicOnly",
            )?,
            allow_empty_generation: boolean(
                value("allowEmptyGeneration"),
                false,
                "allowEmptyGeneration",
            )?,
            identity_profile,
            export_manifest: boolean(value("exportManifest"), false, "exportManifest")?,
            minimum: numeric(
                value("minimumContextUnitCount"),
                Some(3.),
                0.,
                true,
                false,
                "minimumContextUnitCount",
            )? as usize,
            require_command: boolean(
                value("requireCommandUnitInContext"),
                true,
                "requireCommandUnitInContext",
            )?,
            contexts: [
                boolean(get(contexts_obj, "countries"), true, "countries")?,
                boolean(get(contexts_obj, "coalitions"), true, "coalitions")?,
                boolean(get(contexts_obj, "allSides"), true, "allSides")?,
                boolean(get(contexts_obj, "custom"), true, "custom")?,
            ],
            horde_enabled: boolean(get(contexts_obj, "horde"), true, "horde")?,
            horde_premade,
            premade_scopes,
            directives: directives.try_into().unwrap(),
            naming: templates(value("naming"), &NAMING, "naming")?,
            emblems: templates(value("emblems"), &EMBLEMS, "emblems")?,
            mod_countries: country_set(value("modCountryIds"), &[tag], "modCountryIds")?,
            ignored_rules: patterns(
                value("ignoredDivisionRuleNamePatterns"),
                "ignoredDivisionRuleNamePatterns",
            )?,
            supply_patterns: patterns(value("extraSupplyUnitPatterns"), "extraSupplyUnitPatterns")?,
            custom,
            included_coalitions: country_set(
                value("includedCoalitions"),
                &[],
                "includedCoalitions",
            )?,
            ignored_coalitions: country_set(value("ignoredCoalitions"), &[], "ignoredCoalitions")?,
            included_countries: country_set(
                value("includedCountryIds"),
                &[],
                "includedCountryIds",
            )?,
            ignored_division_codes: patterns(
                value("ignoredDivisionCodes"),
                "ignoredDivisionCodes",
            )?,
            included_units: patterns(value("includedUnitPatterns"), "includedUnitPatterns")?,
            division_ignored_countries,
            division_ignored,
            division_forced: forced(value("divisionForcedUnitPatterns"))?,
            division_policies: policies(value("divisionPolicies"), false)?,
            deck_ignored_countries,
            deck_ignored,
            deck_forced: forced(value("deckForcedUnitPatterns"))?,
            deck_policies: policies(value("deckPolicies"), true)?,
            preferred,
            transport_cost_ratio: numeric(
                value("deckMaxTransportCostRatio"),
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
    pub fn modes_for<'a>(&'a self, context: &'a Context) -> &'a [Mode] {
        if !context.allowed_modes.is_empty() {
            return &context.allowed_modes;
        }
        self.modes_by_scope[Self::scope_index(context.scope)]
            .as_deref()
            .unwrap_or(&self.modes)
    }
    pub fn needs_balanced(&self) -> bool {
        (0..3).any(|idx| {
            self.contexts[idx]
                && self.modes_by_scope[idx]
                    .as_deref()
                    .unwrap_or(&self.modes)
                    .contains(&Mode::Balanced)
        }) || (self.contexts[3]
            && self.custom.iter().any(|custom| {
                custom.enabled
                    && if custom.context.allowed_modes.is_empty() {
                        self.modes_by_scope[3]
                            .as_deref()
                            .unwrap_or(&self.modes)
                            .contains(&Mode::Balanced)
                    } else {
                        custom.context.allowed_modes.contains(&Mode::Balanced)
                    }
            }))
    }
    pub fn premade_enabled(&self, scope: Scope) -> bool {
        self.premade_scopes[Self::scope_index(scope)]
    }
    fn has_country(set: &HashSet<String>, value: &str) -> bool {
        let trimmed = value.trim();
        !trimmed.is_empty() && set.iter().any(|item| item.eq_ignore_ascii_case(trimmed))
    }
    pub fn coalition_allowed(&self, coalition: &str) -> bool {
        let trimmed = coalition.trim();
        !trimmed.is_empty()
            && !Self::has_country(&self.ignored_coalitions, trimmed)
            && (self.included_coalitions.is_empty()
                || Self::has_country(&self.included_coalitions, trimmed))
    }
    pub fn division_code_allowed(&self, code_or_cfg: &str) -> bool {
        !matches(&self.ignored_division_codes, code_or_cfg)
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
        matches(&self.deck_forced[Self::variant(c.scope, m)], &e.name)
    }
    pub fn includes(&self, e: &Entity, c: &Context, m: Mode, deck: bool) -> bool {
        let Some(country) = e.country.as_deref().filter(|s| !s.is_empty()) else {
            return false;
        };
        let v = Self::variant(c.scope, m);
        if matches(&self.deck_forced[v], &e.name)
            || (!deck && matches(&self.division_forced[v], &e.name))
        {
            return true;
        }
        if !self.included_units.is_empty() && !matches(&self.included_units, &e.name) {
            return false;
        }
        if Self::has_country(&self.division_ignored_countries, country)
            || matches(&self.division_ignored, &e.name)
            || matches(&self.division_policies[v].ignored, &e.name)
        {
            return false;
        }
        if deck
            && (Self::has_country(&self.deck_ignored_countries, country)
                || matches(&self.deck_ignored, &e.name)
                || matches(&self.deck_policies[v].ignored, &e.name))
        {
            return false;
        }
        if Self::has_country(&self.mod_countries, country) {
            let p = if deck {
                &self.deck_policies[v]
            } else {
                &self.division_policies[v]
            };
            return (p.mod_units
                || (p.mod_supply
                    && (e.has_supply_module || matches(&self.supply_patterns, &e.name))))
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
pub fn check() -> Result<()> {
    let base = serde_json::json!({"deckSlotCount":12,"unlimitedPackUnitCount":999});
    let c = Config::parse(&base, "YSM")?;
    assert_eq!(c.static_counts, [10., 6., 3., 1.]);
    assert_eq!(c.modes.len(), 3);
    assert!(c.identity_profile.is_none() && !c.export_manifest && !c.exclude_strategic_only);
    assert!(c.horde_enabled && c.contexts == [true; 4] && c.premade_scopes == [true; 4]);
    assert_eq!(c.veterancy_by_mode, [1, 1, 1]);
    // Verify flexible context & filter controls parse cleanly.
    let flex = Config::parse(
        &serde_json::json!({
            "deckSlotCount": 12,
            "unlimitedPackUnitCount": 999,
            "contextGeneration": {
                "countries": true,
                "coalitions": false,
                "allSides": false,
                "horde": false,
                "custom": true,
                "premadeDecks": { "countries": true, "coalitions": false }
            },
            "modesByScope": { "countries": ["Unlimited"], "coalitions": [] },
            "includedCoalitions": ["NATO"],
            "ignoredCoalitions": ["PACT"],
            "includedCountryIds": ["US", "UK"],
            "ignoredCountryIds": ["LUX"],
            "ignoredDivisionCodes": ["^COUNTRY_LUX$"],
            "includedUnitPatterns": ["^Descriptor_Unit_"],
            "ignoredUnitPatterns": ["^Descriptor_Unit_TUTO_"],
            "deckVeterancyByMode": { "Unlimited": 3, "Balanced": 1 },
            "deckMaxCategoryCards": 24,
            "deckTargetScale": 0.85,
            "allowEmptyGeneration": true
        }),
        "YSM",
    )?;
    assert!(!flex.horde_enabled);
    assert!(flex.premade_enabled(Scope::Country) && !flex.premade_enabled(Scope::Side));
    assert!(flex.coalition_allowed("nato") && !flex.coalition_allowed("PACT"));
    assert!(
        flex.country_context("US") && !flex.country_context("FR") && !flex.country_context("LUX")
    );
    assert!(!flex.division_code_allowed("COUNTRY_LUX") && flex.division_code_allowed("COUNTRY_US"));
    assert_eq!(flex.mode_veterancy(Mode::Unlimited), 3);
    assert_eq!(flex.mode_veterancy(Mode::Balanced), 1);
    assert_eq!(flex.max_category_cards, Some(12));
    assert!(flex.allow_empty_generation);
    for bad in [
        serde_json::json!({"deckVeterancy":null}),
        serde_json::json!({"modes":[]}),
        serde_json::json!({"modes":["invented"]}),
        serde_json::json!({"modesByScope":{"unknown":["Unlimited"]}}),
        serde_json::json!({"modesByScope":{"horde":["invented"]}}),
        serde_json::json!({"contextGeneration":{"country":true}}),
        serde_json::json!({"contextGeneration":{"premadeDecks":"yes"}}),
        serde_json::json!({"contextGeneration":{"premadeDecks":{"horde":"yes"}}}),
        serde_json::json!({"deckPolicies":{"countryBalanced":{"includeModUnits":null}}}),
        serde_json::json!({"staticPackCounts":[0,0,0,0]}),
        serde_json::json!({"minimumContextUnitCount":1.5}),
        serde_json::json!({"deckVeterancyByMode":{"Unlimited":4}}),
        serde_json::json!({"deckTargetScale":0.1}),
        serde_json::json!({"deckMaxCategoryCards":0}),
        serde_json::json!({"compatibility":{"identityProfile":"../escape"}}),
        serde_json::json!({"compatibility":{"identityProfile":" "}}),
        serde_json::json!({"compatibility":{"excludeStrategicOnly":"true"}}),
        serde_json::json!({"exportManifest":"true"}),
        serde_json::json!({"customDivisions":{"A":{"code":"B","name":"X","unitPatterns":["x"]}}}),
    ] {
        let mut v = base.clone();
        for (k, x) in bad.as_object().unwrap() {
            v[k] = x.clone();
        }
        assert!(Config::parse(&v, "YSM").is_err(), "{v}");
    }
    Ok(())
}
pub fn checks(_: &mut Host) -> Result<Vec<TestResult>> {
    check()?;
    Ok(vec![TestResult::passed(
        "Deck configuration, defaults and invalid values",
    )])
}

mod values;
pub use values::patterns;
use values::*;
