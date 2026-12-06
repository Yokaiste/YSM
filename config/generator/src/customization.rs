use crate::entities;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use ymb_sdk::{Context, GeneratedFile, Result, TestResult, ensure, ndf};

const ORDER_AVAILABILITY: &str = "GameData/Generated/Gameplay/Gfx/OrderAvailability_Tactic.ndf";
const SELL_MODULE_ENTRY: &str = "~/SellNoAutoSellModuleDescriptor";
const SELL_ORDER_ENTRY: &str = "EOrderType/Sell";
const AIRPLANE_EVACUATE_ORDER: &str = "EOrderType/AirplaneEvacuate";

fn read_make_all_units_sellable(variables: &Value) -> Result<bool> {
    match variables.get("makeAllUnitsSellable") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => {
            ensure(
                false,
                "Invalid customization setting: makeAllUnitsSellable.",
                "Use true or false.",
            )?;
            unreachable!()
        }
    }
}

fn line_indent(source: &str, offset: usize) -> &str {
    let prefix = &source[..offset];
    let line_start = prefix.rfind('\n').map_or(0, |idx| idx + 1);
    let line = &prefix[line_start..];
    let ws_len = line
        .bytes()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    &line[..ws_len]
}

fn append_list_entry(
    list_text: &str,
    list_abs_start: usize,
    entries: &[ndf::read::Entry<'_>],
    entry_value: &str,
    nl: &str,
) -> Result<Option<ndf::patch::Edit>> {
    if let Some(last) = entries.last() {
        let has_comma = last.separator_end > last.span.end;
        let insert_at = list_abs_start + last.separator_end;
        let snippet = if list_text.contains('\n') {
            let indent = line_indent(list_text, last.span.start);
            if has_comma {
                format!("{nl}{indent}{entry_value},")
            } else {
                format!(",{nl}{indent}{entry_value}")
            }
        } else if has_comma {
            format!(" {entry_value},")
        } else {
            format!(", {entry_value}")
        };
        return Ok(Some(ndf::patch::Edit {
            range: insert_at..insert_at,
            text: snippet,
        }));
    }
    let Some(range) = ndf::read::first_collection(list_text)? else {
        return Ok(None);
    };
    let close = list_abs_start + range.end - 1;
    Ok(Some(ndf::patch::Edit {
        range: close..close,
        text: entry_value.to_owned(),
    }))
}

fn extract_order_name(raw: &str) -> Option<&str> {
    let trimmed = raw.trim().trim_end_matches(',');
    let candidate = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.rsplit_once('/').map(|(_, tail)| tail))
        .unwrap_or(trimmed);
    (!candidate.is_empty()
        && candidate
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_'))
    .then_some(candidate)
}

fn is_airplane_entry(entry: &ndf::read::Entry<'_>) -> bool {
    let type_is_air = entry.type_name.is_some_and(|t| {
        matches!(
            t,
            "TAirplaneModuleDescriptor" | "AirplaneFlagsModuleDescriptor"
        )
    });
    type_is_air
        || entry.text.contains("TAirplaneModuleDescriptor")
        || entry.text.contains("AirplaneFlagsModuleDescriptor")
        || entry.text.contains("AirplaneMovementDescriptor")
}

fn is_movement_entry(entry: &ndf::read::Entry<'_>) -> bool {
    entry
        .type_name
        .is_some_and(|t| t.contains("MovementModuleDescriptor") || t.contains("MovementDescriptor"))
        || entry.text.contains("MovementModuleDescriptor")
        || entry.text.contains("MovementDescriptor")
}

fn is_sell_entry(entry: &ndf::read::Entry<'_>, local_types: &HashMap<&str, &str>) -> bool {
    if entry.type_name == Some("TSellModuleDescriptor") {
        return true;
    }
    let trimmed = entry.text.trim();
    if let Some(name) = trimmed.strip_prefix("~/")
        && local_types.get(name) == Some(&"TSellModuleDescriptor")
    {
        return true;
    }
    trimmed.ends_with("SellModuleDescriptor")
        || trimmed.ends_with("SellNoAutoSellModuleDescriptor")
        || trimmed.contains("TSellModuleDescriptor")
}

fn patch_tactical_units(source: &str) -> Result<(String, HashSet<String>, usize)> {
    let nl = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let blocks = ndf::scan(source)?;
    let local_types: HashMap<_, _> = blocks
        .iter()
        .filter_map(|block| block.name.map(|name| (name, block.type_name)))
        .collect();

    let mut insertions = Vec::new();
    let mut order_lists = HashSet::new();

    for block in blocks
        .iter()
        .filter(|block| block.type_name == "TEntityDescriptor")
    {
        let block_text = &source[block.span.clone()];
        let fields = ndf::read::direct_fields(block_text)?;
        let Some(modules_field) = fields.iter().find(|f| f.name == "ModulesDescriptors") else {
            continue;
        };
        let modules_abs_start = block.span.start + modules_field.value.start;
        let modules_text = &block_text[modules_field.value.clone()];
        let entries = ndf::read::entries(modules_text)?;

        let mut is_airplane = false;
        let mut has_movement = false;
        let mut has_sell = false;
        let mut unit_orders = Vec::new();

        for entry in &entries {
            if is_airplane_entry(entry) {
                is_airplane = true;
                break;
            }
            if is_movement_entry(entry) {
                has_movement = true;
            }
            if is_sell_entry(entry, &local_types) {
                has_sell = true;
            }
            if matches!(
                entry.type_name,
                Some("TOrderConfigModuleDescriptor" | "TOrderableModuleDescriptor")
            ) {
                for field in ndf::read::direct_fields(entry.text)? {
                    if matches!(field.name, "ValidOrders" | "UnlockableOrders")
                        && let Some(name) = extract_order_name(&entry.text[field.value])
                    {
                        unit_orders.push(name.to_owned());
                    }
                }
            }
        }

        if is_airplane || !has_movement || unit_orders.is_empty() {
            continue;
        }
        order_lists.extend(unit_orders);

        if has_sell {
            continue;
        }
        if let Some(edit) = append_list_entry(
            modules_text,
            modules_abs_start,
            &entries,
            SELL_MODULE_ENTRY,
            nl,
        )? {
            insertions.push(edit);
        }
    }

    let added = insertions.len();
    Ok((ndf::patch::splice(source, insertions)?, order_lists, added))
}

fn patch_order_availability(
    source: &str,
    eligible_lists: &HashSet<String>,
) -> Result<(String, usize)> {
    let nl = if source.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let blocks = ndf::scan(source)?;
    let mut insertions = Vec::new();

    for block in blocks {
        let Some(name) = block.name else {
            continue;
        };
        if !eligible_lists.contains(name) {
            continue;
        }
        let block_text = &source[block.span.clone()];
        let Some(collection) = ndf::read::first_collection(block_text)? else {
            continue;
        };
        let list_abs_start = block.span.start + collection.start;
        let list_text = &block_text[collection];
        let entries = ndf::read::entries(list_text)?;

        let already_sellable = entries
            .iter()
            .any(|e| e.text.trim() == SELL_ORDER_ENTRY || e.text.trim() == AIRPLANE_EVACUATE_ORDER);
        if already_sellable {
            continue;
        }

        if let Some(edit) =
            append_list_entry(list_text, list_abs_start, &entries, SELL_ORDER_ENTRY, nl)?
        {
            insertions.push(edit);
        }
    }

    let added = insertions.len();
    Ok((ndf::patch::splice(source, insertions)?, added))
}

pub fn support(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    if !read_make_all_units_sellable(&ctx.variables)? {
        return Ok(Vec::new());
    }
    let sources = ctx.read_targets(&[entities::UNITS, ORDER_AVAILABILITY])?;
    let (units_out, order_lists, added_units) = patch_tactical_units(&sources[entities::UNITS])?;
    let (orders_out, added_orders) =
        patch_order_availability(&sources[ORDER_AVAILABILITY], &order_lists)?;

    let mut files = Vec::new();
    if added_units > 0 {
        files.push(ctx.output_text(entities::UNITS, units_out)?);
    }
    if added_orders > 0 {
        files.push(ctx.output_text(ORDER_AVAILABILITY, orders_out)?);
    }
    Ok(files)
}

pub fn check() -> Result<()> {
    ensure(
        !read_make_all_units_sellable(&serde_json::json!({}))?,
        "makeAllUnitsSellable defaulted to true.",
        "Default makeAllUnitsSellable to false.",
    )?;
    ensure(
        read_make_all_units_sellable(&serde_json::json!({ "makeAllUnitsSellable": true }))?,
        "makeAllUnitsSellable failed to parse true.",
        "Read boolean values from variables.makeAllUnitsSellable.",
    )?;
    for invalid in [
        serde_json::json!("true"),
        serde_json::json!(1),
        serde_json::json!([]),
    ] {
        ensure(
            read_make_all_units_sellable(&serde_json::json!({ "makeAllUnitsSellable": invalid }))
                .is_err(),
            "Accepted non-boolean makeAllUnitsSellable.",
            "Reject non-boolean makeAllUnitsSellable values.",
        )?;
    }

    let units_fixture = r#"
export Descriptor_Unit_Tank_Test is TEntityDescriptor
(
    ModulesDescriptors = [
        TGenericMovementModuleDescriptor(),
        TOrderConfigModuleDescriptor
        (
            ValidOrders = ~/Descriptor_OrderAvailability_Tank_Test
        ),
        TOrderableModuleDescriptor
        (
            UnlockableOrders = ~/Descriptor_OrderAvailability_Tank_Test
        ),
        TUnitUIModuleDescriptor(),
    ]
)
export Descriptor_Unit_Heli_NoComma is TEntityDescriptor
(
    ModulesDescriptors = [
        THelicopterMovementModuleDescriptor(),
        TOrderConfigModuleDescriptor(ValidOrders = ~/CustomMod_Orders_Heli),
        TUnitUIModuleDescriptor()
    ]
)
export Descriptor_Unit_Truck_AutoSell is TEntityDescriptor
(
    ModulesDescriptors = [
        TGenericMovementModuleDescriptor(),
        TOrderConfigModuleDescriptor(ValidOrders = ~/Descriptor_OrderAvailability_Truck_AutoSell),
        ~/SellModuleDescriptor,
    ]
)
export Descriptor_Unit_MP_ManualSell is TEntityDescriptor
(
    ModulesDescriptors = [
        TGenericMovementModuleDescriptor(),
        TOrderConfigModuleDescriptor(ValidOrders = ~/Descriptor_OrderAvailability_MP_ManualSell),
        ~/SellNoAutoSellModuleDescriptor,
    ]
)
export Descriptor_Unit_Jet_Test is TEntityDescriptor
(
    ModulesDescriptors = [
        AirplaneFlagsModuleDescriptor,
        TGenericMovementModuleDescriptor(),
        TOrderConfigModuleDescriptor(ValidOrders = ~/Descriptor_OrderAvailability_Jet_Test),
        TAirplaneModuleDescriptor(),
    ]
)
"#;

    let orders_fixture = r#"
Descriptor_OrderAvailability_Tank_Test is [EOrderType/Stop, EOrderType/Move]
CustomMod_Orders_Heli is [EOrderType/Stop, EOrderType/Move]
Descriptor_OrderAvailability_Truck_AutoSell is [EOrderType/Stop, EOrderType/Sell, EOrderType/Move]
Descriptor_OrderAvailability_MP_ManualSell is [EOrderType/Stop, EOrderType/Sell, EOrderType/Move]
Descriptor_OrderAvailability_Jet_Test is [EOrderType/Stop, EOrderType/AirplaneEvacuate]
"#;

    let (units_out, order_lists, added_units) = patch_tactical_units(units_fixture)?;
    let (orders_out, added_orders) = patch_order_availability(orders_fixture, &order_lists)?;

    ensure(
        added_units == 2 && added_orders == 2,
        format!("Expected 2 unit and 2 order additions, got {added_units} and {added_orders}."),
        "Add SellNoAutoSellModuleDescriptor and EOrderType/Sell only to eligible non-plane units missing them.",
    )?;

    // Both output files must remain valid NDF.
    ndf::scan(&units_out)?;
    ndf::scan(&orders_out)?;

    // Planes stay untouched, existing auto-sell stays SellModuleDescriptor, new units get SellNoAutoSell.
    ensure(
        units_out
            .matches("~/SellNoAutoSellModuleDescriptor")
            .count()
            == 3
            && units_out.matches("~/SellModuleDescriptor").count() == 1,
        "Unexpected SellModuleDescriptor counts after patching units.",
        "Preserve existing SellModuleDescriptor and insert ~/SellNoAutoSellModuleDescriptor once per eligible unit.",
    )?;
    ensure(
        !orders_out.contains("Descriptor_OrderAvailability_Jet_Test is [EOrderType/Stop, EOrderType/AirplaneEvacuate, EOrderType/Sell]"),
        "Added EOrderType/Sell to an airplane order list.",
        "Skip airplanes when enabling sell orders.",
    )?;
    ensure(
        orders_out.contains("Descriptor_OrderAvailability_Tank_Test is [EOrderType/Stop, EOrderType/Move, EOrderType/Sell]")
            && orders_out.contains("CustomMod_Orders_Heli is [EOrderType/Stop, EOrderType/Move, EOrderType/Sell]"),
        "Failed to append EOrderType/Sell to eligible order lists.",
        "Append EOrderType/Sell to every eligible unit's referenced order list.",
    )?;

    // Idempotency: running a second time changes nothing.
    let (_, _, second_units) = patch_tactical_units(&units_out)?;
    let (_, second_orders) = patch_order_availability(&orders_out, &order_lists)?;
    ensure(
        second_units == 0 && second_orders == 0,
        "Sellable unit patch is not idempotent.",
        "Skip units and order lists that already include sell support.",
    )
}

pub fn checks(_: &mut Context) -> Result<Vec<TestResult>> {
    check()?;
    Ok(vec![TestResult::passed(
        "Customization sell-all-units patch stays opt-in, skips planes, and is idempotent",
    )])
}

#[test]
fn sell_all_units_contract() {
    check().unwrap();
}
