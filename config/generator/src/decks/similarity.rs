use super::{
    analysis::Profile,
    data::*,
    metrics::{ALL, M, Metrics, SIMILARITY},
};
use std::{cmp::Ordering, collections::BTreeSet};
#[derive(Clone, Copy)]
pub struct View<'a> {
    pub entity: &'a Entity,
    pub vector: &'a Metrics,
    pub profile: &'a Profile,
    pub transported: bool,
    pub length: usize,
}
pub fn jaccard<T: Ord>(a: &BTreeSet<T>, b: &BTreeSet<T>) -> f64 {
    if a.is_empty() || b.is_empty() {
        0.
    } else {
        let common = a.intersection(b).count();
        common as f64 / (a.len() + b.len() - common) as f64
    }
}
fn same_price_tier(a: f64, b: f64, ratio: f64, slack: f64) -> bool {
    let low = a.min(b).max(0.);
    let high = a.max(b).max(0.);
    high <= low * ratio + slack
}
pub fn platform_regression(a: &Entity, b: &Entity) -> bool {
    if b.front_armor.unwrap_or(0.) >= 1. && a.front_armor.unwrap_or(0.) < 1. {
        return true;
    }
    let speed = a.max_speed_kmph.unwrap_or(0.).max(1.);
    let reference = b.max_speed_kmph.unwrap_or(0.).max(1.);
    if reference > speed * 1.2 && reference - speed >= 15. {
        return true;
    }
    let endurance = a
        .fuel_move_duration
        .unwrap_or(0.)
        .max(a.fuel_capacity.unwrap_or(0.));
    let reference = b
        .fuel_move_duration
        .unwrap_or(0.)
        .max(b.fuel_capacity.unwrap_or(0.));
    if reference > endurance * 1.35 && reference - endurance >= 150. {
        return true;
    }
    b.deployment_shift_gru.unwrap_or(0.) - a.deployment_shift_gru.unwrap_or(0.) >= 700.
}
fn dominates(a: View<'_>, b: View<'_>) -> bool {
    // Preserve genuinely cheaper workhorse/budget tiers; only dominate units in the same price band.
    if b.entity.cost > 0. && a.entity.cost > b.entity.cost * 1.28 + 15. {
        return false;
    }
    // Never let a unit dominate away distinct amphibious, command, supply, or dynamic specialty/capacity traits.
    if (b.profile.is_command && !a.profile.is_command)
        || (b.vector[M::Supply] > 0. && a.vector[M::Supply] <= 0.)
        || (b.entity.has_supply_module && !a.entity.has_supply_module)
        || (super::analysis::amphibious(b.entity) > 0.
            && super::analysis::amphibious(a.entity) <= 0.)
        || !b.profile.specialties.is_subset(&a.profile.specialties)
    {
        return false;
    }
    if platform_regression(a.entity, b.entity) || !b.profile.effects.is_subset(&a.profile.effects) {
        return false;
    }
    if a.entity
        .negative_effect_tokens
        .iter()
        .any(|t| !b.entity.negative_effect_tokens.contains(t))
    {
        return false;
    }
    let mut better = b
        .entity
        .negative_effect_tokens
        .iter()
        .any(|t| !a.entity.negative_effect_tokens.contains(t));
    for m in ALL.into_iter().filter(|m| {
        !matches!(
            m,
            M::Amphibious | M::Availability | M::Command | M::Supply | M::Value | M::WeaponVariety
        )
    }) {
        let difference = a.vector[m] - b.vector[m];
        if difference < -100. {
            return false;
        }
        if difference >= 35. {
            better = true;
        }
    }
    better
}
fn equivalent(differences: &mut [f64], mean: f64, quartile: f64, max: f64) -> bool {
    if differences.is_empty() {
        return false;
    }
    differences.sort_by(f64::total_cmp);
    differences.iter().sum::<f64>() / differences.len() as f64 <= mean
        && differences[(differences.len() * 3 / 4).min(differences.len() - 1)] <= quartile
        && differences[differences.len() - 1] <= max
}
pub fn near(a: View<'_>, b: View<'_>) -> bool {
    let e = a.entity;
    let f = b.entity;
    if e.name == f.name {
        return true;
    }
    if e.kind != f.kind
        || e.factory_type != f.factory_type
        || a.profile.platform != b.profile.platform
        || a.profile.is_command != b.profile.is_command
    {
        return false;
    }
    let same_purpose = a.profile.duplicate_purpose == b.profile.duplicate_purpose;
    if a.transported != b.transported
        && (e.max_speed_kmph.unwrap_or(0.).max(0.) - f.max_speed_kmph.unwrap_or(0.).max(0.)).abs()
            >= 15.
    {
        return false;
    }
    if !a.profile.payload.is_empty()
        && !b.profile.payload.is_empty()
        && !a.profile.payload.is_subset(&b.profile.full_payload)
        && !b.profile.payload.is_subset(&a.profile.full_payload)
    {
        return false;
    }
    if a.length == 0 || a.length != b.length {
        return false;
    }
    let weapons = jaccard(&a.profile.weapon, &b.profile.weapon);
    // Allow strict upgrades (same purpose, subset of specialties/effects, same price tier,
    // overlapping weapons) to consolidate strictly inferior branch clones before requiring
    // exact specialty equality between horizontal peers.
    if same_purpose && (dominates(a, b) || dominates(b, a)) && weapons >= 0.45 {
        return true;
    }
    // Dynamically preserve distinct positive specialties/capacities (vanilla or modded)
    // between horizontal peers so specialist variants never collapse into generic clones.
    if a.profile.specialties != b.profile.specialties {
        return false;
    }
    // Command units collapse cleanly within the same price/durability tier (merging branch clones
    // like UAZ_469_CMD_Naval vs VDV while keeping heavy command tanks distinct from jeeps).
    if a.profile.is_command && b.profile.is_command {
        if (e.deployment_shift_gru.unwrap_or(0.) - f.deployment_shift_gru.unwrap_or(0.)).abs()
            >= 700.
        {
            return false;
        }
        if same_purpose
            && same_price_tier(e.cost, f.cost, 1.45, 25.)
            && (a.vector[M::Survivability] - b.vector[M::Survivability]).abs() < 280.
            && (a.vector[M::Optics] - b.vector[M::Optics]).abs() < 250.
            && (weapons >= 0.35 || (a.profile.weapon.is_empty() && b.profile.weapon.is_empty()))
        {
            return true;
        }
    }
    if !same_price_tier(e.cost, f.cost, 1.35, 20.) {
        return false;
    }
    if a.profile.reserves.iter().any(|(s, left)| {
        b.profile.reserves.get(s).is_some_and(|right| {
            let small = left.min(*right);
            let large = left.max(*right);
            large - small >= 3. && large >= small * 1.35
        })
    }) {
        return false;
    }
    for (channel, metric, range) in [
        ("channel:armor", M::AntiArmor, M::RangeArmor),
        ("channel:ground", M::AntiGround, M::RangeGround),
        ("channel:helo", M::AntiHelo, M::RangeHelo),
        ("channel:plane", M::AntiPlane, M::RangePlane),
        ("channel:indirect", M::Indirect, M::RangeGround),
    ] {
        let left = a.profile.tokens.contains(channel);
        let right = b.profile.tokens.contains(channel);
        if left != right {
            if a.vector[metric].max(b.vector[metric]) >= 380. {
                return false;
            }
        } else if left {
            let small = a.vector[range].min(b.vector[range]);
            let large = a.vector[range].max(b.vector[range]);
            if small > 0. && large - small >= 45. && large >= small * 1.18 {
                return false;
            }
        }
    }
    if [M::Stealth, M::Optics, M::Ammo, M::WeaponVariety]
        .iter()
        .any(|m| (a.vector[*m] - b.vector[*m]).abs() >= 220.)
    {
        return false;
    }
    if a.profile.tokens.is_empty() || b.profile.tokens.is_empty() {
        if a.profile.tokens.len() != b.profile.tokens.len() {
            return false;
        }
    } else if jaccard(&a.profile.tokens, &b.profile.tokens) < 0.48 {
        return false;
    }
    let mut buf = [0.0f64; SIMILARITY.len()];
    let active_len = a.length.min(SIMILARITY.len());
    if !a.profile.weapon.is_empty()
        && a.profile.weapon == b.profile.weapon
        && !(platform_regression(e, f) && platform_regression(f, e))
    {
        let mut count = 0;
        for &m in &SIMILARITY[..active_len] {
            if !matches!(
                m,
                M::Initiative | M::Mobility | M::Survivability | M::Availability
            ) {
                buf[count] = (a.vector[m] - b.vector[m]).abs();
                count += 1;
            }
        }
        if equivalent(&mut buf[..count], 16., 38., 85.) {
            return true;
        }
    }
    // Cross-nation / branch clone collapse: even if UnitRole labels differ slightly (e.g.
    // `infantry` vs `appui`), units with matching platform, price band, effects, and near-identical
    // weapon profiles + combat stats are close duplicates.
    for (slot, &m) in buf[..active_len].iter_mut().zip(&SIMILARITY[..active_len]) {
        *slot = (a.vector[m] - b.vector[m]).abs();
    }
    if same_purpose {
        equivalent(&mut buf[..active_len], 62., 102., 145.)
    } else if weapons >= 0.65
        && a.profile.effects == b.profile.effects
        && same_price_tier(e.cost, f.cost, 1.22, 15.)
    {
        equivalent(&mut buf[..active_len], 48., 82., 120.)
    } else {
        false
    }
}

#[test]
fn set_similarity_preserves_empty_disjoint_and_overlapping_cases() {
    let sets: Vec<BTreeSet<_>> = [vec![], vec![1, 2, 3], vec![2, 3, 4], vec![8, 9]]
        .into_iter()
        .map(|values| values.into_iter().collect())
        .collect();
    for left in &sets {
        for right in &sets {
            let expected = if left.is_empty() || right.is_empty() {
                0.
            } else {
                left.intersection(right).count() as f64 / left.union(right).count() as f64
            };
            assert_eq!(jaccard(left, right), expected);
        }
    }
}
fn command_quality(v: &Metrics) -> f64 {
    v.score(&[
        (M::Survivability, 1.6),
        (M::AntiArmor, 1.15),
        (M::RangeArmor, 0.9),
        (M::OneShotArmor, 0.65),
        (M::AntiGround, 0.3),
        (M::Optics, 0.45),
        (M::Effect, 0.55),
    ])
}
pub fn quality(v: &Metrics) -> f64 {
    v.score(&[
        (M::AreaDenial, 0.75),
        (M::Sead, 0.85),
        (M::AirOptics, 0.15),
        (M::SmokeSupport, 0.25),
        (M::AlphaArmor, 0.55),
        (M::AlphaGround, 0.55),
        (M::AlphaHelo, 0.55),
        (M::AlphaPlane, 0.55),
        (M::AntiArmor, 0.85),
        (M::AntiGround, 0.75),
        (M::AntiHelo, 0.85),
        (M::AntiPlane, 0.9),
        (M::ArmorPenetration, 0.55),
        (M::BurstDps, 0.55),
        (M::DirectFire, 0.3),
        (M::Effect, 0.65),
        (M::FireOnMove, 0.35),
        (M::Indirect, 0.8),
        (M::Initiative, 0.35),
        (M::Mobility, 0.6),
        (M::OneShotArmor, 0.45),
        (M::OneShotGround, 0.45),
        (M::OneShotHelo, 0.45),
        (M::OneShotPlane, 0.45),
        (M::Optics, 0.3),
        (M::Precision, 0.65),
        (M::RangeArmor, 1.15),
        (M::RangeGround, 1.05),
        (M::RangeHelo, 1.15),
        (M::RangePlane, 1.25),
        (M::Response, 0.5),
        (M::Splash, 0.35),
        (M::Stealth, 0.35),
        (M::Suppression, 0.25),
        (M::SustainedDps, 0.5),
        (M::Survivability, 0.55),
        (M::WeaponVariety, 0.25),
    ])
}
fn rank_score(v: View<'_>) -> f64 {
    if v.profile.is_command {
        command_quality(v.vector) - v.entity.cost * 0.25
    } else {
        quality(v.vector) - v.entity.cost * 0.5
    }
}
pub fn compare(a: View<'_>, b: View<'_>) -> Ordering {
    rank_score(b)
        .total_cmp(&rank_score(a))
        .then_with(|| a.entity.cost.total_cmp(&b.entity.cost))
}
