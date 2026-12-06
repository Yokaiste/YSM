use super::{
    analysis, config::Config, contexts, data::*, engine, parse, premade, render, rules, serializer,
    store,
};
use crate::localisation::Localisation;
use std::{collections::HashMap, sync::Arc};
use ymb_sdk::{Context as Host, Result, TestResult, ensure, ndf};
fn fixture() -> Result<(Vec<Entity>, Vec<RuleEntry>, Config, Context)> {
    let config = Config::parse(
        &serde_json::json!({"deckSlotCount":3,"unlimitedPackUnitCount":10}),
        "TEST",
    )?;
    let mut entities = Vec::new();
    for (name, role, cost, health, speed) in [
        ("Command", "command", 70., 10., 30.),
        ("Infantry", "infantry", 30., 20., 20.),
        ("Carrier", "transport", 20., 5., 55.),
    ] {
        entities.push(Entity {
            name: format!("Descriptor_Unit_{name}"),
            country: Some("US".into()),
            coalition: Some("NATO".into()),
            factory_type: Some("Infantry".into()),
            unit_role: Some(role.into()),
            cost,
            max_physical_damages: Some(health),
            max_speed_kmph: Some(speed),
            ..Entity::default()
        });
    }
    entities[1].tags = vec!["infantry".into()];
    entities[1].is_transportable = true;
    entities[1].pathfind_type = Some("Infantry".into());
    entities[2].transportable_tags = vec!["infantry".into()];
    entities[2].pathfind_type = Some("Wheels".into());
    entities[2].is_sellable = true;
    let entries = (0..3)
        .map(|id| RuleEntry {
            entity: id,
            rule: Rule {
                unit_name: entities[id].name.clone(),
                max_pack_number: 3,
                ..Rule::fallback()
            },
            transports: if id == 1 { vec![2] } else { Vec::new() },
        })
        .collect();
    let context = Context {
        code: "ALL_BLUE".into(),
        scope: Scope::AllSide,
        coalition: "NATO".into(),
        country_id: "TEST".into(),
        name_label: None,
        division_name: None,
        deck_name: None,
        description: None,
        interface_order: None,
        tags: Vec::new(),
        allowed_modes: Vec::new(),
        emblem_texture: None,
        filter: Filter::All,
    };
    Ok((entities, entries, config, context))
}
fn roster_check() -> Result<()> {
    let (entities, _, config, mut context) = fixture()?;
    ensure(
        contexts::viable(&[0, 1, 2], &entities, &config)
            && !contexts::viable(&[1, 2], &entities, &config),
        "Roster viability changed.",
        "Keep minimum size and command requirements independent.",
    )?;
    context.scope = Scope::Country;
    context.country_id = "US".into();
    context.filter = Filter::Country("US".into());
    let mut raw = serde_json::json!({"deckSlotCount":3,"unlimitedPackUnitCount":10,"divisionIgnoredCountryIds":["US"],"deckForcedUnitPatterns":{"countryUnlimited":["^Descriptor_Unit_Infantry$"]}});
    let config = Config::parse(&raw, "TEST")?;
    ensure(
        config.includes(&entities[1], &context, Mode::Unlimited, false)
            && config.includes(&entities[1], &context, Mode::Unlimited, true)
            && !config.includes(&entities[0], &context, Mode::Unlimited, false),
        "Forced inclusion no longer overrides exclusions.",
        "Apply force rules to both the division and its premade.",
    )?;
    raw["deckForcedUnitPatterns"] =
        serde_json::json!({"default":["Infantry"],"countryUnlimited":[]});
    let config = Config::parse(&raw, "TEST")?;
    ensure(
        !config.forced(&entities[1], &context, Mode::Unlimited),
        "An empty variant override did not clear default force patterns.",
        "Replace pattern lists rather than merging them.",
    )?;
    let source = "Ignored is TEntityDescriptor(MotherCountry = 'X') // skip\nKept is TEntityDescriptor(MotherCountry = 'X') // keep\n// below\nOmitted is TEntityDescriptor(MotherCountry = 'X')\n// keep\nForced is TEntityDescriptor(MotherCountry = 'X')";
    let parsed = parse::entities(
        source,
        Kind::Unit,
        &["skip".into(), "below".into(), "keep".into()],
    )?;
    ensure(
        parsed.iter().map(|e| e.name.as_str()).collect::<Vec<_>>() == ["Kept", "Forced"],
        "Entity comment directives changed.",
        "Keep explicit force markers above file-wide exclusion.",
    )?;
    Ok(())
}
fn scoring_check() -> Result<()> {
    let (entities, _, _, _) = fixture()?;
    let mut e = entities[1].clone();
    e.weapon_descriptor_names = vec!["Manager".into()];
    let ammo = HashMap::from([(
        "Shot".into(),
        Ammo {
            name: "Shot".into(),
            physical_damages: Some(2.),
            maximum_range_gru: Some(1500.),
            accuracy_stationary: Some(50.),
            shots_count_per_salvo: Some(2.),
            ..Ammo::default()
        },
    )]);
    let mount = Mount {
        ammunition_name: "Shot".into(),
        weapon_count: 1.,
        ..Mount::default()
    };
    let mut weapons = HashMap::from([(
        "Manager".into(),
        Weapon {
            name: "Manager".into(),
            salves: vec![4., 4.],
            mounted_weapons: vec![mount.clone()],
            ammunition_names: vec!["Shot".into()],
        },
    )]);
    let (single, _) = super::weapons::analyze(&e, &weapons, &ammo);
    weapons
        .get_mut("Manager")
        .unwrap()
        .mounted_weapons
        .push(mount);
    let (shared, _) = super::weapons::analyze(&e, &weapons, &ammo);
    weapons.get_mut("Manager").unwrap().mounted_weapons[1].ammo_box_index = 1;
    let (independent, _) = super::weapons::analyze(&e, &weapons, &ammo);
    use super::metrics::M;
    ensure(
        single[M::AntiGround] > 0.
            && single == shared
            && independent[M::AntiGround] > single[M::AntiGround]
            && single[M::AntiArmor] == 0.,
        "Shared ammunition boxes or combat scoring changed.",
        "Count alternate ammunition as one box and independent boxes separately.",
    )?;
    ensure(
        pack_count(5., 0.699999988) == 4,
        "Float32 availability rounding changed.",
        "Round the product to four decimals before rounding a pack count.",
    )?;
    Ok(())
}
fn deck_check() -> Result<()> {
    let (entities, entries, config, context) = fixture()?;
    let weapons = Weapons::new();
    let ammo = Ammunition::new();
    let factory = analysis::Factory::new(&entities, &weapons, &ammo);
    let mut packs = indexmap::IndexMap::new();
    let cards = premade::build(
        &context,
        Mode::Unlimited,
        &entries,
        &factory,
        &mut packs,
        "TEST",
        &config,
    )?;
    ensure(
        cards.len() <= config.slots && cards.iter().any(|c| command(&entities[c.entity])),
        "Synthetic deck lost its command card or exceeded capacity.",
        "Preserve card coverage while trimming.",
    )?;
    for c in &cards {
        let p = &packs[&c.pack];
        ensure(
            p.unit == c.entity
                && p.transport == c.transport
                && p.number == entries[c.entity].rule.count(p.xp),
            "Synthetic card and pack disagree.",
            "Keep availability and pack rendering aligned.",
        )?;
    }
    ensure(
        rules::pack_profile(
            &Rule {
                max_pack_number: 0,
                ..Rule::fallback()
            },
            1,
        )
        .is_none(),
        "A zero-card rule remained buyable.",
        "Keep unavailable units out of premade decks.",
    )?;
    Ok(())
}
fn render_check() -> Result<()> {
    let (entities, entries, config, context) = fixture()?;
    let weapons = Weapons::new();
    let ammo = Ammunition::new();
    let factory = analysis::Factory::new(&entities, &weapons, &ammo);
    let mut packs = indexmap::IndexMap::new();
    let cards = premade::build(
        &context,
        Mode::Unlimited,
        &entries,
        &factory,
        &mut packs,
        "TEST",
        &config,
    )?;
    let used: std::collections::HashSet<_> = cards.iter().map(|c| c.pack.as_str()).collect();
    packs.retain(|name, _| used.contains(name.as_str()));
    let mut saved = store::Store::parse("")?;
    let mut names = Localisation::parse("");
    let metadata = saved.metadata(
        &mut names,
        "TEST_ALL_BLUE_UNLIMITED",
        "Fixture division",
        "Fixture deck",
    )?;
    let d = Variant {
        context: Arc::new(context),
        mode: Mode::Unlimited,
        descriptor: "Descriptor_Deck_Division_TEST_ALL_BLUE_UNLIMITED".into(),
        rule_name: "Descriptor_Deck_Division_TEST_ALL_BLUE_UNLIMITED_Rule".into(),
        deck: "Descriptor_Deck_TEST_ALL_BLUE_UNLIMITED_Premade".into(),
        cfg_name: "TEST_ALL_BLUE_UNLIMITED".into(),
        emblem: "TextureTEST_Division_NATO".into(),
        summary: store::summary_token(&metadata.division_name_token),
        metadata,
        order: -8000.,
        tags: vec!["DEFAULT".into(), "TEST".into()],
        standout: Vec::new(),
        entries: Arc::from(entries),
        cards: cards.into_iter().map(DeckCard::from).collect(),
    };
    let divisions = [d];
    engine::integrity(&divisions, &packs, &entities, &config)?;
    let mut shared = [divisions[0].clone(), divisions[0].clone()];
    engine::integrity(&shared, &packs, &entities, &config)?;
    shared[1].entries = Arc::from(shared[1].entries.to_vec());
    engine::integrity(&shared, &packs, &entities, &config)?;
    let mut changed = shared[1].entries.to_vec();
    changed[0].rule.max_pack_number += 1;
    shared[1].entries = Arc::from(changed);
    ensure(
        engine::integrity(&shared, &packs, &entities, &config).is_err(),
        "Divisions with the same rule name accepted different rules.",
        "Compare shared and independently allocated rule lists.",
    )?;
    let plan = super::cache::Plan::capture(&divisions, &packs);
    let bytes = serde_json::to_vec(&plan)
        .map_err(|e| ymb_sdk::failure(e.to_string(), "Keep deck plans serializable."))?;
    let decoded: super::cache::Plan = serde_json::from_slice(&bytes)
        .map_err(|e| ymb_sdk::failure(e.to_string(), "Keep deck plans readable."))?;
    ensure(
        decoded.valid(
            entities.len(),
            &[(*divisions[0].context).clone()],
            "TEST",
            &config,
        ),
        "Cached plan has invalid references.",
        "Check the plan before restoring it.",
    )?;
    let (restored, _) = decoded.restore();
    ensure(
        restored[&divisions[0].cfg_name].0.as_ref() == divisions[0].entries.as_ref(),
        "Cached rules changed during round trip.",
        "Keep card selection independent from persistent identities.",
    )?;
    let encoded = String::from_utf8(bytes).unwrap();
    ensure(
        !encoded.contains("guid") && !encoded.contains("division_name_token"),
        "A cached plan contains persistent identities.",
        "Allocate identities from the current stores on every build.",
    )?;

    let owner = "fixture.deck";
    let source = "fixture.deck.generator";
    let division_text = render::divisions("", &divisions, 27, &entities, "TEST", owner, source)?;
    assert_eq!(
        division_text,
        render::divisions(
            &division_text,
            &divisions,
            27,
            &entities,
            "TEST",
            owner,
            source
        )?
    );
    let unowned = &division_text[ndf::scan(&division_text)?[0].span.clone()];
    assert!(render::divisions(unowned, &divisions, 27, &entities, "TEST", owner, source).is_err());
    let rules_text = render::rules("", &divisions, &entities, owner, source)?;
    ensure(
        rules_text == render::rules(&rules_text, &divisions, &entities, owner, source)?,
        "Division rules rendering is not idempotent.",
        "Preserve generated division rules across rebuilds.",
    )?;
    for text in [
        rules_text,
        division_text,
        render::packs(
            "",
            &packs.values().collect::<Vec<_>>(),
            &entities,
            owner,
            source,
        )?,
        render::decks("", &divisions, owner, source)?,
    ] {
        ndf::validate(&text)?;
    }
    let base = "unnamed TDeckSerializerEntries(DivisionIds = MAP [(Vanilla, 7)] UnitIds = MAP [($/GFX/Unit/Descriptor_Unit_Command, 9)])";
    let units = entities.iter().map(|e| e.name.clone()).collect::<Vec<_>>();
    let first = serializer::render(
        base,
        &divisions,
        units.clone(),
        owner,
        source,
        &mut saved.serializer,
        &mut serializer::Registry::default(),
    )?;
    let serialized = saved.render()?;
    let second = serializer::render(
        &first,
        &divisions,
        units,
        owner,
        source,
        &mut saved.serializer,
        &mut serializer::Registry::default(),
    )?;
    ensure(
        first == second && serialized == saved.render()?,
        "Serializer rendering is not idempotent.",
        "Keep ids and unrelated map entries unchanged across builds.",
    )?;
    ndf::validate(&second)?;
    ensure(
        !saved
            .serializer
            .unit_ids
            .contains_key("Descriptor_Unit_Command")
            && second.contains("(Vanilla, 7)"),
        "Serializer claimed an existing descriptor or removed another entry.",
        "Preserve base entries.",
    )?;
    Ok(())
}
pub fn roster(_: &mut Host) -> Result<Vec<TestResult>> {
    roster_check()?;
    Ok(vec![TestResult::passed(
        "Roster forces, filters, viability and descriptor directives",
    )])
}
pub fn scoring(_: &mut Host) -> Result<Vec<TestResult>> {
    scoring_check()?;
    Ok(vec![TestResult::passed(
        "Weapon metrics, shared magazines and float32 pack counts",
    )])
}
pub fn decks(_: &mut Host) -> Result<Vec<TestResult>> {
    deck_check()?;
    Ok(vec![TestResult::passed(
        "Premade capacity, command coverage and pack integrity",
    )])
}
pub fn render(_: &mut Host) -> Result<Vec<TestResult>> {
    render_check()?;
    Ok(vec![TestResult::passed(
        "NDF rendering, serializer preservation and idempotence",
    )])
}
#[test]
fn roster_policy() {
    roster_check().unwrap();
}
#[test]
fn weapon_scoring() {
    scoring_check().unwrap();
}
#[test]
fn deck_composition() {
    deck_check().unwrap();
}
#[test]
fn deck_rendering() {
    render_check().unwrap();
}

#[test]
fn coalition_codes_sanitize_and_horde_only_configs_build_contexts() {
    let (mut entities, _, _, _) = fixture().unwrap();
    entities[0].coalition = Some("Red-Front!".into());
    entities[1].coalition = Some("Red-Front!".into());
    entities[2].coalition = Some("Red-Front!".into());
    let cfg = Config::parse(
        &serde_json::json!({
            "deckSlotCount": 3,
            "unlimitedPackUnitCount": 10,
            "contextGeneration": { "countries": false, "coalitions": true, "allSides": false }
        }),
        "TEST",
    )
    .unwrap();
    let built = contexts::build(&entities, &[0, 1, 2], "TEST", &cfg).unwrap();
    assert_eq!(built.len(), 1);
    assert_eq!(built[0].code, "SIDE_Red_Front");

    let horde_raw = serde_json::json!({
        "deckSlotCount": 3,
        "unlimitedPackUnitCount": 10,
        "contextGeneration": { "countries": false, "coalitions": false, "allSides": false }
    });
    let horde_primary = Config::parse(&horde_raw, "TEST").unwrap();
    let horde_cfg = Config::parse(
        &crate::zombies::deck_config(&horde_raw, &horde_primary, "TEST"),
        "TEST",
    )
    .unwrap();
    assert!(!horde_cfg.needs_balanced());
    entities[0].name = "Descriptor_Unit_YZ_Swarm".into();
    let horde = contexts::build(&entities, &[0], "TEST", &horde_cfg).unwrap();
    assert_eq!(horde.len(), 2);
}

#[test]
fn offmap_panel_grid_handles_non_multiple_of_three_plane_caps() {
    let expr = serde_json::json!({
        "rows": "${planeCap % 3 == 0 ? planeCap / 3 : (planeCap + 3 - planeCap % 3) / 3}",
        "grid": "${len(cartesian(planeCap % 3 == 0 ? planeCap / 3 : (planeCap + 3 - planeCap % 3) / 3, 3, '{left}:{right}'))}"
    });
    for (cap, expected_rows) in [(1, 1), (3, 1), (50, 17), (100, 34), (297, 99)] {
        let resolved =
            ymb_sdk::core::templates::resolve(&expr, &serde_json::json!({ "planeCap": cap }))
                .unwrap();
        assert_eq!(resolved["rows"], expected_rows);
        assert_eq!(resolved["grid"], expected_rows * 3);
    }
}

#[test]
fn flexible_context_controls_filter_cleanly_and_never_emit_empty_decks() {
    let (mut entities, _, _, _) = fixture().unwrap();
    // Add a PACT trio so we have both NATO (US) and PACT (SOV) contexts.
    for (name, role, cost) in [
        ("SovCmd", "command", 75.),
        ("SovInf", "infantry", 35.),
        ("SovCarrier", "transport", 20.),
    ] {
        entities.push(Entity {
            name: format!("Descriptor_Unit_{name}"),
            country: Some("SOV".into()),
            coalition: Some("PACT".into()),
            factory_type: Some("Infantry".into()),
            unit_role: Some(role.into()),
            cost,
            max_physical_damages: Some(12.),
            max_speed_kmph: Some(40.),
            ..Entity::default()
        });
    }
    let pool: Vec<usize> = (0..entities.len()).collect();

    // 1. Coalition + country allowlists and ignored division codes.
    let cfg = Config::parse(
        &serde_json::json!({
            "deckSlotCount": 3,
            "unlimitedPackUnitCount": 10,
            "contextGeneration": {
                "countries": true,
                "coalitions": true,
                "allSides": true,
                "horde": false,
                "premadeDecks": { "countries": false, "coalitions": true, "allSides": true }
            },
            "includedCoalitions": ["NATO"],
            "ignoredDivisionCodes": ["^ALL_BLUE$"]
        }),
        "TEST",
    )
    .unwrap();
    let built = contexts::build(&entities, &pool, "TEST", &cfg).unwrap();
    let codes: Vec<_> = built.iter().map(|c| c.code.as_str()).collect();
    assert_eq!(codes, ["COUNTRY_US", "SIDE_NATO"]);
    assert!(!cfg.premade_enabled(Scope::Country));
    assert!(cfg.premade_enabled(Scope::Side));

    // 2. Horde toggle disables zombie custom divisions completely.
    let horde_off_raw = serde_json::json!({
        "deckSlotCount": 3,
        "unlimitedPackUnitCount": 10,
        "contextGeneration": { "horde": false }
    });
    let horde_off_primary = Config::parse(&horde_off_raw, "TEST").unwrap();
    let horde_off = Config::parse(
        &crate::zombies::deck_config(&horde_off_raw, &horde_off_primary, "TEST"),
        "TEST",
    )
    .unwrap();
    assert!(
        contexts::build(&entities, &pool, "TEST", &horde_off)
            .unwrap()
            .is_empty()
    );

    // 3. Empty premade cards never emit an empty TDeckDescriptor block.
    let (_, entries, config, context) = fixture().unwrap();
    let mut saved = store::Store::parse("").unwrap();
    let mut names = Localisation::parse("");
    let metadata = saved
        .metadata(&mut names, "TEST_NO_PREMADE", "Div", "Deck")
        .unwrap();
    let empty_premade = Variant {
        context: Arc::new(context),
        mode: Mode::Unlimited,
        descriptor: "Descriptor_Deck_Division_TEST_NO_PREMADE".into(),
        rule_name: "Descriptor_Deck_Division_TEST_NO_PREMADE_Rule".into(),
        deck: "Descriptor_Deck_TEST_NO_PREMADE_Premade".into(),
        cfg_name: "TEST_NO_PREMADE".into(),
        emblem: "TextureTEST_Division_NATO".into(),
        summary: store::summary_token(&metadata.division_name_token),
        metadata,
        order: -1000.,
        tags: vec!["DEFAULT".into()],
        standout: Vec::new(),
        entries: Arc::from(entries),
        cards: Vec::new(),
    };
    let rendered_decks =
        render::decks("", std::slice::from_ref(&empty_premade), "owner", "source").unwrap();
    assert!(!rendered_decks.contains("TDeckDescriptor"));
    assert!(
        engine::integrity(
            &[empty_premade],
            &indexmap::IndexMap::new(),
            &entities,
            &config
        )
        .is_ok()
    );
}

#[test]
fn command_detection_transports_and_he_anti_armor_physics() {
    // 1. Command detection recognizes command module/tags without false-matching HQ_7 SAMs.
    let sam = Entity {
        name: "Descriptor_Unit_HQ_7_SAM_CN".into(),
        unit_role: Some("AA".into()),
        ..Entity::default()
    };
    assert!(!command(&sam));
    let cmd_mod = Entity {
        name: "Descriptor_Unit_Generic_Unit".into(),
        is_command_unit: true,
        ..Entity::default()
    };
    assert!(command(&cmd_mod));
    let cmd_fr = Entity {
        name: "Descriptor_Unit_VAB_PC_FR".into(),
        tags: vec!["Commandant".into()],
        ..Entity::default()
    };
    assert!(command(&cmd_fr));

    // 2. Pure HE howitzer with tiny armor chip multiplier must NOT register as anti-armor.
    let howitzer = Entity {
        name: "Descriptor_Unit_Howz_Test".into(),
        factory_type: Some("Art".into()),
        weapon_descriptor_names: vec!["W_Howz".into()],
        ..Entity::default()
    };
    let ammo = HashMap::from([(
        "Ammo_Howz".into(),
        Ammo {
            name: "Ammo_Howz".into(),
            damage_family: Some("howz".into()),
            projectile_type: Some("Artillerie".into()),
            physical_damages: Some(6.),
            maximum_range_gru: Some(20000.),
            can_shoot_on_position: Some(true),
            damage_multipliers: Some(Damage {
                ground: 1.0,
                armor: 0.08,
                helo: 0.0,
                plane: 0.0,
            }),
            armor_penetration: Some(0.),
            ..Ammo::default()
        },
    )]);
    let weapons = HashMap::from([(
        "W_Howz".into(),
        Weapon {
            name: "W_Howz".into(),
            salves: vec![20.],
            mounted_weapons: vec![Mount {
                ammunition_name: "Ammo_Howz".into(),
                weapon_count: 1.,
                ..Mount::default()
            }],
            ammunition_names: vec!["Ammo_Howz".into()],
        },
    )]);
    let (stats, _) = super::weapons::analyze(&howitzer, &weapons, &ammo);
    assert!(stats[super::metrics::M::Indirect] > 0.);
    assert_eq!(stats[super::metrics::M::AntiArmor], 0.);

    // 3. Self-propelled `_canBeAirlifted` vehicles deploy on their own wheels, not forced into a heli.
    let jeep = Entity {
        name: "Descriptor_Unit_M151_CMD_US".into(),
        country: Some("US".into()),
        coalition: Some("NATO".into()),
        factory_type: Some("Logistic".into()),
        is_transportable: true,
        max_speed_kmph: Some(80.),
        specialties: vec!["_canBeAirlifted".into()],
        cost: 50.,
        ..Entity::default()
    };
    let heli = Entity {
        name: "Descriptor_Unit_CH54B_US".into(),
        country: Some("US".into()),
        coalition: Some("NATO".into()),
        factory_type: Some("Helis".into()),
        spawn_type: Some("Helicopter".into()),
        cost: 70.,
        ..Entity::default()
    };
    let pair = vec![jeep, heli];
    let entry = RuleEntry {
        entity: 0,
        rule: Rule::fallback(),
        transports: vec![1],
    };
    let cfg = Config::parse(
        &serde_json::json!({"deckSlotCount": 3, "unlimitedPackUnitCount": 10}),
        "TEST",
    )
    .unwrap();
    let picks = super::transport::selected(
        &entry,
        super::cards::SelectionKind::TypeBest,
        &pair,
        &HashMap::new(),
        &cfg,
    );
    assert_eq!(picks, vec![None]);

    // 4. Custom overhaul-mod specialties and categories are discovered dynamically without
    //    hardcoded vanilla names and are preserved distinct from generic peers.
    let mut custom_entities = Vec::new();
    for i in 0..5 {
        let mut e = Entity {
            name: format!("Descriptor_Unit_Orbital_{i}"),
            country: Some("MOD".into()),
            coalition: Some("CUSTOM".into()),
            factory_type: Some("Orbital".into()),
            unit_role: Some("cruiser".into()),
            cost: 100. + i as f64 * 5.,
            max_physical_damages: Some(20.),
            max_speed_kmph: Some(60.),
            ..Entity::default()
        };
        if i == 0 {
            e.specialties.push("_quantum_shield".into());
        }
        custom_entities.push(e);
    }
    let custom_entries: Vec<_> = (0..custom_entities.len())
        .map(|entity| RuleEntry {
            entity,
            rule: Rule::fallback(),
            transports: Vec::new(),
        })
        .collect();
    let custom_weapons = Weapons::new();
    let custom_ammo = Ammunition::new();
    let custom_factory =
        super::analysis::Factory::new(&custom_entities, &custom_weapons, &custom_ammo);
    let (analyses, roles, _) =
        super::analysis::category_analyses(&custom_entries, &custom_factory, None);
    assert!(
        roles.iter().any(|r| r.key == "trait:quantum_shield"),
        "Expected rare overhaul-mod trait to be dynamically discovered: {:?}",
        roles.iter().map(|r| &r.key).collect::<Vec<_>>()
    );
    assert!(
        !super::similarity::near(
            analyses[0].view(&custom_entities),
            analyses[1].view(&custom_entities)
        ),
        "Horizontal peer with custom specialty must remain distinct from generic peer"
    );
}

#[test]
fn transport_matching_enforces_role_fit_sellable_fallback_and_price_caps() {
    let ammo = HashMap::from([
        (
            "Ammo_Rifle".into(),
            Ammo {
                name: "Ammo_Rifle".into(),
                physical_damages: Some(1.5),
                maximum_range_gru: Some(800.),
                accuracy_stationary: Some(50.),
                shots_count_per_salvo: Some(4.),
                damage_multipliers: Some(Damage {
                    ground: 1.,
                    armor: 0.,
                    helo: 0.1,
                    plane: 0.,
                }),
                ..Ammo::default()
            },
        ),
        (
            "Ammo_Autocannon".into(),
            Ammo {
                name: "Ammo_Autocannon".into(),
                physical_damages: Some(3.),
                maximum_range_gru: Some(2100.),
                accuracy_stationary: Some(60.),
                shots_count_per_salvo: Some(6.),
                armor_penetration: Some(10.),
                damage_multipliers: Some(Damage {
                    ground: 1.,
                    armor: 0.6,
                    helo: 0.5,
                    plane: 0.1,
                }),
                ..Ammo::default()
            },
        ),
        (
            "Ammo_ATGM".into(),
            Ammo {
                name: "Ammo_ATGM".into(),
                physical_damages: Some(7.),
                maximum_range_gru: Some(2600.),
                accuracy_stationary: Some(65.),
                shots_count_per_salvo: Some(1.),
                armor_penetration: Some(22.),
                damage_multipliers: Some(Damage {
                    ground: 0.2,
                    armor: 1.,
                    helo: 0.,
                    plane: 0.,
                }),
                ..Ammo::default()
            },
        ),
        (
            "Ammo_Howz".into(),
            Ammo {
                name: "Ammo_Howz".into(),
                damage_family: Some("howz".into()),
                projectile_type: Some("Artillerie".into()),
                physical_damages: Some(6.),
                maximum_range_gru: Some(20000.),
                can_shoot_on_position: Some(true),
                damage_multipliers: Some(Damage {
                    ground: 1.,
                    armor: 0.08,
                    helo: 0.,
                    plane: 0.,
                }),
                ..Ammo::default()
            },
        ),
    ]);
    let weapons = HashMap::from([
        (
            "W_Rifle".into(),
            Weapon {
                name: "W_Rifle".into(),
                salves: vec![20.],
                mounted_weapons: vec![Mount {
                    ammunition_name: "Ammo_Rifle".into(),
                    weapon_count: 6.,
                    ..Mount::default()
                }],
                ammunition_names: vec!["Ammo_Rifle".into()],
            },
        ),
        (
            "W_IFV".into(),
            Weapon {
                name: "W_IFV".into(),
                salves: vec![12., 4.],
                mounted_weapons: vec![
                    Mount {
                        ammunition_name: "Ammo_Autocannon".into(),
                        ammo_box_index: 0,
                        weapon_count: 1.,
                        ..Mount::default()
                    },
                    Mount {
                        ammunition_name: "Ammo_ATGM".into(),
                        ammo_box_index: 1,
                        weapon_count: 1.,
                        ..Mount::default()
                    },
                ],
                ammunition_names: vec!["Ammo_Autocannon".into(), "Ammo_ATGM".into()],
            },
        ),
        (
            "W_Howz".into(),
            Weapon {
                name: "W_Howz".into(),
                salves: vec![20.],
                mounted_weapons: vec![Mount {
                    ammunition_name: "Ammo_Howz".into(),
                    weapon_count: 1.,
                    ..Mount::default()
                }],
                ammunition_names: vec!["Ammo_Howz".into()],
            },
        ),
    ]);

    let base_carrier = |name: &str, cost: f64, speed: f64, road: f64| Entity {
        name: format!("Descriptor_Unit_{name}"),
        country: Some("US".into()),
        coalition: Some("NATO".into()),
        factory_type: Some("Tanks".into()),
        unit_role: Some("transport".into()),
        cost,
        max_physical_damages: Some(8.),
        max_speed_kmph: Some(speed),
        speed_bonus_factor_on_road: Some(road),
        concealment_bonus: Some(1.0),
        optical_strength: Some(1590.),
        vision_range: Some(1500.),
        transportable_tags: vec!["crew".into(), "unitetransportable".into()],
        ..Entity::default()
    };

    // 0: Fast stealthy recon car (25pt)
    let mut recon_car = base_carrier("ReconCar", 25., 95., 1.5);
    recon_car.factory_type = Some("Recons".into());
    recon_car.unit_role = Some("reco".into());
    recon_car.concealment_bonus = Some(2.0);
    recon_car.optical_strength = Some(5300.);
    recon_car.vision_range = Some(3000.);
    recon_car.deployment_shift_gru = Some(2473.);

    // 1: Armored combat IFV (55pt, armor 4, autocannon + ATGM)
    let mut heavy_ifv = base_carrier("HeavyIFV", 55., 55., 1.6);
    heavy_ifv.unit_role = Some("ifv".into());
    heavy_ifv.front_armor = Some(4.);
    heavy_ifv.side_armor = Some(3.);
    heavy_ifv.top_armor = Some(1.);
    heavy_ifv.max_physical_damages = Some(10.);
    heavy_ifv.weapon_descriptor_names = vec!["W_IFV".into()];

    // 2: Expensive super-IFV (95pt — exceeds 70pt squad cost!)
    let mut overpriced_ifv = heavy_ifv.clone();
    overpriced_ifv.name = "Descriptor_Unit_SuperIFV".into();
    overpriced_ifv.cost = 95.;
    overpriced_ifv.front_armor = Some(7.);

    // 3: Fast sellable utility jeep (20pt, stealth 1.5, unarmed sellable)
    let mut fast_jeep = base_carrier("FastJeep", 20., 80., 1.6);
    fast_jeep.factory_type = Some("Infantry".into());
    fast_jeep.concealment_bonus = Some(1.5);
    fast_jeep.is_sellable = true;

    // 4: Slow sellable bare truck (15pt, stealth 1.0, unarmed sellable)
    let mut slow_truck = base_carrier("SlowTruck", 15., 45., 1.4);
    slow_truck.factory_type = Some("Infantry".into());
    slow_truck.is_sellable = true;

    // 5: Recon scout squad (45pt, FD 2473)
    let recon_squad = Entity {
        name: "Descriptor_Unit_ScoutSquad".into(),
        country: Some("US".into()),
        coalition: Some("NATO".into()),
        factory_type: Some("Recons".into()),
        unit_role: Some("reco".into()),
        cost: 45.,
        max_physical_damages: Some(4.),
        max_speed_kmph: Some(24.),
        concealment_bonus: Some(2.5),
        optical_strength: Some(7067.),
        vision_range: Some(3500.),
        deployment_shift_gru: Some(2473.),
        is_transportable: true,
        tags: vec!["crew".into()],
        pathfind_type: Some("Infantry".into()),
        weapon_descriptor_names: vec!["W_Rifle".into()],
        ..Entity::default()
    };

    // 6: Frontline mainline infantry (70pt, FD 0)
    let mainline_inf = Entity {
        name: "Descriptor_Unit_LineRifles".into(),
        country: Some("US".into()),
        coalition: Some("NATO".into()),
        factory_type: Some("Infantry".into()),
        unit_role: Some("infantry".into()),
        cost: 70.,
        max_physical_damages: Some(10.),
        max_speed_kmph: Some(24.),
        concealment_bonus: Some(2.0),
        optical_strength: Some(3180.),
        vision_range: Some(2000.),
        is_transportable: true,
        tags: vec!["crew".into()],
        pathfind_type: Some("Infantry".into()),
        weapon_descriptor_names: vec!["W_Rifle".into()],
        ..Entity::default()
    };

    // 7: Towed howitzer (80pt)
    let howitzer = Entity {
        name: "Descriptor_Unit_TowedHowz".into(),
        country: Some("US".into()),
        coalition: Some("NATO".into()),
        factory_type: Some("Art".into()),
        unit_role: Some("howitzer".into()),
        cost: 80.,
        max_physical_damages: Some(8.),
        max_speed_kmph: Some(9.),
        is_transportable: true,
        tags: vec!["unitetransportable".into()],
        weapon_descriptor_names: vec!["W_Howz".into()],
        ..Entity::default()
    };

    // 8: Unrecognized custom mod category/type unit (60pt)
    let custom_mod_unit = Entity {
        name: "Descriptor_Unit_PsiAgent".into(),
        country: Some("US".into()),
        coalition: Some("NATO".into()),
        factory_type: Some("Orbital".into()),
        unit_role: Some("psi_agent".into()),
        cost: 60.,
        max_physical_damages: Some(8.),
        max_speed_kmph: Some(24.),
        is_transportable: true,
        tags: vec!["crew".into()],
        pathfind_type: Some("Infantry".into()),
        weapon_descriptor_names: vec!["W_Rifle".into()],
        ..Entity::default()
    };

    // 9: Ultra-cheap 10pt unit whose cheapest legal transport costs 15pt
    let ultra_cheap = Entity {
        name: "Descriptor_Unit_CheapTeam".into(),
        country: Some("US".into()),
        coalition: Some("NATO".into()),
        factory_type: Some("Infantry".into()),
        unit_role: Some("appui".into()),
        cost: 10.,
        max_physical_damages: Some(4.),
        max_speed_kmph: Some(18.),
        is_transportable: true,
        tags: vec!["crew".into()],
        pathfind_type: Some("Infantry".into()),
        weapon_descriptor_names: vec!["W_Rifle".into()],
        ..Entity::default()
    };

    // 10: Forward-deploy airborne mainline infantry (65pt, FD 3534)
    let mut airborne_inf = mainline_inf.clone();
    airborne_inf.name = "Descriptor_Unit_AirborneSquad".into();
    airborne_inf.cost = 65.;
    airborne_inf.deployment_shift_gru = Some(3534.);

    let entities = vec![
        recon_car,
        heavy_ifv,
        overpriced_ifv,
        fast_jeep,
        slow_truck,
        recon_squad,
        mainline_inf,
        howitzer,
        custom_mod_unit,
        ultra_cheap,
        airborne_inf,
    ];
    let all_carriers = vec![0, 1, 2, 3, 4];
    let factory = super::analysis::Factory::new(&entities, &weapons, &ammo);
    let owned: Vec<_> = (0..entities.len())
        .map(|id| {
            factory.analyze(&RuleEntry {
                entity: id,
                rule: Rule::fallback(),
                transports: if id >= 5 {
                    all_carriers.clone()
                } else {
                    Vec::new()
                },
            })
        })
        .collect();
    let analyses: HashMap<_, _> = owned.iter().map(|a| (a.entity, a)).collect();

    // Even if an older config specifies ratio 2.0, transport cost must NEVER exceed unit cost.
    let cfg = Config::parse(
        &serde_json::json!({
            "deckSlotCount": 3,
            "unlimitedPackUnitCount": 10,
            "deckMaxTransportCostRatio": 2.0
        }),
        "TEST",
    )
    .unwrap();

    let pick_for = |entity: usize, kind: super::cards::SelectionKind| {
        let entry = RuleEntry {
            entity,
            rule: Rule::fallback(),
            transports: all_carriers.clone(),
        };
        super::transport::selected(&entry, kind, &entities, &analyses, &cfg)
    };

    // 1. Recon picks fast, stealthy, forward-deploying recon car (0), not heavy IFV (1).
    assert_eq!(
        pick_for(5, super::cards::SelectionKind::TypeBest),
        vec![Some(0)],
        "Recon squad should pick fast stealthy recon car"
    );

    // 2. Mainline frontline infantry picks armored combat IFV (1) and NEVER overpriced SuperIFV (2 > 70pt).
    assert_eq!(
        pick_for(6, super::cards::SelectionKind::TypeBest),
        vec![Some(1)],
        "Frontline infantry should pick armored combat-support IFV within unit cost"
    );

    // 3. Cheap-tier infantry pick chooses fast affordable sellable jeep (3), not expensive IFV (1).
    assert_eq!(
        pick_for(6, super::cards::SelectionKind::TypeCheap),
        vec![Some(3)],
        "Cheap infantry tier should pick fast sellable transport"
    );

    // 4. Towed howitzer picks fast affordable sellable jeep (3) over heavy IFV (1) or slow truck (4).
    assert_eq!(
        pick_for(7, super::cards::SelectionKind::TypeBest),
        vec![Some(3)],
        "Towed artillery should pick fast sellable utility transport"
    );

    // 5. Unrecognized custom category/type prioritizes sellable + best overall: FastJeep (3) beats HeavyIFV (1) and SlowTruck (4).
    assert_eq!(
        pick_for(8, super::cards::SelectionKind::TypeBest),
        vec![Some(3)],
        "Unrecognized unit should prioritize best overall sellable transport"
    );

    // 6. Hard price cap: 10pt unit with min 15pt transport spawns without transport (never exceeds unit price).
    assert_eq!(
        pick_for(9, super::cards::SelectionKind::TypeBest),
        vec![None],
        "Transport price must never exceed carried unit price"
    );

    // 7. Forward-deploy airborne squad preserves forward deployment (FastJeep or ReconCar, NOT FD=0 HeavyIFV).
    let ab_pick = pick_for(10, super::cards::SelectionKind::TypeBest);
    assert!(
        ab_pick == vec![Some(0)] || ab_pick == vec![Some(3)],
        "Forward-deploy airborne squad should preserve forward deploy instead of picking FD=0 HeavyIFV, got {ab_pick:?}"
    );

    // 8. Scale invariance for overhaul mods: rescaling all carrier speeds/armor/stealth/optics by 10x
    //    must keep the exact same tactical picks for Recon, Frontline, and Unrecognized units.
    let mut scaled_entities = entities.clone();
    for e in scaled_entities.iter_mut().take(5) {
        e.max_speed_kmph = e.max_speed_kmph.map(|v| v * 10.);
        e.concealment_bonus = e.concealment_bonus.map(|v| v * 10.);
        e.optical_strength = e.optical_strength.map(|v| v * 10.);
        e.vision_range = e.vision_range.map(|v| v * 10.);
        e.front_armor = e.front_armor.map(|v| v * 10.);
        e.side_armor = e.side_armor.map(|v| v * 10.);
        e.top_armor = e.top_armor.map(|v| v * 10.);
    }
    let scaled_factory = super::analysis::Factory::new(&scaled_entities, &weapons, &ammo);
    let scaled_owned: Vec<_> = (0..scaled_entities.len())
        .map(|id| {
            scaled_factory.analyze(&RuleEntry {
                entity: id,
                rule: Rule::fallback(),
                transports: if id >= 5 {
                    all_carriers.clone()
                } else {
                    Vec::new()
                },
            })
        })
        .collect();
    let scaled_analyses: HashMap<_, _> = scaled_owned.iter().map(|a| (a.entity, a)).collect();
    for (unit_idx, expected) in [(5, vec![Some(0)]), (6, vec![Some(1)]), (8, vec![Some(3)])] {
        let entry = RuleEntry {
            entity: unit_idx,
            rule: Rule::fallback(),
            transports: all_carriers.clone(),
        };
        assert_eq!(
            super::transport::selected(
                &entry,
                super::cards::SelectionKind::TypeBest,
                &scaled_entities,
                &scaled_analyses,
                &cfg,
            ),
            expected,
            "Overhaul-mod 10x stat rescaling changed transport choice for entity {unit_idx}"
        );
    }

    // 9. Stealthy MANPAD AA team (DCA, high stealth 2.5, normal 3180 optics) must stay Support
    //    and pick a fast sellable transport (FastJeep = 3), NOT be misclassified as Recon (0).
    let mut entities_with_manpad = entities.clone();
    entities_with_manpad.push(Entity {
        name: "Descriptor_Unit_MANPAD_Test".into(),
        country: Some("US".into()),
        coalition: Some("NATO".into()),
        factory_type: Some("DCA".into()),
        unit_role: Some("AA".into()),
        cost: 55.,
        max_physical_damages: Some(2.),
        max_speed_kmph: Some(24.),
        concealment_bonus: Some(2.5),
        optical_strength: Some(3180.),
        vision_range: Some(5000.),
        deployment_shift_gru: Some(3534.),
        is_transportable: true,
        tags: vec!["crew".into()],
        pathfind_type: Some("Infantry".into()),
        ..Entity::default()
    });
    let manpad_idx = entities_with_manpad.len() - 1;
    let manpad_entry = RuleEntry {
        entity: manpad_idx,
        rule: Rule::fallback(),
        transports: all_carriers.clone(),
    };
    assert_eq!(
        super::transport::selected(
            &manpad_entry,
            super::cards::SelectionKind::TypeBest,
            &entities_with_manpad,
            &analyses,
            &cfg,
        ),
        vec![Some(3)],
        "Stealthy DCA MANPAD squad should pick fast sellable utility transport, not ReconCar"
    );
}

#[test]
fn bug_pass_regressions_cover_modes_sellable_isolation_transport_and_parsing() {
    // 1. Custom divisions omitting `modes` inherit `modesByScope.custom`, and preferred countries match case-insensitively.
    let cfg = Config::parse(
        &serde_json::json!({
            "deckSlotCount": 12,
            "unlimitedPackUnitCount": 999,
            "modes": ["Unlimited", "Balanced"],
            "modesByScope": { "custom": ["StaticBalanced"] },
            "deckPreferredCountryIdsByCoalition": { "nato": ["fr", "us"] },
            "customDivisions": [{
                "code": "CUSTOM_INHERIT",
                "name": "Inherited",
                "unitPatterns": ["^Descriptor_Unit_"]
            }]
        }),
        "TEST",
    )
    .unwrap();
    assert!(cfg.custom[0].context.allowed_modes.is_empty());
    assert_eq!(
        cfg.modes_for(&cfg.custom[0].context),
        &[Mode::StaticBalanced]
    );
    let fr = Entity {
        country: Some("FR".into()),
        ..Entity::default()
    };
    let uk = Entity {
        country: Some("UK".into()),
        ..Entity::default()
    };
    assert_eq!(cfg.country_rank(&fr, "NATO"), 0);
    assert_eq!(cfg.country_rank(&uk, "NATO"), 2);

    // 2. Primary/Type roles keep essential status across 1, 2, and 3 option targets.
    for (opts, expected) in [(1, "primary:aa"), (2, "pair:main:aa"), (3, "main:aa")] {
        let role = super::roles::Role {
            key: "primary:aa".into(),
            kind: super::roles::RoleKind::Primary,
            options: opts,
            priority: 100.,
            focus: super::metrics::Metrics::default(),
        };
        let cov = super::selection::coverage(&role);
        assert_eq!(cov, expected);
        assert!(super::cards::is_essential_role(&cov));
    }

    // 3. `makeAllUnitsSellable` (`SellNoAutoSellModuleDescriptor`) does not poison dedicated auto-sell transport detection.
    let units_src = r#"
export AutoTruck is TEntityDescriptor(
    ModulesDescriptors = [
        TOrderConfigModuleDescriptor(ValidOrders = ~/OA_AutoTruck),
        ~/SellModuleDescriptor,
    ]
)
export CombatIFV is TEntityDescriptor(
    ModulesDescriptors = [
        TOrderConfigModuleDescriptor(ValidOrders = $/GFX/OrderAvailability/OA_CombatIFV),
        ~/SellNoAutoSellModuleDescriptor,
    ]
)
"#;
    let orders_src = r#"
OA_AutoTruck is [EOrderType/Stop, EOrderType/Sell]
OA_CombatIFV is [EOrderType/Stop, EOrderType/Sell]
"#;
    let mut parsed = super::parse::entities(
        units_src,
        Kind::Unit,
        &["skip".into(), "below".into(), "keep".into()],
    )
    .unwrap();
    super::parse::sellable(&mut parsed, orders_src).unwrap();
    assert!(parsed[0].is_sellable);
    assert!(!parsed[1].is_sellable);
    assert_eq!(
        parsed[1].order_availability_name.as_deref(),
        Some("OA_CombatIFV")
    );

    // 4. `deckMaxTransportCostRatio: 0.0` blocks paid transports, and `normalize(None, ...)` prefers ground over air.
    let zero_ratio = Config::parse(
        &serde_json::json!({
            "deckSlotCount": 4,
            "unlimitedPackUnitCount": 999,
            "deckMaxTransportCostRatio": 0.0
        }),
        "TEST",
    )
    .unwrap();
    let unit = Entity {
        name: "Inf".into(),
        cost: 50.,
        factory_type: Some("Infantry".into()),
        ..Entity::default()
    };
    let paid_truck = Entity {
        name: "Truck".into(),
        cost: 20.,
        max_speed_kmph: Some(70.),
        transportable_tags: vec!["infanterie".into()],
        ..Entity::default()
    };
    let fast_helo = Entity {
        name: "Helo".into(),
        cost: 30.,
        max_speed_kmph: Some(250.),
        factory_type: Some("Helis".into()),
        tags: vec!["helo".into()],
        transportable_tags: vec!["infanterie".into()],
        ..Entity::default()
    };
    let ents = vec![unit, paid_truck, fast_helo];
    let entry = RuleEntry {
        entity: 0,
        rule: Rule::fallback(),
        transports: vec![1, 2],
    };
    assert_eq!(super::transport::max_cost(&ents[0], &zero_ratio), 0.);
    assert!(super::transport::affordable(&entry, &ents[0], &ents, &zero_ratio).is_empty());
    let normal_cfg = Config::parse(
        &serde_json::json!({ "deckSlotCount": 4, "unlimitedPackUnitCount": 999 }),
        "TEST",
    )
    .unwrap();
    assert_eq!(
        super::transport::normalize(
            None,
            &entry,
            super::cards::SelectionKind::TypeBest,
            &ents,
            &HashMap::new(),
            &normal_cfg,
        ),
        Some(1)
    );

    // 5. `parse::rules` accepts decooked `~/` references and named `TDeckUniteRule` entries.
    let rules_src = "DivRule is TDeckDivisionRule(UnitRuleList = [
        Local is TDeckUniteRule(
            UnitDescriptor = ~/Descriptor_Unit_Alpha
            MaxPackNumber = 3
            NumberOfUnitInPack = 4
            NumberOfUnitInPackXPMultiplier = [1.0, 0.75, 0.5, 0.25]
        )
    ])";
    let parsed_rules = super::parse::rules(rules_src, &[], &[]).unwrap();
    assert_eq!(parsed_rules["Descriptor_Unit_Alpha"].max_pack_number, 3);

    // 6. `similarity::compare` is strictly transitive across quality/cost ladders.
    let make_view = |cost: f64, q: f64| {
        let mut metrics = super::metrics::Metrics::default();
        metrics[super::metrics::M::AntiArmor] = q;
        (
            Entity {
                cost,
                ..Entity::default()
            },
            metrics,
            super::analysis::Profile::default(),
        )
    };
    let samples = [
        make_view(100., 1000.),
        make_view(80., 975.),
        make_view(60., 950.),
    ];
    let views: Vec<_> = samples
        .iter()
        .map(|(e, m, p)| super::similarity::View {
            entity: e,
            vector: m,
            profile: p,
            transported: false,
            length: 4,
        })
        .collect();
    for i in 0..views.len() {
        for j in 0..views.len() {
            for k in 0..views.len() {
                if super::similarity::compare(views[i], views[j]).is_le()
                    && super::similarity::compare(views[j], views[k]).is_le()
                {
                    assert!(super::similarity::compare(views[i], views[k]).is_le());
                }
            }
        }
    }

    // 7. Punctuation-only custom division codes and duplicate modesByScope aliases are rejected,
    //    airborne ground units are not misclassified as planes, and Horde divisions get unique orders.
    let mut bad_code = serde_json::json!({
        "deckSlotCount": 7,
        "unlimitedPackUnitCount": 999,
        "customDivisions": [{
            "code": "---",
            "name": "Broken",
            "unitPatterns": ["^Descriptor_Unit_"]
        }]
    });
    assert!(Config::parse(&bad_code, "YSM").is_err());
    bad_code = serde_json::json!({
        "deckSlotCount": 7,
        "unlimitedPackUnitCount": 999,
        "modesByScope": {
            "countries": ["Unlimited"],
            "country": ["Balanced"]
        }
    });
    assert!(Config::parse(&bad_code, "YSM").is_err());
    let airborne_inf = Entity {
        name: "Descriptor_Unit_Airborne_Inf".into(),
        factory_type: Some("Infantry".into()),
        moving_type: Some("AirborneGround".into()),
        ..Entity::default()
    };
    assert_eq!(mobility(&airborne_inf), "Ground");
    let valid_base = serde_json::json!({
        "deckSlotCount": 7,
        "unlimitedPackUnitCount": 999
    });
    let primary = Config::parse(&valid_base, "YSM").unwrap();
    let horde_raw = crate::zombies::deck_config(&valid_base, &primary, "YSM");
    let horde = Config::parse(&horde_raw, "YSM").unwrap();
    assert_eq!(horde.custom.len(), 2);
    assert!(horde.custom[0].context.interface_order.is_some());
    assert_ne!(
        horde.custom[0].context.interface_order,
        horde.custom[1].context.interface_order
    );
    assert_ne!(horde.custom[0].context.interface_order, Some(-40000.0));
}
