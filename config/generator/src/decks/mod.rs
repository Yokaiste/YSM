mod config;
mod contexts;
mod data;
mod parse;
mod premade;
mod render;
mod store;

use config::Config;
use data::*;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    sync::Arc,
};
use store::Store;
use ymb_sdk::{
    ContentKind, Context as Host, GeneratedFile, Result, ensure, generated,
    localisation::Dictionary, ndf, parallel,
};

const SERIALIZER: &str = "GameData/Generated/Gameplay/Decks/DeckSerializer.ndf";
const INPUTS: [(&str, &str); 12] = [
    ("buildings", crate::entities::BUILDINGS),
    ("units", crate::entities::UNITS),
    ("weapons", crate::entities::WEAPONS),
    (
        "ammunition",
        "GameData/Generated/Gameplay/Gfx/Ammunition.ndf",
    ),
    (
        "missiles",
        "GameData/Generated/Gameplay/Gfx/AmmunitionMissiles.ndf",
    ),
    (
        "orders",
        "GameData/Generated/Gameplay/Gfx/OrderAvailability_Tactic.ndf",
    ),
    (
        "rules",
        "GameData/Generated/Gameplay/Decks/DivisionRules.ndf",
    ),
    (
        "divisions",
        "GameData/Generated/Gameplay/Decks/Divisions.ndf",
    ),
    (
        "matrix",
        "GameData/Generated/Gameplay/Decks/DivisionCostMatrix.ndf",
    ),
    ("serializer", SERIALIZER),
    ("packs", "GameData/Generated/Gameplay/Decks/DeckPacks.ndf"),
    ("decks", "GameData/Generated/Gameplay/Decks/Decks.ndf"),
];
const MISSILE_DESCRIPTORS: &str = "GameData/Generated/Gameplay/Gfx/MissileDescriptors.ndf";
const OUTPUT_KEYS: [&str; 5] = ["rules", "divisions", "serializer", "packs", "decks"];
const UNHASHED_INPUTS: [&str; 3] = ["packs", "decks", "serializer"];
const INPUT_CACHE: &str = "deck-inputs-v6";
const STORES: [&str; 2] = [
    "generated-decks.core.store.json",
    "generated-decks.horde.store.json",
];
const OWNERS: [&str; 2] = [
    "mods/YSM/config/patch/decks/generation/generate-decks.ts | roster",
    "mods/YSM/config/patch/decks/generation/generate-decks.ts | horde",
];

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CachedInputs {
    entities: Vec<Entity>,
    weapons: Weapons,
    ammo: Ammunition,
    eligible: Vec<EntityId>,
    balanced: Vec<Rule>,
    declared_divisions: Vec<String>,
}

impl CachedInputs {
    fn is_valid(&self, configs: &[Config; 2]) -> bool {
        let n = self.entities.len();
        let need_balanced = configs.iter().any(Config::needs_balanced);
        n > 0
            && self.eligible.iter().all(|&id| id < n)
            && self.eligible.windows(2).all(|pair| pair[0] < pair[1])
            && self.balanced.len() == if need_balanced { n } else { 0 }
            && self.validate_links().is_ok()
    }

    fn validate_links(&self) -> Result<()> {
        for entity in &self.entities {
            for reference in &entity.weapon_descriptor_names {
                if !self.weapons.contains_key(reference) {
                    return Err(ymb_sdk::failure(
                        format!(
                            "{} references missing weapon manager {reference}.",
                            entity.name
                        ),
                        "Enable the patch that defines the referenced descriptor.",
                    ));
                }
            }
        }
        for weapon in self.weapons.values() {
            for mount in &weapon.mounted_weapons {
                if !self.ammo.contains_key(&mount.ammunition_name) {
                    return Err(ymb_sdk::failure(
                        format!(
                            "{} references missing ammunition {}.",
                            weapon.name, mount.ammunition_name
                        ),
                        "Enable the patch that defines the referenced descriptor.",
                    ));
                }
            }
        }
        Ok(())
    }
}

fn validate_blocks(key: &str, source: &str, blocks: &[ndf::Block<'_>]) -> Result<()> {
    ensure(
        !source.trim().is_empty(),
        format!("Deck input {key} is empty."),
        "Check the selected mods and update game files.",
    )?;
    let expected = match key {
        "buildings" | "units" => Some("TEntityDescriptor"),
        "weapons" => Some("TWeaponManagerModuleDescriptor"),
        "rules" => Some("TDeckDivisionRule"),
        "divisions" => Some("TDeckDivisionDescriptor"),
        "matrix" => Some("MAP"),
        "packs" => Some("DeckPackDescriptor"),
        "decks" => Some("TDeckDescriptor"),
        _ => None,
    };
    if let Some(exp) = expected {
        ensure(
            blocks
                .iter()
                .any(|b| b.type_name.split_whitespace().next() == Some(exp)),
            format!("Deck input {key} has no {exp} definitions."),
            "Check the WARNO version and selected mods.",
        )?;
    }
    if key == "orders" {
        ensure(
            blocks.iter().any(|b| {
                b.name
                    .is_some_and(|n| n.starts_with("Descriptor_OrderAvailability_"))
            }),
            "Tactical order availability definitions are missing.",
            "Check OrderAvailability_Tactic.ndf.",
        )?;
    }
    Ok(())
}

fn validate_input(key: &str, source: &str) -> Result<()> {
    if matches!(key, "ammunition" | "missiles" | "missile_descriptors") {
        return ndf::validate(source);
    }
    let blocks = ndf::scan(source)?;
    validate_blocks(key, source, &blocks)
}

fn scan_and_validate<'a>(key: &str, source: &'a str) -> Result<Vec<ndf::Block<'a>>> {
    ensure(
        !source.trim().is_empty(),
        format!("Deck input {key} is empty."),
        "Check the selected mods and update game files.",
    )?;
    let blocks = ndf::scan(source)?;
    validate_blocks(key, source, &blocks)?;
    Ok(blocks)
}

fn parse_inputs(raw: &mut HashMap<&str, String>, configs: &[Config; 2]) -> Result<CachedInputs> {
    let units_src = raw.remove("units").unwrap();
    let buildings_src = raw.remove("buildings").unwrap();
    let weapons_src = raw.remove("weapons").unwrap();
    let ammo_src = raw.remove("ammunition").unwrap();
    let missiles_src = raw.remove("missiles").unwrap();
    let md_src = raw.remove("missile_descriptors");
    let orders_src = raw.remove("orders").unwrap();
    let matrix_src = raw.remove("matrix").unwrap();

    let source_rules = generated::strip(&raw["rules"])?;
    let source_divisions = generated::strip(&raw["divisions"])?;

    let to_scan: [(&str, &str); 7] = [
        ("buildings", &buildings_src),
        ("units", &units_src),
        ("weapons", &weapons_src),
        ("orders", &orders_src),
        ("matrix", &matrix_src),
        ("rules", &source_rules),
        ("divisions", &source_divisions),
    ];
    let mut scanned = parallel::map(
        &to_scan,
        parallel::Limits::from_env(),
        |(_, src)| src.len().saturating_mul(2),
        |(key, src)| scan_and_validate(key, src),
    )
    .into_iter();
    let bld_blocks = scanned.next().unwrap()?;
    let unit_blocks = scanned.next().unwrap()?;
    let weapon_blocks = scanned.next().unwrap()?;
    let order_blocks = scanned.next().unwrap()?;
    let matrix_blocks = scanned.next().unwrap()?;
    let rule_blocks = scanned.next().unwrap()?;
    let div_blocks = scanned.next().unwrap()?;

    let cfg = &configs[0];
    let mut entities =
        parse::entities(&buildings_src, &bld_blocks, Kind::Building, &cfg.directives)?;
    entities.extend(parse::entities(
        &units_src,
        &unit_blocks,
        Kind::Unit,
        &cfg.directives,
    )?);
    let (weapons, mut ammo) = parse::weapon_data(&weapons_src, &weapon_blocks)?;
    ammo.extend(parse::ammunition(&ammo_src)?);
    for (name, entry) in parse::ammunition(&missiles_src)? {
        ammo.entry(name).or_insert(entry);
    }
    if let Some(md_src) = md_src {
        for (name, entry) in parse::ammunition(&md_src)? {
            ammo.entry(name).or_insert(entry);
        }
    }
    let named_rules = parse::rule_sets(&source_rules, &rule_blocks)?;
    let (descriptors, strategic_only) = parse::divisions(
        &source_divisions,
        &div_blocks,
        &named_rules,
        &cfg.ignored_rules,
        cfg.exclude_strategic_only,
    )?;
    let mut declared_divisions: Vec<String> = div_blocks
        .iter()
        .filter_map(|b| b.name.map(str::to_owned))
        .collect();
    // Preserve names from any third-party generated region in Divisions.ndf too.
    for reg in generated::regions(&raw["divisions"])? {
        if !OWNERS.contains(&reg.id) {
            for b in ndf::scan(&raw["divisions"][reg.inner])? {
                if let Some(name) = b.name {
                    declared_divisions.push(name.to_owned());
                }
            }
        }
    }
    parse::infer_coalitions(&mut entities, &descriptors);
    parse::sellable(&mut entities, &orders_src, &order_blocks)?;
    let matrices = parse::matrices(&matrix_src, &matrix_blocks)?;
    let deckable: Vec<_> = entities
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            e.factory_type.as_ref().is_some_and(|s| !s.is_empty())
                && e.country.as_ref().is_some_and(|s| !s.is_empty())
                && e.coalition.as_ref().is_some_and(|s| !s.is_empty())
        })
        .map(|(id, _)| id)
        .collect();

    // Both passes share eligibility settings (`excludeHidden`, `excludeStrategicOnly`, `modCountryIds`).
    let hidden = parse::hidden(&entities, &descriptors, &matrices, cfg);
    let eligible: Vec<_> = deckable
        .iter()
        .copied()
        .filter(|id| {
            let u = &entities[*id];
            !hidden.contains(id)
                && (!cfg.exclude_strategic_only
                    || cfg.is_mod(u)
                    || !strategic_only.contains(&u.name))
        })
        .collect();
    let balanced = if configs.iter().any(Config::needs_balanced) {
        let vanilla = parse::rules(&named_rules, &descriptors, &cfg.ignored_rules);
        contexts::balanced(&entities, &eligible, &vanilla)
    } else {
        Vec::new()
    };
    Ok(CachedInputs {
        entities,
        weapons,
        ammo,
        eligible,
        balanced,
        declared_divisions,
    })
}

fn select_standout(
    cards: &[DeckCard],
    entries: &[RuleEntry],
    entities: &[Entity],
    coalition: &str,
    config: &Config,
) -> Vec<EntityId> {
    let mut picks = unique(cards.iter().filter(|c| c.forced).map(|c| c.entity));
    picks.truncate(5);
    if picks.len() >= 5 {
        return picks;
    }
    let pool: Vec<EntityId> = if !cards.is_empty() {
        unique(cards.iter().map(|c| c.entity))
    } else {
        entries.iter().map(|r| r.entity).collect()
    };
    let mut ranked: Vec<EntityId> = pool
        .into_iter()
        .filter(|id| {
            !picks.contains(id)
                && entities[*id].kind != Kind::Building
                && !entities[*id].has_supply_module
        })
        .collect();
    ranked.sort_by(|a, b| {
        let ca = entities[*a].cost;
        let cb = entities[*b].cost;
        cb.total_cmp(&ca)
            .then_with(|| {
                config
                    .country_rank(&entities[*a], coalition)
                    .cmp(&config.country_rank(&entities[*b], coalition))
            })
            .then_with(|| name_cmp(&entities[*a].name, &entities[*b].name))
    });
    let mut used_cats: HashSet<&str> = picks.iter().map(|id| category(&entities[*id])).collect();
    for pass in 0..2 {
        for &id in &ranked {
            if picks.len() >= 5 {
                break;
            }
            if picks.contains(&id) {
                continue;
            }
            if pass == 0 && !used_cats.insert(category(&entities[id])) {
                continue;
            }
            picks.push(id);
        }
    }
    picks
}

fn signature(entries: &[RuleEntry]) -> u64 {
    let mut h = DefaultHasher::new();
    for e in entries {
        e.entity.hash(&mut h);
        e.transports.hash(&mut h);
        e.rule.max_pack_number.hash(&mut h);
        for v in std::iter::once(&e.rule.number_of_unit_in_pack).chain(&e.rule.multipliers) {
            (if *v == 0. { 0. } else { *v }).to_bits().hash(&mut h);
        }
    }
    h.finish()
}

struct Job {
    context: Arc<Context>,
    mode: Mode,
    cfg_name: String,
    order: f64,
    roster: Vec<EntityId>,
}

#[expect(clippy::too_many_arguments)]
fn plan_variants(
    pool: &[EntityId],
    entities: &[Entity],
    weapons: &Weapons,
    ammo: &Ammunition,
    balanced: &[Rule],
    transports: &[Vec<EntityId>],
    config: &Config,
    tag: &str,
    store: &mut Store,
    names: &mut Dictionary,
    packs: &mut IndexMap<String, Pack>,
) -> Result<Vec<Variant>> {
    let ctxs = contexts::build(entities, pool, tag, config)?;
    let mut sorted = pool.to_vec();
    sorted.sort_by(|a, b| name_cmp(&entities[*a].name, &entities[*b].name));
    let masks = config::EntityMasks::new(entities, config);

    let mut jobs = Vec::new();
    for (ci, c) in ctxs.into_iter().enumerate() {
        let c = Arc::new(c);
        let rank = match c.scope {
            Scope::Custom => 0,
            Scope::AllSide => 1,
            Scope::Side => 2,
            Scope::Country => 3,
        };
        let order = c
            .interface_order
            .unwrap_or(-40000. + rank as f64 * 10000. + ci as f64 * 8.);
        for (mi, &m) in config.modes_for(&c).iter().enumerate() {
            let cfg_name = format!(
                "{}_{}_{}",
                sanitize(tag),
                c.code,
                m.name().to_ascii_uppercase()
            );
            if !config.division_code_allowed(&cfg_name) {
                continue;
            }
            let roster: Vec<_> = sorted
                .iter()
                .copied()
                .filter(|&id| masks.includes(id, &entities[id], &c, m, false, config))
                .collect();
            if !contexts::viable(roster.iter().copied(), entities, config) {
                continue;
            }
            jobs.push(Job {
                context: c.clone(),
                mode: m,
                cfg_name,
                order: order + mi as f64,
                roster,
            });
        }
    }

    let profiles = premade::Profiles::new(entities, weapons, ammo, config);
    let mut limits = parallel::Limits::from_env();
    limits.memory_bytes /= 2;
    let prepared = parallel::map(
        &jobs,
        limits,
        |j| parallel::Cost {
            memory_bytes: j.roster.len().saturating_mul(8 << 10),
            work_bytes: j.roster.len().saturating_mul(64 << 10),
        },
        |j| -> Result<_> {
            let entries =
                contexts::entries(&j.roster, entities, j.mode, balanced, transports, config);
            let xp = config.mode_veterancy(j.mode);
            let buyable = entries
                .iter()
                .filter(|r| contexts::pack_profile(&r.rule, xp).is_some())
                .map(|r| r.entity);
            if !contexts::viable(buyable, entities, config) {
                return Ok((
                    Arc::<[RuleEntry]>::from(Vec::new()),
                    Vec::new(),
                    IndexMap::new(),
                ));
            }
            let mut local_packs = IndexMap::new();
            let cards = if config.premade_enabled(j.context.scope) {
                let mut deck_included = vec![false; entities.len()];
                for r in &entries {
                    if masks.includes(
                        r.entity,
                        &entities[r.entity],
                        &j.context,
                        j.mode,
                        true,
                        config,
                    ) {
                        deck_included[r.entity] = true;
                    }
                }
                // Check premade viability after pack buyability so unbuyable command
                // cards never cause an empty-command integrity failure.
                let buyable_premade = entries
                    .iter()
                    .filter(|r| {
                        deck_included[r.entity] && contexts::pack_profile(&r.rule, xp).is_some()
                    })
                    .map(|r| r.entity);
                if contexts::viable(buyable_premade, entities, config) {
                    premade::build(
                        &j.context,
                        j.mode,
                        &entries,
                        &deck_included,
                        &profiles,
                        &mut local_packs,
                        tag,
                    )?
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            Ok((Arc::<[RuleEntry]>::from(entries), cards, local_packs))
        },
    );

    let mut result: Vec<Variant> = Vec::new();
    let mut canonical: HashMap<u64, Vec<usize>> = HashMap::new();
    for (job, built) in jobs.into_iter().zip(prepared) {
        let (entries, cards, local_packs) = built?;
        if entries.is_empty() {
            continue;
        }
        for (k, v) in local_packs {
            packs.entry(k).or_insert(v);
        }
        let metadata = store.metadata(
            names,
            &job.cfg_name,
            &contexts::division_name(&job.context, job.mode, tag, config)?,
            &contexts::deck_name(&job.context, job.mode, tag, config)?,
        )?;
        let summary = store::summary_token(&metadata.division_name_token);
        names.upsert(
            &summary,
            &contexts::summary(&job.context, job.mode, tag, config)?,
        );
        let mut rule_name = format!("Descriptor_Deck_Division_{}_Rule", job.cfg_name);
        let hash = signature(&entries);
        let entries = if let Some(&id) = canonical.get(&hash).and_then(|ids| {
            ids.iter()
                .find(|&&i| result[i].entries.as_ref() == entries.as_ref())
        }) {
            rule_name = result[id].rule_name.clone();
            result[id].entries.clone()
        } else {
            canonical.entry(hash).or_default().push(result.len());
            entries
        };
        let standout = select_standout(&cards, &entries, entities, &job.context.coalition, config);
        result.push(Variant {
            descriptor: format!("Descriptor_Deck_Division_{}", job.cfg_name),
            rule_name,
            deck: format!("Descriptor_Deck_{}_Premade", job.cfg_name),
            emblem: contexts::emblem(&job.context, job.mode, tag, config)?,
            tags: contexts::tags(&job.context, tag),
            context: job.context,
            mode: job.mode,
            cfg_name: job.cfg_name,
            metadata,
            summary,
            order: job.order,
            standout,
            entries,
            cards,
        });
    }
    Ok(result)
}

pub fn generate(ctx: &mut Host) -> Result<Vec<GeneratedFile>> {
    let tag: String = ctx.value("modTag")?;
    let generation = ctx
        .variables
        .get("deckGeneration")
        .cloned()
        .ok_or_else(|| {
            ymb_sdk::failure(
                "deckGeneration settings are missing.",
                "Enable the deck-generation patch.",
            )
        })?;
    let primary = Config::parse(&generation, &tag)?;
    let horde = Config::parse(&config::horde_config(&generation, &primary, &tag), &tag)?;
    let configs = [primary, horde];
    let source_id = ctx.generator_id().to_owned();

    let paths: Vec<_> = INPUTS.iter().map(|(_, p)| *p).collect();
    let mut files = ctx.read_targets_with_hashes(&paths)?;
    let descriptors = crate::entities::optional_target(ctx, MISSILE_DESCRIPTORS)?;
    let cache_key = if ctx.cache_enabled() {
        let hashes: Vec<_> = INPUTS
            .iter()
            .filter(|(k, _)| !UNHASHED_INPUTS.contains(k))
            .map(|(k, p)| (*k, files[*p].1.as_str()))
            .chain(
                descriptors
                    .iter()
                    .map(|(_, h)| ("missile_descriptors", h.as_str())),
            )
            .collect();
        Some(ctx.cache_key(&(&ctx.variables, hashes))?)
    } else {
        None
    };
    let mut raw: HashMap<&str, String> = INPUTS
        .iter()
        .map(|(k, p)| (*k, files.remove(*p).map(|(t, _)| t).unwrap_or_default()))
        .collect();
    if let Some((text, _)) = descriptors {
        raw.insert("missile_descriptors", text);
    }

    let root: String = ctx.value("modRootName")?;
    let csv = format!("GameData/Localisation/{root}/UNITS.csv");
    let orig_names = ctx.read_target(&csv)?;
    ensure(
        orig_names.is_empty() || orig_names.contains(';'),
        "UNITS.csv is not a semicolon-separated dictionary.",
        "Ensure mod-level localisation seeding is enabled.",
    )?;
    let mut names = Dictionary::parse(&orig_names);

    let profile = configs[0].identity_profile.as_deref();
    let deck_dir = profile.map_or_else(|| "decks".into(), |p| format!("decks/compatibility/{p}"));
    let store_paths = STORES.map(|name| format!("{deck_dir}/{name}"));
    let store_originals = [
        ctx.read_optional_persistent_text(&store_paths[0])?,
        ctx.read_optional_persistent_text(&store_paths[1])?,
    ];
    let mut stores = store::load_pair(&store_originals)?;
    let mut registry = store::validate_stores(&stores)?;

    // Parse DeckSerializer once for both migration and serialization passes.
    let serializer_src = raw.remove("serializer").unwrap();
    ensure(
        !serializer_src.trim().is_empty(),
        "Deck input serializer is empty.",
        "Check the selected mods and update game files.",
    )?;
    let mut serializer_doc = render::SerializerDoc::parse(serializer_src, &OWNERS)?;
    let migrations = registry.migrate_v217301(&mut stores, serializer_doc.base_division_ids())?;
    let known_tokens: HashSet<String> = stores.iter().flat_map(Store::tokens).collect();
    let preexisting_tokens: HashSet<String> = names
        .tokens()
        .filter(|t| !known_tokens.contains(*t))
        .map(str::to_owned)
        .collect();

    // Always validate unhashed output files (`packs`, `decks`); cached inputs
    // were validated when parsed, and uncached inputs are validated during `parse_inputs`.
    for res in parallel::map(
        &["packs", "decks"],
        parallel::Limits::from_env(),
        |k| raw[k].len().saturating_mul(2),
        |k| validate_input(k, &raw[k]),
    ) {
        res?;
    }
    let cached = cache_key
        .as_deref()
        .map(|k| ctx.cache_read::<CachedInputs>(INPUT_CACHE, k))
        .transpose()?
        .flatten()
        .filter(|hit| hit.is_valid(&configs));
    let parsed = match cached {
        Some(hit) => hit,
        None => {
            let fresh = parse_inputs(&mut raw, &configs)?;
            fresh.validate_links()?;
            if let Some(k) = &cache_key {
                let _ = ctx.cache_write(INPUT_CACHE, k, &fresh);
            }
            fresh
        }
    };
    raw.retain(|k, _| OUTPUT_KEYS.contains(k));

    let CachedInputs {
        entities,
        weapons,
        ammo,
        eligible,
        balanced,
        declared_divisions,
    } = parsed;
    let mut declared: HashSet<String> = declared_divisions.into_iter().collect();
    let transports = contexts::legal_transports(&entities);
    let mut required = HashSet::new();
    let mut rule_passes = Vec::with_capacity(2);
    let mut all_divisions = Vec::new();
    let mut total_divisions = 0usize;
    let points_categories = eligible
        .iter()
        .filter_map(|id| entities[*id].factory_type.as_deref())
        .collect::<HashSet<_>>()
        .len()
        .max(CATEGORIES.len());

    for (pass, config) in configs.iter().enumerate() {
        store::reserve(&mut stores);
        let mut packs = IndexMap::new();
        let divisions = plan_variants(
            &eligible,
            &entities,
            &weapons,
            &ammo,
            if config.needs_balanced() {
                &balanced
            } else {
                &[]
            },
            &transports,
            config,
            &tag,
            &mut stores[pass],
            &mut names,
            &mut packs,
        )?;
        render::integrity(&divisions, &packs, &entities, config)?;
        total_divisions += divisions.len();

        for d in &divisions {
            required.extend([
                d.metadata.division_name_token.clone(),
                d.metadata.deck_name_token.clone(),
                d.summary.clone(),
            ]);
        }
        // Every transport comes from its division's roster, and integrity
        // verifies that each pack uses a rule and one of its allowed transports.
        let unit_names = unique(
            divisions
                .iter()
                .flat_map(|d| d.entries.iter().map(|r| r.entity)),
        )
        .into_iter()
        .map(|id| entities[id].name.clone())
        .collect();
        let points = config.slots * points_categories;
        let owner = OWNERS[pass];
        rule_passes.push(render::RulesPass::new(owner, &divisions));
        let div_out = render::divisions(
            &raw["divisions"],
            &divisions,
            points,
            &entities,
            &tag,
            owner,
            &source_id,
            &mut declared,
        )?;
        raw.insert("divisions", div_out);
        serializer_doc.plan_pass(
            &divisions,
            unit_names,
            owner,
            &mut stores[pass].serializer,
            &mut registry,
        )?;
        let pack_out = render::packs(
            &raw["packs"],
            &packs.values().collect::<Vec<_>>(),
            &entities,
            owner,
            &source_id,
        )?;
        raw.insert("packs", pack_out);
        let deck_out = render::decks(&raw["decks"], &divisions, owner, &source_id)?;
        raw.insert("decks", deck_out);
        if configs[0].export_manifest {
            all_divisions.extend(divisions);
        }
    }
    let (ser_out, manifest_ids) = serializer_doc.finish(&source_id)?;
    raw.insert("serializer", ser_out);

    ensure(
        total_divisions > 0 || configs[0].allow_empty_generation,
        "Deck generation produced no divisions.",
        "Enable a viable country, coalition, horde, or custom division (or set allowEmptyGeneration: true).",
    )?;
    store::reserve(&mut stores);
    let rendered_names = names.render();
    store::validate_names(
        &rendered_names,
        &stores,
        Some(&required),
        Some(&preexisting_tokens),
    )?;
    if !migrations.is_empty() {
        ctx.warning(format!(
            "WARNO v217301 uses saved division IDs. YSM reassigned {}. Old deck codes for these divisions may need to be recreated.",
            migrations.join(", ")
        ))?;
    }
    for ((p, s), orig) in store_paths.iter().zip(&stores).zip(&store_originals) {
        let rendered = s.render()?;
        if orig.as_ref() != Some(&rendered) {
            ctx.write_persistent_text(p, &rendered)?;
        }
    }

    let mut outputs = Vec::new();
    for key in OUTPUT_KEYS {
        let path = INPUTS.iter().find(|(k, _)| *k == key).unwrap().1;
        if key == "rules" {
            let rules_src = raw.remove(key).unwrap();
            let mut out = ctx.output_stream(path, ContentKind::Text, |w| {
                render::rules_stream(w, &rules_src, &rule_passes, &entities, &source_id)
            })?;
            out.generated_block_owners = vec![source_id.clone()];
            outputs.push(out);
        } else {
            outputs.push(ctx.output_generated(path, raw.remove(key).unwrap())?);
        }
    }
    if configs[0].export_manifest {
        let manifest =
            render::render_manifest(profile, &all_divisions, &manifest_ids, &outputs, &INPUTS)?;
        ctx.write_persistent_text(&format!("{deck_dir}/division-manifest.json"), &manifest)?;
    }
    outputs.push(ctx.output_text(&csv, rendered_names)?);
    Ok(outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roster_viability_stops_after_both_requirements_are_met() {
        let config = Config::parse(
            &serde_json::json!({
                "deckSlotCount": 8, "unlimitedPackUnitCount": 99,
                "minimumContextUnitCount": 2, "requireCommandUnitInContext": true
            }),
            "TEST",
        )
        .unwrap();
        let mut entities = vec![Entity::default(); 4];
        entities[2].is_command_unit = true;
        assert!(!contexts::viable([2].into_iter(), &entities, &config));
        assert!(!contexts::viable(0..2, &entities, &config));
        let mut pool = 0..4;
        assert!(contexts::viable(&mut pool, &entities, &config));
        assert_eq!(pool.next(), Some(3));
    }

    #[test]
    fn division_rules_only_reference_transports_with_their_own_roster_entry() {
        let config = Config::parse(
            &serde_json::json!({"deckSlotCount": 8, "unlimitedPackUnitCount": 99}),
            "TEST",
        )
        .unwrap();
        let entities = vec![Entity::default(); 5];
        let mut legal = vec![Vec::new(); entities.len()];
        legal[1] = vec![4, 2, 3, 0];
        let entries =
            contexts::entries(&[1, 3, 4], &entities, Mode::Unlimited, &[], &legal, &config);
        assert_eq!(entries[0].transports, [4, 3]);
        assert!(
            entries[0]
                .transports
                .iter()
                .all(|id| entries.iter().any(|r| r.entity == *id))
        );
    }

    #[test]
    fn generated_cards_preserve_command_and_follow_their_named_rule_and_pack() {
        let config = Config::parse(
            &serde_json::json!({
                "deckSlotCount": 8, "deckMaxCategoryCards": 2, "unlimitedPackUnitCount": 99,
                "modes": ["Unlimited"], "contextGeneration": {"coalitions": false, "allSides": false},
                "requireCommandUnitInContext": true
            }),
            "TEST",
        ).unwrap();
        let entities: Vec<_> = (0..5)
            .map(|i| Entity {
                name: format!("Descriptor_Unit_Sample_{i}"),
                factory_type: Some("Infantry".into()),
                country: Some("A".into()),
                coalition: Some("NATO".into()),
                is_command_unit: i == 0,
                cost: (i + 1) as f64,
                ..Entity::default()
            })
            .collect();
        let mut packs = IndexMap::new();
        let divisions = plan_variants(
            &[0, 1, 2, 3, 4],
            &entities,
            &Weapons::new(),
            &Ammunition::new(),
            &[],
            &contexts::legal_transports(&entities),
            &config,
            "TEST",
            &mut Store::default(),
            &mut Dictionary::parse(""),
            &mut packs,
        )
        .unwrap();
        assert_eq!(divisions.len(), 1);
        let cards = &divisions[0].cards;
        assert_eq!(cards.len(), 2);
        assert!(cards.iter().any(|card| card.entity == 0));
        render::integrity(&divisions, &packs, &entities, &config).unwrap();
        let mut conflicting = [divisions[0].clone(), divisions[0].clone()];
        Arc::make_mut(&mut conflicting[1].entries)[0]
            .rule
            .max_pack_number += 1;
        assert!(render::integrity(&conflicting, &packs, &entities, &config).is_err());
        packs[&cards[0].pack].number += 1;
        assert!(render::integrity(&divisions, &packs, &entities, &config).is_err());
        packs.shift_remove(&cards[0].pack);
        assert!(render::integrity(&divisions, &packs, &entities, &config).is_err());
        assert!(
            contexts::pack_profile(
                &Rule {
                    max_pack_number: 0,
                    ..Rule::fallback()
                },
                1
            )
            .is_none()
        );
    }

    #[test]
    fn unbuyable_premade_command_skips_premade_instead_of_failing_integrity() {
        let config = Config::parse(
            &serde_json::json!({
                "deckSlotCount": 8,
                "unlimitedPackUnitCount": 99,
                "modes": ["Balanced"],
                "contextGeneration": {"coalitions": false, "allSides": false},
                "deckIgnoredUnitPatterns": ["^Descriptor_Unit_Cmd_DivOnly$"],
                "requireCommandUnitInContext": true,
                "minimumContextUnitCount": 2
            }),
            "TEST",
        )
        .unwrap();
        let make = |name: &str, is_cmd: bool| Entity {
            name: name.into(),
            factory_type: Some("Infantry".into()),
            country: Some("A".into()),
            coalition: Some("NATO".into()),
            is_command_unit: is_cmd,
            cost: 50.,
            ..Entity::default()
        };
        let entities = vec![
            make("Descriptor_Unit_Cmd_DivOnly", true),
            make("Descriptor_Unit_Cmd_Unbuyable", true),
            make("Descriptor_Unit_Rifle_1", false),
            make("Descriptor_Unit_Rifle_2", false),
        ];
        let balanced = vec![
            Rule {
                unit_name: entities[0].name.clone(),
                ..Rule::fallback()
            },
            Rule {
                unit_name: entities[1].name.clone(),
                max_pack_number: 4,
                number_of_unit_in_pack: 4.,
                multipliers: vec![0., 0., 0., 0.],
            },
            Rule {
                unit_name: entities[2].name.clone(),
                ..Rule::fallback()
            },
            Rule {
                unit_name: entities[3].name.clone(),
                ..Rule::fallback()
            },
        ];
        let mut packs = IndexMap::new();
        let divisions = plan_variants(
            &[0, 1, 2, 3],
            &entities,
            &Weapons::new(),
            &Ammunition::new(),
            &balanced,
            &contexts::legal_transports(&entities),
            &config,
            "TEST",
            &mut Store::default(),
            &mut Dictionary::parse(""),
            &mut packs,
        )
        .unwrap();
        assert_eq!(divisions.len(), 1);
        assert!(divisions[0].cards.is_empty());
        render::integrity(&divisions, &packs, &entities, &config).unwrap();
    }

    #[test]
    fn cache_rejects_missing_balanced_rules_and_invalid_entity_indices() {
        let settings = serde_json::json!({"deckSlotCount": 8, "unlimitedPackUnitCount": 99});
        let primary = Config::parse(&settings, "YSM").unwrap();
        let horde =
            Config::parse(&config::horde_config(&settings, &primary, "YSM"), "YSM").unwrap();
        let configs = [primary, horde];
        let mut hit = CachedInputs {
            entities: vec![Entity::default()],
            weapons: Weapons::new(),
            ammo: Ammunition::new(),
            eligible: vec![0],
            balanced: Vec::new(),
            declared_divisions: Vec::new(),
        };
        assert!(!hit.is_valid(&configs));
        hit.balanced.push(Rule::fallback());
        assert!(hit.is_valid(&configs));
        hit.eligible.push(0);
        assert!(!hit.is_valid(&configs));
        hit.eligible = vec![1];
        assert!(!hit.is_valid(&configs));
        hit.eligible = vec![0];
        hit.entities[0].weapon_descriptor_names.push("Link".into());
        assert!(!hit.is_valid(&configs));
        hit.weapons.insert(
            "Link".into(),
            Weapon {
                mounted_weapons: vec![Mount {
                    ammunition_name: "Target".into(),
                    ..Mount::default()
                }],
                ..Weapon::default()
            },
        );
        assert!(!hit.is_valid(&configs));
        hit.ammo.insert("Target".into(), Ammo::default());
        assert!(hit.is_valid(&configs));
    }

    #[test]
    fn descriptor_clusters_may_be_empty_but_must_be_well_formed() {
        for key in ["ammunition", "missiles", "missile_descriptors"] {
            assert!(validate_input(key, "").is_ok());
            assert!(validate_input(key, "Object is T(").is_err());
        }
    }
}
