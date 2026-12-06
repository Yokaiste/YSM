use super::{
    analysis::{self, Analysis, Factory},
    cards::{self, Build, Card, SelectionKind},
    config::Config,
    data::*,
    metrics::M,
    roles::{Role, RoleKind},
    scoring::{self, Perspective},
    selection::{self, Selection},
    similarity,
};
use indexmap::IndexMap;
use std::collections::{HashMap, HashSet};
use ymb_sdk::{Result, ensure};

struct CategoryPlan {
    target: usize,
    forced: Vec<Card>,
    selected: Vec<Card>,
    metrics: HashMap<EntityId, super::metrics::Metrics>,
}

pub fn build(
    context: &Context,
    mode: Mode,
    entries: &[RuleEntry],
    factory: &Factory<'_>,
    packs: &mut IndexMap<String, Pack>,
    tag: &str,
    config: &Config,
) -> Result<Vec<Card>> {
    let entities = factory.entities;
    let premade: Vec<_> = entries
        .iter()
        .filter(|r| config.includes(&entities[r.entity], context, mode, true))
        .map(|r| {
            let mut r = r.clone();
            r.transports
                .retain(|id| config.includes(&entities[*id], context, mode, true));
            r
        })
        .collect();
    let by_entity: HashMap<_, _> = premade.iter().map(|r| (r.entity, r.clone())).collect();
    let transports: HashMap<_, _> = premade
        .iter()
        .filter(|r| !entities[r.entity].transportable_tags.is_empty())
        .map(|r| (r.entity, factory.analyze(r)))
        .collect();
    let transport_refs: HashMap<_, _> = transports.iter().map(|(id, a)| (*id, a)).collect();
    let mut groups: IndexMap<&str, Vec<RuleEntry>> = IndexMap::new();
    for r in premade {
        groups
            .entry(category(&entities[r.entity]))
            .or_default()
            .push(r);
    }
    let mut builder = Build {
        entities,
        config,
        mode,
        context,
        tag,
        entries: &by_entity,
        packs,
    };
    let mut plans = Vec::new();
    let mut unit_analyses: HashMap<EntityId, Analysis> = HashMap::new();
    for (&cat_name, entries) in &groups {
        let forced: Vec<_> = entries
            .iter()
            .filter(|r| config.forced(&entities[r.entity], context, mode))
            .cloned()
            .collect();
        let competitive: Vec<_> = entries
            .iter()
            .filter(|r| !config.forced(&entities[r.entity], context, mode))
            .cloned()
            .collect();
        let (mut analyses, roles, average) =
            analysis::category_analyses(&competitive, factory, Some(config.mode_veterancy(mode)));
        for a in &mut analyses {
            a.coverage = roles
                .iter()
                .filter(|r| a.exact.contains(&r.key))
                .map(selection::coverage)
                .collect();
        }
        let forced_analyses: Vec<_> = forced.iter().map(|r| factory.analyze(r)).collect();
        let analysis_by_id: HashMap<_, _> = transport_refs
            .iter()
            .map(|(id, a)| (*id, *a))
            .chain(analyses.iter().map(|a| (a.entity, a)))
            .chain(forced_analyses.iter().map(|a| (a.entity, a)))
            .collect();
        let backfill_scores: Vec<_> = analyses
            .iter()
            .map(|a| backfill_score(a, &roles, entities, average))
            .collect();
        let mut forced_cards = Vec::new();
        for r in &forced {
            forced_cards.extend(builder.forced_cards(r, &analysis_by_id));
        }
        let mut forced_cards = builder.normalize(forced_cards, &analysis_by_id);
        cards::sort(&mut forced_cards, entities);
        ensure(
            forced_cards.len() <= config.slots,
            format!(
                "Forced premade cards exceed the {cat_name} category limit: {}/{}.",
                forced_cards.len(),
                config.slots
            ),
            "Narrow deckForcedUnitPatterns or raise deckSlotCount.",
        )?;
        let hard_limit = config.slots - forced_cards.len();
        if hard_limit == 0 {
            let metrics = analyses
                .iter()
                .chain(&forced_analyses)
                .map(|a| (a.entity, a.metrics))
                .collect();
            for a in analyses.into_iter().chain(forced_analyses) {
                unit_analyses.entry(a.entity).or_insert(a);
            }
            plans.push(CategoryPlan {
                target: 0,
                forced: forced_cards,
                selected: Vec::new(),
                metrics,
            });
            continue;
        }
        let mut selections = Vec::new();
        for role in &roles {
            selections.extend(selection::selections(
                role, &analyses, entities, average, context, config,
            ));
        }
        let filler_limit = ((roles.len().min(hard_limit) as f64).sqrt() / 2.)
            .ceil()
            .max(1.) as usize;
        let mut filler: Vec<_> = backfill_scores
            .iter()
            .enumerate()
            .filter(|(_, s)| **s > 2500.)
            .map(|(i, s)| (i, *s))
            .collect();
        filler.sort_by(|(_, a), (_, b)| b.total_cmp(a));
        filler.truncate(filler_limit);
        selections.extend(filler.into_iter().map(|(i, s)| Selection {
            analysis: i,
            role: "filler".into(),
            kind: SelectionKind::Filler,
            score: s,
            priority: 1000.,
        }));
        let mut candidates = Vec::new();
        for s in selections {
            candidates.extend(builder.selection_cards(&analyses[s.analysis], &s, &analysis_by_id));
        }
        let candidates = builder.normalize(candidates, &analysis_by_id);
        let main_coverage = roles
            .iter()
            .filter(|r| matches!(r.kind, RoleKind::Primary | RoleKind::Type))
            .map(|r| r.options)
            .sum::<usize>()
            .max(1);
        let scaled_limit = config
            .max_category_cards
            .map(|c| c.saturating_sub(forced_cards.len()))
            .unwrap_or(hard_limit)
            .min(hard_limit);
        let density = backfill_target(candidates.len(), roles.len(), scaled_limit);
        let base_target = main_coverage.max(density);
        let target = ((base_target as f64 * config.target_scale).round() as usize)
            .max(1)
            .min(scaled_limit);
        let selected = cards::trim(candidates, target, entities, context, config)?;
        let selected = backfill(
            selected,
            target,
            &analyses,
            &roles,
            &backfill_scores,
            &analysis_by_id,
            &mut builder,
        );
        let metrics = analyses
            .iter()
            .chain(&forced_analyses)
            .map(|a| (a.entity, a.metrics))
            .collect();
        for a in analyses.into_iter().chain(forced_analyses) {
            unit_analyses.entry(a.entity).or_insert(a);
        }
        plans.push(CategoryPlan {
            target,
            forced: forced_cards,
            selected,
            metrics,
        });
    }

    shrink_cross_category_overlaps(&mut plans, entities, config);

    let mut cards = Vec::new();
    for plan in plans {
        cards.extend(plan.forced);
        cards.extend(plan.selected);
    }
    let final_analyses: HashMap<_, _> = transport_refs
        .iter()
        .map(|(id, a)| (*id, *a))
        .chain(unit_analyses.iter().map(|(id, a)| (*id, a)))
        .collect();
    let mut cards = builder.normalize(cards, &final_analyses);
    cards::sort(&mut cards, entities);
    Ok(cards)
}

/// Cross-category awareness: shrink redundant secondary/cheap main-role cards or standalone empty
/// transports when another category's selected units (or active infantry IFV transports) already
/// cover the same combat or support role equally well or better.
fn shrink_cross_category_overlaps(
    plans: &mut [CategoryPlan],
    entities: &[Entity],
    config: &Config,
) {
    if plans.len() < 2 {
        return;
    }
    const AXES: [M; 6] = [
        M::AntiArmor,
        M::AntiGround,
        M::AntiPlane,
        M::AntiHelo,
        M::Command,
        M::Optics,
    ];
    let total_commands: usize = plans
        .iter()
        .flat_map(|p| p.forced.iter().chain(&p.selected))
        .filter(|c| command(&entities[c.entity]))
        .count();
    let mut remaining_commands = total_commands;

    for idx in 0..plans.len() {
        if plans[idx].selected.len() <= 3 {
            continue;
        }
        // Recompute live active transports and cross-category peaks from the current plans so
        // earlier drops never leave stale benchmarks for subsequent categories.
        let active_transports: HashSet<EntityId> = plans
            .iter()
            .flat_map(|p| p.forced.iter().chain(&p.selected))
            .filter_map(|c| c.transport)
            .collect();
        let mut other_peaks = [0.0f64; 6];
        for (j, p) in plans.iter().enumerate() {
            if j == idx {
                continue;
            }
            for c in p.forced.iter().chain(&p.selected) {
                if let Some(m) = p.metrics.get(&c.entity) {
                    for (slot, &axis) in AXES.iter().enumerate() {
                        other_peaks[slot] = other_peaks[slot].max(m[axis]);
                    }
                }
            }
        }
        let plan = &mut plans[idx];
        // Drop standalone empty transport/IFV cards in Tanks/Infantry/Helis if that exact vehicle
        // is already riding into battle as an infantry transport AND it is not a unique specialist
        // or sole command/supply unit. Process lowest-priority cards first and count role providers
        // by distinct EntityId across both forced and selected cards.
        let mut role_counts: HashMap<String, HashSet<EntityId>> = HashMap::new();
        for c in plan.forced.iter().chain(&plan.selected) {
            for r in c.coverage() {
                role_counts.entry(r.clone()).or_default().insert(c.entity);
            }
        }
        let mut entity_cards: HashMap<EntityId, usize> = HashMap::new();
        for c in plan.forced.iter().chain(&plan.selected) {
            *entity_cards.entry(c.entity).or_default() += 1;
        }
        let mut order: Vec<usize> = (0..plan.selected.len()).collect();
        order.sort_by(|&a, &b| {
            let ca = &plan.selected[a];
            let cb = &plan.selected[b];
            let tier = |k: SelectionKind| match k {
                SelectionKind::Filler => 0usize,
                SelectionKind::TypeCheap => 1,
                SelectionKind::TypeRecommended => 2,
                _ => 3,
            };
            tier(ca.kind)
                .cmp(&tier(cb.kind))
                .then_with(|| ca.keep_priority.total_cmp(&cb.keep_priority))
                .then_with(|| ca.role_score.total_cmp(&cb.role_score))
                .then(b.cmp(&a))
        });
        let mut dropped = vec![false; plan.selected.len()];
        let mut remaining = plan.selected.len();
        let mut shrunk = 0usize;
        let max_shrink = (remaining / 5).max(1);
        let shrink_floor = ((plan.target * 4) / 5).max(3);
        for i in order {
            let c = &plan.selected[i];
            let e = &entities[c.entity];
            let is_cmd = command(e);
            let last_card_for_entity = entity_cards.get(&c.entity).copied().unwrap_or(0) <= 1;
            if is_cmd && config.require_command && remaining_commands <= 1 {
                continue;
            }
            let sole_essential = last_card_for_entity
                && c.coverage().iter().any(|r| {
                    role_counts.get(r).map_or(0, HashSet::len) <= 1 && cards::is_essential_role(r)
                });
            let redundant_standalone_transport = !c.forced
                && remaining > 1
                && !is_cmd
                && !e.has_supply_module
                && active_transports.contains(&c.entity)
                && !sole_essential;
            let shrinkable_main_tier = !c.forced
                && shrunk < max_shrink
                && plan.target > 0
                && remaining.saturating_sub(1) >= shrink_floor
                && matches!(
                    c.kind,
                    SelectionKind::TypeCheap
                        | SelectionKind::TypeRecommended
                        | SelectionKind::Filler
                )
                && !sole_essential
                && plan.metrics.get(&c.entity).is_some_and(|m| {
                    // Identify the card's strongest cross-category combat axis and check if
                    // another category already brings a stronger specialist for that job.
                    let (best_axis, best_val) = AXES
                        .iter()
                        .enumerate()
                        .map(|(s, &axis)| (s, m[axis]))
                        .max_by(|a, b| a.1.total_cmp(&b.1))
                        .unwrap_or((0, 0.));
                    best_val > 0.
                        && other_peaks[best_axis] >= best_val * 1.05
                        && c.coverage().iter().all(|r| {
                            !r.starts_with("main:")
                                || !last_card_for_entity
                                || role_counts.get(r).map_or(0, HashSet::len) > 2
                        })
                });
            if redundant_standalone_transport || shrinkable_main_tier {
                dropped[i] = true;
                remaining = remaining.saturating_sub(1);
                if let Some(n) = entity_cards.get_mut(&c.entity) {
                    *n = n.saturating_sub(1);
                    if *n == 0 {
                        for r in c.coverage() {
                            if let Some(providers) = role_counts.get_mut(r) {
                                providers.remove(&c.entity);
                            }
                        }
                    }
                }
                if is_cmd {
                    remaining_commands = remaining_commands.saturating_sub(1);
                }
                if shrinkable_main_tier && !redundant_standalone_transport {
                    shrunk += 1;
                }
            }
        }
        let mut idx_keep = 0usize;
        plan.selected.retain(|_| {
            let keep = !dropped[idx_keep];
            idx_keep += 1;
            keep
        });
    }
}

pub fn backfill_target(selected: usize, roles: usize, limit: usize) -> usize {
    if selected == 0 || roles == 0 || limit == 0 {
        0
    } else {
        limit.min(((selected + roles) * 3).div_ceil(10).max(1))
    }
}
fn backfill_score(a: &Analysis, roles: &[Role], entities: &[Entity], average: f64) -> f64 {
    let mut role_scores: Vec<_> = roles
        .iter()
        .filter(|r| a.exact.contains(&r.key))
        .map(|r| scoring::perspective(a, &entities[a.entity], r, average, Perspective::Best))
        .collect();
    role_scores.sort_by(|a, b| b.total_cmp(a));
    let first = role_scores.first().copied().unwrap_or(0.);
    let second = role_scores.get(1).copied().unwrap_or(0.);
    let general = scoring::filler(a);
    general.max(first + second * 0.15) + general * 0.2
}
fn backfill(
    mut selected: Vec<Card>,
    target: usize,
    analyses: &[Analysis],
    roles: &[Role],
    scores: &[f64],
    by_id: &HashMap<EntityId, &Analysis>,
    builder: &mut Build<'_>,
) -> Vec<Card> {
    let entities = builder.entities;
    let meaningful: HashSet<_> = roles.iter().map(|r| r.key.as_str()).collect();
    let mut support: HashMap<&str, usize> = HashMap::new();
    for a in analyses {
        for token in &a.profile.tokens {
            *support.entry(token.as_str()).or_default() += 1;
        }
    }
    let names: HashSet<_> = selected.iter().map(|c| c.entity).collect();
    let mut remaining: Vec<_> = (0..analyses.len())
        .filter(|i| !names.contains(&analyses[*i].entity))
        .collect();
    let top = remaining.iter().map(|i| scores[*i]).fold(0., f64::max);
    remaining.retain(|i| scores[*i] >= top * 0.35);
    remaining.sort_by(|i, j| {
        scores[*j].total_cmp(&scores[*i]).then_with(|| {
            name_cmp(
                &entities[analyses[*i].entity].name,
                &entities[analyses[*j].entity].name,
            )
        })
    });
    remaining.truncate((target * 2).max(roles.len() * 2));
    let score_by_entity: HashMap<EntityId, f64> = analyses
        .iter()
        .enumerate()
        .map(|(idx, a)| (a.entity, scores[idx]))
        .collect();
    let replacement_limit = (target as f64).sqrt().ceil().max(1.) as usize;
    let mut replacements = 0;
    while !remaining.is_empty() {
        let selected_names: HashSet<_> = selected.iter().map(|c| c.entity).collect();
        let mut covered_roles = HashSet::new();
        let mut covered_profile = HashSet::new();
        let mut by_purpose: HashMap<&str, HashSet<EntityId>> = HashMap::new();
        for id in &selected_names {
            if let Some(a) = by_id.get(id) {
                covered_roles.extend(
                    a.exact
                        .iter()
                        .filter(|r| meaningful.contains(r.as_str()))
                        .map(String::as_str),
                );
                covered_profile.extend(a.profile.tokens.iter().map(String::as_str));
                by_purpose
                    .entry(a.profile.purpose_key.as_str())
                    .or_default()
                    .insert(*id);
            }
        }
        let mut eligible = Vec::new();
        for i in &remaining {
            let a = &analyses[*i];
            let limit = a.profile.purpose_limit;
            let matching = by_purpose.get(a.profile.purpose_key.as_str());
            let uncovered = a
                .exact
                .iter()
                .any(|r| meaningful.contains(r.as_str()) && !covered_roles.contains(r.as_str()));
            if matching.is_some_and(|set| !set.contains(&a.entity) && set.len() >= limit)
                && !uncovered
            {
                continue;
            }
            let conflicts = unique(
                selected
                    .iter()
                    .filter(|c| {
                        c.entity != a.entity && similarity::near(a.view(entities), c.view(entities))
                    })
                    .map(|c| c.entity),
            );
            if conflicts.is_empty() && selected.len() >= target {
                continue;
            }
            if conflicts.len() > 1 || (!conflicts.is_empty() && replacements >= replacement_limit) {
                continue;
            }
            let command_providers = selected
                .iter()
                .filter(|c| command(&entities[c.entity]))
                .map(|c| c.entity)
                .collect::<HashSet<_>>()
                .len();
            let improves = conflicts.iter().all(|id| {
                let Some(incumbent) = by_id.get(id) else {
                    return false;
                };
                if command(&entities[*id])
                    && !command(&entities[a.entity])
                    && command_providers <= 1
                {
                    return false;
                }
                let incumbent_roles: HashSet<_> = selected
                    .iter()
                    .filter(|c| c.entity == *id)
                    .flat_map(|c| c.roles.iter())
                    .filter(|r| !["filler", "backfill"].contains(&r.as_str()))
                    .collect();
                if incumbent_roles
                    .iter()
                    .any(|key| !a.coverage.iter().any(|cov| cov == *key))
                {
                    return false;
                }
                let sole_essential_lost = selected
                    .iter()
                    .filter(|c| c.entity == *id)
                    .flat_map(|c| c.coverage().iter())
                    .filter(|r| cards::is_essential_role(r))
                    .any(|r| {
                        let other_provides = selected
                            .iter()
                            .any(|other| other.entity != *id && cards::provides(other, r));
                        !other_provides && !a.coverage.iter().any(|cov| cov == r)
                    });
                if sole_essential_lost {
                    return false;
                }
                let quality = similarity::compare(a.view(entities), incumbent.view(entities));
                if !quality.is_eq() {
                    return quality.is_lt();
                }
                let old = score_by_entity.get(id).copied().unwrap_or(0.);
                scores[*i] > old * 1.05
            });
            if !conflicts.is_empty() && !improves {
                continue;
            }
            let role_novelty = (a
                .exact
                .iter()
                .filter(|r| meaningful.contains(r.as_str()) && !covered_roles.contains(r.as_str()))
                .count() as f64
                * 180.)
                .min(800.);
            let profile_novelty = a
                .profile
                .tokens
                .iter()
                .filter(|t| !covered_profile.contains(t.as_str()))
                .map(|t| {
                    (1. - support.get(t.as_str()).copied().unwrap_or(analyses.len()) as f64
                        / analyses.len().max(1) as f64)
                        * 150.
                })
                .sum::<f64>()
                .min(900.);
            eligible.push((*i, conflicts, scores[*i] + role_novelty + profile_novelty));
        }
        eligible.sort_by(|(i, _, a), (j, _, b)| {
            b.total_cmp(a).then_with(|| {
                name_cmp(
                    &entities[analyses[*i].entity].name,
                    &entities[analyses[*j].entity].name,
                )
            })
        });
        let Some((i, conflicts, marginal)) = eligible.into_iter().next() else {
            break;
        };
        remaining.retain(|j| *j != i);
        let (kind, priority) = if !conflicts.is_empty() {
            selected
                .iter()
                .filter(|old| conflicts.contains(&old.entity))
                .max_by(|a, b| {
                    b.kind
                        .order()
                        .cmp(&a.kind.order())
                        .then_with(|| a.keep_priority.total_cmp(&b.keep_priority))
                })
                .map_or((SelectionKind::Filler, 900.), |old| {
                    (old.kind, old.keep_priority.max(900.))
                })
        } else {
            (SelectionKind::Filler, 900.)
        };
        let s = Selection {
            analysis: i,
            role: "backfill".into(),
            kind,
            score: marginal,
            priority,
        };
        let candidates = builder.selection_cards(&analyses[i], &s, by_id);
        let candidates = builder.normalize(candidates, by_id);
        let candidate = candidates.into_iter().min_by(|a, b| {
            super::transport::rank(a.transport, entities)
                .cmp(&super::transport::rank(b.transport, entities))
                .then_with(|| name_cmp(&a.pack, &b.pack))
        });
        let Some(mut c) = candidate else { continue };
        let mut merged = vec!["backfill".to_string()];
        if !conflicts.is_empty() {
            replacements += 1;
            for old in &selected {
                if conflicts.contains(&old.entity) {
                    merged.extend(old.roles.clone());
                }
            }
            merged = unique(merged);
            selected.retain(|old| !conflicts.contains(&old.entity));
        }
        c.roles = merged;
        selected.push(c);
    }
    selected
}
