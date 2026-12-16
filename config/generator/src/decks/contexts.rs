use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

use regex::Regex;
use ymb_sdk::{Result, ensure};

use super::{config::Config, data::*};

static UNRESOLVED_PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{[A-Za-z_][A-Za-z0-9_]*\}").unwrap());

fn make_context(
    code: String,
    scope: Scope,
    coalition: String,
    country_id: String,
    filter: Filter,
) -> Context {
    Context {
        code,
        scope,
        coalition,
        country_id,
        name_label: None,
        division_name: None,
        deck_name: None,
        description: None,
        interface_order: None,
        tags: Vec::new(),
        allowed_modes: Vec::new(),
        emblem_texture: None,
        filter,
    }
}

pub fn build(
    entities: &[Entity],
    pool: &[EntityId],
    tag: &str,
    config: &Config,
) -> Result<Vec<Context>> {
    let mut country_coalitions: HashMap<String, (String, HashMap<String, usize>)> = HashMap::new();
    let (mut coalitions, mut fallback_coalitions) = (HashSet::new(), HashSet::new());
    for id in pool {
        let e = &entities[*id];
        let (Some(country), Some(coalition)) = (
            e.country
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            e.coalition
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
        ) else {
            continue;
        };
        if config.coalition_allowed(coalition) {
            if !config.is_mod(e)
                && !config
                    .division_ignored_countries
                    .iter()
                    .any(|c| c.eq_ignore_ascii_case(country))
            {
                coalitions.insert(coalition.to_owned());
            } else {
                fallback_coalitions.insert(coalition.to_owned());
            }
        }
        if config.contexts[0] && config.country_context(country) {
            let entry = country_coalitions
                .entry(country.to_ascii_uppercase())
                .or_insert_with(|| (country.to_owned(), HashMap::new()));
            *entry.1.entry(coalition.to_owned()).or_default() += 1;
        }
    }
    if coalitions.is_empty() {
        coalitions = fallback_coalitions;
    }
    let mut result = Vec::new();
    for (country_id, counts) in country_coalitions.into_values() {
        let Some((coalition, _)) = counts
            .into_iter()
            .filter(|(c, _)| config.coalition_allowed(c))
            .min_by(|(ca, na), (cb, nb)| nb.cmp(na).then_with(|| name_cmp(ca, cb)))
        else {
            continue;
        };
        let code = format!("COUNTRY_{}", sanitize(&country_id));
        if config.division_code_allowed(&code) {
            result.push(make_context(
                code,
                Scope::Country,
                coalition,
                country_id.clone(),
                Filter::Country(country_id),
            ));
        }
    }
    result.sort_by(|a, b| name_cmp(&a.country_id, &b.country_id));
    let mut coalitions: Vec<_> = coalitions.into_iter().collect();
    coalitions.sort_by(|a, b| name_cmp(a, b));
    if config.contexts[1] {
        for c in &coalitions {
            let code = format!("SIDE_{}", sanitize(c));
            if config.division_code_allowed(&code) {
                result.push(make_context(
                    code,
                    Scope::Side,
                    c.clone(),
                    tag.into(),
                    Filter::Coalition(c.clone()),
                ));
            }
        }
    }
    if config.contexts[2] {
        for c in &coalitions {
            let code = match c.to_ascii_uppercase().as_str() {
                "NATO" => "ALL_BLUE".into(),
                "PACT" => "ALL_RED".into(),
                _ => format!("ALL_{}", sanitize(c)),
            };
            if config.division_code_allowed(&code) {
                result.push(make_context(
                    code,
                    Scope::AllSide,
                    c.clone(),
                    tag.into(),
                    Filter::All,
                ));
            }
        }
    }
    if config.contexts[3] {
        for c in &config.custom {
            if c.enabled
                && config.coalition_allowed(&c.context.coalition)
                && config.division_code_allowed(&c.context.code)
                && (!c.skip_if_empty || pool.iter().any(|id| c.context.matches(&entities[*id])))
            {
                result.push(c.context.clone());
            }
        }
    }
    let mut seen = HashSet::new();
    for c in &result {
        ensure(
            !c.code.is_empty() && seen.insert(&c.code),
            format!("Division context code {} is empty or duplicated.", c.code),
            "Choose distinct country, coalition and custom division identifiers.",
        )?;
    }
    Ok(result)
}

fn replace(text: &str, subs: &[(&str, String)]) -> String {
    let mut out = text.to_owned();
    for (k, v) in subs {
        out = out.replace(k, v);
    }
    out
}

fn template(text: &str, c: &Context, m: Mode, tag: &str, config: &Config) -> Result<String> {
    let mode_key = match m {
        Mode::Unlimited => "unlimitedLabel",
        Mode::Balanced => "balancedLabel",
        Mode::StaticBalanced => "staticBalancedLabel",
    };
    let mut subs = vec![
        ("{modTag}", tag.into()),
        ("{mode}", config.naming[mode_key].clone()),
        ("{coalition}", c.coalition.clone()),
        ("{country}", c.country_id.clone()),
        ("{code}", c.code.clone()),
    ];
    let name = replace(c.name_label.as_deref().unwrap_or(&c.code), &subs);
    subs.push(("{name}", name));
    let label_key = match c.scope {
        Scope::Country => "countryLabel",
        Scope::Side => "sideLabel",
        Scope::AllSide => "allSideLabel",
        Scope::Custom => "customLabel",
    };
    let text = text.replace("{label}", &replace(&config.naming[label_key], &subs));
    let out = replace(&text, &subs)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    ensure(
        !UNRESOLVED_PLACEHOLDER.is_match(&out),
        format!("Unknown division text placeholder in {out:?}."),
        "Check deckGeneration.naming and custom division text.",
    )?;
    Ok(out)
}

pub fn division_name(c: &Context, m: Mode, tag: &str, config: &Config) -> Result<String> {
    template(
        c.division_name
            .as_deref()
            .unwrap_or(&config.naming["divisionName"]),
        c,
        m,
        tag,
        config,
    )
}

pub fn deck_name(c: &Context, m: Mode, tag: &str, config: &Config) -> Result<String> {
    template(
        c.deck_name.as_deref().unwrap_or(&config.naming["deckName"]),
        c,
        m,
        tag,
        config,
    )
}

pub fn summary(c: &Context, m: Mode, tag: &str, config: &Config) -> Result<String> {
    let key = match m {
        Mode::Unlimited => "unlimitedDescription",
        Mode::Balanced => "balancedDescription",
        Mode::StaticBalanced => "staticBalancedDescription",
    };
    let raw = c.description.as_deref().unwrap_or_else(|| {
        if config.naming[key].is_empty() {
            &config.naming["description"]
        } else {
            &config.naming[key]
        }
    });
    template(
        &raw.replace("{divisionName}", &division_name(c, m, tag, config)?),
        c,
        m,
        tag,
        config,
    )
}

pub fn emblem(c: &Context, m: Mode, tag: &str, config: &Config) -> Result<String> {
    let key = match (
        c.coalition.eq_ignore_ascii_case("PACT"),
        m == Mode::Unlimited,
    ) {
        (true, true) => "pactUnlimited",
        (true, false) => "pactBalanced",
        (false, true) => "natoUnlimited",
        (false, false) => "natoBalanced",
    };
    template(
        c.emblem_texture.as_deref().unwrap_or(&config.emblems[key]),
        c,
        m,
        tag,
        config,
    )
}

pub fn tags(c: &Context, tag: &str) -> Vec<String> {
    let mut tags = vec!["DEFAULT".into(), tag.into(), c.coalition.clone()];
    match c.scope {
        Scope::Custom => tags.extend(c.tags.clone()),
        Scope::Country => tags.push(c.country_id.clone()),
        Scope::Side => tags.push(format!("{}_ONLY", c.coalition)),
        Scope::AllSide => tags.push("ALL_UNITS".into()),
    }
    tags.push("SANDBOX".into());
    tags
}

pub fn viable(pool: impl Iterator<Item = EntityId>, entities: &[Entity], config: &Config) -> bool {
    let mut has_command = !config.require_command;
    pool.enumerate().any(|(i, id)| {
        has_command = has_command || command(&entities[id]);
        has_command && i + 1 >= config.minimum
    })
}

pub fn pack_profile(rule: &Rule, preferred: usize) -> Option<(usize, usize, usize)> {
    if rule.max_pack_number == 0 {
        return None;
    }
    let order = [preferred, 1, 2, 0, 3];
    for (idx, &xp) in order.iter().enumerate() {
        if order[..idx].contains(&xp) {
            continue;
        }
        let n = rule.count(xp);
        if n > 0 {
            return Some((xp, n, rule.max_pack_number));
        }
    }
    None
}

pub fn balanced(
    entities: &[Entity],
    deckable: &[EntityId],
    vanilla: &HashMap<String, Rule>,
) -> Vec<Rule> {
    let ok = |r: &Rule| r.max_pack_number > 0 && r.peak() > 0;
    // Only deckable entities ever read their rule, so skip the search for the rest.
    let mut wanted = vec![false; entities.len()];
    for &id in deckable {
        wanted[id] = true;
    }
    let types: Vec<_> = entities
        .iter()
        .zip(&wanted)
        .map(|(e, w)| {
            if *w {
                sanitize(semantic_type(e))
            } else {
                String::new()
            }
        })
        .collect();
    let cmds: Vec<_> = entities
        .iter()
        .zip(&wanted)
        .map(|(e, w)| *w && command(e))
        .collect();
    let cands: Vec<_> = deckable
        .iter()
        .filter_map(|id| {
            vanilla
                .get(&entities[*id].name)
                .filter(|r| ok(r))
                .map(|r| (*id, r))
        })
        .collect();
    // A different FactoryType is the worst tier, so search the matching factory first.
    let mut by_factory: HashMap<Option<&str>, Vec<usize>> = HashMap::new();
    for (i, &(id, _)) in cands.iter().enumerate() {
        by_factory
            .entry(entities[id].factory_type.as_deref())
            .or_default()
            .push(i);
    }
    let all: Vec<usize> = (0..cands.len()).collect();
    entities
        .iter()
        .enumerate()
        .map(|(eid, e)| {
            if !wanted[eid] {
                return Rule {
                    unit_name: e.name.clone(),
                    ..Rule::fallback()
                };
            }
            if let Some(r) = vanilla.get(&e.name).filter(|r| ok(r)) {
                return r.clone();
            }
            let nearest = |group: &[usize]| {
                let mut best_tier = usize::MAX;
                let mut closest = Vec::new();
                for &i in group {
                    let (id, r) = cands[i];
                    let c = &entities[id];
                    if c.name == e.name {
                        continue;
                    }
                    let tier = if c.factory_type != e.factory_type {
                        4
                    } else if types[id] != types[eid] {
                        3
                    } else if c.kind != e.kind {
                        2
                    } else if cmds[id] != cmds[eid] {
                        1
                    } else {
                        0
                    };
                    if tier > best_tier {
                        continue;
                    }
                    if tier < best_tier {
                        best_tier = tier;
                        closest.clear();
                    }
                    closest.push((id, r));
                }
                closest
            };
            let mut closest = by_factory
                .get(&e.factory_type.as_deref())
                .map_or_else(Vec::new, |group| nearest(group));
            if closest.is_empty() {
                closest = nearest(&all);
            }
            if !closest.is_empty() {
                closest.sort_by(|(a, _), (b, _)| {
                    (entities[*a].cost - e.cost)
                        .abs()
                        .total_cmp(&(entities[*b].cost - e.cost).abs())
                        .then_with(|| name_cmp(&entities[*a].name, &entities[*b].name))
                });
                closest.truncate(5);
                if let Some((_, r)) = closest.into_iter().min_by(|(_, a), (_, b)| {
                    for xp in 0..4 {
                        let cmp = b.count(xp).cmp(&a.count(xp));
                        if cmp != Ordering::Equal {
                            return cmp;
                        }
                    }
                    b.max_pack_number
                        .cmp(&a.max_pack_number)
                        .then_with(|| name_cmp(&a.unit_name, &b.unit_name))
                }) {
                    let (mut counts, mut last) = ([0.; 4], 0.);
                    for (xp, slot) in counts.iter_mut().enumerate() {
                        let c = r.count(xp) as f64;
                        if c > 0. {
                            *slot = if last > 0. && c > last { last } else { c };
                            last = *slot;
                        }
                    }
                    if counts.iter().all(|n| *n <= 0.) {
                        return Rule {
                            unit_name: e.name.clone(),
                            max_pack_number: r.max_pack_number.max(1),
                            ..Rule::fallback()
                        };
                    }
                    let max = counts.into_iter().fold(1., f64::max);
                    return Rule {
                        unit_name: e.name.clone(),
                        max_pack_number: r.max_pack_number.max(1),
                        number_of_unit_in_pack: max,
                        multipliers: counts
                            .iter()
                            .map(|c| if *c <= 0. { 0. } else { c / max })
                            .collect(),
                    };
                }
            }
            Rule {
                unit_name: e.name.clone(),
                ..Rule::fallback()
            }
        })
        .collect()
}

pub fn entries(
    pool: &[EntityId],
    entities: &[Entity],
    mode: Mode,
    balanced: &[Rule],
    legal: &[Vec<EntityId>],
    config: &Config,
) -> Vec<RuleEntry> {
    let mut available = vec![false; entities.len()];
    for &id in pool {
        available[id] = true;
    }
    let max_static = config.static_counts.into_iter().fold(0., f64::max);
    pool.iter()
        .map(|&id| {
            let e = &entities[id];
            let rule = match mode {
                Mode::Unlimited => Rule {
                    unit_name: e.name.clone(),
                    max_pack_number: config.slots,
                    number_of_unit_in_pack: config.unlimited_count as f64,
                    multipliers: vec![1.; 4],
                },
                Mode::StaticBalanced => Rule {
                    unit_name: e.name.clone(),
                    max_pack_number: config.slots,
                    number_of_unit_in_pack: max_static,
                    multipliers: config
                        .static_counts
                        .iter()
                        .map(|n| n / max_static)
                        .collect(),
                },
                Mode::Balanced => Rule {
                    max_pack_number: config.slots,
                    ..balanced[id].clone()
                },
            };
            let transports = legal[id]
                .iter()
                .copied()
                .filter(|&t| available[t])
                .collect();
            RuleEntry {
                entity: id,
                rule,
                transports,
            }
        })
        .collect()
}

pub fn is_air(e: &Entity) -> bool {
    matches!(mobility(e), "Helicopter" | "Plane")
}

pub fn legal_transports(entities: &[Entity]) -> Vec<Vec<EntityId>> {
    let air: Vec<_> = entities.iter().map(is_air).collect();
    let mut order: Vec<_> = (0..entities.len()).collect();
    order.sort_by(|a, b| {
        (!air[*a])
            .cmp(&(!air[*b]))
            .then(entities[*b].cost.total_cmp(&entities[*a].cost))
            .then_with(|| name_cmp(&entities[*a].name, &entities[*b].name))
    });
    let mut rank = vec![0; entities.len()];
    let mut by_tag: HashMap<&str, Vec<EntityId>> = HashMap::new();
    for (pos, id) in order.into_iter().enumerate() {
        rank[id] = pos;
        for tag in &entities[id].transportable_tags {
            by_tag.entry(tag).or_default().push(id);
        }
    }
    entities
        .iter()
        .enumerate()
        .map(|(eid, e)| {
            if !e.is_transportable {
                return Vec::new();
            }
            let mut list = unique(
                e.tags
                    .iter()
                    .flat_map(|t| by_tag.get(t.as_str()).into_iter().flatten())
                    .copied()
                    .filter(|&id| id != eid),
            );
            list.sort_by_key(|id| rank[*id]);
            list
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legal_transports_excludes_self_transport() {
        let mut hybrid = Entity {
            name: "Descriptor_Unit_Hybrid".into(),
            is_transportable: true,
            tags: vec!["light".into()],
            transportable_tags: vec!["light".into()],
            ..Entity::default()
        };
        let carrier = Entity {
            name: "Descriptor_Unit_Carrier".into(),
            transportable_tags: vec!["light".into()],
            ..Entity::default()
        };
        hybrid.cost = 50.;
        let legal = legal_transports(&[hybrid, carrier]);
        assert_eq!(legal[0], [1]);
        assert!(legal[1].is_empty());
    }
}
