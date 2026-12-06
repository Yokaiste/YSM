use super::{INPUTS, Mode, Scope, Variant};
use indexmap::IndexMap;
use serde_json::{Value, json};
use ymb_sdk::{GeneratedFile, Result, failure};

pub(super) struct DivisionInfo {
    descriptor: String,
    rule: String,
    side: String,
    mode: Mode,
    family_key: Option<String>,
}

impl From<&Variant> for DivisionInfo {
    fn from(division: &Variant) -> Self {
        let family = match division.context.scope {
            Scope::AllSide => Some("all"),
            Scope::Side => Some("side"),
            _ => None,
        };
        Self {
            descriptor: division.descriptor.clone(),
            rule: division.rule_name.clone(),
            side: division.context.coalition.clone(),
            mode: division.mode,
            family_key: family.map(|family| format!("{family}/{}", division.mode.name())),
        }
    }
}

pub(super) fn render(
    profile: Option<&str>,
    divisions: &[DivisionInfo],
    ids: &IndexMap<String, u32>,
    outputs: &[GeneratedFile],
) -> Result<String> {
    let mut hashes = serde_json::Map::new();
    for (_, path) in INPUTS
        .iter()
        .filter(|(key, _)| matches!(*key, "divisions" | "serializer" | "rules"))
    {
        let output = outputs
            .iter()
            .find(|output| output.target_relative_path == *path)
            .ok_or_else(|| {
                failure(
                    format!("Deck manifest is missing output {path}."),
                    "Build YSM with deck generation enabled.",
                )
            })?;
        hashes.insert((*path).into(), json!(output.payload.hash));
    }
    let divisions = divisions
        .iter()
        .map(|division| {
            let id = ids.get(&division.descriptor).ok_or_else(|| {
                failure(
                    format!("No serializer id for {}.", division.descriptor),
                    "Check DeckSerializer and the selected identity profile.",
                )
            })?;
            Ok(json!({
                "descriptor": division.descriptor,
                "serializerId": id,
                "side": division.side,
                "mode": division.mode,
                "familyKey": division.family_key,
                "ruleDescriptor": division.rule,
            }))
        })
        .collect::<Result<Vec<Value>>>()?;
    serde_json::to_string_pretty(&json!({
        "schemaVersion": 1,
        "identityProfile": profile,
        "outputHashes": hashes,
        "divisions": divisions,
    }))
    .map(|text| text + "\n")
    .map_err(|e| failure(e.to_string(), "Check the division metadata."))
}

#[test]
fn manifest_uses_active_serializer_assignments_and_output_hashes() {
    use ymb_sdk::protocol::{ContentKind, Payload};

    let ids = super::serializer::division_ids("S is T(DivisionIds = MAP [(Example, 31)])").unwrap();
    let outputs: Vec<_> = INPUTS
        .iter()
        .map(|(key, path)| GeneratedFile {
            target_relative_path: (*path).into(),
            payload: Payload {
                token: String::new(),
                path: Default::default(),
                bytes: 0,
                hash: (*key).into(),
                kind: ContentKind::Text,
            },
            generated_block_owners: Vec::new(),
        })
        .collect();
    let divisions = [DivisionInfo {
        descriptor: "Example".into(),
        rule: "ExampleRules".into(),
        side: "NATO".into(),
        mode: Mode::StaticBalanced,
        family_key: Some("all/StaticBalanced".into()),
    }];
    let manifest: Value =
        serde_json::from_str(&render(Some("combo"), &divisions, &ids, &outputs).unwrap()).unwrap();
    assert_eq!(manifest["schemaVersion"], 1);
    assert_eq!(manifest["identityProfile"], "combo");
    assert_eq!(manifest["divisions"][0]["serializerId"], 31);
    assert_eq!(manifest["divisions"][0]["mode"], "StaticBalanced");
    assert_eq!(manifest["outputHashes"].as_object().unwrap().len(), 3);
    assert!(
        manifest["outputHashes"]
            .as_object()
            .unwrap()
            .values()
            .any(|value| value == "serializer")
    );
    assert!(render(None, &divisions, &IndexMap::new(), &outputs).is_err());
    assert!(render(None, &divisions, &ids, &[]).is_err());
}
