use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
    ops::Range,
    sync::Arc,
};

use indexmap::IndexMap;
use serde_json::{Value, json};
use ymb_sdk::{GeneratedFile, Result, ensure, failure, generated, ndf};

use super::{config::Config, data::*, parse, store};

struct Float(f64);

impl std::fmt::Display for Float {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.fract() == 0. {
            write!(f, "{:.1}", self.0)
        } else {
            write!(f, "{}", self.0)
        }
    }
}

fn quote(s: &str, q: char) -> String {
    format!(
        "{q}{}{q}",
        s.replace('\\', "\\\\").replace(q, &format!("\\{q}"))
    )
}

fn region(
    source: &str,
    blocks: Vec<String>,
    owner: &str,
    source_id: &str,
    title: &str,
) -> Result<String> {
    let block = generated::render(owner, &blocks, Some(title), Some(source_id))?;
    generated::upsert(source, &block, owner)
}

// --- DivisionRules.ndf (streaming) ---

pub struct RulesPass {
    owner: String,
    groups: Vec<(String, Arc<[RuleEntry]>)>,
}

impl RulesPass {
    pub fn new(owner: &str, divisions: &[Variant]) -> Self {
        let mut seen = HashSet::new();
        let groups = divisions
            .iter()
            .filter(|d| seen.insert(&d.rule_name))
            .map(|d| (d.rule_name.clone(), d.entries.clone()))
            .collect();
        Self {
            owner: owner.into(),
            groups,
        }
    }
}

fn write_rules_region(
    writer: &mut dyn std::io::Write,
    pass: &RulesPass,
    entities: &[Entity],
    source_id: &str,
) -> std::io::Result<()> {
    writeln!(
        writer,
        "// YMB GENERATED BLOCK START | {}\n// Generated division rules\n// Source: {source_id}\n",
        pass.owner
    )?;
    for (name, entries) in &pass.groups {
        writeln!(
            writer,
            "export {name} is TDeckDivisionRule\n(\n    UnitRuleList =\n    ["
        )?;
        for (i, r) in entries.iter().enumerate() {
            if i > 0 {
                writeln!(writer, ",")?;
            }
            write!(
                writer,
                "        TDeckUniteRule\n        (\n            UnitDescriptor = $/GFX/Unit/{}\n            AvailableWithoutTransport = True",
                entities[r.entity].name
            )?;
            if !r.transports.is_empty() {
                write!(writer, "\n            AvailableTransportList = [ ")?;
                for (ti, id) in r.transports.iter().enumerate() {
                    if ti > 0 {
                        write!(writer, ", ")?;
                    }
                    write!(writer, "$/GFX/Unit/{}", entities[*id].name)?;
                }
                write!(writer, " ]")?;
            }
            write!(
                writer,
                "\n            MaxPackNumber = {}\n            NumberOfUnitInPack = {}\n            NumberOfUnitInPackXPMultiplier = [",
                r.rule.max_pack_number, r.rule.number_of_unit_in_pack
            )?;
            for (mi, n) in r.rule.multipliers.iter().enumerate() {
                if mi > 0 {
                    write!(writer, ", ")?;
                }
                write!(writer, "{}", Float(*n))?;
            }
            write!(writer, "]\n        )")?;
        }
        writeln!(writer, "\n    ]\n)")?;
    }
    writeln!(writer, "// YMB GENERATED BLOCK END | {}", pass.owner)
}

pub fn rules_stream(
    writer: &mut dyn std::io::Write,
    source: &str,
    passes: &[RulesPass],
    entities: &[Entity],
    source_id: &str,
) -> std::io::Result<()> {
    if source_id.contains(['\r', '\n']) || passes.iter().any(|p| p.owner.contains(['\r', '\n'])) {
        return Err(std::io::Error::other(
            "Generated-region identity must occupy one line.",
        ));
    }
    let regions = generated::regions(source).map_err(std::io::Error::other)?;
    let mut emitted = vec![false; passes.len()];
    let mut cursor = 0;
    let mut needs_newline = !source.is_empty() && !source.ends_with('\n');
    for reg in regions {
        writer.write_all(&source.as_bytes()[cursor..reg.full.start])?;
        if let Some((i, pass)) = passes.iter().enumerate().find(|(_, p)| p.owner == reg.id) {
            write_rules_region(writer, pass, entities, source_id)?;
            emitted[i] = true;
            if reg.full.end == source.len() {
                needs_newline = false;
            }
        } else {
            writer.write_all(source[reg.full.clone()].as_bytes())?;
        }
        cursor = reg.full.end;
    }
    writer.write_all(&source.as_bytes()[cursor..])?;
    // Keep every byte outside the generated regions intact so YMB can merge
    // another mod's edits without diffing the entire rules file.
    for (i, pass) in passes.iter().enumerate() {
        if !emitted[i] {
            if needs_newline {
                writeln!(writer)?;
                needs_newline = false;
            }
            write_rules_region(writer, pass, entities, source_id)?;
        }
    }
    Ok(())
}

// --- Divisions.ndf, DeckPacks.ndf, Decks.ndf ---

#[expect(clippy::too_many_arguments)]
pub fn divisions(
    source: &str,
    divisions: &[Variant],
    max_points: usize,
    entities: &[Entity],
    tag: &str,
    owner: &str,
    source_id: &str,
    declared: &mut HashSet<String>,
) -> Result<String> {
    for d in divisions {
        if !declared.insert(d.descriptor.clone()) {
            return Err(failure(
                format!(
                    "Division namespace {} is already declared in the selected data.",
                    d.descriptor
                ),
                "Use a combination base that does not already include this YSM division.",
            ));
        }
    }
    let blocks = divisions
        .iter()
        .map(|d| {
            let m = &d.metadata;
            let tags = d
                .tags
                .iter()
                .map(|t| quote(t, '\''))
                .collect::<Vec<_>>()
                .join(", ");
            let mut text = format!(
                "export {} is TDeckDivisionDescriptor\n\
                 (\n\
                 \x20   DescriptorId = GUID:{{{}}}\n\
                 \x20   CfgName = {}\n\
                 \x20   DivisionName = {}\n\
                 \x20   DescriptionHintTitleToken = {}\n\
                 \x20   SummaryTextToken = {}\n\
                 \x20   InterfaceOrder = {}\n\
                 \x20   DivisionCoalition = TWargameCoalition/{}\n\
                 \x20   DivisionTags = [{tags}]\n\
                 \x20   MaxActivationPoints = {max_points}\n\
                 \x20   DivisionRule = {}\n\
                 \x20   CostMatrix = MatrixCostName_{}\n\
                 \x20   EmblemTexture     = {}\n\
                 \x20   TypeToken        = {}\n\
                 \x20   CountryId = {}\n\
                 \x20   StandoutUnits =\n\
                 \x20   [",
                d.descriptor,
                m.guid,
                quote(&d.cfg_name, '\''),
                quote(&m.division_name_token, '\''),
                quote(&m.division_name_token, '\''),
                quote(&d.summary, '\''),
                Float(d.order),
                sanitize(&d.context.coalition),
                d.rule_name,
                sanitize(tag),
                quote(&d.emblem, '"'),
                quote(tag, '"'),
                quote(&d.context.country_id, '"'),
            );
            if !d.standout.is_empty() {
                text.push('\n');
                for id in &d.standout {
                    writeln!(text, "        $/GFX/Unit/{},", entities[*id].name).unwrap();
                }
                text.push_str("    ");
            }
            text.push_str("]\n)");
            text
        })
        .collect();
    region(source, blocks, owner, source_id, "Generated divisions")
}

pub fn packs(
    source: &str,
    packs: &[&Pack],
    entities: &[Entity],
    owner: &str,
    source_id: &str,
) -> Result<String> {
    let mut packs = packs.to_vec();
    packs.sort_by(|a, b| name_cmp(&a.descriptor_name, &b.descriptor_name));
    let blocks = packs
        .iter()
        .map(|p| {
            let mut text = format!("{} is DeckPackDescriptor\n(\n", p.descriptor_name);
            if p.xp > 0 {
                writeln!(text, "    Xp = {}", p.xp).unwrap();
            }
            if let Some(t) = p.transport {
                writeln!(text, "    Transport = $/GFX/Unit/{}", entities[t].name).unwrap();
            }
            write!(
                text,
                "    Unit = $/GFX/Unit/{}\n    Number = {}\n)",
                entities[p.unit].name, p.number
            )
            .unwrap();
            text
        })
        .collect();
    region(
        source,
        blocks,
        owner,
        source_id,
        "Generated premade deck packs",
    )
}

pub fn decks(source: &str, divisions: &[Variant], owner: &str, source_id: &str) -> Result<String> {
    let blocks = divisions
        .iter()
        .filter(|d| !d.cards.is_empty())
        .map(|d| {
            let mut text = format!(
                "export {} is TDeckDescriptor\n\
                 (\n\
                 \x20   DeckDivision = $/GFX/Division/{}\n\
                 \x20   DeckName = {}\n\
                 \x20   DeckPackList =\n\
                 \x20   [\n",
                d.deck,
                d.descriptor,
                quote(&d.metadata.deck_name_token, '"'),
            );
            for c in &d.cards {
                writeln!(text, "        ~/{},", c.pack).unwrap();
            }
            text.push_str("    ]\n)");
            text
        })
        .collect();
    region(source, blocks, owner, source_id, "Generated premade decks")
}

// --- DeckSerializer.ndf ---

type MapRanges = (Vec<Range<usize>>, Vec<Range<usize>>);
type ParsedMap = (IndexMap<String, u32>, IndexMap<String, u32>);

fn serializer_map_ranges(source: &str) -> Result<MapRanges> {
    let (mut div_r, mut unit_r) = (Vec::new(), Vec::new());
    for f in ndf::read::fields(source)? {
        let target = match f.name {
            "DivisionIds" => Some((&mut div_r, "DivisionIds")),
            "UnitIds" => Some((&mut unit_r, "UnitIds")),
            _ => None,
        };
        if let Some((slot, name)) = target {
            ensure(
                source[f.value.clone()].trim_start().starts_with("MAP"),
                format!("DeckSerializer.{name} is not a MAP."),
                "Restore its map structure.",
            )?;
            slot.push(f.value);
        }
    }
    ensure(
        !div_r.is_empty() && !unit_r.is_empty(),
        "DeckSerializer needs DivisionIds and UnitIds maps.",
        "Check the selected mods and WARNO version.",
    )?;
    Ok((div_r, unit_r))
}

fn extract_entries(
    source: &str,
    ranges: &[Range<usize>],
    owned: &[Range<usize>],
    map: &str,
    unit: bool,
) -> Result<ParsedMap> {
    let mut all = IndexMap::new();
    let mut base = IndexMap::new();
    let mut ids = HashMap::new();
    for range in ranges {
        for entry in ndf::read::entries(&source[range.clone()])? {
            let t = parse::tokens(entry.text)?;
            ensure(
                t.len() == 5 && t[0] == "(" && t[2] == "," && t[4] == ")",
                format!("Invalid {map} serializer entry: {}", entry.text),
                "Keep each entry as a descriptor and integer id pair.",
            )?;
            let name = if unit {
                t[1].strip_prefix("$/GFX/Unit/")
            } else {
                Some(t[1])
            }
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                failure(
                    "Invalid serializer descriptor reference.",
                    "Check DeckSerializer.ndf.",
                )
            })?;
            let id = t[3]
                .parse::<u32>()
                .map_err(|_| failure("Invalid serializer id.", "Use a nonnegative integer id."))?;
            ensure(
                all.get(name).is_none_or(|old| *old == id)
                    && ids.get(&id).is_none_or(|old: &String| old == name),
                format!("DeckSerializer has conflicting id {id} / {name}."),
                "Keep the stores and resolve the conflicting mods.",
            )?;
            all.insert(name.to_owned(), id);
            ids.insert(id, name.to_owned());
            let abs = range.start + entry.span.start;
            if !owned.iter().any(|r| r.start <= abs && abs < r.end) {
                base.insert(name.to_owned(), id);
            }
        }
    }
    Ok((all, base))
}

fn resolve_ids(
    names: Vec<String>,
    all: &mut IndexMap<String, u32>,
    base: &mut IndexMap<String, u32>,
    saved: &mut IndexMap<String, u32>,
    next: &mut u32,
    reserved: &mut IndexMap<String, u32>,
    last: u32,
) -> Result<Vec<String>> {
    // The previous generated block may contain names that have not reached a
    // store yet. Reserve them before assigning IDs to alphabetically earlier names.
    let mut used: HashMap<u32, String> = all.iter().map(|(n, id)| (*id, n.clone())).collect();
    for (name, id) in reserved.iter() {
        ensure(
            all.get(name).is_none_or(|b| b == id) && used.get(id).is_none_or(|u| u == name),
            format!("Saved serializer id {id} for {name} conflicts with the target."),
            "Keep both identity stores and resolve the conflicting mod.",
        )?;
        used.insert(*id, name.clone());
    }
    let mut cand = (*next).max(
        saved
            .values()
            .map(|id| id.saturating_add(1))
            .max()
            .unwrap_or(0),
    );
    let mut candidates = (cand..=last).chain(0..cand.min(last + 1));
    let mut active = unique(names);
    active.sort_by(|a, b| name_cmp(a, b));
    let (mut lines, mut assigned) = (Vec::new(), Vec::new());
    for name in active {
        if base.contains_key(&name) {
            continue;
        }
        let id = if let Some(&id) = saved
            .get(&name)
            .or_else(|| reserved.get(&name))
            .or_else(|| all.get(&name))
        {
            id
        } else {
            candidates
                .find(|id| !used.contains_key(id))
                .ok_or_else(|| {
                    failure(
                        format!("Serializer ids exhausted for {name} (0..={last})."),
                        "Keep both identity stores and reduce serialized descriptors.",
                    )
                })?
        };
        ensure(
            id <= last && used.get(&id).is_none_or(|u| u == &name),
            format!("Serializer id {id} for {name} is invalid or occupied."),
            "Keep the identity stores and resolve the conflicting mod.",
        )?;
        used.insert(id, name.clone());
        cand = cand.max(id + 1);
        lines.push(format!("({name}, {id}),"));
        assigned.push((name, id));
    }
    for (name, id) in assigned {
        if !reserved.contains_key(&name) || saved.contains_key(&name) {
            saved.insert(name.clone(), id);
        }
        reserved.insert(name.clone(), id);
        all.insert(name.clone(), id);
        base.insert(name, id);
    }
    *next = (*next).max(cand);
    Ok(lines)
}

/// Parses `DeckSerializer.ndf` once for migration, every generation pass, and
/// optional manifest output instead of rescanning the file between passes.
pub struct SerializerDoc {
    source: String,
    div_range: Range<usize>,
    unit_range: Range<usize>,
    existing: HashMap<String, Range<usize>>,
    all_div: IndexMap<String, u32>,
    base_div: IndexMap<String, u32>,
    all_unit: IndexMap<String, u32>,
    base_unit: IndexMap<String, u32>,
    passes: Vec<(String, Vec<String>, Vec<String>)>,
}

impl SerializerDoc {
    pub fn parse(source: String, owners: &[&str]) -> Result<Self> {
        let mut owned_div = Vec::new();
        let mut owned_unit = Vec::new();
        let mut existing = HashMap::new();
        for reg in generated::regions(&source)? {
            for &owner in owners {
                let div_id = format!("{owner} | DeckSerializer:DivisionIds");
                let unit_id = format!("{owner} | DeckSerializer:UnitIds");
                if reg.id == div_id {
                    owned_div.push(reg.full.clone());
                    existing.insert(div_id, reg.full.clone());
                } else if reg.id == unit_id {
                    owned_unit.push(reg.full.clone());
                    existing.insert(unit_id, reg.full.clone());
                }
            }
        }
        let (div_ranges, unit_ranges) = serializer_map_ranges(&source)?;
        let (all_div, base_div) =
            extract_entries(&source, &div_ranges, &owned_div, "DivisionIds", false)?;
        let (all_unit, base_unit) =
            extract_entries(&source, &unit_ranges, &owned_unit, "UnitIds", true)?;
        Ok(Self {
            source,
            div_range: div_ranges.into_iter().last().unwrap(),
            unit_range: unit_ranges.into_iter().last().unwrap(),
            existing,
            all_div,
            base_div,
            all_unit,
            base_unit,
            passes: Vec::new(),
        })
    }

    pub fn base_division_ids(&self) -> &IndexMap<String, u32> {
        &self.base_div
    }

    pub fn plan_pass(
        &mut self,
        divisions: &[Variant],
        units: Vec<String>,
        owner: &str,
        state: &mut store::Serializer,
        registry: &mut store::Registry,
    ) -> Result<()> {
        let div_lines = resolve_ids(
            divisions.iter().map(|d| d.descriptor.clone()).collect(),
            &mut self.all_div,
            &mut self.base_div,
            &mut state.division_ids,
            &mut state.next_division_id,
            &mut registry.divisions,
            store::DIVISION_LAST,
        )?;
        let unit_lines: Vec<_> = resolve_ids(
            units,
            &mut self.all_unit,
            &mut self.base_unit,
            &mut state.unit_ids,
            &mut state.next_unit_id,
            &mut registry.units,
            store::UNIT_LAST,
        )?
        .into_iter()
        .map(|s| s.replacen('(', "($/GFX/Unit/", 1))
        .collect();
        self.passes.push((owner.into(), div_lines, unit_lines));
        Ok(())
    }

    pub fn finish(self, source_id: &str) -> Result<(String, IndexMap<String, u32>)> {
        let mut edits = Vec::new();
        let (mut new_div, mut new_unit) = (Vec::new(), Vec::new());
        for (owner, div_lines, unit_lines) in &self.passes {
            for (map, lines, pending) in [
                ("DivisionIds", div_lines, &mut new_div),
                ("UnitIds", unit_lines, &mut new_unit),
            ] {
                let id = format!("{owner} | DeckSerializer:{map}");
                if let Some(full) = self.existing.get(&id) {
                    let text = if lines.is_empty() {
                        String::new()
                    } else {
                        let block = generated::render(&id, lines, None, Some(source_id))?;
                        crate::entities::reindent_region(&self.source, full.clone(), &block)
                    };
                    edits.push(ndf::patch::Edit {
                        range: full.clone(),
                        text,
                    });
                } else if !lines.is_empty() {
                    pending.push(generated::render(&id, lines, None, Some(source_id))?);
                }
            }
        }
        let adjust = |range: &Range<usize>, applied: &[ndf::patch::Edit]| -> Range<usize> {
            let (mut s, mut e) = (range.start as isize, range.end as isize);
            for ed in applied {
                let delta = ed.text.len() as isize - (ed.range.end - ed.range.start) as isize;
                if ed.range.end <= range.start {
                    s += delta;
                    e += delta;
                } else if ed.range.end <= range.end {
                    e += delta;
                }
            }
            (s as usize)..(e as usize)
        };
        let div_range = adjust(&self.div_range, &edits);
        let unit_range = adjust(&self.unit_range, &edits);
        let mid = if edits.is_empty() {
            self.source
        } else {
            ndf::patch::splice(&self.source, edits)?
        };
        let mut inserts = Vec::new();
        for (range, blocks) in [(div_range, new_div), (unit_range, new_unit)] {
            if !blocks.is_empty() {
                let joined = blocks.join("\n");
                let next = ndf::patch::insert_collection(&mid[range.clone()], &joined, None)?;
                inserts.push(ndf::patch::Edit { range, text: next });
            }
        }
        let out = if inserts.is_empty() {
            mid
        } else {
            ndf::patch::splice(&mid, inserts)?
        };
        Ok((out, self.all_div))
    }
}

#[cfg(test)]
pub fn serializer(
    source: &str,
    divisions: &[Variant],
    units: Vec<String>,
    owner: &str,
    source_id: &str,
    state: &mut store::Serializer,
    registry: &mut store::Registry,
) -> Result<String> {
    let mut doc = SerializerDoc::parse(source.to_owned(), &[owner])?;
    doc.plan_pass(divisions, units, owner, state, registry)?;
    Ok(doc.finish(source_id)?.0)
}

// --- Integrity Validation & Optional Manifest ---

pub fn integrity(
    divisions: &[Variant],
    packs: &IndexMap<String, Pack>,
    entities: &[Entity],
    config: &Config,
) -> Result<()> {
    let mut referenced = HashSet::new();
    type RuleLookup<'a> = (&'a Arc<[RuleEntry]>, HashMap<EntityId, &'a RuleEntry>);
    let mut rules: HashMap<&str, RuleLookup<'_>> = HashMap::new();
    for d in divisions {
        ensure(
            !d.entries.is_empty(),
            format!("Division {} has no unit rules.", d.descriptor),
            "Skip empty divisions instead of emitting empty rule lists.",
        )?;
        let (prev, by_entity) = rules.entry(d.rule_name.as_str()).or_insert_with(|| {
            (
                &d.entries,
                d.entries.iter().map(|r| (r.entity, r)).collect(),
            )
        });
        ensure(
            Arc::ptr_eq(prev, &d.entries) || prev.as_ref() == d.entries.as_ref(),
            "Two divisions assign different rule lists to the same name.",
            "Keep the identity stores and report the build output.",
        )?;
        let mut keys = HashSet::new();
        let mut cats: HashMap<&str, usize> = HashMap::new();
        for c in &d.cards {
            ensure(
                keys.insert((c.entity, c.transport)),
                format!("Deck {} contains a duplicate card.", d.deck),
                "Report the generator output.",
            )?;
            *cats.entry(category(&entities[c.entity])).or_default() += 1;
            let r = by_entity.get(&c.entity).ok_or_else(|| {
                failure(
                    "A deck card has no division rule.",
                    "Report the generator output.",
                )
            })?;
            ensure(
                c.transport.is_none_or(|t| r.transports.contains(&t)),
                "A deck card uses an unavailable transport.",
                "Report the generator output.",
            )?;
            let p = packs.get(&c.pack).ok_or_else(|| {
                failure(
                    "A deck card has no generated pack.",
                    "Report the generator output.",
                )
            })?;
            ensure(
                p.unit == c.entity
                    && p.transport == c.transport
                    && p.xp <= 3
                    && p.number > 0
                    && p.number == r.rule.count(p.xp),
                "A generated pack has an incorrect unit, transport, veterancy or count.",
                "Report the generator output.",
            )?;
            referenced.insert(c.pack.as_str());
        }
        ensure(
            d.cards.is_empty()
                || !config.require_command
                || d.cards.iter().any(|c| command(&entities[c.entity])),
            format!("Deck {} has no command card.", d.deck),
            "Raise deckSlotCount or narrow forced units.",
        )?;
        ensure(
            cats.values().all(|&n| n <= config.slots),
            format!("Deck {} exceeds its category limit.", d.deck),
            "Check deckSlotCount and forced units.",
        )?;
    }
    ensure(
        packs.keys().all(|n| referenced.contains(n.as_str())),
        "An unused generated pack remains.",
        "Report the generator output.",
    )
}

pub fn render_manifest(
    profile: Option<&str>,
    divisions: &[Variant],
    ids: &IndexMap<String, u32>,
    outputs: &[GeneratedFile],
    paths: &[(&str, &str)],
) -> Result<String> {
    let mut hashes = serde_json::Map::new();
    for &(_, path) in paths
        .iter()
        .filter(|(k, _)| matches!(*k, "divisions" | "serializer" | "rules"))
    {
        let out = outputs
            .iter()
            .find(|o| o.target_relative_path == path)
            .ok_or_else(|| {
                failure(
                    format!("Deck manifest is missing output {path}."),
                    "Build YSM with deck generation enabled.",
                )
            })?;
        hashes.insert(path.into(), json!(out.payload.hash));
    }
    let rows: Vec<Value> = divisions
        .iter()
        .map(|d| {
            let id = ids.get(&d.descriptor).ok_or_else(|| {
                failure(
                    format!("No serializer id for {}.", d.descriptor),
                    "Check DeckSerializer.",
                )
            })?;
            let family = match d.context.scope {
                Scope::AllSide => Some(format!("all/{}", d.mode.name())),
                Scope::Side => Some(format!("side/{}", d.mode.name())),
                _ => None,
            };
            Ok(json!({
                "descriptor": d.descriptor,
                "serializerId": id,
                "side": d.context.coalition,
                "mode": d.mode,
                "familyKey": family,
                "ruleDescriptor": d.rule_name,
            }))
        })
        .collect::<Result<_>>()?;
    serde_json::to_string_pretty(&json!({
        "schemaVersion": 1,
        "identityProfile": profile,
        "outputHashes": hashes,
        "divisions": rows,
    }))
    .map(|t| t + "\n")
    .map_err(|e| failure(e.to_string(), "Check the division metadata."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streamed_rules_can_merge_with_other_mods_without_extra_blank_lines() {
        let passes = [RulesPass::new("core", &[]), RulesPass::new("horde", &[])];
        let stream = |source: &str| {
            let mut out = Vec::new();
            rules_stream(&mut out, source, &passes, &[], "fixture").unwrap();
            String::from_utf8(out).unwrap()
        };
        for base in ["Original", "Original\n", "Original\r\n", ""] {
            let out = stream(base);
            assert_eq!(stream(&out), out);
            let merged = generated::merge(
                base,
                "Edited\n",
                &out,
                &["fixture".into()],
                Default::default(),
            )
            .unwrap()
            .expect("rules should only change their own regions");
            assert_eq!(generated::strip(&merged).unwrap(), "Edited\n");
            assert_eq!(generated::regions(&merged).unwrap().len(), 2);
        }
    }

    #[test]
    fn serializer_reserves_ids_from_a_previous_preview_before_allocating_new_ones() {
        let base = "Serializer is TSerializer(DivisionIds = MAP [(BaseDiv, 10)] UnitIds = MAP [($/GFX/Unit/BaseU, 100)])";
        let preview = serializer(
            base,
            &[],
            vec!["Zulu".into()],
            "core",
            "fixture",
            &mut store::Serializer::default(),
            &mut store::Registry::default(),
        )
        .unwrap();
        let mut state = store::Serializer::default();
        let mut registry = store::Registry::default();
        let mut rebuild = |source: &str| {
            serializer(
                source,
                &[],
                vec!["Alpha".into(), "Zulu".into()],
                "core",
                "fixture",
                &mut state,
                &mut registry,
            )
            .unwrap()
        };
        let output = rebuild(&preview);
        assert_eq!(rebuild(&output), output);
        assert_eq!(state.unit_ids["Zulu"], 0);
        assert_eq!(state.unit_ids["Alpha"], 1);
    }

    #[test]
    fn serializer_preserves_base_ids_and_inactive_store_reservations() {
        let base = "Serializer is TSerializer(DivisionIds = MAP [(BaseDiv, 10)] UnitIds = MAP [($/GFX/Unit/BaseU, 100)])";
        let mut stores = [store::Store::default(), store::Store::default()];
        stores[0].serializer.unit_ids.insert("Zombie".into(), 500);
        stores[0].serializer.next_unit_id = 501;
        store::reserve(&mut stores);
        let mut reg = store::validate_stores(&stores).unwrap();
        let out = serializer(
            base,
            &[],
            vec!["Zombie".into(), "Fresh".into()],
            "horde",
            "fixture",
            &mut stores[1].serializer,
            &mut reg,
        )
        .unwrap();
        assert!(out.contains("($/GFX/Unit/BaseU, 100)"));
        assert!(out.contains("($/GFX/Unit/Zombie, 500)"));
        assert_eq!(stores[1].serializer.unit_ids["Fresh"], 501);
        assert!(!stores[1].serializer.unit_ids.contains_key("Zombie"));
    }
}
