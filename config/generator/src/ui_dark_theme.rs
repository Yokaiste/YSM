use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use ymb_sdk::{Context, GeneratedFile, Result, ensure, generated, ndf, values};

const TARGET: &str = "GameData/UserInterface/Style/DefaultStyle/DefaultStyleGuides.ndf";
const OWNER: &str = "ysm.ui.ingame.dark-theme.style";
const STYLE: &str = "YSMInGameStyleGuide";
type Color = [u8; 4];
type States = IndexMap<String, Color>;
type Palette = Vec<(&'static str, Vec<Group>)>;

struct Group {
    tokens: &'static [&'static str],
    states: States,
}

fn color(value: &Value, label: &str) -> Result<Color> {
    value
        .as_array()
        .filter(|v| v.len() == 4)
        .and_then(|v| {
            v.iter()
                .map(|c| {
                    c.as_f64()
                        .filter(|n| n.is_finite() && n.fract() == 0.0 && (0.0..=255.0).contains(n))
                        .map(|n| n as u8)
                })
                .collect::<Option<Vec<_>>>()
        })
        .map(|v| v.try_into().unwrap())
        .ok_or_else(|| {
            ymb_sdk::failure(
                format!("{label} needs four integer RGBA channels from 0 to 255."),
                "Use a list such as [24, 25, 28, 240] in hudPalette.",
            )
        })
}

fn states(settings: &Value, name: &str) -> Result<States> {
    let label = format!("hudPalette.{name}");
    let entries = values::record(&settings[name], &label)?;
    ensure(
        entries.contains_key("Normal"),
        format!("{label} needs a Normal color."),
        "Keep Normal and override individual interaction states.",
    )?;
    let mut result = IndexMap::with_capacity(entries.len());
    for (state, rgba) in entries {
        ensure(
            [
                "Normal",
                "Highlighted",
                "Clicked",
                "Toggled",
                "ToggleHighlighted",
                "ToggleClicked",
                "Grayed",
            ]
            .contains(&state.as_str()),
            format!("Unknown {label} state: {state}."),
            "Use a supported component interaction state.",
        )?;
        result.insert(state.clone(), color(rgba, &format!("{label}.{state}"))?);
    }
    Ok(result)
}

fn palette(settings: &Value) -> Result<Palette> {
    values::record(settings, "hudPalette")?;
    let group = |tokens, name| -> Result<Group> {
        Ok(Group {
            tokens,
            states: IndexMap::from([(
                "Normal".into(),
                color(&settings[name], &format!("hudPalette.{name}"))?,
            )]),
        })
    };
    let button = states(settings, "button")?;
    let button_line = states(settings, "buttonLine")?;
    let button_text = states(settings, "buttonText")?;
    let transparent = color(&settings["transparent"], "hudPalette.transparent")?;
    let mut vignette = button_line.clone();
    vignette.insert("Normal".into(), transparent);
    vignette.insert("Grayed".into(), transparent);

    Ok(vec![
        (
            "BlockColorsMap",
            vec![
                group(&["AlertPanel/Gradient0"], "alertFade")?,
                group(&["AlertPanel/Gradient1"], "alertBackground")?,
                group(
                    &["H2_bleu_2", "H2_bleu_2_235", "TacticPanel", "H2_bleu_4"],
                    "panel",
                )?,
                group(
                    &["H2_bleu_2_60p", "H2_bleu_2_40p", "H2_bleu_2_30p"],
                    "panelTranslucent",
                )?,
                group(
                    &[
                        "H2_bleu_1",
                        "H2_bleu_1_hint",
                        "H2_bleu_2_hint",
                        "H2_bleu_3_hint",
                        "H2_bleu_4_hint",
                    ],
                    "raised",
                )?,
                Group {
                    tokens: &[
                        "BoutonTemps_Background",
                        "BoutonTemps_pawn",
                        "BoutonBeacons",
                        "BoutonSelectionMultiple",
                        "OffMapUnitButtonName",
                        "H2_bleu_5",
                        "TacticButton_highlightable",
                    ],
                    states: button.clone(),
                },
                Group {
                    tokens: &["H2_bleu_3"],
                    states: states(settings, "medium")?,
                },
            ],
        ),
        (
            "LineColorsMap",
            vec![
                group(
                    &[
                        "H2_bleu_2",
                        "H2_bleu_2_40p",
                        "H2_bleu_3",
                        "LigneSeparatricePanelRessources",
                        "TacticPanel",
                    ],
                    "border",
                )?,
                Group {
                    tokens: &["BoutonTemps_Line", "TacticButton_highlightable"],
                    states: button_line.clone(),
                },
                Group {
                    tokens: &["ArmoryUnitButtonName"],
                    states: button.clone(),
                },
                Group {
                    tokens: &["BoutonVignetteAchat"],
                    states: vignette,
                },
            ],
        ),
        (
            "TextColorsMap",
            vec![
                group(
                    &["hint_fond_meilleureLecture", "hint_fond", "Hint_fond"],
                    "tooltip",
                )?,
                group(
                    &["hint_titre_meilleureLecture", "Hint_titre", "Hint_main"],
                    "text",
                )?,
                group(&["Hint_ligne"], "border")?,
                group(&["TypeA", "TypeB", "TypeB_alpha", "TypeE"], "panel")?,
                group(&["TypeC"], "raised")?,
                group(&["TypeD"], "weaponInset")?,
                Group {
                    tokens: &["LigneA", "LigneB", "CouleurBordure_boutonShortcuts"],
                    states: button_line,
                },
                group(
                    &["CyanChrono", "BlancEquipe", "TacticPanel", "H2_bleu_1"],
                    "text",
                )?,
                group(&["CyanChrono_180", "BlancEquipe_alpha"], "textMuted")?,
                group(&["CyanChrono_120"], "textFaint")?,
                Group {
                    tokens: &[
                        "BoutonTemps_Text",
                        "ButtonHUD/Text2",
                        "ButtonHUD/Text2_pawn",
                        "TacticButton_highlightable",
                        "CouleurTexture_boutonShortcuts",
                        "BoutonUnitPatternClair",
                        "BoutonXP_deck_chevron",
                    ],
                    states: button_text,
                },
                Group {
                    tokens: &["CouleurFond_boutonShortcuts"],
                    states: button,
                },
                Group {
                    tokens: &["WeaponButton/Overblock"],
                    states: states(settings, "weaponOverlay")?,
                },
            ],
        ),
    ])
}

fn render(
    source: &str,
    palette: &Palette,
    identity: &ndf::ops::Identity,
    owner: &str,
) -> Result<String> {
    let blocks = ndf::scan(source)?;
    let original = &source[ndf::read::select_block(&blocks, "DefaultStyleGuide")?
        .span
        .clone()];
    let apply = |src: &str, ops: &[Value]| -> Result<String> {
        Ok(ndf::patch::apply(src, &ndf::ops::expand(ops, &json!({}))?, identity)?.text)
    };
    let mut changes = Map::new();
    for (field, groups) in palette {
        let value = &original[ndf::read::path_range(original, field)?];
        let mut edits = Vec::new();
        for g in groups {
            let states: Vec<_> = g
                .states
                .iter()
                .map(|(st, [r, g, b, a])| {
                    format!("(~/ComponentState/{st}, TColorRTTI(Color = [{r}, {g}, {b}, {a}]))")
                })
                .collect();
            let raw = format!("MAP [{},]", states.join(", "));
            for token in g.tokens {
                edits.push(json!({
                    "mapEntry": serde_json::to_string(token).unwrap(),
                    "set": { "$raw": raw },
                    "minChanges": 1,
                }));
            }
        }
        let scoped = apply(
            &format!("ThemeColors is TUIStyleGuide ({field} = {value})"),
            &[json!({
                "op": "bulk",
                "match": { "conditions": [{ "on": "name", "is": "equals", "value": "ThemeColors" }] },
                "edits": edits,
                "expect": { "minBlocks": 1 },
            })],
        )?;
        changes.insert(
            (*field).into(),
            json!({ "$raw": &scoped[ndf::read::path_range(&scoped, field)?] }),
        );
    }
    let themed = apply(
        original,
        &[
            json!({ "op": "copy", "selector": { "kind": "object", "by": "name", "value": "DefaultStyleGuide" }, "destination": { "name": STYLE } }),
            json!({ "op": "modify", "selector": { "kind": "object", "by": "name", "value": STYLE }, "changes": changes }),
        ],
    )?;
    let blocks = ndf::scan(&themed)?;
    let clone = &themed[ndf::read::select_block(&blocks, STYLE)?.span.clone()];
    let region = generated::render(OWNER, &[clone.to_owned()], None, Some(owner))?;
    generated::upsert(source, &region, OWNER)
}

pub fn generate(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    let pal = palette(&ctx.variables["hudPalette"])?;
    let source = ctx.read_target(TARGET)?;
    let identity = ctx.patch_identity(TARGET);
    let content = render(&source, &pal, &identity, ctx.generator_id())?;
    Ok(vec![ctx.output_generated(TARGET, content)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_theme_scopes_maps_keeps_default_and_is_idempotent() {
        let src = r#"DefaultStyleGuide is TUIStyleGuide (
    BlockColorsMap = MAP [("Frame", MAP [(~/ComponentState/Normal, TColorRTTI(Color = [1, 2, 3, 255])),]),]
    LineColorsMap = MAP [("Frame", MAP [(~/ComponentState/Normal, TColorRTTI(Color = [4, 5, 6, 255])),]),]
)"#;
        let pal = vec![
            (
                "BlockColorsMap",
                vec![Group {
                    tokens: &["Frame"],
                    states: IndexMap::from([("Normal".into(), [20, 20, 20, 230])]),
                }],
            ),
            (
                "LineColorsMap",
                vec![Group {
                    tokens: &["Frame"],
                    states: IndexMap::from([("Normal".into(), [210, 210, 210, 255])]),
                }],
            ),
        ];
        let id = ndf::ops::Identity::default();
        let out = render(src, &pal, &id, "sample:theme").unwrap();
        assert_eq!(render(&out, &pal, &id, "sample:theme").unwrap(), out);
        assert!(out.contains("20, 20, 20, 230") && out.contains("210, 210, 210, 255"));
        assert!(out.contains("1, 2, 3, 255"));
        assert!(color(&json!([1, 2, 3, 256]), "bad").is_err());
    }
}
