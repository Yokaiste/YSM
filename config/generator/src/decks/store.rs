use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize, de};
use ymb_sdk::{Result, ensure, localisation::Dictionary};

pub const DIVISION_LAST: u32 = (1 << 11) - 1;
pub const UNIT_LAST: u32 = (1 << 14) - 1;
const TOKEN_LAST: u32 = 99_999_999;

static GUID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^[0-9a-f]{8}-[0-9a-f]{4}-[1-5][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")
        .unwrap()
});

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Metadata {
    pub guid: String,
    pub division_name_token: String,
    pub deck_name_token: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Serializer {
    pub next_division_id: u32,
    pub next_unit_id: u32,
    #[serde(deserialize_with = "distinct_descriptors")]
    pub division_ids: IndexMap<String, u32>,
    #[serde(deserialize_with = "distinct_descriptors")]
    pub unit_ids: IndexMap<String, u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Store {
    version: u32,
    pub next_division_name_token: u32,
    pub next_deck_name_token: u32,
    #[serde(deserialize_with = "distinct_descriptors")]
    pub divisions: IndexMap<String, Metadata>,
    pub serializer: Serializer,
}

fn new_guid_v4(salt: &str) -> String {
    let digest = ymb_sdk::hash(format!("{}:{salt}", ymb_sdk::unique_id()));
    let mut bytes = [0u8; 16];
    for (i, slot) in bytes.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&digest[i * 2..i * 2 + 2], 16).unwrap_or(0);
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15]
    )
}

// Deserializing via serde_json::Value or IndexMap would quietly discard earlier
// assignments for a duplicate key before we could validate saved identities.
fn distinct_descriptors<'de, D, T>(
    deserializer: D,
) -> std::result::Result<IndexMap<String, T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Descriptors<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> de::Visitor<'de> for Descriptors<T> {
        type Value = IndexMap<String, T>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an object with distinct descriptor names")
        }

        fn visit_map<A: de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut descriptors = IndexMap::new();
            while let Some(name) = map.next_key::<String>()? {
                if name.is_empty() || !name.bytes().all(ymb_sdk::ndf::identifier_byte) {
                    return Err(de::Error::custom(format!(
                        "invalid descriptor name {name:?}"
                    )));
                }
                if descriptors.contains_key(&name) {
                    return Err(de::Error::custom(format!("duplicate descriptor {name:?}")));
                }
                descriptors.insert(name, map.next_value()?);
            }
            Ok(descriptors)
        }
    }
    deserializer.deserialize_map(Descriptors(std::marker::PhantomData))
}

fn token_number(token: &str, prefix: &str) -> Result<u32> {
    token
        .strip_prefix(prefix)
        .filter(|s| s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| {
            ymb_sdk::failure(
                format!("Invalid identity token {token:?}."),
                "Keep the token prefix and eight decimal digits.",
            )
        })
}

fn validate_ids(ids: &IndexMap<String, u32>, label: &str, next: u32, last: u32) -> Result<()> {
    ensure(
        next <= last + 1 && ids.values().all(|id| *id < next),
        format!("Invalid serializer counter or out-of-range ID in {label}."),
        "Restore counters greater than every stored ID.",
    )?;
    let mut used = HashSet::new();
    for id in ids.values() {
        ensure(
            used.insert(id),
            format!("Duplicate ID {id} in {label}."),
            "Restore the identity store; do not renumber saved IDs.",
        )?;
    }
    Ok(())
}

impl Default for Store {
    fn default() -> Self {
        Self {
            version: 2,
            next_division_name_token: 1,
            next_deck_name_token: 1,
            divisions: IndexMap::new(),
            serializer: Serializer::default(),
        }
    }
}

impl Store {
    fn parse(source: &str) -> Result<Self> {
        ensure(
            source.trim_start().starts_with('{'),
            "Deck identity store is empty or malformed.",
            "Restore a known-good copy from Git or backup.",
        )?;
        let store: Self = serde_json::from_str(source).map_err(|e| {
            ymb_sdk::failure(
                format!("Damaged deck identity store: {e}."),
                "Restore a known-good copy from Git or backup.",
            )
        })?;
        ensure(
            store.version == 2,
            "Unsupported deck identity store version.",
            "Restore the version 2 store and retain all saved IDs and tokens.",
        )?;
        let (mut guids, mut div_tokens, mut deck_tokens) =
            (HashSet::new(), HashSet::new(), HashSet::new());
        let (mut max_div, mut max_deck) = (0, 0);
        for (key, meta) in &store.divisions {
            ensure(
                GUID.is_match(&meta.guid),
                format!("Division {key:?} has an invalid GUID."),
                "Restore its saved version 1-5 RFC GUID.",
            )?;
            let div_n = token_number(&meta.division_name_token, "YD")?;
            let deck_n = token_number(&meta.deck_name_token, "YK")?;
            ensure(
                guids.insert(meta.guid.to_ascii_lowercase())
                    && div_tokens.insert(&meta.division_name_token)
                    && deck_tokens.insert(&meta.deck_name_token),
                format!("Duplicate persistent identity for {key:?}."),
                "Restore the store; do not regenerate saved identities.",
            )?;
            max_div = max_div.max(div_n);
            max_deck = max_deck.max(deck_n);
        }
        ensure(
            (max_div + 1..=TOKEN_LAST + 1).contains(&store.next_division_name_token)
                && (max_deck + 1..=TOKEN_LAST + 1).contains(&store.next_deck_name_token),
            "Next-token counters overlap saved tokens or exceed the supported range.",
            "Restore counters greater than every stored token number.",
        )?;
        let ids = &store.serializer;
        validate_ids(
            &ids.division_ids,
            "serializer.divisionIds",
            ids.next_division_id,
            DIVISION_LAST,
        )?;
        validate_ids(
            &ids.unit_ids,
            "serializer.unitIds",
            ids.next_unit_id,
            UNIT_LAST,
        )?;
        Ok(store)
    }

    pub fn render(&self) -> Result<String> {
        serde_json::to_string_pretty(self)
            .map(|v| v + "\n")
            .map_err(|e| ymb_sdk::failure(e.to_string(), "Keep the identity store serializable."))
    }

    pub fn metadata(
        &mut self,
        names: &mut Dictionary,
        key: &str,
        division: &str,
        deck: &str,
    ) -> Result<Metadata> {
        let meta = if let Some(m) = self.divisions.get(key) {
            m.clone()
        } else {
            let m = Metadata {
                guid: new_guid_v4(key),
                division_name_token: allocate_token(
                    names,
                    &mut self.next_division_name_token,
                    "YD",
                )?,
                deck_name_token: allocate_token(names, &mut self.next_deck_name_token, "YK")?,
            };
            self.divisions.insert(key.into(), m.clone());
            m
        };
        names.upsert(&meta.division_name_token, division);
        names.upsert(&meta.deck_name_token, deck);
        Ok(meta)
    }

    pub fn tokens(&self) -> impl Iterator<Item = String> + '_ {
        self.divisions.values().flat_map(|m| {
            [
                m.division_name_token.clone(),
                m.deck_name_token.clone(),
                summary_token(&m.division_name_token),
            ]
        })
    }
}

fn allocate_token(names: &Dictionary, next: &mut u32, prefix: &str) -> Result<String> {
    loop {
        ensure(
            *next <= TOKEN_LAST,
            format!("No {prefix} identity tokens remain."),
            "Keep the identity store and report the exhausted range.",
        )?;
        let token = format!("{prefix}{:08}", *next);
        *next += 1;
        let summary_taken = prefix == "YD" && names.contains(&summary_token(&token));
        if !names.contains(&token) && !summary_taken {
            return Ok(token);
        }
    }
}

pub fn summary_token(division_name_token: &str) -> String {
    format!("YT{}", &division_name_token[2..])
}

pub fn load_pair(originals: &[Option<String>; 2]) -> Result<[Store; 2]> {
    match originals {
        [None, None] => Ok(Default::default()),
        [Some(core), Some(horde)] => Ok([Store::parse(core)?, Store::parse(horde)?]),
        _ => Err(ymb_sdk::failure(
            "Only one of the core and horde identity stores is present.",
            "Restore the missing store from the same backup to preserve saved decks.",
        )),
    }
}

#[derive(Default)]
pub struct Registry {
    pub divisions: IndexMap<String, u32>,
    pub units: IndexMap<String, u32>,
}

// WARNO v217301 gave these IDs to new vanilla divisions. Move the YSM
// divisions only when the base serializer really assigns them that way.
const V217301_CONFLICTS: [(&str, &str, u32); 2] = [
    (
        "Descriptor_Deck_Division_YSM_COUNTRY_RFA_BALANCED",
        "Descriptor_Deck_Division_CUB_MTT_multi",
        450,
    ),
    (
        "Descriptor_Deck_Division_YSM_COUNTRY_RFA_UNLIMITED",
        "Descriptor_Deck_Division_US_26th_Inf_multi",
        453,
    ),
];

impl Registry {
    /// `base` holds the serializer's division IDs without any generated block.
    pub fn migrate_v217301(
        &mut self,
        stores: &mut [Store; 2],
        base: &IndexMap<String, u32>,
    ) -> Result<Vec<String>> {
        // Never recycle an old ID. Both validated stores reserve everything
        // below their shared cursor. Vanilla's highest ID here is 453.
        let mut next = stores
            .iter()
            .map(|s| s.serializer.next_division_id)
            .fold(454, u32::max);
        let mut moves = Vec::new();
        for (name, vanilla, old) in V217301_CONFLICTS {
            if self.divisions.get(name) == Some(&old) && base.get(vanilla) == Some(&old) {
                ensure(
                    next <= DIVISION_LAST,
                    "No new division ID is available for the v217301 migration.",
                    "Keep both identity stores and report the exhausted range.",
                )?;
                moves.push((name, old, next));
                next += 1;
            }
        }
        let mut changes = Vec::new();
        for (name, old, new) in moves {
            self.divisions[name] = new;
            for store in &mut *stores {
                let ids = &mut store.serializer;
                if let Some(id) = ids.division_ids.get_mut(name) {
                    *id = new;
                }
                ids.next_division_id = next;
            }
            changes.push(format!("{name} ({old} -> {new})"));
        }
        Ok(changes)
    }
}

pub fn validate_stores(stores: &[Store]) -> Result<Registry> {
    let (mut names, mut guids, mut tokens) = (HashSet::new(), HashSet::new(), HashSet::new());
    let mut registry = Registry::default();
    let (mut div_ids, mut unit_ids) = (HashMap::new(), HashMap::new());
    for store in stores {
        for (name, id) in &store.divisions {
            ensure(
                names.insert(name)
                    && guids.insert(id.guid.to_ascii_lowercase())
                    && tokens.insert(&id.division_name_token)
                    && tokens.insert(&id.deck_name_token),
                format!("Identity {name} is duplicated across deck stores."),
                "Restore both identity stores from a consistent backup.",
            )?;
        }
        for (saved, by_name, by_id) in [
            (
                &store.serializer.division_ids,
                &mut registry.divisions,
                &mut div_ids,
            ),
            (
                &store.serializer.unit_ids,
                &mut registry.units,
                &mut unit_ids,
            ),
        ] {
            for (name, &id) in saved {
                ensure(
                    by_name.insert(name.clone(), id).is_none_or(|old| old == id)
                        && by_id
                            .insert(id, name.as_str())
                            .is_none_or(|old| old == name),
                    format!("Conflicting serializer identity for {name} (id {id})."),
                    "Restore both identity stores from a consistent backup.",
                )?;
            }
        }
    }
    Ok(registry)
}

pub fn reserve(stores: &mut [Store]) {
    let div_tok = stores
        .iter()
        .map(|s| s.next_division_name_token)
        .max()
        .unwrap_or(1);
    let deck_tok = stores
        .iter()
        .map(|s| s.next_deck_name_token)
        .max()
        .unwrap_or(1);
    let div_id = stores
        .iter()
        .map(|s| s.serializer.next_division_id)
        .max()
        .unwrap_or(0);
    let unit_id = stores
        .iter()
        .map(|s| s.serializer.next_unit_id)
        .max()
        .unwrap_or(0);
    for s in stores {
        s.next_division_name_token = div_tok;
        s.next_deck_name_token = deck_tok;
        s.serializer.next_division_id = div_id;
        s.serializer.next_unit_id = unit_id;
    }
}

fn generated_token(token: &str) -> bool {
    token.len() == 10
        && ["YD", "YK", "YT"].iter().any(|p| token.starts_with(p))
        && token.as_bytes()[2..].iter().all(u8::is_ascii_digit)
}

pub fn validate_names(
    content: &str,
    stores: &[Store],
    required: Option<&HashSet<String>>,
    preexisting: Option<&HashSet<String>>,
) -> Result<()> {
    let expected: HashSet<_> = stores.iter().flat_map(Store::tokens).collect();
    let dict = Dictionary::parse(content);
    let actual: HashSet<_> = dict.tokens().map(str::to_owned).collect();
    let needed = required.unwrap_or(&expected);
    let mut missing: Vec<_> = needed.difference(&actual).cloned().collect();
    let mut unclaimed: Vec<_> = actual
        .iter()
        .filter(|t| {
            generated_token(t)
                && !expected.contains(*t)
                && !preexisting.is_some_and(|k| k.contains(*t))
        })
        .cloned()
        .collect();
    missing.sort();
    unclaimed.sort();
    ensure(
        missing.is_empty() && unclaimed.is_empty(),
        format!(
            "Deck names disagree with identity stores. Missing: {}; unclaimed: {}.",
            missing.join(", "),
            unclaimed.join(", ")
        ),
        "Keep both stores and restore the missing localisation or identities.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy_pair() -> [Store; 2] {
        let mut pair = [Store::default(), Store::default()];
        for (name, _, id) in V217301_CONFLICTS {
            pair[0].serializer.division_ids.insert(name.into(), id);
        }
        pair[0].serializer.division_ids.insert("Static".into(), 451);
        pair[1].serializer.division_ids.insert("Horde".into(), 476);
        for store in &mut pair {
            store.serializer.next_division_id = 477;
            store.serializer.unit_ids.insert("Shared".into(), 22);
            store.serializer.next_unit_id = 23;
        }
        pair
    }

    fn vanilla_base() -> IndexMap<String, u32> {
        V217301_CONFLICTS
            .iter()
            .map(|(_, vanilla, id)| ((*vanilla).to_owned(), *id))
            .collect()
    }

    #[test]
    fn vanilla_migration_moves_only_confirmed_ids_and_is_idempotent() {
        let mut pair = legacy_pair();
        let mut registry = validate_stores(&pair).unwrap();
        // No hash gate: only the vanilla descriptors in the base serializer decide.
        let mut foreign = IndexMap::new();
        foreign.insert("Descriptor_Deck_Division_Other_multi".to_owned(), 450);
        assert!(
            registry
                .migrate_v217301(&mut pair, &foreign)
                .unwrap()
                .is_empty()
        );
        let mut expected = legacy_pair();
        assert_eq!(pair, expected);
        let changes = registry
            .migrate_v217301(&mut pair, &vanilla_base())
            .unwrap();
        assert_eq!(changes.len(), 2);
        for ((name, _, _), new) in V217301_CONFLICTS.into_iter().zip([477, 478]) {
            expected[0].serializer.division_ids[name] = new;
        }
        for store in &mut expected {
            store.serializer.next_division_id = 479;
        }
        assert_eq!(pair, expected);
        assert_eq!(
            registry.divisions,
            validate_stores(&pair).unwrap().divisions
        );
        assert!(
            registry
                .migrate_v217301(&mut pair, &vanilla_base())
                .unwrap()
                .is_empty()
        );
        assert_eq!(pair, expected);
    }

    #[test]
    fn vanilla_migration_respects_local_reservations_and_is_atomic_on_exhaustion() {
        let mut pair = legacy_pair();
        pair[1].serializer.next_division_id = DIVISION_LAST;
        let original = pair.clone();
        let mut registry = validate_stores(&pair).unwrap();
        assert!(
            registry
                .migrate_v217301(&mut pair, &vanilla_base())
                .is_err()
        );
        assert_eq!(pair, original);
        assert_eq!(
            registry.divisions,
            validate_stores(&pair).unwrap().divisions
        );
        let (name, _, old) = V217301_CONFLICTS[0];
        pair[0].serializer.division_ids[name] = 454;
        pair[0].serializer.division_ids.insert("Other".into(), old);
        let mut registry = validate_stores(&pair).unwrap();
        let changes = registry
            .migrate_v217301(&mut pair, &vanilla_base())
            .unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(registry.divisions[name], 454);
        assert_eq!(registry.divisions["Other"], old);
        assert_eq!(registry.divisions[V217301_CONFLICTS[1].0], DIVISION_LAST);
    }

    #[test]
    fn new_profiles_are_distinct_from_missing_or_truncated_stores() {
        let stores = load_pair(&[None, None]).unwrap();
        let saved = stores[0].render().unwrap();
        assert!(load_pair(&[None, Some(saved.clone())]).is_err());
        for damaged in ["", "  ", "{}"] {
            assert!(load_pair(&[Some(saved.clone()), Some(damaged.into())]).is_err());
        }
        assert_eq!(
            load_pair(&[Some(saved.clone()), Some(saved)]).unwrap(),
            stores
        );
    }

    #[test]
    fn duplicate_store_keys_and_conflicting_assignments_are_rejected() {
        let mut a = Store::default();
        a.serializer.unit_ids.insert("Unit_A".into(), 2);
        a.serializer.next_unit_id = 3;
        let saved = a.render().unwrap();
        for invalid in [
            saved.replace("\"version\": 2", "\"version\": 1, \"version\": 2"),
            saved.replace("\"Unit_A\": 2", "\"Unit_A\": 1, \"Unit_A\": 2"),
            saved.replace("\"Unit_A\": 2", "\"Unit_A\": 2, \"Unit_B\": 2"),
            saved.replace("\"Unit_A\": 2", "\"Unit_A\": 3"),
        ] {
            assert!(Store::parse(&invalid).is_err(), "{invalid}");
        }
        let mut b = Store::default();
        b.serializer.unit_ids.insert("Unit_B".into(), 2);
        b.serializer.next_unit_id = 3;
        assert!(validate_stores(&[a, b]).is_err());
    }

    #[test]
    fn persistent_identity_store_roundtrips_and_guards_corruption() {
        let mut store = Store::default();
        let mut names = Dictionary::parse("\"MANUAL\";\"Keep\"\n");
        let id = store
            .metadata(&mut names, "fixture", "First div", "First deck")
            .unwrap();
        assert!(GUID.is_match(&id.guid));
        names.upsert(&summary_token(&id.division_name_token), "Summary");
        let saved = store.render().unwrap();
        assert!(validate_stores(&[store.clone(), store.clone()]).is_err());
        validate_names(&names.render(), &[store.clone()], None, None).unwrap();

        let mut reloaded = Store::parse(&saved).unwrap();
        assert_eq!(
            reloaded
                .metadata(&mut names, "fixture", "Renamed", "Renamed deck")
                .unwrap(),
            id
        );
        assert_eq!(reloaded.render().unwrap(), saved);
        assert!(Store::parse("{broken").is_err() && Store::parse("{}").is_err());

        let mut stores = [store, Store::default()];
        reserve(&mut stores);
        let second = stores[1]
            .metadata(&mut names, "horde", "Horde", "Horde deck")
            .unwrap();
        assert_ne!(second.division_name_token, id.division_name_token);
        assert_ne!(second.guid, id.guid);
    }
}
