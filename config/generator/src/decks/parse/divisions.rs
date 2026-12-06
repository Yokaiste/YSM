use super::*;

static FACTORY_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Factory/([A-Za-z0-9_]+)").unwrap());
static MATRIX_ROW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\[[^\[\]]*\])").unwrap());

pub fn cost_matrix(value: Option<&str>) -> Result<Matrix> {
    let mut result = Matrix::new();
    for entry in ndf::read::entries(value.unwrap_or("[]"))? {
        if let Some(factory) = capture_re(Some(entry.text), &FACTORY_NAME) {
            result.insert(
                factory,
                numbers(capture_re(Some(entry.text), &MATRIX_ROW).as_deref())?,
            );
        }
    }
    Ok(result)
}
fn unit_rules(value: Option<&str>) -> Result<Vec<(Rule, Vec<String>)>> {
    let mut result = Vec::new();
    let value = value.unwrap_or("[]");
    for entry in ndf::read::entries_of_type(value, "TDeckUniteRule")? {
        let f = Fields::direct(entry.text)?;
        let Some(unit_name) = reference(f.get("UnitDescriptor"), "$/GFX/Unit/") else {
            continue;
        };
        let mut multipliers = numbers(f.get("NumberOfUnitInPackXPMultiplier"))?;
        if multipliers.is_empty() {
            multipliers = Rule::fallback().multipliers;
        }
        let transports = f
            .list("AvailableTransportList")?
            .iter()
            .filter_map(|v| reference(Some(v), "$/GFX/Unit/"))
            .collect();
        result.push((
            Rule {
                unit_name,
                max_pack_number: f.num("MaxPackNumber").unwrap_or(0.).max(0.) as usize,
                number_of_unit_in_pack: f.num("NumberOfUnitInPack").unwrap_or(0.),
                multipliers,
            },
            transports,
        ));
    }
    Ok(result)
}
pub fn divisions(
    rules: &str,
    source: &str,
    ignored: &[regex::Regex],
    track_strategic: bool,
) -> Result<(Vec<Division>, HashSet<String>)> {
    let mut named = HashMap::new();
    for b in ndf::scan(rules)?
        .into_iter()
        .filter(|b| b.type_name == "TDeckDivisionRule")
    {
        if let Some(name) = b.name {
            let f = Fields::direct(&rules[b.span])?;
            if let Some(list) = f.get("UnitRuleList") {
                named.insert(name, list);
            }
        }
    }
    let mut coalitions = HashMap::new();
    let mut parsed_blocks = Vec::new();
    for b in ndf::scan(source)?
        .into_iter()
        .filter(|b| b.type_name == "TDeckDivisionDescriptor")
    {
        let f = Fields::direct(&source[b.span])?;
        if let Some(coalition) = f.suffix("DivisionCoalition", "TWargameCoalition/") {
            coalitions.insert(coalition.to_lowercase(), coalition);
        }
        if let Some(name) = b.name {
            parsed_blocks.push((name, f));
        }
    }
    let mut result = Vec::new();
    let mut memberships = HashMap::new();
    for (name, f) in parsed_blocks {
        let division_rule = f
            .get("DivisionRule")
            .filter(|rule| !ndf::values::is_nil(rule));
        let referenced_rule = division_rule
            .filter(|s| !s.contains('('))
            .map(|rule| rule.strip_prefix("~/").unwrap_or(rule));
        let ignored = referenced_rule.is_some_and(|rule| matches(ignored, rule))
            || matches(ignored, &format!("{name}_Rule"));
        if ignored && !track_strategic {
            continue;
        }
        let division_tags = tags(f.get("DivisionTags"))?;
        let coalition = f
            .suffix("DivisionCoalition", "TWargameCoalition/")
            .or(division_tags
                .iter()
                .find_map(|t| coalitions.get(t).cloned()));
        let inline = division_rule
            .filter(|s| s.contains('('))
            .map(Fields::direct)
            .transpose()?;
        let list = inline
            .as_ref()
            .and_then(|f| f.get("UnitRuleList"))
            .or_else(|| referenced_rule.and_then(|rule| named.get(rule).copied()));
        let entries = unit_rules(list)?;
        if track_strategic {
            ymb_sdk::ensure(
                list.is_some() || division_rule.is_none(),
                format!("Could not read roster membership for division {name}."),
                "Check its division rule before excluding strategic-only units.",
            )?;
            let strategic = division_tags.iter().any(|tag| tag == "strat");
            for unit in entries
                .iter()
                .flat_map(|(rule, transports)| std::iter::once(&rule.unit_name).chain(transports))
            {
                let exclusively_strategic = memberships.entry(unit.clone()).or_insert(true);
                *exclusively_strategic &= strategic;
            }
        }
        if ignored {
            continue;
        }
        let matrix_raw = f.get("CostMatrix").unwrap_or("");
        let matrix = matrix_raw.strip_prefix("~/").unwrap_or(matrix_raw);
        let cost_matrix_name = if !matrix.is_empty()
            && matrix
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            Some(matrix.to_string())
        } else {
            None
        };
        result.push(Division {
            coalition,
            max_activation_points: f.num("MaxActivationPoints"),
            inline_cost_matrix: if cost_matrix_name.is_none() {
                cost_matrix(Some(matrix_raw))?
            } else {
                Matrix::new()
            },
            cost_matrix_name,
            members: entries
                .iter()
                .map(|(r, t)| (r.unit_name.clone(), t.clone()))
                .collect(),
            inline_rules: if inline.is_some() {
                entries.into_iter().map(|(r, _)| r).collect()
            } else {
                Vec::new()
            },
        });
    }
    Ok((
        result,
        memberships
            .into_iter()
            .filter_map(|(unit, strategic)| strategic.then_some(unit))
            .collect(),
    ))
}
pub fn matrices(source: &str) -> Result<HashMap<String, Matrix>> {
    ndf::scan(source)?
        .into_iter()
        .filter(|b| b.type_name == "MAP" && b.name.is_some())
        .map(|b| {
            Ok((
                b.name.unwrap().to_string(),
                cost_matrix(Some(&source[b.span]))?,
            ))
        })
        .collect()
}

#[test]
fn strategic_only_requires_positive_membership_and_preserves_shared_transports() {
    let rules = "AG is TDeckDivisionRule(UnitRuleList = [
        Local is TDeckUniteRule(UnitDescriptor = ~/Strategic AvailableTransportList = [$/GFX/Unit/Bus, $/GFX/Unit/Truck]),
        TDeckUniteRule(UnitDescriptor = $/GFX/Unit/Shared)
    ])
    Skirmish is TDeckDivisionRule(UnitRuleList = [
        TDeckUniteRule(UnitDescriptor = $/GFX/Unit/Shared AvailableTransportList = [$/GFX/Unit/Bus])
    ])";
    let descriptors =
        "Campaign is TDeckDivisionDescriptor(DivisionTags = ['STRAT'] DivisionRule = ~/AG)
    Special is TDeckDivisionDescriptor(DivisionRule = Skirmish)
    Empty is TDeckDivisionDescriptor(DivisionTags = ['STRAT'] DivisionRule = nil)";
    let ignored = [regex::Regex::new("^Special_Rule$").unwrap()];
    assert!(
        divisions(rules, descriptors, &ignored, false)
            .unwrap()
            .1
            .is_empty()
    );
    let (normal, strategic) = divisions(rules, descriptors, &ignored, true).unwrap();
    assert_eq!(normal.len(), 2);
    assert_eq!(
        strategic,
        HashSet::from(["Strategic".into(), "Truck".into()])
    );
    assert!(
        divisions(
            rules,
            &descriptors.replace("Skirmish", "Unknown"),
            &ignored,
            true
        )
        .is_err()
    );
}
pub fn rules(
    source: &str,
    descriptors: &[Division],
    ignored: &[regex::Regex],
) -> Result<HashMap<String, Rule>> {
    let mut candidates: HashMap<String, Vec<Rule>> = HashMap::new();
    for b in ndf::scan(source)?
        .into_iter()
        .filter(|b| b.type_name == "TDeckDivisionRule")
    {
        let Some(name) = b.name else { continue };
        if matches(ignored, name) {
            continue;
        }
        for (r, _) in unit_rules(Fields::direct(&source[b.span])?.get("UnitRuleList"))? {
            candidates.entry(r.unit_name.clone()).or_default().push(r);
        }
    }
    for d in descriptors {
        for r in &d.inline_rules {
            candidates
                .entry(r.unit_name.clone())
                .or_default()
                .push(r.clone());
        }
    }
    Ok(candidates
        .into_iter()
        .filter_map(|(name, mut rules)| {
            rules.retain(|r| {
                r.max_pack_number < 50 && r.number_of_unit_in_pack < 50. && r.peak() < 50
            });
            rules.sort_by(|a, b| {
                b.peak()
                    .cmp(&a.peak())
                    .then(b.max_pack_number.cmp(&a.max_pack_number))
                    .then(
                        b.number_of_unit_in_pack
                            .total_cmp(&a.number_of_unit_in_pack),
                    )
            });
            rules.into_iter().next().map(|r| (name, r))
        })
        .collect())
}
pub fn infer_coalitions(entities: &mut [Entity], divisions: &[Division]) {
    fn winner(votes: &HashMap<String, usize>) -> Option<String> {
        votes
            .iter()
            .min_by(|(a, av), (b, bv)| bv.cmp(av).then_with(|| name_cmp(a, b)))
            .map(|(k, _)| k.clone())
    }
    let mut by_country: HashMap<String, HashMap<String, usize>> = HashMap::new();
    for e in entities.iter() {
        if let (Some(country), Some(coalition)) = (&e.country, &e.coalition) {
            *by_country
                .entry(country.clone())
                .or_default()
                .entry(coalition.clone())
                .or_default() += 1;
        }
    }
    let mut seeded: HashMap<String, String> = by_country
        .iter()
        .filter_map(|(k, v)| winner(v).map(|w| (k.clone(), w)))
        .collect();
    let mut by_unit: HashMap<&str, HashMap<String, usize>> = HashMap::new();
    for d in divisions {
        if let Some(coalition) = &d.coalition {
            for (unit, transports) in &d.members {
                for name in std::iter::once(unit).chain(transports) {
                    *by_unit
                        .entry(name)
                        .or_default()
                        .entry(coalition.clone())
                        .or_default() += 1;
                }
            }
        }
    }
    by_country.clear();
    for e in entities.iter() {
        if let Some(country) = e.country.as_ref().filter(|c| !seeded.contains_key(*c))
            && let Some(c) = by_unit.get(e.name.as_str()).and_then(winner)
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
