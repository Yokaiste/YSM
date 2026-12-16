use std::collections::{HashMap, HashSet};

use ymb_sdk::{Context, GeneratedFile, Result, ensure, ndf};

use crate::entities;

const ORDER_AVAILABILITY: &str = "GameData/Generated/Gameplay/Gfx/OrderAvailability_Tactic.ndf";
const SELL_MODULE_ENTRY: &str = "~/SellNoAutoSellModuleDescriptor";
const SELL_MODULE_NAME: &str = "SellNoAutoSellModuleDescriptor";
const SELL_ORDER_ENTRY: &str = "EOrderType/Sell";
const AIRPLANE_EVACUATE_ORDER: &str = "EOrderType/AirplaneEvacuate";

fn is_airplane(e: &ndf::read::Entry<'_>) -> bool {
    e.type_name.is_some_and(|t| {
        matches!(
            t,
            "TAirplaneModuleDescriptor" | "AirplaneFlagsModuleDescriptor"
        )
    }) || e.text.contains("TAirplaneModuleDescriptor")
        || e.text.contains("AirplaneFlagsModuleDescriptor")
        || e.text.contains("AirplaneMovementDescriptor")
}

fn is_movement(e: &ndf::read::Entry<'_>) -> bool {
    e.type_name
        .is_some_and(|t| t.contains("MovementModuleDescriptor") || t.contains("MovementDescriptor"))
        || e.text.contains("MovementModuleDescriptor")
        || e.text.contains("MovementDescriptor")
}

fn is_sell(e: &ndf::read::Entry<'_>, local: &HashMap<&str, (&str, &str)>) -> bool {
    if e.type_name == Some("TSellModuleDescriptor") {
        return true;
    }
    let t = e.text.trim();
    t.strip_prefix("~/").is_some_and(|n| {
        local
            .get(n)
            .is_some_and(|(ty, _)| *ty == "TSellModuleDescriptor")
    }) || t.ends_with("SellModuleDescriptor")
        || t.ends_with("SellNoAutoSellModuleDescriptor")
        || t.contains("TSellModuleDescriptor")
}

fn order_module_text<'a>(
    e: &ndf::read::Entry<'a>,
    local: &HashMap<&'a str, (&'a str, &'a str)>,
) -> Option<&'a str> {
    if matches!(
        e.type_name,
        Some("TOrderConfigModuleDescriptor" | "TOrderableModuleDescriptor")
    ) {
        return Some(e.text);
    }
    e.text
        .trim()
        .strip_prefix("~/")
        .and_then(|n| local.get(n))
        .filter(|(ty, _)| {
            matches!(
                *ty,
                "TOrderConfigModuleDescriptor" | "TOrderableModuleDescriptor"
            )
        })
        .map(|(_, text)| *text)
}

fn patch_units(source: &str) -> Result<(String, HashSet<String>, usize)> {
    let blocks = ndf::scan(source)?;
    let local: HashMap<_, _> = blocks
        .iter()
        .filter_map(|b| b.name.map(|n| (n, (b.type_name, &source[b.span.clone()]))))
        .collect();
    let mut edits = Vec::new();
    let mut order_lists = HashSet::new();

    for b in blocks.iter().filter(|b| b.type_name == "TEntityDescriptor") {
        let text = &source[b.span.clone()];
        let Some(field) = ndf::read::direct_fields(text)?
            .into_iter()
            .find(|f| f.name == "ModulesDescriptors")
        else {
            continue;
        };
        let list_range = (b.span.start + field.value.start)..(b.span.start + field.value.end);
        let list_text = &text[field.value];
        let entries = ndf::read::entries(list_text)?;
        let (mut airplane, mut movable, mut sellable) = (false, false, false);
        let mut orders = Vec::new();
        for e in &entries {
            if is_airplane(e) {
                airplane = true;
                break;
            }
            movable |= is_movement(e);
            sellable |= is_sell(e, &local);
            if let Some(mod_text) = order_module_text(e, &local) {
                for f in ndf::read::direct_fields(mod_text)? {
                    if matches!(f.name, "ValidOrders" | "UnlockableOrders")
                        && let Some(n) = entities::order_ref(Some(&mod_text[f.value]))
                    {
                        orders.push(n);
                    }
                }
            }
        }
        if airplane || !movable || orders.is_empty() {
            continue;
        }
        order_lists.extend(orders);
        if !sellable {
            let next = ndf::patch::insert_collection(list_text, SELL_MODULE_ENTRY, None)?;
            if next != list_text {
                edits.push(ndf::patch::Edit {
                    range: list_range,
                    text: next,
                });
            }
        }
    }
    let added = edits.len();
    if added > 0 {
        // SellNoAutoSellModuleDescriptor lives in a sibling cluster file in vanilla WARNO,
        // so accept either a local declaration or an existing reference in TacticalUnits.ndf.
        ensure(
            local.contains_key(SELL_MODULE_NAME) || source.contains(SELL_MODULE_ENTRY),
            format!("Missing {SELL_MODULE_ENTRY} in TacticalUnits.ndf."),
            "Check the selected mods and WARNO version.",
        )?;
    }
    Ok((ndf::patch::splice(source, edits)?, order_lists, added))
}

fn patch_orders(source: &str, eligible: &HashSet<String>) -> Result<(String, usize)> {
    let mut edits = Vec::new();
    for b in ndf::scan(source)? {
        if !b.name.is_some_and(|n| eligible.contains(n)) {
            continue;
        }
        let text = &source[b.span.clone()];
        let Some(coll) = ndf::read::first_collection(text)? else {
            continue;
        };
        let list_range = (b.span.start + coll.start)..(b.span.start + coll.end);
        let list_text = &text[coll];
        let entries = ndf::read::entries(list_text)?;
        if entries
            .iter()
            .any(|e| matches!(e.text.trim(), SELL_ORDER_ENTRY | AIRPLANE_EVACUATE_ORDER))
        {
            continue;
        }
        let next = ndf::patch::insert_collection(list_text, SELL_ORDER_ENTRY, None)?;
        if next != list_text {
            edits.push(ndf::patch::Edit {
                range: list_range,
                text: next,
            });
        }
    }
    let added = edits.len();
    Ok((ndf::patch::splice(source, edits)?, added))
}

pub fn sellable(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    let sources = ctx.read_targets(&[entities::UNITS, ORDER_AVAILABILITY])?;
    let (units_out, order_lists, added_units) = patch_units(&sources[entities::UNITS])?;
    let (orders_out, added_orders) = patch_orders(&sources[ORDER_AVAILABILITY], &order_lists)?;
    let mut files = Vec::new();
    if added_units > 0 {
        files.push(ctx.output_text(entities::UNITS, units_out)?);
    }
    if added_orders > 0 {
        files.push(ctx.output_text(ORDER_AVAILABILITY, orders_out)?);
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sell_all_units_handles_local_order_refs_skips_planes_and_is_idempotent() {
        let units = r#"
SellNoAutoSellModuleDescriptor is TSellModuleDescriptor()
SharedOrders is TOrderConfigModuleDescriptor(ValidOrders = ~/Orders_Shared)
export Descriptor_Unit_Tank is TEntityDescriptor(
    ModulesDescriptors = [
        TGenericMovementModuleDescriptor(),
        TOrderConfigModuleDescriptor(ValidOrders = ~/Orders_Tank),
        TUnitUIModuleDescriptor(),
    ]
)
export Descriptor_Unit_Ifv is TEntityDescriptor(
    ModulesDescriptors = [
        TGenericMovementModuleDescriptor(),
        ~/SharedOrders,
    ]
)
export Descriptor_Unit_Truck is TEntityDescriptor(
    ModulesDescriptors = [
        TGenericMovementModuleDescriptor(),
        TOrderConfigModuleDescriptor(ValidOrders = ~/Orders_Truck),
        ~/SellModuleDescriptor,
    ]
)
export Descriptor_Unit_Jet is TEntityDescriptor(
    ModulesDescriptors = [
        AirplaneFlagsModuleDescriptor,
        TGenericMovementModuleDescriptor(),
        TOrderConfigModuleDescriptor(ValidOrders = ~/Orders_Jet),
    ]
)
"#;
        let orders = "Orders_Tank is [EOrderType/Stop, EOrderType/Move]\n\
                      Orders_Shared is [EOrderType/Stop]\n\
                      Orders_Truck is [EOrderType/Stop, EOrderType/Sell]\n\
                      Orders_Jet is [EOrderType/Stop, EOrderType/AirplaneEvacuate]\n";
        let (u_out, lists, u_n) = patch_units(units).unwrap();
        let (o_out, o_n) = patch_orders(orders, &lists).unwrap();
        assert_eq!((u_n, o_n), (2, 2));
        ndf::validate(&u_out).unwrap();
        ndf::validate(&o_out).unwrap();
        assert_eq!(u_out.matches(SELL_MODULE_ENTRY).count(), 2);
        let order_has_sell = |name: &str| {
            let blocks = ndf::scan(&o_out).unwrap();
            let b = ndf::read::select_block(&blocks, name).unwrap();
            o_out[b.span.clone()].contains(SELL_ORDER_ENTRY)
        };
        assert!(order_has_sell("Orders_Tank"));
        assert!(order_has_sell("Orders_Shared"));
        assert!(!order_has_sell("Orders_Jet"));
        assert_eq!(patch_units(&u_out).unwrap().2, 0);
        assert_eq!(patch_orders(&o_out, &lists).unwrap().1, 0);

        let missing_sell = r#"
export Descriptor_Unit_Tank is TEntityDescriptor(
    ModulesDescriptors = [
        TGenericMovementModuleDescriptor(),
        TOrderConfigModuleDescriptor(ValidOrders = ~/Orders_Tank),
    ]
)
"#;
        assert!(patch_units(missing_sell).is_err());
    }
}
