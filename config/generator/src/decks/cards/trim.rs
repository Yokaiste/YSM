use super::coverage::*;
use super::*;

fn diversity(cards: &[Card]) -> Vec<f64> {
    let groups: Vec<_> = cards.iter().map(|c| c.purpose().0).collect();
    cards
        .iter()
        .enumerate()
        .map(|(i, c)| {
            if c.vector_len == 0 {
                return 0.;
            }
            let nearest = cards
                .iter()
                .enumerate()
                .filter(|(j, p)| {
                    i != *j
                        && groups[i] == groups[*j]
                        && c.entity != p.entity
                        && c.vector_len == p.vector_len
                })
                .map(|(_, p)| {
                    (super::super::metrics::SIMILARITY
                        .iter()
                        .take(c.vector_len)
                        .map(|m| (c.vector[*m] - p.vector[*m]).powi(2))
                        .sum::<f64>()
                        / c.vector_len as f64)
                        .sqrt()
                })
                .fold(f64::INFINITY, f64::min);
            if nearest.is_finite() {
                (nearest * 6.).min(1500.)
            } else {
                0.
            }
        })
        .collect()
}
pub(super) fn enforce_limits(mut cards: Vec<Card>, entities: &[Entity]) -> Vec<Card> {
    let mut context = Removal::new(&cards, entities);
    loop {
        let remove = cards
            .iter()
            .enumerate()
            .filter(|(_, c)| context.entities.get(&c.entity).copied().unwrap_or(0) > c.max_count)
            .min_by(|(i, a), (j, b)| {
                context
                    .score(a, entities, 0.)
                    .total_cmp(&context.score(b, entities, 0.))
                    .then(i.cmp(j))
            })
            .map(|(i, _)| i);
        let Some(i) = remove else { break };
        let card = cards.remove(i);
        context.remove(&card, entities);
    }
    cards
}
fn prune_purposes(mut cards: Vec<Card>, entities: &[Entity]) -> Vec<Card> {
    let mut score = Removal::new(&cards, entities);
    loop {
        let removable: HashSet<_> = cards
            .iter()
            .filter(|c| {
                c.coverage
                    .as_deref()
                    .unwrap_or(&[])
                    .iter()
                    .all(|r| score.provider_count(r) > 1)
            })
            .map(|c| c.entity)
            .collect();
        let mut groups: IndexMap<String, (usize, HashSet<EntityId>)> = IndexMap::new();
        for c in &cards {
            if !c.forced {
                let (key, limit) = c.purpose();
                groups
                    .entry(key.to_owned())
                    .or_insert_with(|| (limit, HashSet::new()))
                    .1
                    .insert(c.entity);
            }
        }
        let over = groups
            .iter()
            .filter(|(_, (limit, units))| {
                units.len() > *limit && units.iter().any(|id| removable.contains(id))
            })
            .min_by(|(a, (_, av)), (b, (_, bv))| {
                bv.len().cmp(&av.len()).then_with(|| name_cmp(a, b))
            });
        let Some((purpose, (_, units))) = over else {
            return cards;
        };
        let remove = units
            .iter()
            .copied()
            .filter(|id| removable.contains(id))
            .map(|id| {
                let keep = cards
                    .iter()
                    .filter(|c| c.entity == id && c.purpose().0 == purpose)
                    .map(|c| score.score(c, entities, 0.))
                    .fold(f64::NEG_INFINITY, f64::max);
                (id, keep)
            })
            .min_by(|(a, av), (b, bv)| {
                av.total_cmp(bv)
                    .then_with(|| name_cmp(&entities[*a].name, &entities[*b].name))
            })
            .map(|(id, _)| id);
        let Some(remove) = remove else { return cards };
        let purpose = purpose.clone();
        let mut kept = Vec::with_capacity(cards.len());
        for c in cards {
            if !c.forced && c.entity == remove && c.purpose().0 == purpose {
                score.remove(&c, entities);
            } else {
                kept.push(c);
            }
        }
        cards = kept;
    }
}
fn rank_order(
    a: &Card,
    b: &Card,
    entities: &[Entity],
    context: &Context,
    config: &Config,
) -> std::cmp::Ordering {
    b.forced
        .cmp(&a.forced)
        .then(b.keep_priority.total_cmp(&a.keep_priority))
        .then(similarity::quality(&b.vector).total_cmp(&similarity::quality(&a.vector)))
        .then(b.role_score.total_cmp(&a.role_score))
        .then(
            config
                .country_rank(&entities[a.entity], &context.coalition)
                .cmp(&config.country_rank(&entities[b.entity], &context.coalition)),
        )
        .then(entities[a.entity].cost.total_cmp(&entities[b.entity].cost))
        .then_with(|| name_cmp(&entities[a.entity].name, &entities[b.entity].name))
}
fn cap_dual_air_transports(mut cards: Vec<Card>, entities: &[Entity]) -> Vec<Card> {
    const MAX_DUAL_AIR_PER_CATEGORY: usize = 2;
    let mut ground_entities = HashSet::new();
    for c in &cards {
        if c.transport.is_some_and(|t| !rules::air(&entities[t])) {
            ground_entities.insert(c.entity);
        }
    }
    let mut dual_air: Vec<(usize, f64)> = cards
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            !c.forced
                && ground_entities.contains(&c.entity)
                && c.transport.is_some_and(|t| rules::air(&entities[t]))
        })
        .map(|(i, c)| (i, c.keep_priority + c.role_score * 0.04))
        .collect();
    if dual_air.len() <= MAX_DUAL_AIR_PER_CATEGORY {
        return cards;
    }
    dual_air.sort_by(|(ia, sa), (ib, sb)| {
        sb.total_cmp(sa).then_with(|| {
            name_cmp(
                &entities[cards[*ia].entity].name,
                &entities[cards[*ib].entity].name,
            )
        })
    });
    let drop_indices: HashSet<usize> = dual_air
        .into_iter()
        .skip(MAX_DUAL_AIR_PER_CATEGORY)
        .map(|(i, _)| i)
        .collect();
    let mut idx = 0;
    cards.retain(|_| {
        let keep = !drop_indices.contains(&idx);
        idx += 1;
        keep
    });
    cards
}
fn prune_similar(
    mut cards: Vec<Card>,
    entities: &[Entity],
    context: &Context,
    config: &Config,
) -> Vec<Card> {
    // Deterministic, order-independent best-first consolidation: rank candidates once, then keep
    // each card unless an already-kept representative is `near` it and covers all essential roles.
    let mut removal = Removal::new(&cards, entities);
    cards.sort_by(|a, b| rank_order(a, b, entities, context, config));
    let mut kept: Vec<Card> = Vec::with_capacity(cards.len());
    for candidate in cards {
        if candidate.forced {
            kept.push(candidate);
            continue;
        }
        let peer_index = kept.iter().position(|rep| {
            !rep.forced
                && rep.entity != candidate.entity
                && similarity::near(candidate.view(entities), rep.view(entities))
        });
        let Some(j) = peer_index else {
            kept.push(candidate);
            continue;
        };
        let unique_essential = candidate.coverage.as_ref().is_some_and(|roles| {
            roles
                .iter()
                .filter(|r| is_essential_role(r))
                .any(|r| removal.provider_count(r) <= 1 && !provides(&kept[j], r))
        });
        if unique_essential {
            kept.push(candidate);
        } else {
            let shared_roles: Vec<String> = candidate
                .roles
                .iter()
                .filter(|r| provides(&kept[j], r))
                .cloned()
                .collect();
            kept[j].roles = unique(kept[j].roles.iter().cloned().chain(shared_roles));
            removal.remove(&candidate, entities);
        }
    }
    kept
}
pub fn trim(
    cards: Vec<Card>,
    limit: usize,
    entities: &[Entity],
    context: &Context,
    config: &Config,
) -> Result<Vec<Card>> {
    let mut selected = cap_dual_air_transports(enforce_limits(dedupe(cards), entities), entities);
    let mut scores = Removal::new(&selected, entities);
    while selected.len() > limit {
        // When an entity has both a primary ground card and a secondary air-insertion duplicate,
        // `Removal::score` already penalizes the duplicate air card so trimming drops the secondary
        // air copy first rather than leaving a squad stranded without its ground transport.
        let remove = selected
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.forced && scores.entities.get(&c.entity).copied().unwrap_or(0) > 1)
            .map(|(i, c)| (i, scores.score(c, entities, 0.)))
            .min_by(|(i, a), (j, b)| a.total_cmp(b).then(i.cmp(j)))
            .map(|(i, _)| i);
        let Some(i) = remove else { break };
        let card = selected.remove(i);
        scores.remove(&card, entities);
    }
    selected = prune_purposes(selected, entities);
    selected = prune_similar(selected, entities, context, config);
    let forced = selected.iter().filter(|c| c.forced).count();
    ensure(
        forced <= limit,
        format!("Forced premade cards exceed the category limit: {forced}/{limit}."),
        "Narrow deckForcedUnitPatterns or raise deckSlotCount.",
    )?;
    if selected.len() <= limit {
        return Ok(selected);
    }
    let mut targets = coverage_targets(&selected, limit - forced, entities);
    let mut scores = Removal::new(&selected, entities);
    let mut protections = diversity(&selected);
    while selected.len() > limit {
        let remove = selected
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.forced && scores.removable(c, &targets))
            .min_by(|(i, a), (j, b)| {
                scores
                    .score(a, entities, protections[*i])
                    .total_cmp(&scores.score(b, entities, protections[*j]))
                    .then(i.cmp(j))
            })
            .map(|(i, _)| i);
        if let Some(i) = remove {
            let card = selected.remove(i);
            scores.remove(&card, entities);
            protections.remove(i);
            if selected.len() <= limit + 8 {
                protections = diversity(&selected);
            }
            continue;
        }
        let p = priorities(&selected);
        let reducible = targets.values().any(|n| *n > 1);
        let role = targets
            .iter()
            .filter(|(_, n)| !reducible || **n > 1)
            .min_by(|(a, _), (b, _)| {
                role_priority(a, &p, scores.provider_count(a))
                    .total_cmp(&role_priority(b, &p, scores.provider_count(b)))
                    .then_with(|| name_cmp(a, b))
            })
            .map(|(r, _)| r.clone())
            .ok_or_else(|| {
                failure(
                    "Deck category cannot fit its card limit.",
                    "Check deckGeneration settings.",
                )
            })?;
        let count = targets[&role];
        if count <= 1 {
            targets.shift_remove(&role);
        } else {
            targets.insert(role, count - 1);
        }
    }
    Ok(selected)
}
