use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    sync::OnceLock,
};

use indexmap::IndexMap;
use ymb_sdk::{Result, ensure};

use super::{config::Config, contexts, data::*, parse};

const SCORE_TIE_EPS: f64 = 1e-6;
/// Specialties too common to count as a distinct capability.
const MINOR_SPECIALTIES: [&str; 6] = [
    "reservist",
    "militia",
    "instructor",
    "transport1",
    "transport2",
    "canbeairlifted",
];
/// Global non-forced saturation asymptote and half-saturation pool size at `deckTargetScale = 1.0`.
/// Keeps the largest All-Units decks cleanly inside 400–500 cards while leaving small pools untouched.
const DECK_ASYMPTOTE: f64 = 515.0;
const DECK_HALF_POOL: f64 = 460.0;
const DECK_HARD_CEILING: f64 = 490.0;
/// Contexts with at most this many eligible non-forced units incur zero redundancy/clone penalty.
const SMALL_POOL_THRESHOLD: usize = 90;

/// Dynamic structural profile of an entity, derived purely from parsed NDF fields and weapons
/// (zero hardcoded unit names or game-specific resistance indices).
pub(super) struct UnitProfile {
    fire_ground: f64,
    fire_at: f64,
    fire_aa: f64,
    fire_indirect: f64,
    firepower: f64,
    max_ap: f64,
    max_range: f64,
    survivability: f64,
    mobility: f64,
    utility: f64,
    supply_cap: f64,
    is_command: bool,
    is_supply: bool,
    is_fob: bool,
    is_indirect: bool,
    is_mlrs: bool,
    is_smoke: bool,
    is_aa: bool,
    is_radar_aa: bool,
    is_sead: bool,
    is_at: bool,
    is_atgm: bool,
    is_forward: bool,
    is_armed: bool,
    is_unarmed_taxi: bool,
    role_bits: u32,
    weapon_sig: Vec<u32>,
    role_key: String,
}

fn notable_specialty(s: &str) -> bool {
    !MINOR_SPECIALTIES.contains(&s)
}

/// Profiles depend on the source data and pass settings, never on a particular
/// division or mode. Share them across jobs and skip unused entities entirely.
pub(super) struct Profiles<'a> {
    entities: &'a [Entity],
    weapons: &'a Weapons,
    ammo: &'a Ammunition,
    config: &'a Config,
    values: Vec<OnceLock<UnitProfile>>,
}

impl<'a> Profiles<'a> {
    pub(super) fn new(
        entities: &'a [Entity],
        weapons: &'a Weapons,
        ammo: &'a Ammunition,
        config: &'a Config,
    ) -> Self {
        Self {
            entities,
            weapons,
            ammo,
            config,
            values: (0..entities.len()).map(|_| OnceLock::new()).collect(),
        }
    }
}

impl std::ops::Index<EntityId> for Profiles<'_> {
    type Output = UnitProfile;

    fn index(&self, id: EntityId) -> &Self::Output {
        self.values[id]
            .get_or_init(|| build_profile(&self.entities[id], self.weapons, self.ammo, self.config))
    }
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum TransportProfile {
    AirAssault,
    LineAssault,
    SupportTow,
    Command,
    BudgetUtility,
}

fn has_any_token(e: &Entity, needles: &[&str]) -> bool {
    e.tags
        .iter()
        .chain(&e.specialties)
        .chain(e.unit_role.iter())
        .chain(e.strategic_type.iter())
        .chain(e.moving_type.iter())
        .chain(e.pathfind_type.iter())
        .any(|v| needles.iter().any(|n| contains_ascii_ci(v, n)))
}

/// `low` is the lowercase damage family.
fn damage_family_bucket(low: &str, is_ap: bool, is_indirect: bool, is_aa: bool) -> u32 {
    if low.contains("flamme") || low.contains("thermobar") || low.contains("napalm") {
        1
    } else if low.contains("cluster") || low.contains("clu_") {
        2
    } else if low == "ap_missile" || low == "atgm" {
        3
    } else if is_ap {
        4
    } else if is_indirect {
        5
    } else if is_aa {
        6
    } else if low.contains("autocanon") || low.contains("gatling") {
        7
    } else if low.contains("balle") || low == "cac" {
        8
    } else {
        9
    }
}

fn range_bucket(range_gru: f64) -> u32 {
    if range_gru <= 500.0 {
        0
    } else if range_gru <= 1400.0 {
        1
    } else if range_gru <= 2600.0 {
        2
    } else if range_gru <= 4500.0 {
        3
    } else if range_gru <= 9000.0 {
        4
    } else {
        5
    }
}

fn build_profile(e: &Entity, weapons: &Weapons, ammo: &Ammunition, config: &Config) -> UnitProfile {
    let (mut fire_ground, mut fire_at, mut fire_aa, mut fire_indirect) = (0.0, 0.0, 0.0, 0.0);
    let (mut max_ground, mut max_helo, mut max_plane, mut max_ap) =
        (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let (
        mut is_indirect,
        mut is_mlrs,
        mut is_smoke,
        mut is_at,
        mut is_atgm,
        mut is_cluster,
        mut is_flame,
        mut is_armed,
        mut has_radar_trait,
        mut has_sead_trait,
    ) = (
        false, false, false, false, false, false, false, false, false, false,
    );
    let mut weapon_sig = Vec::new();

    for wname in &e.weapon_descriptor_names {
        let Some(w) = weapons.get(wname) else {
            continue;
        };
        for mount in &w.mounted_weapons {
            let Some(a) = ammo.get(&mount.ammunition_name) else {
                continue;
            };
            is_armed = true;
            for tr in &mount.traits {
                if tr.contains("radar") || tr == "rad" {
                    has_radar_trait = true;
                }
                if tr.contains("sead") || tr.contains("antiradar") {
                    has_sead_trait = true;
                }
            }
            let gr = a.maximum_range_gru.unwrap_or(0.0).max(0.0);
            let hr = a.maximum_range_helicopter_gru.unwrap_or(0.0).max(0.0);
            let pr = a.maximum_range_airplane_gru.unwrap_or(0.0).max(0.0);
            max_ground = max_ground.max(gr);
            max_helo = max_helo.max(hr);
            max_plane = max_plane.max(pr);

            let shots = a.shots_count_per_salvo.unwrap_or(1.0).max(1.0);
            let mount_indirect = a.tir_indirect.unwrap_or(false)
                || (a.can_shoot_on_position.unwrap_or(false) && gr >= 4000.0);
            let mount_smoke = a.has_smoke.unwrap_or(false);
            let fam = a.damage_family.as_deref().unwrap_or("");
            let fam_low = fam.to_ascii_lowercase();
            let ap_family = a.piercing_weapon.unwrap_or(false)
                || a.tandem_charge.unwrap_or(false)
                || parse::is_armor_piercing_family(fam);
            let ap = if ap_family {
                a.armor_penetration.unwrap_or(0.0).max(0.0)
            } else {
                0.0
            };
            max_ap = max_ap.max(ap);
            let mount_at = ap_family
                && (ap >= 10.0
                    || a.tandem_charge.unwrap_or(false)
                    || matches!(
                        fam_low.as_str(),
                        "ap_missile" | "roquette_ap" | "clu_sol_ap" | "cluster" | "atgm"
                    ));
            let mount_atgm = mount_at
                && (matches!(fam_low.as_str(), "ap_missile" | "atgm")
                    || (a.is_fire_and_forget.unwrap_or(false) && gr >= 1500.0));
            let mount_aa = pr > 0.0 || (hr > 0.0 && hr >= gr);

            is_indirect |= mount_indirect;
            is_mlrs |= mount_indirect && (shots * mount.weapon_count.max(1.0)) >= 6.0;
            is_smoke |= mount_smoke;
            is_at |= mount_at;
            is_atgm |= mount_atgm;
            is_cluster |= fam_low.contains("cluster") || fam_low.contains("clu_");
            is_flame |= fam_low.contains("flamme")
                || fam_low.contains("thermobar")
                || fam_low.contains("napalm");

            let phys = a.physical_damages.unwrap_or(0.0).max(0.0);
            let sup = a.suppress_damages.unwrap_or(0.0).max(0.0) * 0.004;
            let count = mount.weapon_count.max(1.0);
            let salves = w
                .salves
                .get(mount.ammo_box_index)
                .copied()
                .unwrap_or(4.0)
                .clamp(1.0, 20.0);
            let acc = a
                .accuracy_stationary
                .or(a.accuracy_moving)
                .unwrap_or(50.0)
                .clamp(10.0, 100.0)
                / 100.0;
            let splash = 1.0
                + (a.radius_splash_physical_damages_gru.unwrap_or(0.0).max(0.0) / 150.0).min(2.0);
            let pen_mult = 1.0
                + (ap / 18.0).min(1.5)
                + if a.tandem_charge.unwrap_or(false) {
                    0.3
                } else {
                    0.0
                };
            let mount_range = gr.max(hr).max(pr);
            let reach = 1.0 + (mount_range / 6000.0).min(1.5);
            let rate = 1.0 / (1.0 + a.time_between_two_salvos.unwrap_or(4.0).max(0.5) / 10.0);
            let burst = ((phys + sup)
                * shots.sqrt()
                * count.sqrt()
                * acc
                * splash
                * pen_mult
                * reach
                * rate)
                * (1.0 + (salves.ln() * 0.2));
            let val = burst.ln_1p();

            if mount_indirect {
                fire_indirect += val;
            } else if mount_aa {
                fire_aa += val;
            }
            if mount_at {
                fire_at += val;
            }
            if !mount_indirect && gr > 0.0 {
                fire_ground += val;
            }

            let fam_b = damage_family_bucket(&fam_low, ap_family, mount_indirect, mount_aa);
            let rng_b = range_bucket(mount_range);
            let ap_b = ((ap / 5.0).floor() as u32).min(7);
            let sig_flags = (u32::from(mount_indirect))
                | (u32::from(mount_aa) << 1)
                | (u32::from(mount_smoke) << 2)
                | (u32::from(mount_atgm) << 3);
            weapon_sig.push((fam_b << 11) | (ap_b << 8) | (rng_b << 4) | sig_flags);
        }
    }
    weapon_sig.sort_unstable();
    weapon_sig.dedup();

    let firepower = fire_ground + fire_at * 0.55 + fire_aa * 0.85 + fire_indirect;
    let max_range = max_ground.max(max_helo).max(max_plane);

    let is_aa = max_plane > 0.0 || (max_helo > 0.0 && max_helo >= max_ground);
    let is_radar_aa = is_aa && (has_radar_trait || has_any_token(e, &["aaradar", "radar"]));
    let is_sead = has_sead_trait
        || has_any_token(e, &["sead", "antiradar"])
        || e.name.to_ascii_lowercase().contains("_sead");
    let is_command = command(e);
    let is_supply = e.has_supply_module || config.supply_patterns.is_match(&e.name);
    let supply_cap = e.supply_capacity.unwrap_or(0.0).max(0.0);
    let is_fob = is_supply
        && (e.kind == Kind::Building
            || (supply_cap >= 10_000.0 && e.max_speed_kmph.unwrap_or(0.0) <= 0.1));
    let is_forward = e.deployment_shift_gru.unwrap_or(0.0) > 0.0;
    let is_amphibious =
        has_any_token(e, &["amphib", "hover", "naval"]) || matches!(mobility(e), "Hover" | "Naval");
    let is_ew = e.hit_roll_ecm.unwrap_or(0.0).abs() >= 0.45
        || has_any_token(e, &["electronicwarfare", "jammer", "singint", "sigint"]);
    let is_unarmed_taxi =
        !is_armed && !is_command && !is_supply && !e.transportable_tags.is_empty();

    let hp = e.max_physical_damages.unwrap_or(6.0).max(1.0).ln_1p();
    let armor = e.front_armor.unwrap_or(0.0) * 0.12
        + e.side_armor.unwrap_or(0.0) * 0.05
        + e.top_armor.unwrap_or(0.0) * 0.08;
    let ecm = e.hit_roll_ecm.unwrap_or(0.0).abs() * 2.0;
    let stealth = e.concealment_bonus.unwrap_or(1.0).max(0.0).ln_1p();
    let survivability = hp + armor + ecm + stealth * 0.6;

    let speed = e.max_speed_kmph.unwrap_or(0.0).max(0.0)
        * e.speed_bonus_factor_on_road.unwrap_or(1.0).max(1.0);
    let mob_bonus = match mobility(e) {
        "Plane" => 3.5,
        "Helicopter" => 2.5,
        "Building" => 0.0,
        _ => 1.0,
    };
    let mobility_val = (speed / 40.0).ln_1p() + mob_bonus + if is_forward { 0.8 } else { 0.0 };

    let supply_val = supply_cap.ln_1p() * 0.4;
    let optics = (e.optical_strength.unwrap_or(0.0)
        + e.air_optical_strength.unwrap_or(0.0) * 0.5
        + e.vision_range.unwrap_or(0.0) * 0.1)
        .max(0.0)
        .ln_1p()
        * 0.3;
    let positive_specs = e
        .specialties
        .iter()
        .filter(|s| notable_specialty(s))
        .count();
    let spec_bonus = (positive_specs as f64).min(4.0) * 0.25
        + if is_command { 1.2 } else { 0.0 }
        + if is_smoke { 0.3 } else { 0.0 }
        + if is_sead { 0.5 } else { 0.0 }
        + if is_ew { 0.4 } else { 0.0 };
    let utility = supply_val + optics + spec_bonus;

    let role_bits = (u32::from(is_command))
        | (u32::from(is_supply) << 1)
        | (u32::from(is_fob) << 2)
        | (u32::from(is_indirect) << 3)
        | (u32::from(is_mlrs) << 4)
        | (u32::from(is_smoke) << 5)
        | (u32::from(is_aa) << 6)
        | (u32::from(is_radar_aa) << 7)
        | (u32::from(is_sead) << 8)
        | (u32::from(is_at) << 9)
        | (u32::from(is_atgm) << 10)
        | (u32::from(is_cluster) << 11)
        | (u32::from(is_flame) << 12)
        | (u32::from(is_forward) << 13)
        | (u32::from(is_amphibious) << 14)
        | (u32::from(is_ew) << 15);
    let role_key = format!(
        "{}_{}_{:04x}",
        sanitize(semantic_type(e)),
        platform(e),
        role_bits
    );

    UnitProfile {
        fire_ground,
        fire_at,
        fire_aa,
        fire_indirect,
        firepower,
        max_ap,
        max_range,
        survivability,
        mobility: mobility_val,
        utility,
        supply_cap,
        is_command,
        is_supply,
        is_fob,
        is_indirect,
        is_mlrs,
        is_smoke,
        is_aa,
        is_radar_aa,
        is_sead,
        is_at,
        is_atgm,
        is_forward,
        is_armed,
        is_unarmed_taxi,
        role_bits,
        weapon_sig,
        role_key,
    }
}

/// Canonical candidate comparison for `max_by`:
/// - Scores are compared on a fixed `SCORE_TIE_EPS` grid, which keeps the
///   ordering transitive so the winner never depends on candidate order.
/// - ONLY when scores land on the same grid step: prefers configured coalition
///   default country (e.g., `US` for NATO/Blue, `SOV` for PACT/Red — lower
///   `country_rank` wins), then falls back to deterministic descriptor name ordering.
fn cmp_candidate(
    score_a: f64,
    entity_a: &Entity,
    score_b: f64,
    entity_b: &Entity,
    coalition: &str,
    config: &Config,
) -> Ordering {
    let step = |s: f64| (s / SCORE_TIE_EPS).round() as i64;
    step(score_a)
        .cmp(&step(score_b))
        .then_with(|| {
            config
                .country_rank(entity_b, coalition)
                .cmp(&config.country_rank(entity_a, coalition))
        })
        .then_with(|| name_cmp(&entity_b.name, &entity_a.name))
}

/// Computes pool-relative percentile ranks `[0.0, 1.0]` for a slice of values.
fn percentiles(values: &[f64]) -> Vec<f64> {
    let n = values.len();
    if n <= 1 {
        return vec![0.5; n];
    }
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| values[a].total_cmp(&values[b]));
    let mut ranks = vec![0.0; n];
    let denom = (n - 1) as f64;
    let mut i = 0;
    while i < n {
        let mut j = i + 1;
        while j < n && (values[order[j]] - values[order[i]]).abs() < 1e-9 {
            j += 1;
        }
        let avg = ((i + j - 1) as f64 * 0.5) / denom;
        for &idx in &order[i..j] {
            ranks[idx] = avg;
        }
        i = j;
    }
    ranks
}

fn category_weight(cat: &str) -> f64 {
    match cat {
        "Infantry" => 1.30,
        "Tanks" => 1.20,
        "Planes" => 1.10,
        "Recons" => 1.00,
        "Helis" => 0.95,
        "Art" => 0.90,
        "DCA" => 0.85,
        "Logistic" => 0.55,
        _ => 0.75,
    }
}

fn raw_category_demand(pool_len: usize, cat: &str, config: &Config) -> f64 {
    if pool_len == 0 {
        return 0.0;
    }
    let base = if pool_len <= 8 {
        pool_len as f64
    } else {
        (8.0 + ((pool_len - 8) as f64).powf(0.70) * 1.15) * category_weight(cat)
    };
    (base * config.target_scale).min(pool_len as f64)
}

/// Computes per-category target ceilings subject to a smooth global deck budget so that:
/// - Small decks (`<= 80` eligible units) take their natural unconstrained counts.
/// - Large pools (`SIDE_*`, `ALL_*`) compress smoothly to a readable, tactical deck
///   (400–500 cards max for All Units at `deckTargetScale = 1.0`).
fn compute_category_targets<'a>(
    ordered_cats: &[&'a str],
    by_cat: &HashMap<&'a str, Vec<&RuleEntry>>,
    cat_counts: &HashMap<&'a str, usize>,
    forced_total: usize,
    cat_cap: usize,
    config: &Config,
) -> HashMap<&'a str, usize> {
    let total_pool: usize = ordered_cats
        .iter()
        .map(|cat| by_cat.get(cat).map_or(0, Vec::len))
        .sum();
    if total_pool == 0 || cat_cap == 0 {
        return HashMap::new();
    }

    let mut caps: HashMap<&'a str, usize> = HashMap::new();
    // Keep floating-point sums and tie handling independent of randomized hash order.
    let mut demands = IndexMap::new();
    for &cat in ordered_cats {
        let pool_len = by_cat.get(cat).map_or(0, Vec::len);
        if pool_len == 0 {
            continue;
        }
        let already = cat_counts.get(cat).copied().unwrap_or(0);
        let rem = cat_cap.saturating_sub(already).min(pool_len);
        if rem == 0 {
            continue;
        }
        caps.insert(cat, rem);
        demands.insert(
            cat,
            raw_category_demand(pool_len, cat, config).min(rem as f64),
        );
    }

    let sum_demand: f64 = demands.values().sum();
    let global_budget: f64 = if total_pool <= 80 {
        sum_demand
    } else {
        let n = total_pool as f64;
        let smooth = (DECK_ASYMPTOTE * n / (n + DECK_HALF_POOL)) * config.target_scale;
        let hard_non_forced = ((DECK_HARD_CEILING * config.target_scale).round() as usize)
            .saturating_sub(forced_total);
        smooth.min(hard_non_forced as f64).max(demands.len() as f64)
    };

    let mut targets: HashMap<&'a str, usize> = HashMap::new();
    if sum_demand <= global_budget + 1e-6 {
        for (&cat, &dem) in &demands {
            let cap = caps[cat];
            targets.insert(cat, (dem.round() as usize).clamp(1, cap));
        }
        return targets;
    }

    // Water-filling proportional allocation respecting each category's `[1, cap]` bounds.
    let mut remaining_budget = global_budget;
    let mut flexible: Vec<&'a str> = demands.keys().copied().collect();
    while !flexible.is_empty() && remaining_budget > 0.5 {
        let flex_sum: f64 = flexible.iter().map(|c| demands[c]).sum();
        if flex_sum <= 1e-9 {
            break;
        }
        let scale = remaining_budget / flex_sum;
        let mut locked_any = false;
        let mut next_flex = Vec::with_capacity(flexible.len());
        for &cat in &flexible {
            let alloc = demands[cat] * scale;
            let cap = caps[cat] as f64;
            if alloc >= cap {
                targets.insert(cat, caps[cat]);
                remaining_budget = (remaining_budget - cap).max(0.0);
                locked_any = true;
            } else if alloc <= 1.0 {
                targets.insert(cat, 1);
                remaining_budget = (remaining_budget - 1.0).max(0.0);
                locked_any = true;
            } else {
                next_flex.push(cat);
            }
        }
        if !locked_any {
            for &cat in &next_flex {
                let alloc = (demands[cat] * scale).round() as usize;
                targets.insert(cat, alloc.clamp(1, caps[cat]));
            }
            break;
        }
        flexible = next_flex;
    }
    for &cat in demands.keys() {
        targets.entry(cat).or_insert(1);
    }
    targets
}

/// Normalized feature vector per candidate in a category for structural similarity.
#[derive(Clone, Copy)]
struct NormVec {
    cost_log: f64,
    fire_ground: f64,
    fire_at: f64,
    fire_aa: f64,
    fire_indirect: f64,
}

fn sorted_jaccard(a: &[u32], b: &[u32]) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let (mut i, mut j, mut inter) = (0, 0, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            Ordering::Equal => {
                inter += 1;
                i += 1;
                j += 1;
            }
            Ordering::Less => i += 1,
            Ordering::Greater => j += 1,
        }
    }
    let union = a.len() + b.len() - inter;
    inter as f64 / union.max(1) as f64
}

fn structural_similarity(
    ea: &Entity,
    pa: &UnitProfile,
    va: &NormVec,
    eb: &Entity,
    pb: &UnitProfile,
    vb: &NormVec,
) -> f64 {
    if platform(ea) != platform(eb) {
        return 0.25;
    }
    if pa.is_command != pb.is_command || pa.is_supply != pb.is_supply || pa.is_fob != pb.is_fob {
        return 0.20;
    }
    // Bitwise tactical capability Jaccard (excluding the 3 gated bits above).
    let mask = !0b111u32;
    let ba = pa.role_bits & mask;
    let bb = pb.role_bits & mask;
    let role_sim = if ba == 0 && bb == 0 {
        1.0
    } else {
        let inter = (ba & bb).count_ones() as f64;
        let union = (ba | bb).count_ones() as f64;
        inter / union.max(1.0)
    };

    let weapon_sim = sorted_jaccard(&pa.weapon_sig, &pb.weapon_sig);

    // Weighted stat proximity: uses real physical deltas (armor, AP, HP, cost, range, speed, supply)
    // alongside category percentiles so distinct flagships stay well below clone cutoff while
    // cross-nation identical clones score ~1.00.
    let cost_diff = ((va.cost_log - vb.cost_log).abs() / 0.9).min(1.0);
    let armor_diff =
        ((ea.front_armor.unwrap_or(0.0) - eb.front_armor.unwrap_or(0.0)).abs() / 10.0).min(1.0);
    let hp_diff =
        ((ea.max_physical_damages.unwrap_or(6.0) - eb.max_physical_damages.unwrap_or(6.0)).abs()
            / 6.0)
            .min(1.0);
    let ap_diff = ((pa.max_ap - pb.max_ap).abs() / 7.0).min(1.0);
    let rng_diff = ((pa.max_range - pb.max_range).abs() / 1500.0).min(1.0);
    let spd_diff = ((ea.max_speed_kmph.unwrap_or(0.0) - eb.max_speed_kmph.unwrap_or(0.0)).abs()
        / 60.0)
        .min(1.0);
    let sup_diff = (((pa.supply_cap + 1.0).ln() - (pb.supply_cap + 1.0).ln()).abs() / 1.5).min(1.0);

    let dist = 0.20 * cost_diff
        + 0.14 * armor_diff
        + 0.14 * ap_diff
        + 0.10 * hp_diff
        + 0.10 * rng_diff
        + 0.08 * spd_diff
        + 0.06 * sup_diff
        + 0.05 * (va.fire_ground - vb.fire_ground).abs()
        + 0.05 * (va.fire_at - vb.fire_at).abs()
        + 0.04 * (va.fire_aa - vb.fire_aa).abs()
        + 0.04 * (va.fire_indirect - vb.fire_indirect).abs();
    let stat_sim = (1.0 - dist).clamp(0.0, 1.0);

    (0.22 * role_sim + 0.30 * weapon_sim + 0.48 * stat_sim).clamp(0.0, 1.0)
}

fn is_self_propelled_airliftable(unit: &Entity, legal: &[EntityId], entities: &[Entity]) -> bool {
    // Motorized/self-propelled vehicles whose ONLY legal carriers are airlift aircraft/helicopters
    // drive on their own wheels/tracks instead of spawning forced inside a slingload helicopter.
    unit.max_speed_kmph.unwrap_or(0.0) >= 25.0
        && !matches!(platform(unit), "dismounted_infantry" | "towable")
        && !legal.is_empty()
        && legal.iter().all(|&id| contexts::is_air(&entities[id]))
}

fn classify_transport_profile(e: &Entity, p: &UnitProfile) -> TransportProfile {
    if platform(e) == "towable" {
        return TransportProfile::SupportTow;
    }
    if p.is_command {
        return TransportProfile::Command;
    }
    if p.is_forward
        || category(e) == "Recons"
        || e.specialties.iter().any(|s| {
            matches!(
                s.as_str(),
                "sf" | "airborne" | "heli" | "para" | "recon" | "reco"
            )
        })
    {
        return TransportProfile::AirAssault;
    }
    if category(e) == "Infantry" && (p.is_at || p.firepower >= 1.5) && e.cost >= 35.0 {
        return TransportProfile::LineAssault;
    }
    TransportProfile::BudgetUtility
}

type TransportCache = HashMap<(TransportProfile, Vec<EntityId>), Option<EntityId>>;

fn pick_transport(
    entry: &RuleEntry,
    profiles: &Profiles<'_>,
    ctx: &Context,
    deck_included: &[bool],
    cache: &mut TransportCache,
) -> Option<EntityId> {
    let entities = profiles.entities;
    let config = profiles.config;
    let unit = &entities[entry.entity];
    let legal = &entry.transports;
    if legal.is_empty() || is_self_propelled_airliftable(unit, legal, entities) {
        return None;
    }
    let max_cost = unit.cost.max(0.0) * config.transport_cost_ratio;
    let cands: Vec<EntityId> = legal
        .iter()
        .copied()
        .filter(|&tid| deck_included[tid] && entities[tid].cost <= max_cost + 1e-6)
        .collect();
    if cands.len() <= 1 {
        return cands.first().copied();
    }
    let need = classify_transport_profile(unit, &profiles[entry.entity]);
    let key = (need, cands);
    if let Some(&winner) = cache.get(&key) {
        return winner;
    }
    let cands = &key.1;
    let speeds: Vec<f64> = cands
        .iter()
        .map(|&id| entities[id].max_speed_kmph.unwrap_or(0.0))
        .collect();
    let armors: Vec<f64> = cands
        .iter()
        .map(|&id| entities[id].front_armor.unwrap_or(0.0))
        .collect();
    let fires: Vec<f64> = cands.iter().map(|&id| profiles[id].firepower).collect();
    let costs: Vec<f64> = cands.iter().map(|&id| entities[id].cost).collect();
    let p_spd = percentiles(&speeds);
    let p_arm = percentiles(&armors);
    let p_fir = percentiles(&fires);
    let p_cst = percentiles(&costs);

    let winner = cands
        .iter()
        .enumerate()
        .max_by(|&(ia, &a), &(ib, &b)| {
            let score = |i: usize, id: EntityId| -> f64 {
                let t = &entities[id];
                let air = contexts::is_air(t);
                let armed = profiles[id].is_armed;
                let sell = if t.is_sellable { 0.35 } else { 0.0 };
                let cheap = 1.0 - p_cst[i];
                match need {
                    TransportProfile::AirAssault => {
                        (if air { 0.65 } else { 0.0 })
                            + 0.45 * p_spd[i]
                            + 0.20 * p_fir[i]
                            + 0.15 * cheap
                            + sell * 0.5
                    }
                    TransportProfile::LineAssault => {
                        (if air { -0.40 } else { 0.15 })
                            + (if armed { 0.40 } else { 0.0 })
                            + 0.45 * p_fir[i]
                            + 0.35 * p_arm[i]
                            + 0.25 * p_spd[i]
                            + sell * 0.3
                    }
                    TransportProfile::SupportTow => {
                        (if air { -0.60 } else { 0.20 })
                            + 0.55 * cheap
                            + 0.40 * p_spd[i]
                            + sell * 1.1
                            - if armed { 0.25 } else { 0.0 }
                    }
                    TransportProfile::Command => {
                        (if air { -0.20 } else { 0.15 })
                            + 0.45 * p_arm[i]
                            + 0.35 * p_spd[i]
                            + 0.20 * cheap
                            + sell * 0.6
                    }
                    TransportProfile::BudgetUtility => {
                        (if air { -0.50 } else { 0.15 })
                            + 0.50 * cheap
                            + 0.35 * p_spd[i]
                            + 0.15 * p_arm[i]
                            + sell * 0.8
                    }
                }
            };
            cmp_candidate(
                score(ia, a),
                &entities[a],
                score(ib, b),
                &entities[b],
                &ctx.coalition,
                config,
            )
        })
        .map(|(_, &id)| id);
    cache.insert(key, winner);
    winner
}

#[expect(clippy::too_many_arguments)]
fn register_pack(
    ctx: &Context,
    mode: Mode,
    entry: &RuleEntry,
    transport: Option<EntityId>,
    entities: &[Entity],
    packs: &mut IndexMap<String, Pack>,
    tag: &str,
    xp: usize,
    number: usize,
) -> String {
    // Keep the original generated pack namespace for existing deck references.
    let pack_part = |id: EntityId| {
        let name = &entities[id].name;
        sanitize(name.strip_prefix("Descriptor_Unit_").unwrap_or(name))
    };
    let transport_part = transport
        .map(pack_part)
        .unwrap_or_else(|| "NoTransport".into());
    let name = format!(
        "Descriptor_Deck_Pack_{}_{}_{}__{}_{}_{}_{}",
        sanitize(tag),
        ctx.code,
        pack_part(entry.entity),
        transport_part,
        mode.suffix(),
        xp,
        number
    );
    packs.entry(name.clone()).or_insert_with(|| Pack {
        descriptor_name: name.clone(),
        unit: entry.entity,
        transport,
        xp,
        number,
    });
    name
}

/// Adaptive pool-relative tactical premade deck builder with clone sacrifice and
/// pure preferred-country tie-breaking.
pub(super) fn build(
    ctx: &Context,
    mode: Mode,
    entries: &[RuleEntry],
    deck_included: &[bool],
    profiles: &Profiles<'_>,
    packs: &mut IndexMap<String, Pack>,
    tag: &str,
) -> Result<Vec<DeckCard>> {
    let entities = profiles.entities;
    let config = profiles.config;
    let preferred_xp = config.mode_veterancy(mode);
    let cat_cap = config
        .max_category_cards
        .unwrap_or(config.slots)
        .min(config.slots);

    // Group buyable & premade-eligible entries by category (preserving custom FactoryTypes).
    let mut by_cat: HashMap<&str, Vec<&RuleEntry>> = HashMap::new();
    let mut forced_by_cat: HashMap<&str, Vec<&RuleEntry>> = HashMap::new();
    for entry in entries {
        if !deck_included[entry.entity]
            || contexts::pack_profile(&entry.rule, preferred_xp).is_none()
        {
            continue;
        }
        let e = &entities[entry.entity];
        let cat = category(e);
        if config.forced(e, ctx, mode) {
            forced_by_cat.entry(cat).or_default().push(entry);
        } else {
            by_cat.entry(cat).or_default().push(entry);
        }
    }

    let mut extra_cats: Vec<&str> = forced_by_cat
        .keys()
        .chain(by_cat.keys())
        .copied()
        .filter(|c| !CATEGORIES.contains(c))
        .collect();
    extra_cats.sort_by(|a, b| name_cmp(a, b));
    extra_cats.dedup();
    let mut ordered_cats: Vec<&str> = CATEGORIES.to_vec();
    ordered_cats.extend(extra_cats);

    let mut chosen: Vec<(&RuleEntry, bool)> = Vec::new();
    let mut chosen_ids: HashSet<EntityId> = HashSet::new();
    let mut cat_counts: HashMap<&str, usize> = HashMap::new();

    // Step 1: Forced units first (error on category overflow rather than silently dropping).
    for &cat in &ordered_cats {
        if let Some(list) = forced_by_cat.get(cat) {
            let unique_forced: Vec<&RuleEntry> = list
                .iter()
                .copied()
                .filter(|r| chosen_ids.insert(r.entity))
                .collect();
            ensure(
                unique_forced.len() <= cat_cap,
                format!(
                    "Forced premade units in category '{cat}' ({}) exceed category limit ({cat_cap}) for {} ({}).",
                    unique_forced.len(),
                    ctx.code,
                    mode.name(),
                ),
                "Reduce deckForcedUnitPatterns or raise deckSlotCount / deckMaxCategoryCards.",
            )?;
            for entry in unique_forced {
                chosen.push((entry, true));
                *cat_counts.entry(cat).or_default() += 1;
            }
        }
    }

    let forced_total = chosen.len();
    let total_pool: usize = ordered_cats
        .iter()
        .map(|cat| by_cat.get(cat).map_or(0, Vec::len))
        .sum();
    let targets = compute_category_targets(
        &ordered_cats,
        &by_cat,
        &cat_counts,
        forced_total,
        cat_cap,
        config,
    );

    // Context-level adaptive redundancy pressure:
    // 0.0 on small pools (<= 90 units -> penalty completely inactive), ramping smoothly to 1.0 on coalition/all-units pools.
    let ctx_pressure = if total_pool <= SMALL_POOL_THRESHOLD {
        0.0
    } else {
        ((total_pool - SMALL_POOL_THRESHOLD) as f64 / 1400.0)
            .clamp(0.0, 1.0)
            .sqrt()
    };

    // Step 2: Per-category pool-relative quality + tactical coverage + adaptive clone sacrifice
    let mut global_has_command = chosen.iter().any(|(r, _)| profiles[r.entity].is_command);

    for &cat in &ordered_cats {
        let Some(pool) = by_cat.get(cat) else {
            continue;
        };
        let target = targets.get(cat).copied().unwrap_or(0);
        if pool.is_empty() || target == 0 {
            continue;
        }

        let costs: Vec<f64> = pool.iter().map(|r| entities[r.entity].cost).collect();
        let f_gnd: Vec<f64> = pool
            .iter()
            .map(|r| profiles[r.entity].fire_ground)
            .collect();
        let f_at: Vec<f64> = pool.iter().map(|r| profiles[r.entity].fire_at).collect();
        let f_aa: Vec<f64> = pool.iter().map(|r| profiles[r.entity].fire_aa).collect();
        let f_ind: Vec<f64> = pool
            .iter()
            .map(|r| profiles[r.entity].fire_indirect)
            .collect();
        let fires: Vec<f64> = pool.iter().map(|r| profiles[r.entity].firepower).collect();
        let survs: Vec<f64> = pool
            .iter()
            .map(|r| profiles[r.entity].survivability)
            .collect();
        let mobs: Vec<f64> = pool.iter().map(|r| profiles[r.entity].mobility).collect();
        let utils: Vec<f64> = pool.iter().map(|r| profiles[r.entity].utility).collect();
        let vols: Vec<f64> = pool
            .iter()
            .map(|r| {
                contexts::pack_profile(&r.rule, preferred_xp)
                    .map_or(1.0, |(_, n, m)| (n * m) as f64)
                    .ln_1p()
            })
            .collect();

        let p_cost = percentiles(&costs);
        let p_fgnd = percentiles(&f_gnd);
        let p_fat = percentiles(&f_at);
        let p_faa = percentiles(&f_aa);
        let p_find = percentiles(&f_ind);
        let p_fire = percentiles(&fires);
        let p_surv = percentiles(&survs);
        let p_mob = percentiles(&mobs);
        let p_util = percentiles(&utils);
        let p_vol = percentiles(&vols);

        let norm_vecs: Vec<NormVec> = (0..pool.len())
            .map(|i| NormVec {
                cost_log: (costs[i].max(0.0) + 10.0).ln(),
                fire_ground: p_fgnd[i],
                fire_at: p_fat[i],
                fire_aa: p_faa[i],
                fire_indirect: p_find[i],
            })
            .collect();

        // Pure tactical quality — zero country score bias so identical units truly tie.
        let base_quality: Vec<f64> = (0..pool.len())
            .map(|i| {
                let p = &profiles[pool[i].entity];
                let (wf, ws, wm, wu, wv) = match cat {
                    "Logistic" => (0.10, 0.25, 0.20, 0.35, 0.10),
                    "Recons" => (0.20, 0.20, 0.20, 0.35, 0.05),
                    "Tanks" => (0.44, 0.34, 0.12, 0.05, 0.05),
                    "Art" | "DCA" | "Planes" => (0.45, 0.15, 0.15, 0.15, 0.10),
                    _ => (0.38, 0.25, 0.15, 0.12, 0.10),
                };
                let taxi_pen = if p.is_unarmed_taxi && ctx_pressure > 0.25 {
                    0.85 * ctx_pressure
                } else {
                    0.0
                };
                let role_bonus = if matches!(cat, "Tanks" | "Helis" | "Planes" | "Art" | "DCA")
                    && !p.is_armed
                    && !p.is_command
                {
                    -0.45 * ctx_pressure
                } else {
                    0.0
                };
                wf * p_fire[i]
                    + ws * p_surv[i]
                    + wm * p_mob[i]
                    + wu * p_util[i]
                    + wv * p_vol[i]
                    + role_bonus
                    - taxi_pen
            })
            .collect();

        let tier_of = |i: usize| -> usize {
            if p_cost[i] <= 0.33 {
                0
            } else if p_cost[i] <= 0.67 {
                1
            } else {
                2
            }
        };
        let tier_target = [0.25f64, 0.45, 0.30];

        let mut picked = vec![false; pool.len()];
        let mut max_sim = vec![0.0f64; pool.len()];
        let mut role_map: HashMap<&str, usize> = HashMap::new();
        let role_ids: Vec<usize> = pool
            .iter()
            .map(|r| {
                let next = role_map.len();
                *role_map
                    .entry(profiles[r.entity].role_key.as_str())
                    .or_insert(next)
            })
            .collect();
        let mut role_counts = vec![0usize; role_map.len()];
        let mut tier_counts = [0usize; 3];
        let mut seen_specs: HashSet<&str> = HashSet::new();
        let mut cat_has_fob = false;
        let mut added = 0usize;

        macro_rules! record_pick {
            ($idx:expr) => {{
                let idx = $idx;
                let entry = pool[idx];
                let pe = &entities[entry.entity];
                let pp = &profiles[entry.entity];
                let pv = &norm_vecs[idx];
                picked[idx] = true;
                added += 1;
                role_counts[role_ids[idx]] += 1;
                tier_counts[tier_of(idx)] += 1;
                seen_specs.extend(pe.specialties.iter().map(String::as_str));
                if pp.is_fob {
                    cat_has_fob = true;
                }
                if pp.is_command {
                    global_has_command = true;
                }
                if chosen_ids.insert(entry.entity) {
                    chosen.push((entry, false));
                    *cat_counts.entry(cat).or_default() += 1;
                }
                if added < target && ctx_pressure > 0.0 {
                    for j in 0..pool.len() {
                        if !picked[j] {
                            let sim = structural_similarity(
                                &entities[pool[j].entity],
                                &profiles[pool[j].entity],
                                &norm_vecs[j],
                                pe,
                                pp,
                                pv,
                            );
                            if sim > max_sim[j] {
                                max_sim[j] = sim;
                            }
                        }
                    }
                }
            }};
        }

        macro_rules! try_seed {
            ($pred:expr) => {{
                if added < target {
                    let pred = $pred;
                    if let Some(best_i) = (0..pool.len())
                        .filter(|&i| {
                            let e = &entities[pool[i].entity];
                            let p = &profiles[pool[i].entity];
                            !picked[i]
                                && !(cat_has_fob && p.is_fob && ctx_pressure > 0.0)
                                && pred(i, e, p)
                        })
                        .max_by(|&ia, &ib| {
                            cmp_candidate(
                                base_quality[ia],
                                &entities[pool[ia].entity],
                                base_quality[ib],
                                &entities[pool[ib].entity],
                                &ctx.coalition,
                                config,
                            )
                        })
                    {
                        record_pick!(best_i);
                    }
                }
            }};
        }

        match cat {
            "Logistic" => {
                try_seed!(|_, _, p: &UnitProfile| p.is_fob);
                try_seed!(|_, e: &Entity, p: &UnitProfile| p.is_supply
                    && !p.is_fob
                    && platform(e) == "rotary_wing");
                try_seed!(|_, e: &Entity, p: &UnitProfile| p.is_supply
                    && !p.is_fob
                    && platform(e) != "rotary_wing");
                try_seed!(|_, _, p: &UnitProfile| p.is_command);
            }
            "Infantry" => {
                if !global_has_command {
                    try_seed!(|_, _, p: &UnitProfile| p.is_command);
                }
                try_seed!(|_, _, p: &UnitProfile| p.is_atgm);
                try_seed!(|_, _, p: &UnitProfile| p.is_aa);
                try_seed!(|_, _, p: &UnitProfile| !p.is_command && !p.is_aa && p.fire_ground > 0.0);
            }
            "Art" => {
                try_seed!(|_, _, p: &UnitProfile| p.is_indirect && !p.is_mlrs);
                try_seed!(|_, _, p: &UnitProfile| p.is_mlrs);
                try_seed!(|_, _, p: &UnitProfile| p.is_smoke);
            }
            "Tanks" => {
                if !global_has_command {
                    try_seed!(|_, _, p: &UnitProfile| p.is_command);
                }
                try_seed!(|i, _, p: &UnitProfile| p.is_at && p_cost[i] >= 0.65);
                try_seed!(|i, _, p: &UnitProfile| p.is_at && p_cost[i] <= 0.45);
            }
            "Recons" => {
                if !global_has_command {
                    try_seed!(|_, _, p: &UnitProfile| p.is_command);
                }
                try_seed!(|_, e: &Entity, _| platform(e) == "rotary_wing");
                try_seed!(|_, e: &Entity, _| platform(e) == "dismounted_infantry");
                try_seed!(|_, e: &Entity, _| matches!(
                    platform(e),
                    "wheeled_vehicle" | "tracked_vehicle"
                ));
            }
            "DCA" => {
                try_seed!(|_, _, p: &UnitProfile| p.is_radar_aa);
                try_seed!(|_, _, p: &UnitProfile| p.is_aa && !p.is_radar_aa);
            }
            "Helis" => {
                try_seed!(|_, _, p: &UnitProfile| p.is_at);
                try_seed!(|_, _, p: &UnitProfile| p.is_aa);
            }
            "Planes" => {
                try_seed!(|_, _, p: &UnitProfile| p.is_aa);
                try_seed!(|_, _, p: &UnitProfile| p.is_sead);
                try_seed!(|_, _, p: &UnitProfile| p.is_at);
                try_seed!(|_, _, p: &UnitProfile| !p.is_aa && !p.is_sead && p.is_armed);
            }
            _ => {}
        }

        // Iterative stratified selection with rising strictness and clone sacrifice.
        while added < target {
            let fill_ratio = (added as f64 / target.max(1) as f64).clamp(0.0, 1.0);
            let global_fill = (chosen.len() as f64 / 350.0).clamp(0.0, 1.0);
            let strictness =
                (ctx_pressure * (0.35 + 0.45 * fill_ratio + 0.20 * global_fill)).clamp(0.0, 1.0);
            // Disabled on small pools (`ctx_pressure == 0.0`); tightens from ~0.97 -> ~0.94 as deck grows
            // so functionally identical clones are sacrificed while distinct flagships remain eligible.
            let clone_cutoff = if ctx_pressure > 0.0 {
                0.988 - 0.048 * strictness
            } else {
                2.0
            };

            let total_f = (added + 1) as f64;
            let eval_score = |i: usize| -> f64 {
                let e = &entities[pool[i].entity];
                let r_cnt = role_counts[role_ids[i]];
                let role_nov = 1.0 / (1.0 + r_cnt as f64);
                let t = tier_of(i);
                let tier_gap = (tier_target[t] - (tier_counts[t] as f64 / total_f)).max(0.0);
                let spec_nov = if e
                    .specialties
                    .iter()
                    .any(|s| notable_specialty(s) && !seen_specs.contains(s.as_str()))
                {
                    1.0
                } else {
                    0.0
                };
                let redundancy_pen = if strictness > 0.0 {
                    let excess = ((max_sim[i] - 0.65).max(0.0)) / 0.35;
                    strictness * 0.55 * excess * excess
                } else {
                    0.0
                };
                base_quality[i] + 0.22 * role_nov + 0.20 * tier_gap + 0.05 * spec_nov
                    - redundancy_pen
            };

            let best = (0..pool.len())
                .filter(|&i| {
                    if picked[i] {
                        return false;
                    }
                    let p = &profiles[pool[i].entity];
                    // One FOB is plenty when clone filtering is active (`FOB_US` / `FOB_SOV` already seeded).
                    if cat_has_fob && p.is_fob && ctx_pressure > 0.0 {
                        return false;
                    }
                    max_sim[i] < clone_cutoff
                })
                .map(|i| (i, eval_score(i)))
                .max_by(|&(ia, score_a), &(ib, score_b)| {
                    cmp_candidate(
                        score_a,
                        &entities[pool[ia].entity],
                        score_b,
                        &entities[pool[ib].entity],
                        &ctx.coalition,
                        config,
                    )
                });
            let Some((i, _)) = best else { break };

            record_pick!(i);
        }
    }

    // Step 3: Guarantee command unit if required and still missing (skip categories 100% full of forced cards).
    if config.require_command && !global_has_command {
        let cmd_entry = entries
            .iter()
            .filter(|r| {
                !chosen_ids.contains(&r.entity)
                    && profiles[r.entity].is_command
                    && deck_included[r.entity]
                    && contexts::pack_profile(&r.rule, preferred_xp).is_some()
                    && {
                        let cat = category(&entities[r.entity]);
                        let used = cat_counts.get(cat).copied().unwrap_or(0);
                        used < cat_cap
                            || chosen
                                .iter()
                                .any(|(c, forced)| !forced && category(&entities[c.entity]) == cat)
                    }
            })
            .max_by(|a, b| {
                let pa = &profiles[a.entity];
                let pb = &profiles[b.entity];
                let sa = pa.survivability + pa.utility + pa.firepower * 0.5;
                let sb = pb.survivability + pb.utility + pb.firepower * 0.5;
                cmp_candidate(
                    sa,
                    &entities[a.entity],
                    sb,
                    &entities[b.entity],
                    &ctx.coalition,
                    config,
                )
            });

        if let Some(cmd_entry) = cmd_entry {
            let cat = category(&entities[cmd_entry.entity]);
            let c = cat_counts.entry(cat).or_default();
            if *c >= cat_cap
                && let Some(pos) = chosen
                    .iter()
                    .rposition(|(r, forced)| !forced && category(&entities[r.entity]) == cat)
            {
                let removed = chosen.remove(pos);
                chosen_ids.remove(&removed.0.entity);
                *c -= 1;
            }
            if *c < cat_cap && chosen_ids.insert(cmd_entry.entity) {
                chosen.push((cmd_entry, false));
                *c += 1;
            }
        }
    }

    // Step 4: Sort deterministically by category, forced-first, cost descending, country rank on tie, then name.
    chosen.sort_by(|(a, fa), (b, fb)| {
        let ea = &entities[a.entity];
        let eb = &entities[b.entity];
        category_order(ea)
            .cmp(&category_order(eb))
            .then_with(|| name_cmp(category(ea), category(eb)))
            .then(fb.cmp(fa))
            .then_with(|| eb.cost.total_cmp(&ea.cost))
            .then_with(|| {
                config
                    .country_rank(ea, &ctx.coalition)
                    .cmp(&config.country_rank(eb, &ctx.coalition))
            })
            .then_with(|| name_cmp(&ea.name, &eb.name))
    });

    let mut cards = Vec::with_capacity(chosen.len());
    let mut transport_cache = TransportCache::new();
    for (entry, forced) in chosen {
        let Some((xp, number, _)) = contexts::pack_profile(&entry.rule, preferred_xp) else {
            continue;
        };
        let transport = pick_transport(entry, profiles, ctx, deck_included, &mut transport_cache);
        let pack = register_pack(
            ctx, mode, entry, transport, entities, packs, tag, xp, number,
        );
        cards.push(DeckCard {
            entity: entry.entity,
            transport,
            pack,
            forced,
        });
    }
    Ok(cards)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mk_unit(name: &str, country: &str, coal: &str, cat: &str, cost: f64) -> Entity {
        Entity {
            name: name.into(),
            country: Some(country.into()),
            coalition: Some(coal.into()),
            factory_type: Some(cat.into()),
            cost,
            max_physical_damages: Some(10.0),
            max_speed_kmph: Some(60.0),
            ..Entity::default()
        }
    }

    fn mk_ctx(code: &str, scope: Scope, coalition: &str, filter: Filter) -> Context {
        Context {
            code: code.into(),
            scope,
            coalition: coalition.into(),
            country_id: "YSM".into(),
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

    fn deck_mask(entities: &[Entity], ctx: &Context, mode: Mode, cfg: &Config) -> Vec<bool> {
        entities
            .iter()
            .map(|e| cfg.includes(e, ctx, mode, true))
            .collect()
    }

    fn build_for(
        ctx: &Context,
        mode: Mode,
        entries: &[RuleEntry],
        profiles: &Profiles<'_>,
        packs: &mut IndexMap<String, Pack>,
        tag: &str,
    ) -> Result<Vec<DeckCard>> {
        let mask = deck_mask(profiles.entities, ctx, mode, profiles.config);
        build(ctx, mode, entries, &mask, profiles, packs, tag)
    }

    #[test]
    fn pack_descriptors_keep_existing_names_with_and_without_transport() {
        let context = mk_ctx("ALL_BLUE", Scope::AllSide, "NATO", Filter::All);
        let units = [
            mk_unit("Descriptor_Unit_Sample_A", "A", "NATO", "Infantry", 1.),
            mk_unit("Descriptor_Unit_Carrier_B", "B", "NATO", "Logistic", 2.),
        ];
        let entry = RuleEntry {
            entity: 0,
            rule: Rule::fallback(),
            transports: vec![1],
        };
        let mut packs = IndexMap::new();
        for (transport, suffix) in [(Some(1), "Carrier_B"), (None, "NoTransport")] {
            let name = register_pack(
                &context,
                Mode::Balanced,
                &entry,
                transport,
                &units,
                &mut packs,
                "YSM",
                1,
                6,
            );
            assert_eq!(
                name,
                format!("Descriptor_Deck_Pack_YSM_ALL_BLUE_Sample_A__{suffix}_BAL_1_6")
            );
            assert_eq!(packs[&name].transport, transport);
        }
    }

    #[test]
    fn preferred_country_breaks_exact_ties_only_never_overrides_better_unit() {
        // Identical FOBs across COL, FR, US, SOV: NATO must pick US, PACT must pick SOV,
        // and only ONE FOB must be kept when pool has clone pressure.
        let mut entities = Vec::new();
        for (name, ctry, coal) in [
            ("Descriptor_Unit_FOB_COL", "COL", "NATO"),
            ("Descriptor_Unit_FOB_FR", "FR", "NATO"),
            ("Descriptor_Unit_FOB_US", "US", "NATO"),
            ("Descriptor_Unit_FOB_POL", "POL", "PACT"),
            ("Descriptor_Unit_FOB_SOV", "SOV", "PACT"),
        ] {
            let mut f = mk_unit(name, ctry, coal, "Logistic", 350.0);
            f.kind = Kind::Building;
            f.has_supply_module = true;
            f.supply_capacity = Some(16000.0);
            f.max_speed_kmph = Some(0.0);
            entities.push(f);
        }
        // Strictly better non-preferred supply heli vs weaker preferred supply heli.
        let mut sov_heli = mk_unit("Descriptor_Unit_Mi26_SOV", "SOV", "PACT", "Logistic", 120.0);
        sov_heli.spawn_type = Some("Helicopter".into());
        sov_heli.has_supply_module = true;
        sov_heli.supply_capacity = Some(3200.0);
        sov_heli.max_speed_kmph = Some(260.0);
        entities.push(sov_heli);

        let mut us_heli = mk_unit("Descriptor_Unit_UH60_US", "US", "NATO", "Logistic", 60.0);
        us_heli.spawn_type = Some("Helicopter".into());
        us_heli.has_supply_module = true;
        us_heli.supply_capacity = Some(600.0);
        us_heli.max_speed_kmph = Some(240.0);
        entities.push(us_heli);

        let mut cmd = mk_unit("Descriptor_Unit_CMD_US", "US", "NATO", "Logistic", 100.0);
        cmd.is_command_unit = true;
        entities.push(cmd);

        // Add enough distinct units so ctx_pressure > 0 (large pool).
        for i in 0..140 {
            let mut u = mk_unit(
                &format!("Descriptor_Unit_Tank_{i:03}_FR"),
                "FR",
                "NATO",
                "Tanks",
                60.0 + (i as f64) * 2.0,
            );
            u.front_armor = Some(4.0 + (i % 15) as f64);
            entities.push(u);
        }

        let cfg = Config::parse(
            &json!({ "deckSlotCount": 80, "unlimitedPackUnitCount": 999 }),
            "YSM",
        )
        .unwrap();
        let legal = contexts::legal_transports(&entities);
        let pool: Vec<_> = (0..entities.len()).collect();
        let entries = contexts::entries(&pool, &entities, Mode::Unlimited, &[], &legal, &cfg);

        let weapons = Weapons::new();
        let ammo = Ammunition::new();
        let profiles = Profiles::new(&entities, &weapons, &ammo, &cfg);
        // Both divisions reuse profiles but apply their own country preferences.
        let mut packs = IndexMap::new();
        let blue = build_for(
            &mk_ctx("ALL_BLUE", Scope::AllSide, "NATO", Filter::All),
            Mode::Unlimited,
            &entries,
            &profiles,
            &mut packs,
            "YSM",
        )
        .unwrap();
        let blue_fobs: Vec<&str> = blue
            .iter()
            .map(|c| entities[c.entity].name.as_str())
            .filter(|n| n.contains("_FOB_"))
            .collect();
        assert_eq!(blue_fobs, vec!["Descriptor_Unit_FOB_US"]);
        assert!(
            blue.iter()
                .any(|c| entities[c.entity].name == "Descriptor_Unit_Mi26_SOV"),
            "strictly better non-preferred unit must not be penalized"
        );

        // Red/PACT All-Units -> FOB_SOV wins tie, other FOBs sacrificed.
        let mut packs_red = IndexMap::new();
        let red = build_for(
            &mk_ctx("ALL_RED", Scope::AllSide, "PACT", Filter::All),
            Mode::Unlimited,
            &entries,
            &profiles,
            &mut packs_red,
            "YSM",
        )
        .unwrap();
        let red_fobs: Vec<&str> = red
            .iter()
            .map(|c| entities[c.entity].name.as_str())
            .filter(|n| n.contains("_FOB_"))
            .collect();
        assert_eq!(red_fobs, vec!["Descriptor_Unit_FOB_SOV"]);
    }

    #[test]
    fn adaptive_limits_cap_huge_pools_to_400_500_while_leaving_small_pools_unpenalized() {
        let cfg = Config::parse(
            &json!({ "deckSlotCount": 80, "unlimitedPackUnitCount": 999 }),
            "YSM",
        )
        .unwrap();

        // Give synthetic units distinct weapon loadouts / roles across tiers so real variety exists
        let mut weapons = HashMap::new();
        let mut ammo = HashMap::new();
        for k in 0..12 {
            let aname = format!("Ammo_{k}");
            let wname = format!("Weapon_{k}");
            ammo.insert(
                aname.clone(),
                Ammo {
                    name: aname.clone(),
                    damage_family: Some(match k % 4 {
                        0 => "he".into(),
                        1 => "ap".into(),
                        2 => "ap_missile".into(),
                        _ => "cluster".into(),
                    }),
                    armor_penetration: if k % 4 != 0 {
                        Some(12.0 + k as f64)
                    } else {
                        None
                    },
                    maximum_range_gru: Some(500.0 + (k as f64) * 600.0),
                    maximum_range_airplane_gru: if k % 3 == 0 {
                        Some(3000.0 + k as f64 * 200.0)
                    } else {
                        None
                    },
                    physical_damages: Some(2.0 + k as f64),
                    tir_indirect: Some(k % 5 == 0),
                    ..Ammo::default()
                },
            );
            weapons.insert(
                wname.clone(),
                Weapon {
                    name: wname,
                    salves: vec![6.0],
                    mounted_weapons: vec![Mount {
                        ammunition_name: aname,
                        ammo_box_index: 0,
                        weapon_count: 1.0,
                        traits: Vec::new(),
                    }],
                },
            );
        }

        // Huge synthetic multi-category pool (2400 units across 8 categories with varied stats & weapons).
        let cats = [
            "Logistic", "Infantry", "Art", "Tanks", "Recons", "DCA", "Helis", "Planes",
        ];
        let mut big = Vec::new();
        for (ci, &cat) in cats.iter().enumerate() {
            for i in 0..300 {
                let mut u = mk_unit(
                    &format!("Descriptor_Unit_{cat}_{i:03}_US"),
                    if i % 2 == 0 { "US" } else { "FR" },
                    "NATO",
                    cat,
                    25.0 + (i as f64) * 2.5,
                );
                u.front_armor = Some((i % 20) as f64);
                u.max_speed_kmph = Some(40.0 + (i % 60) as f64);
                u.optical_strength = Some(1000.0 + (i * 25) as f64);
                u.weapon_descriptor_names = vec![format!("Weapon_{}", i % 12)];
                if i % 3 == 0 {
                    u.moving_type = Some("Wheel".into());
                }
                if i % 7 == 0 {
                    u.deployment_shift_gru = Some(2000.0);
                }
                if ci == 0 && i == 0 {
                    u.is_command_unit = true;
                }
                if ci == 0 && i == 1 {
                    u.has_supply_module = true;
                    u.supply_capacity = Some(2000.0);
                }
                big.push(u);
            }
        }
        let legal = contexts::legal_transports(&big);
        let pool: Vec<_> = (0..big.len()).collect();
        let entries = contexts::entries(&pool, &big, Mode::Unlimited, &[], &legal, &cfg);
        let mut packs = IndexMap::new();
        let big_cards = build_for(
            &mk_ctx("ALL_BLUE", Scope::AllSide, "NATO", Filter::All),
            Mode::Unlimited,
            &entries,
            &Profiles::new(&big, &weapons, &ammo, &cfg),
            &mut packs,
            "YSM",
        )
        .unwrap();
        assert!(
            big_cards.len() <= 500,
            "All-Units deck must stay <= 500 cards, got {}",
            big_cards.len()
        );
        assert!(
            big_cards.len() >= 150,
            "All-Units deck should still offer rich variety, got {}",
            big_cards.len()
        );

        // Small country pool (20 units, even with very similar pairs): zero redundancy penalty.
        let mut small = Vec::new();
        for i in 0..20 {
            let mut u = mk_unit(
                &format!("Descriptor_Unit_Lux_{i:02}_LUX"),
                "LUX",
                "NATO",
                if i < 5 { "Logistic" } else { "Infantry" },
                45.0,
            );
            if i == 0 {
                u.is_command_unit = true;
            }
            small.push(u);
        }
        let legal_s = contexts::legal_transports(&small);
        let pool_s: Vec<_> = (0..small.len()).collect();
        let entries_s = contexts::entries(&pool_s, &small, Mode::Unlimited, &[], &legal_s, &cfg);
        let mut packs_s = IndexMap::new();
        let small_cards = build_for(
            &mk_ctx(
                "COUNTRY_LUX",
                Scope::Country,
                "NATO",
                Filter::Country("LUX".into()),
            ),
            Mode::Unlimited,
            &entries_s,
            &Profiles::new(&small, &HashMap::new(), &HashMap::new(), &cfg),
            &mut packs_s,
            "YSM",
        )
        .unwrap();
        assert!(
            small_cards.len() >= 18,
            "small pool should not be penalized by clone cutoff, got {}",
            small_cards.len()
        );
    }

    #[test]
    fn respects_forced_overflow_max_cat_custom_factory_and_transport_guards() {
        // 1. Self-propelled vehicle whose only carrier is a slingload heli spawns without transport.
        let mut sp_car = mk_unit("Descriptor_Unit_Jeep_US", "US", "NATO", "Recons", 40.0);
        sp_car.is_transportable = true;
        sp_car.max_speed_kmph = Some(90.0);
        sp_car.tags = vec!["airlift".into()];

        let mut sling = mk_unit("Descriptor_Unit_Chinook_US", "US", "NATO", "Helis", 30.0);
        sling.spawn_type = Some("Helicopter".into());
        sling.transportable_tags = vec!["airlift".into()];

        // 2. Infantry whose only carrier is an excluded mod transport must spawn without transport.
        let mut inf = mk_unit("Descriptor_Unit_Rifles_US", "US", "NATO", "Infantry", 50.0);
        inf.is_transportable = true;
        inf.tags = vec!["inf".into()];

        let mut mod_truck = mk_unit("Descriptor_Unit_YS_Truck", "YSM", "NATO", "Logistic", 10.0);
        mod_truck.transportable_tags = vec!["inf".into()];

        // 3. Custom FactoryType + command unit.
        let mut custom = mk_unit(
            "Descriptor_Unit_Custom_US",
            "US",
            "NATO",
            "NavalCustom",
            80.0,
        );
        custom.is_command_unit = true;

        let entities = vec![sp_car, sling, inf, mod_truck, custom];
        let cfg = Config::parse(
            &json!({
                "deckSlotCount": 10,
                "deckMaxCategoryCards": 2,
                "unlimitedPackUnitCount": 999,
                "deckPolicies": { "default": { "includeModUnits": false, "includeModSupply": false } }
            }),
            "YSM",
        )
        .unwrap();
        let legal = contexts::legal_transports(&entities);
        let pool: Vec<_> = (0..entities.len()).collect();
        let bal = contexts::balanced(&entities, &pool, &HashMap::new());
        let entries = contexts::entries(&pool, &entities, Mode::Balanced, &bal, &legal, &cfg);
        let mut packs = IndexMap::new();
        let cards = build_for(
            &mk_ctx(
                "COUNTRY_US",
                Scope::Country,
                "NATO",
                Filter::Country("US".into()),
            ),
            Mode::Balanced,
            &entries,
            &Profiles::new(&entities, &HashMap::new(), &HashMap::new(), &cfg),
            &mut packs,
            "YSM",
        )
        .unwrap();

        let jeep_card = cards.iter().find(|c| c.entity == 0).unwrap();
        assert_eq!(
            jeep_card.transport, None,
            "self-propelled vehicle must not be forced into slingload heli"
        );
        let inf_card = cards.iter().find(|c| c.entity == 2).unwrap();
        assert_eq!(
            inf_card.transport, None,
            "excluded mod transport must never leak into Balanced premade deck"
        );
        assert!(
            cards.iter().any(|c| c.entity == 4),
            "custom FactoryType must be included"
        );

        // 4. Forced overflow beyond deckMaxCategoryCards must error cleanly.
        let overflow_cfg = Config::parse(
            &json!({
                "deckSlotCount": 10,
                "deckMaxCategoryCards": 1,
                "unlimitedPackUnitCount": 999,
                "deckForcedUnitPatterns": { "default": ["^Descriptor_Unit_Tank_"] }
            }),
            "YSM",
        )
        .unwrap();
        let two_tanks = vec![
            mk_unit("Descriptor_Unit_Tank_1", "US", "NATO", "Tanks", 100.0),
            mk_unit("Descriptor_Unit_Tank_2", "US", "NATO", "Tanks", 120.0),
        ];
        let l2 = contexts::legal_transports(&two_tanks);
        let e2 = contexts::entries(
            &[0, 1],
            &two_tanks,
            Mode::Unlimited,
            &[],
            &l2,
            &overflow_cfg,
        );
        let err = build_for(
            &mk_ctx(
                "COUNTRY_US",
                Scope::Country,
                "NATO",
                Filter::Country("US".into()),
            ),
            Mode::Unlimited,
            &e2,
            &Profiles::new(&two_tanks, &HashMap::new(), &HashMap::new(), &overflow_cfg),
            &mut IndexMap::new(),
            "YSM",
        )
        .unwrap_err();
        assert!(err.reason.contains("exceed category limit"));
    }

    #[test]
    fn cmp_candidate_is_order_invariant_and_transport_ratio_exceeds_one() {
        let cfg = Config::parse(
            &json!({
                "deckSlotCount": 10,
                "unlimitedPackUnitCount": 999,
                "deckMaxTransportCostRatio": 2.0
            }),
            "YSM",
        )
        .unwrap();
        let cands = [
            (
                0.500_001_6,
                mk_unit("Descriptor_Unit_A_UK", "UK", "NATO", "Tanks", 100.),
            ),
            (
                0.500_000_8,
                mk_unit("Descriptor_Unit_B_FR", "FR", "NATO", "Tanks", 100.),
            ),
            (
                0.500_000_0,
                mk_unit("Descriptor_Unit_C_US", "US", "NATO", "Tanks", 100.),
            ),
        ];
        let winner = |order: [usize; 3]| {
            order
                .into_iter()
                .max_by(|&a, &b| {
                    cmp_candidate(
                        cands[a].0,
                        &cands[a].1,
                        cands[b].0,
                        &cands[b].1,
                        "NATO",
                        &cfg,
                    )
                })
                .unwrap()
        };
        let expected = winner([0, 1, 2]);
        for perm in [[0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]] {
            assert_eq!(winner(perm), expected);
        }

        // deckMaxTransportCostRatio: 2.0 lets an 80-pt IFV carry a 50-pt squad.
        let mut inf = mk_unit("Descriptor_Unit_Squad_US", "US", "NATO", "Infantry", 50.0);
        inf.is_transportable = true;
        inf.is_command_unit = true;
        inf.tags = vec!["inf".into()];
        let mut ifv = mk_unit("Descriptor_Unit_Bradley_US", "US", "NATO", "Tanks", 80.0);
        ifv.transportable_tags = vec!["inf".into()];
        let entities = vec![inf, ifv];
        let legal = contexts::legal_transports(&entities);
        let entries = contexts::entries(&[0, 1], &entities, Mode::Unlimited, &[], &legal, &cfg);
        let mut packs = IndexMap::new();
        let cards = build_for(
            &mk_ctx(
                "COUNTRY_US",
                Scope::Country,
                "NATO",
                Filter::Country("US".into()),
            ),
            Mode::Unlimited,
            &entries,
            &Profiles::new(&entities, &HashMap::new(), &HashMap::new(), &cfg),
            &mut packs,
            "YSM",
        )
        .unwrap();
        let squad = cards.iter().find(|c| c.entity == 0).unwrap();
        assert_eq!(squad.transport, Some(1));
    }
}
