use super::*;

pub(super) fn payload_token(role: &str) -> Option<String> {
    let r = role
        .strip_prefix("pair:")
        .or_else(|| role.strip_prefix("triple:"))
        .unwrap_or(role);
    r.strip_prefix("capability:ammo_family_")
        .map(|s| format!("ammo:family_{s}"))
        .or_else(|| {
            r.strip_prefix("capability:ammo_trait_")
                .map(|s| format!("ammo:trait_{s}"))
        })
}
pub fn provides(card: &Card, role: &str) -> bool {
    if let Some(coverage) = &card.coverage {
        return coverage.iter().any(|r| r == role);
    }
    card.roles.iter().any(|r| r == role)
        || payload_token(role).is_some_and(|t| card.profile.tokens.contains(&t))
}
pub(super) fn coverage_role(role: &str) -> bool {
    [
        "main:",
        "pair:",
        "triple:",
        "primary:",
        "type:",
        "role:",
        "trait:",
        "capability:",
    ]
    .iter()
    .any(|p| role.starts_with(p))
}
pub(super) fn desired_target(role: &str) -> usize {
    if role.contains("command") {
        2
    } else if role.starts_with("main:") || role.starts_with("triple:") {
        3
    } else if role.starts_with("pair:") {
        2
    } else {
        1
    }
}
pub(super) fn coverage_target(role: &str, available: usize) -> usize {
    available.min(desired_target(role))
}
pub(super) fn priorities(cards: &[Card]) -> HashMap<String, f64> {
    let mut p = HashMap::new();
    for c in cards {
        for role in c.coverage() {
            let value = p.entry(role.clone()).or_insert(0f64);
            *value = value.max(c.keep_priority);
        }
    }
    p
}
pub fn is_essential_role(role: &str) -> bool {
    let bare = role
        .strip_prefix("pair:")
        .or_else(|| role.strip_prefix("triple:"))
        .unwrap_or(role);
    bare.starts_with("main:")
        || bare.starts_with("primary:")
        || bare.starts_with("type:")
        || bare.starts_with("capability:")
        || bare.starts_with("trait:")
}
pub(super) fn role_priority(role: &str, p: &HashMap<String, f64>, providers: usize) -> f64 {
    let bare = role
        .strip_prefix("pair:")
        .or_else(|| role.strip_prefix("triple:"))
        .unwrap_or(role);
    let bonus = if bare.contains("command") {
        4000.
    } else if bare.contains(":fob") || bare.contains(":supply") {
        2500.
    } else if (bare.starts_with("capability:") || bare.starts_with("trait:")) && providers <= 1 {
        1800.
    } else if (bare.starts_with("capability:") || bare.starts_with("trait:")) && providers == 2 {
        900.
    } else if bare.starts_with("main:") || bare.starts_with("primary:") || bare.starts_with("type:")
    {
        600.
    } else {
        0.
    };
    p.get(role).copied().unwrap_or(0.) + bonus
}
fn coverage_floor_indexed(
    entity_roles: &[(EntityId, Vec<usize>)],
    targets: &[usize],
    entities: &[Entity],
) -> usize {
    let mut remaining = targets.to_vec();
    let mut used = vec![false; entity_roles.len()];
    let mut count = 0;
    while remaining.iter().any(|n| *n > 0) {
        let mut best: Option<(usize, usize)> = None;
        for (idx, (id, roles)) in entity_roles.iter().enumerate() {
            if used[idx] {
                continue;
            }
            let gain = roles.iter().filter(|&&r| remaining[r] > 0).count();
            if gain == 0 {
                continue;
            }
            let replace = match best {
                None => true,
                Some((bi, bg)) => {
                    gain > bg
                        || (gain == bg
                            && name_cmp(&entities[*id].name, &entities[entity_roles[bi].0].name)
                                .is_lt())
                }
            };
            if replace {
                best = Some((idx, gain));
            }
        }
        let Some((idx, _)) = best else {
            break;
        };
        used[idx] = true;
        count += 1;
        for &r in &entity_roles[idx].1 {
            remaining[r] = remaining[r].saturating_sub(1);
        }
    }
    count
}
pub(super) fn coverage_targets(
    cards: &[Card],
    limit: usize,
    entities: &[Entity],
) -> IndexMap<String, usize> {
    let context = Removal::new(cards, entities);
    let priority = priorities(cards);
    let mut keys: Vec<_> = unique(
        cards
            .iter()
            .flat_map(|c| c.coverage())
            .filter(|r| coverage_role(r))
            .cloned(),
    );
    keys.sort_by(|a, b| {
        role_priority(b, &priority, context.provider_count(b))
            .total_cmp(&role_priority(a, &priority, context.provider_count(a)))
            .then_with(|| name_cmp(a, b))
    });
    let role_ids: HashMap<&str, usize> = keys
        .iter()
        .enumerate()
        .map(|(i, k)| (k.as_str(), i))
        .collect();
    let mut by_entity: IndexMap<EntityId, Vec<usize>> = IndexMap::new();
    for c in cards {
        let entry = by_entity.entry(c.entity).or_default();
        for role in c.coverage() {
            if let Some(&id) = role_ids.get(role.as_str()) {
                entry.push(id);
            }
        }
    }
    let entity_roles: Vec<(EntityId, Vec<usize>)> = by_entity
        .into_iter()
        .map(|(entity, mut roles)| {
            roles.sort_unstable();
            roles.dedup();
            (entity, roles)
        })
        .collect();
    let mut target_counts = vec![0usize; keys.len()];
    let max_targets: Vec<usize> = keys
        .iter()
        .map(|role| coverage_target(role, context.provider_count(role)))
        .collect();
    for count in 1..=3 {
        for (id, &max_t) in max_targets.iter().enumerate() {
            if max_t < count {
                continue;
            }
            let previous = target_counts[id];
            target_counts[id] = count;
            if coverage_floor_indexed(&entity_roles, &target_counts, entities) > limit {
                target_counts[id] = previous;
            }
        }
    }
    keys.into_iter()
        .zip(target_counts)
        .filter(|(_, count)| *count > 0)
        .collect()
}
