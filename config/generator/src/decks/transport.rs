use super::{
    analysis::{self, Analysis},
    cards::SelectionKind,
    config::Config,
    data::*,
    metrics::M,
    rules::air,
    weapons,
};
use std::{cmp::Ordering, collections::HashMap};

/// Hard transport price ceiling: a transport's price may never exceed the carried unit's price,
/// and honors tighter user-configured `deckMaxTransportCostRatio` values in `[0, 1]`.
pub fn max_cost(unit: &Entity, config: &Config) -> f64 {
    unit.cost.max(0.) * config.transport_cost_ratio.clamp(0., 1.)
}

pub fn affordable(
    entry: &RuleEntry,
    unit: &Entity,
    entities: &[Entity],
    config: &Config,
) -> Vec<EntityId> {
    let limit = max_cost(unit, config);
    entry
        .transports
        .iter()
        .copied()
        .filter(|id| entities[*id].cost <= limit + 1e-6)
        .collect()
}

fn is_self_propelled_airliftable(entry: &RuleEntry, unit: &Entity, entities: &[Entity]) -> bool {
    // Motorized/self-propelled vehicles whose ONLY legal carriers are airlift aircraft/helicopters
    // drive on their own wheels/tracks instead of spawning forced inside a slingload helicopter.
    unit.max_speed_kmph.unwrap_or(0.) >= 25.
        && !matches!(platform(unit), "dismounted_infantry" | "towable")
        && !entry.transports.is_empty()
        && entry.transports.iter().all(|id| air(&entities[*id]))
}

fn raw_optics(e: &Entity) -> f64 {
    e.optical_strength.unwrap_or(0.) / 12.
        + e.vision_range.unwrap_or(0.) * 0.045
        + e.identify_base_probability.unwrap_or(0.) * 480.
}

fn is_airmobile_specialist(unit: &Entity, analysis: Option<&Analysis>) -> bool {
    platform(unit) != "towable"
        && !analysis.is_some_and(|a| a.metrics[M::Indirect] > 0.)
        && (unit.deployment_shift_gru.unwrap_or(0.) > 0.
            || command(unit)
            || unit.concealment_bonus.unwrap_or(0.) >= 2.5
            || analysis.is_some_and(|a| a.metrics[M::AntiPlane] + a.metrics[M::AntiHelo] >= 500.))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum UnitNeed {
    /// Scouts, snipers, LRRP, recon SF: fast, stealthy, high-optics, forward-deploying carriers.
    Recon,
    /// Frontline combat squads: armored combat-support IFVs/APCs (preserving forward deploy if any).
    Frontline,
    /// Field command squads: protected, fast, forward-deploy matching carriers at reasonable cost.
    Command,
    /// Towed guns, mortars/artillery, AA/MANPADS, fragile weapon crews, or cheap-tier deck picks:
    /// fast, affordable, sellable utility carriers.
    Support,
    /// Non-recognizable category or unit type (e.g. custom overhaul-mod units):
    /// prioritize sellable carriers (strong bonus) and best overall transport quality.
    Unrecognized,
}

#[derive(Clone, Copy, Debug)]
struct UnitProfile {
    need: UnitNeed,
    /// Continuous 0..=1 combat weight for recon squads (0 = sniper/light scout, 1 = heavy combat SF).
    recon_combat: f64,
    is_aa_unit: bool,
    wants_supply: bool,
    is_amphibious: bool,
    unit_fd: f64,
    cheap_pick: bool,
}

fn role_has_any(role: &str, keywords: &[&str]) -> bool {
    if role.is_empty() {
        return false;
    }
    keywords.iter().any(|kw| {
        if kw.len() <= 3 {
            role.split('_').any(|token| token == *kw)
        } else {
            role.contains(kw)
        }
    })
}

fn classify_unit(unit: &Entity, analysis: Option<&Analysis>, kind: SelectionKind) -> UnitProfile {
    let cat = category(unit);
    let known_tactical_cat = matches!(cat, "Infantry" | "Recons" | "Art" | "DCA" | "Tanks");
    let raw_role = unit
        .unit_role
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            unit.strategic_type
                .as_deref()
                .filter(|s| *s != "NotCounted")
        });
    let role_norm = raw_role.map(weapons::normalize).unwrap_or_default();

    let is_command = command(unit);
    let is_towable = platform(unit) == "towable";
    let is_indirect = analysis.is_some_and(|a| a.metrics[M::Indirect] > 0.);
    let is_aa_stats = analysis.is_some_and(|a| {
        let aa = a.metrics[M::AntiPlane] + a.metrics[M::AntiHelo];
        aa > 0. && aa >= a.metrics[M::AntiGround] * 1.1
    });
    let unit_optics = analysis.map_or_else(|| raw_optics(unit), |a| a.metrics[M::Optics]);
    let unit_stealth = unit.concealment_bonus.unwrap_or(0.);
    let has_recon_stats = !is_towable
        && !is_indirect
        && !is_aa_stats
        && (unit.optical_strength.unwrap_or(0.) >= 4500. || unit_optics >= 650.)
        && unit_stealth >= 2.25;
    let has_direct_combat = analysis
        .is_some_and(|a| a.metrics[M::AntiGround] >= 100. || a.metrics[M::AntiArmor] >= 100.);

    let role_is_recon =
        cat == "Recons" || role_has_any(&role_norm, &["reco", "recon", "scout", "sniper"]);
    let role_is_support = matches!(cat, "Art" | "DCA")
        || role_has_any(
            &role_norm,
            &[
                "mortar",
                "howitzer",
                "mlrs",
                "artillery",
                "art",
                "antiair",
                "aa",
                "dca",
                "appui",
                "support",
                "supply",
                "logistics",
                "log",
            ],
        );
    let role_is_frontline = role_has_any(
        &role_norm,
        &[
            "infantry", "engineer", "at", "assault", "shock", "rifle", "tank", "ifv", "combat",
        ],
    );
    let role_is_recognized = is_command || role_is_recon || role_is_support || role_is_frontline;

    let need = if !known_tactical_cat {
        // Custom/unknown categories (e.g. overhaul-mod factories) default to Unrecognized unless
        // engine-level physical traits unambiguously identify a command, towed, or indirect unit.
        if is_towable || is_indirect {
            UnitNeed::Support
        } else if is_command {
            UnitNeed::Command
        } else {
            UnitNeed::Unrecognized
        }
    } else if is_towable || is_indirect || cat == "Art" {
        UnitNeed::Support
    } else if is_command {
        UnitNeed::Command
    } else if role_is_recon {
        UnitNeed::Recon
    } else if cat == "DCA" || is_aa_stats {
        UnitNeed::Support
    } else if has_recon_stats {
        UnitNeed::Recon
    } else if !role_is_recognized
        && (raw_role.is_some() || (analysis.is_some() && !has_direct_combat))
    {
        // Known category but unrecognized custom role (or unarmed mystery unit).
        UnitNeed::Unrecognized
    } else if kind.cheap() || role_is_support || unit.max_physical_damages.unwrap_or(10.) <= 4. {
        UnitNeed::Support
    } else {
        UnitNeed::Frontline
    };

    let hp = unit.max_physical_damages.unwrap_or(4.);
    let hp_factor = ((hp - 3.) / 7.).clamp(0., 1.);
    let fire_factor = analysis.map_or(hp_factor, |a| {
        ((a.metrics[M::AntiGround] + a.metrics[M::AntiArmor]) / 3500.).clamp(0., 1.)
    });
    let recon_combat = (hp_factor * 0.65 + fire_factor * 0.35).clamp(0., 1.);

    UnitProfile {
        need,
        recon_combat,
        is_aa_unit: cat == "DCA" || is_aa_stats,
        wants_supply: is_towable || is_indirect || cat == "Art" || cat == "DCA",
        is_amphibious: analysis::amphibious(unit) > 0.,
        unit_fd: unit.deployment_shift_gru.unwrap_or(0.).max(0.),
        cheap_pick: kind.cheap(),
    }
}

#[derive(Clone, Copy, Debug)]
struct CarrierFeatures {
    speed: f64,
    stealth: f64,
    optics: f64,
    armor: f64,
    survivability: f64,
    anti_ground: f64,
    anti_armor: f64,
    anti_air: f64,
    variety: f64,
    has_smoke: bool,
    is_unarmed_taxi: bool,
    is_amphibious: bool,
    has_supply: bool,
    fd: f64,
}

fn extract_carrier(e: &Entity, analysis: Option<&Analysis>) -> CarrierFeatures {
    let off = e.max_speed_kmph.unwrap_or(0.).max(0.);
    let speed = if air(e) {
        off
    } else {
        let road = off * e.speed_bonus_factor_on_road.unwrap_or(1.).max(1.);
        off * 0.55 + road * 0.45 + analysis::agility(e) * 0.02
    };
    let stealth = e.concealment_bonus.unwrap_or(0.).max(0.);
    let optics = analysis.map_or_else(|| raw_optics(e), |a| a.metrics[M::Optics]);
    let front = e.front_armor.unwrap_or(0.).max(0.);
    let side = e.side_armor.unwrap_or(0.).max(0.);
    let top = e.top_armor.unwrap_or(0.).max(0.);
    let rear = e.rear_armor.unwrap_or(0.).max(0.);
    // Concave scaling prevents rare tank-hull conversions (e.g. Armor 8 HMG carriers) from
    // compressing standard APC/IFV armor tiers (Armor 1..5) into noise.
    let armor = front.powf(0.85) * 0.55
        + side.powf(0.85) * 0.25
        + top.powf(0.85) * 0.12
        + rear.powf(0.85) * 0.08;
    let survivability = analysis.map_or_else(
        || analysis::survivability(e),
        |a| a.metrics[M::Survivability],
    );

    let (anti_ground, anti_armor, anti_air, variety, has_smoke, raw_combat) = match analysis {
        Some(a) => {
            let ag = a.metrics[M::AntiGround]
                + a.metrics[M::Suppression] * 0.15
                + a.metrics[M::FireOnMove] * 0.1;
            let aa_arm = a.metrics[M::AntiArmor];
            let aa_air = a.metrics[M::AntiPlane] + a.metrics[M::AntiHelo];
            let smoke = a.profile.tokens.iter().any(|t| t.contains("smoke"));
            let combat = a.metrics[M::AntiGround] + aa_arm + aa_air;
            (
                ag,
                aa_arm,
                aa_air,
                a.metrics[M::WeaponVariety],
                smoke,
                combat,
            )
        }
        None => {
            // Fallback for synthetic fixtures without weapon definitions.
            let armed = !e.weapon_descriptor_names.is_empty() && !e.is_sellable;
            let ag = if armed { 500. } else { 0. };
            let aa_arm = if armed && front >= 2. { 300. } else { 0. };
            (
                ag,
                aa_arm,
                0.,
                if armed { 1. } else { 0. },
                false,
                ag + aa_arm,
            )
        }
    };

    CarrierFeatures {
        speed,
        stealth,
        optics,
        armor,
        survivability,
        anti_ground,
        anti_armor,
        anti_air,
        variety,
        has_smoke,
        is_unarmed_taxi: e.is_sellable && (raw_combat < 50. || (air(e) && anti_armor < 50.)),
        is_amphibious: analysis::amphibious(e) > 0.,
        has_supply: e.has_supply_module,
        fd: e.deployment_shift_gru.unwrap_or(0.).max(0.),
    }
}

#[derive(Clone, Copy, Debug)]
struct Bounds {
    min: f64,
    max: f64,
}
impl Bounds {
    fn new() -> Self {
        Self {
            min: f64::INFINITY,
            max: 0.,
        }
    }
    fn push(&mut self, v: f64) {
        if v < self.min {
            self.min = v;
        }
        if v > self.max {
            self.max = v;
        }
    }
    /// Scale-invariant ratio normalization in `[0, 1]`.
    fn ratio(self, v: f64) -> f64 {
        if self.max > 0. {
            (v / self.max).clamp(0., 1.)
        } else {
            0.
        }
    }
    /// Contrast-enhanced normalization for stats with non-zero baselines (speed, stealth, optics).
    /// Only stretches relative differences proportionally to the actual relative span in the pool.
    fn contrast(self, v: f64) -> f64 {
        let base = self.ratio(v);
        if self.max <= 0. || !self.min.is_finite() || self.max <= self.min + 1e-6 {
            return base;
        }
        let spread = ((v - self.min) / (self.max - self.min)).clamp(0., 1.);
        let rel_span = ((self.max - self.min) / self.max).clamp(0., 1.);
        let alpha = (rel_span * 1.4).min(0.65);
        base * (1. - alpha) + spread * alpha
    }
    /// Sqrt-blended combat normalization so mid-tier autocannons aren't flattened by outlier ATGM carriers.
    fn combat(self, v: f64) -> f64 {
        if self.max <= 0. || v <= 0. {
            0.
        } else {
            let r = (v / self.max).clamp(0., 1.);
            0.5 * r + 0.5 * r.sqrt()
        }
    }
}

struct PoolScale {
    speed: Bounds,
    stealth: Bounds,
    optics: Bounds,
    armor: Bounds,
    survivability: Bounds,
    anti_ground: Bounds,
    anti_armor: Bounds,
    anti_air: Bounds,
    variety: Bounds,
    has_fd_carrier: bool,
}

impl PoolScale {
    fn from_carriers(carriers: &[CarrierFeatures], unit_fd: f64) -> Self {
        let mut s = Self {
            speed: Bounds::new(),
            stealth: Bounds::new(),
            optics: Bounds::new(),
            armor: Bounds::new(),
            survivability: Bounds::new(),
            anti_ground: Bounds::new(),
            anti_armor: Bounds::new(),
            anti_air: Bounds::new(),
            variety: Bounds::new(),
            has_fd_carrier: false,
        };
        for c in carriers {
            s.speed.push(c.speed);
            s.stealth.push(c.stealth);
            s.optics.push(c.optics);
            s.armor.push(c.armor);
            s.survivability.push(c.survivability);
            s.anti_ground.push(c.anti_ground);
            s.anti_armor.push(c.anti_armor);
            s.anti_air.push(c.anti_air);
            s.variety.push(c.variety);
            if unit_fd > 0. && effective_fd(c, unit_fd) > 0. {
                s.has_fd_carrier = true;
            }
        }
        s
    }
}

/// Effective forward deployment in WARNO: dedicated unarmed sellable transports inherit their
/// passengers' forward-deployment shift, whereas armed/combat carriers use `min(unit_fd, carrier_fd)`.
fn effective_fd(c: &CarrierFeatures, unit_fd: f64) -> f64 {
    if unit_fd <= 0. {
        return 0.;
    }
    if c.is_unarmed_taxi {
        unit_fd.max(c.fd)
    } else {
        unit_fd.min(c.fd)
    }
}

/// Smooth price-reasonableness penalty for a transport costing `e.cost <= unit.cost`.
fn price_penalty(
    cost: f64,
    unit_cost: f64,
    sweet: f64,
    soft: f64,
    slope1: f64,
    slope2: f64,
) -> f64 {
    let denom = unit_cost.max(1.);
    let ratio = (cost / denom).clamp(0., 1.);
    let gentle = ratio * 0.08;
    let mid = (ratio - sweet).max(0.).min((soft - sweet).max(0.)) * slope1;
    let high = (ratio - soft).max(0.) * slope2;
    gentle + mid + high
}

#[derive(Clone, Copy)]
struct Score {
    utility: f64,
    cost: f64,
}

fn score_carrier(
    id: EntityId,
    c: &CarrierFeatures,
    scale: &PoolScale,
    profile: &UnitProfile,
    unit: &Entity,
    entities: &[Entity],
) -> Score {
    let e = &entities[id];
    let speed = scale.speed.contrast(c.speed);
    let stealth = scale.stealth.contrast(c.stealth);
    let optics = scale.optics.contrast(c.optics);
    let armor = scale.armor.ratio(c.armor);
    let mut surv = scale.survivability.ratio(c.survivability);
    if c.has_smoke {
        surv = (surv + 0.12).min(1.08);
    }
    let ag = scale.anti_ground.combat(c.anti_ground);
    let aa_arm = scale.anti_armor.combat(c.anti_armor);
    let aa_air = scale.anti_air.combat(c.anti_air);
    let variety = scale.variety.ratio(c.variety);
    let firepower = ag * 0.50 + aa_arm * 0.35 + aa_air * 0.07 + variety * 0.08;

    let (fd_score, breaks_fd) = if profile.unit_fd > 0. && scale.has_fd_carrier {
        let eff = effective_fd(c, profile.unit_fd);
        let ratio = (eff / profile.unit_fd).clamp(0., 1.);
        let native_bonus = if c.fd >= profile.unit_fd * 0.65 {
            0.08
        } else {
            0.
        };
        (ratio + native_bonus, eff <= 0.)
    } else {
        (0., false)
    };
    let amph = if c.is_amphibious { 1. } else { 0. };
    let supply = if c.has_supply { 1. } else { 0. };
    let sell = if e.is_sellable { 1. } else { 0. };

    let mut utility = match profile.need {
        UnitNeed::Recon => {
            let rc = profile.recon_combat;
            let (sweet, soft, s1, s2, sell_w) = if profile.cheap_pick {
                (0.35, 0.56, 0.28, 1.05, 0.35)
            } else {
                (0.48, 0.72, 0.20, 0.85, 0.22)
            };
            let fit = speed * 0.90
                + stealth * (0.95 - 0.20 * rc)
                + optics * 0.80
                + armor * (0.08 + 0.32 * rc)
                + surv * (0.10 + 0.15 * rc)
                + firepower * (0.10 + 0.35 * rc)
                + aa_air * 0.05
                + fd_score * 1.35
                - if breaks_fd { 1.50 } else { 0. }
                + amph * if profile.is_amphibious { 0.25 } else { 0.05 }
                + sell * sell_w;
            fit - price_penalty(e.cost, unit.cost, sweet, soft, s1, s2)
        }
        UnitNeed::Frontline => {
            let fit = armor * 0.85
                + firepower * 1.05
                + surv * 0.40
                + speed * 0.34
                + stealth * 0.06
                + optics * 0.03
                + aa_air * 0.05
                + fd_score * 1.05
                - if breaks_fd { 1.25 } else { 0. }
                + amph * if profile.is_amphibious { 0.25 } else { 0.04 }
                + sell * 0.06;
            fit - price_penalty(e.cost, unit.cost, 0.65, 0.86, 0.12, 0.65)
        }
        UnitNeed::Command => {
            let (sweet, soft, s1, s2) = if profile.cheap_pick {
                (0.32, 0.54, 0.30, 1.05)
            } else {
                (0.45, 0.68, 0.22, 0.85)
            };
            let fit = armor * 0.55
                + surv * 0.45
                + speed * 0.65
                + stealth * 0.28
                + optics * 0.22
                + firepower * 0.32
                + aa_air * 0.08
                + fd_score * 0.90
                - if breaks_fd { 1.15 } else { 0. }
                + amph * if profile.is_amphibious { 0.20 } else { 0.03 }
                + supply * 0.05
                + sell * 0.22;
            fit - price_penalty(e.cost, unit.cost, sweet, soft, s1, s2)
        }
        UnitNeed::Support => {
            let aa_w = if profile.is_aa_unit { 0.08 } else { 0.03 };
            let sup_w = if profile.wants_supply { 0.18 } else { 0.04 };
            let fit = speed * 0.75
                + stealth * 0.30
                + optics * 0.06
                + armor * 0.12
                + surv * 0.16
                + firepower * 0.04
                + aa_air * aa_w
                + fd_score * 0.65
                - if breaks_fd { 0.75 } else { 0. }
                + amph * if profile.is_amphibious { 0.20 } else { 0.03 }
                + supply * sup_w
                + sell * 1.05;
            fit - price_penalty(e.cost, unit.cost, 0.30, 0.50, 0.38, 1.40)
        }
        UnitNeed::Unrecognized => {
            // Non-recognizable category/type: strong priority on sellable + best overall carrier.
            let (sweet, soft, s1, s2) = if profile.cheap_pick {
                (0.34, 0.55, 0.30, 1.05)
            } else {
                (0.48, 0.70, 0.22, 0.85)
            };
            let fit = sell * 0.85
                + speed * 0.55
                + armor * 0.40
                + surv * 0.40
                + stealth * 0.35
                + firepower * 0.35
                + optics * 0.22
                + aa_air * 0.08
                + fd_score * 0.65
                - if breaks_fd { 0.75 } else { 0. }
                + amph * if profile.is_amphibious { 0.25 } else { 0.05 }
                + supply * 0.10;
            fit - price_penalty(e.cost, unit.cost, sweet, soft, s1, s2)
        }
    };

    // Modest organic nationality preference so coalition/all-side decks prefer a unit's own
    // nation's carriers when tactical performance is close, without overriding genuinely better matches.
    let (same_country, same_coalition) = match profile.need {
        UnitNeed::Frontline => (0.18, 0.08),
        _ => (0.12, 0.05),
    };
    if unit.country.is_some() && unit.country == e.country {
        utility += same_country;
    } else if unit.coalition.is_some() && unit.coalition == e.coalition {
        utility += same_coalition;
    }

    Score {
        utility,
        cost: e.cost,
    }
}

fn compare(a: (EntityId, Score), b: (EntityId, Score), entities: &[Entity]) -> Ordering {
    b.1.utility
        .total_cmp(&a.1.utility)
        .then(a.1.cost.total_cmp(&b.1.cost))
        .then_with(|| name_cmp(&entities[a.0].name, &entities[b.0].name))
}

fn best(
    ids: &[EntityId],
    unit_id: EntityId,
    unit: &Entity,
    kind: SelectionKind,
    entities: &[Entity],
    analyses: &HashMap<EntityId, &Analysis>,
) -> Option<(EntityId, Score)> {
    if ids.is_empty() {
        return None;
    }
    let profile = classify_unit(unit, analyses.get(&unit_id).copied(), kind);
    let carriers: Vec<_> = ids
        .iter()
        .map(|&id| extract_carrier(&entities[id], analyses.get(&id).copied()))
        .collect();
    let scale = PoolScale::from_carriers(&carriers, profile.unit_fd);
    ids.iter()
        .zip(&carriers)
        .map(|(&id, c)| (id, score_carrier(id, c, &scale, &profile, unit, entities)))
        .min_by(|a, b| compare(*a, *b, entities))
}

pub fn selected(
    entry: &RuleEntry,
    kind: SelectionKind,
    entities: &[Entity],
    analyses: &HashMap<EntityId, &Analysis>,
    config: &Config,
) -> Vec<Option<EntityId>> {
    let unit = &entities[entry.entity];
    if is_self_propelled_airliftable(entry, unit, entities) {
        return vec![None];
    }
    let available = affordable(entry, unit, entities, config);
    if available.is_empty() {
        return vec![None];
    }
    let ground_ids: Vec<_> = available
        .iter()
        .copied()
        .filter(|id| !air(&entities[*id]))
        .collect();
    let air_ids: Vec<_> = available
        .iter()
        .copied()
        .filter(|id| air(&entities[*id]))
        .collect();
    let best_ground = best(&ground_ids, entry.entity, unit, kind, entities, analyses);
    let best_air = best(&air_ids, entry.entity, unit, kind, entities, analyses);
    let mut selected = Vec::new();
    match (best_ground, best_air) {
        (Some(g), Some(a)) => {
            selected.push(g);
            // Only pair an air-insertion duplicate card for top-tier airmobile specialists
            // (forward-deploy, command, high-stealth, or AA teams) rather than doubling every squad.
            let allow_dual_air = entry.rule.max_pack_number >= 2
                && !kind.cheap()
                && matches!(kind, SelectionKind::TypeBest | SelectionKind::RoleBest)
                && is_airmobile_specialist(unit, analyses.get(&entry.entity).copied());
            if allow_dual_air {
                selected.push(a);
            }
        }
        (Some(g), None) => selected.push(g),
        (None, Some(a)) => selected.push(a),
        (None, None) => return vec![None],
    }
    selected.truncate(entry.rule.max_pack_number.max(1));
    selected.into_iter().map(|(id, _)| Some(id)).collect()
}

pub fn normalize(
    current: Option<EntityId>,
    entry: &RuleEntry,
    kind: SelectionKind,
    entities: &[Entity],
    analyses: &HashMap<EntityId, &Analysis>,
    config: &Config,
) -> Option<EntityId> {
    let unit = &entities[entry.entity];
    if is_self_propelled_airliftable(entry, unit, entities) {
        return None;
    }
    let available = affordable(entry, unit, entities, config);
    if available.is_empty() {
        return None;
    }
    if current.is_some_and(|id| available.contains(&id)) {
        return current;
    }
    let same: Vec<_> = match current {
        Some(c) => available
            .iter()
            .copied()
            .filter(|id| air(&entities[c]) == air(&entities[*id]))
            .collect(),
        None => available
            .iter()
            .copied()
            .filter(|id| !air(&entities[*id]))
            .collect(),
    };
    let candidates = if same.is_empty() { &available } else { &same };
    best(candidates, entry.entity, unit, kind, entities, analyses).map(|(id, _)| id)
}

pub fn rank(id: Option<EntityId>, entities: &[Entity]) -> usize {
    id.map_or(0, |id| if air(&entities[id]) { 2 } else { 1 })
}
