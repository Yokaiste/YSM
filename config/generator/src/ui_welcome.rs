use std::{collections::HashSet, sync::LazyLock};

use qrcodegen::{QrCode, QrCodeEcc, QrSegment, Version};
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;
use ymb_sdk::{
    Context, GeneratedFile, Result, ensure, generated, localisation::Dictionary, ndf, values,
};

const TARGET: &str = "GameData/UserInterface/Use/OutGame/UISpecificOutGameWelcomeView.ndf";
const OWNER: &str = "ysm.ui.welcome-screen.component";
const COMPONENTS: &str = "UISpecificOutGameWelcomeDescriptor.Components";
const TOP: &str = "AlignementToAnchor = [0.5, 0.0]\nAlignementToFather = [0.5, 0.0]";
const MAX_URL_BYTES: usize = 106;
const MODULE_PIXELS: usize = 10;
const QUIET_ZONE: usize = 4;

static PARAMETERS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"@(tag|number|label|url)@").unwrap());

#[derive(Clone, Deserialize)]
struct Link {
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: String,
}

struct Alert {
    title: String,
    text: String,
    close_label: String,
}

struct Welcome {
    tag: String,
    version: String,
    author: String,
    links: Vec<Link>,
    alert: Option<Alert>,
}

fn qr_png(url: &str) -> Result<Vec<u8>> {
    let qr = QrCode::encode_segments_advanced(
        &[QrSegment::make_bytes(url.as_bytes())],
        QrCodeEcc::Medium,
        Version::MIN,
        Version::new(6),
        None,
        false,
    )
    .map_err(|e| {
        ymb_sdk::failure(
            format!("QR capacity exceeded: {e}."),
            "Use a URL of at most 106 UTF-8 bytes.",
        )
    })?;
    let size = (qr.size() as usize + 2 * QUIET_ZONE) * MODULE_PIXELS;
    let row_bytes = size.div_ceil(8);
    let mut raw = vec![0u8; row_bytes * size];
    for y in 0..size {
        for x in 0..size {
            let mx = (x / MODULE_PIXELS) as i32 - QUIET_ZONE as i32;
            let my = (y / MODULE_PIXELS) as i32 - QUIET_ZONE as i32;
            if !qr.get_module(mx, my) {
                raw[y * row_bytes + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    let mut bytes = Vec::new();
    let mut enc = png::Encoder::new(&mut bytes, size as u32, size as u32);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::One);
    enc.set_filter(png::Filter::NoFilter);
    let map_err = |e: png::EncodingError| {
        ymb_sdk::failure(
            format!("PNG encoding failed: {e}."),
            "Check QR image dimensions.",
        )
    };
    let mut writer = enc.write_header().map_err(map_err)?;
    writer.write_image_data(&raw).map_err(map_err)?;
    writer.finish().map_err(map_err)?;
    Ok(bytes)
}

fn string<'a>(value: &'a Value, key: &str, fallback: &'a str) -> Result<&'a str> {
    values::optional_string(value.get(key), key).map(|v| v.unwrap_or(fallback))
}

fn base36(mut value: usize) -> String {
    let mut digits = Vec::new();
    loop {
        digits.push(b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ"[value % 36] as char);
        value /= 36;
        if value == 0 {
            break;
        }
    }
    digits.into_iter().rev().collect()
}

fn indent(text: &str, size: usize) -> String {
    let prefix = " ".repeat(size);
    text.split('\n')
        .map(|line| {
            if line.is_empty() {
                String::new()
            } else {
                format!("{prefix}{line}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn frame(props: &str) -> String {
    format!(
        "ComponentFrame = TUIFramePropertyRTTI\n(\n{}\n)",
        indent(props, 4)
    )
}

fn collection(name: &str, blocks: &[String]) -> String {
    let entries = blocks
        .iter()
        .map(|b| format!("{},", b.trim_end()))
        .collect::<Vec<_>>()
        .join("\n");
    format!("{name} =\n[\n{}\n]", indent(&entries, 4))
}

fn list(name: &str, axis: &str, props: &str, margins: &str, elements: &[String]) -> String {
    let elems: Vec<_> = elements
        .iter()
        .map(|el| {
            let (head, rest) = el.split_once('\n').unwrap_or((el, ""));
            format!(
                "BUCKListElementDescriptor\n(\n    ComponentDescriptor = {head}\n{}\n)",
                indent(rest, 4)
            )
        })
        .collect();
    let body = [
        format!("ElementName = \"{name}\""),
        frame(props),
        format!("Axis = ~/ListAxis/{axis}"),
        "BreadthComputationMode = ~/BreadthComputationMode/ComputeBreadthFromLargestChild".into(),
        "ChildFitToContent = true".into(),
        margins.into(),
        collection("Elements", &elems),
    ]
    .into_iter()
    .filter(|l| !l.is_empty())
    .collect::<Vec<_>>()
    .join("\n");
    format!("BUCKListDescriptor\n(\n{}\n)", indent(&body, 4))
}

fn container(name: &str, props: &str, components: &[String]) -> String {
    let body = format!(
        "ElementName = \"{name}\"\n{}\n{}",
        frame(props),
        collection("Components", components)
    );
    format!("BUCKContainerDescriptor\n(\n{}\n)", indent(&body, 4))
}

impl Welcome {
    fn parse(vars: &Value, version: &str) -> Result<Self> {
        let mut links: Vec<Link> = vars
            .get("links")
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .map_err(|e| {
                ymb_sdk::failure(
                    format!("Invalid links: {e}."),
                    "Use a list of name and url mappings.",
                )
            })?
            .unwrap_or_default();
        for link in &mut links {
            link.name = link.name.trim().to_owned();
            link.url = link.url.trim().to_owned();
        }
        let alert = if let Some(v) = vars.get("alert").filter(|v| !v.is_null()) {
            values::record(v, "alert")?;
            let text = string(v, "text", "")?.trim();
            if text.is_empty() {
                None
            } else {
                let close = string(v, "closeLabel", "OK")?.trim();
                Some(Alert {
                    title: string(v, "title", "")?.trim().into(),
                    text: text.into(),
                    close_label: if close.is_empty() { "OK" } else { close }.into(),
                })
            }
        } else {
            None
        };
        let w = Self {
            tag: string(vars, "modTag", "MOD")?.into(),
            version: version
                .trim()
                .trim_start_matches(['v', 'V'])
                .split(['-', '+'])
                .next()
                .unwrap_or("")
                .split('.')
                .take(2)
                .collect::<Vec<_>>()
                .join("."),
            author: string(vars, "author", "")?.trim().into(),
            links,
            alert,
        };
        ensure(
            (1..=7).contains(&w.tag.len()) && w.tag.bytes().all(ndf::identifier_byte),
            "Welcome modTag must contain 1 to 7 ASCII letters, digits or underscores.",
            "Use a short stable modTag, such as YSM.",
        )?;
        for (i, link) in w.links.iter().enumerate() {
            ensure(
                !link.name.is_empty() && !link.url.is_empty(),
                format!("Welcome link #{} needs a name and URL.", i + 1),
                "Set nonempty name and url values for each link.",
            )?;
            ensure(
                link.url.len() <= MAX_URL_BYTES,
                format!("Welcome link #{} exceeds the QR capacity.", i + 1),
                "Use at most 106 UTF-8 bytes for a URL.",
            )?;
            w.token(&format!("L{}", base36(i + 1)))?;
            w.token(&format!("U{}", base36(i + 1)))?;
        }
        if let Some(a) = &w.alert {
            ensure(
                !a.title.is_empty(),
                "alert.title is required when alert.text is set.",
                "Give the alert a nonempty title.",
            )?;
        }
        Ok(w)
    }

    fn token(&self, suffix: &str) -> Result<String> {
        let token = format!("{}{suffix}", self.tag);
        ymb_sdk::localisation::validate_token(&token)?;
        Ok(token)
    }

    fn template(&self, source: &str, index: usize) -> Result<String> {
        let number = (index + 1).to_string();
        let label = self.token(&format!("L{}", base36(index + 1)))?;
        let url = self.token(&format!("U{}", base36(index + 1)))?;
        Ok(PARAMETERS
            .replace_all(source.trim_end(), |c: &regex::Captures<'_>| {
                match &c[1] {
                    "tag" => &self.tag,
                    "number" => &number,
                    "label" => &label,
                    "url" => &url,
                    _ => unreachable!(),
                }
                .as_str()
            })
            .into_owned())
    }

    fn component(&self) -> Result<String> {
        let tag = &self.tag;
        let title_src = include_str!("ui/welcome/title.ndf");
        let title_tpl = if self.author.is_empty() {
            title_src
                .split_once("    Components =")
                .map(|(head, _)| format!("{}\n)", head.trim_end()))
                .unwrap_or_else(|| title_src.to_owned())
        } else {
            title_src.to_owned()
        };
        let mut title = vec![self.template(&title_tpl, 0)?];
        if !self.links.is_empty() {
            let buttons = (0..self.links.len())
                .map(|i| self.template(include_str!("ui/welcome/link.ndf"), i))
                .collect::<Result<Vec<_>>>()?;
            title.push(list(
                &format!("MainMenuLinks{tag}"),
                "Horizontal",
                TOP,
                "InterItemMargin = TRTTILength(Magnifiable = 10.0)",
                &buttons,
            ));
            let reveals = (0..self.links.len())
                .map(|i| self.template(include_str!("ui/welcome/reveal.ndf"), i))
                .collect::<Result<Vec<_>>>()?;
            title.push(container(
                &format!("MainMenuLinkRevealSlot{tag}"),
                TOP,
                &reveals,
            ));
        }
        let frame = format!("MagnifiableOffset = [0.0, 175.0]\n{TOP}");
        let mut comps = vec![list(
            &format!("MainMenuTitleBlock{tag}"),
            "Vertical",
            &frame,
            "",
            &title,
        )];
        if self.alert.is_some() {
            comps.push(self.template(include_str!("ui/welcome/alert.ndf"), 0)?);
        }
        Ok(container(
            &format!("MainMenuWelcomeRoot{tag}"),
            "RelativeWidthHeight = [1.0, 1.0]",
            &comps,
        ))
    }

    fn localisation(&self, source: &str, mod_name: &str) -> Result<String> {
        let mut dict = Dictionary::parse(source);
        let managed = |token: &str| {
            let Some(suffix) = token.strip_prefix(&self.tag) else {
                return false;
            };
            if matches!(suffix, "TIT" | "MT" | "ALT" | "ALB" | "ALC") {
                return true;
            }
            let Some(index) = suffix.strip_prefix(['L', 'U']) else {
                return false;
            };
            // Alphabetic base-36 indices can look like ordinary words (e.g.
            // YSMUNIT). Only prune ambiguous tokens when both link rows exist.
            !index.is_empty()
                && !index.starts_with('0')
                && index
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
                && (matches!(index.as_bytes(), [b'1'..=b'9'])
                    || (dict.contains(&format!("{}L{index}", self.tag))
                        && dict.contains(&format!("{}U{index}", self.tag))))
        };
        let stale: HashSet<_> = dict
            .tokens()
            .filter(|t| managed(t))
            .map(str::to_owned)
            .collect();
        dict.remove(&stale);
        dict.upsert(
            &self.token("TIT")?,
            format!("{mod_name} {}", self.version).trim(),
        );
        if !self.author.is_empty() {
            dict.upsert(&self.token("MT")?, &format!("Created by {}", self.author));
        }
        for (i, link) in self.links.iter().enumerate() {
            dict.upsert(&self.token(&format!("L{}", base36(i + 1)))?, &link.name);
            dict.upsert(&self.token(&format!("U{}", base36(i + 1)))?, &link.url);
        }
        if let Some(a) = &self.alert {
            dict.upsert(&self.token("ALT")?, &a.title);
            dict.upsert(&self.token("ALB")?, &a.text);
            dict.upsert(&self.token("ALC")?, &a.close_label);
        }
        Ok(dict.render())
    }
}

fn render(source: &str, welcome: &Welcome, owner: &str) -> Result<String> {
    let comp = format!("{},", welcome.component()?);
    let region = generated::render(
        OWNER,
        &[comp],
        Some("YSM welcome screen component"),
        Some(owner),
    )?;
    let out = if let Some(existing) = generated::regions(source)?
        .into_iter()
        .find(|r| r.id == OWNER)
    {
        let indented = crate::entities::reindent_region(source, existing.full, &region);
        generated::upsert(source, &indented, OWNER)?
    } else {
        let range = ndf::read::path_range(source, COMPONENTS)?;
        let next = ndf::patch::insert_collection(&source[range.clone()], &region, None)?;
        let mut cur = source.to_owned();
        cur.replace_range(range, &next);
        cur
    };
    ndf::validate(&out)?;
    Ok(out)
}

pub fn generate(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    let version: String = ctx.value_path("mod.version")?;
    let welcome = Welcome::parse(&ctx.variables, &version)?;
    let root = ctx.mod_folder()?;
    let locale_path = format!("GameData/Localisation/{root}/INTERFACE_OUTGAME.csv");
    let sources = ctx.read_targets(&[TARGET, &locale_path])?;
    let view = render(&sources[TARGET], &welcome, ctx.generator_id())?;
    let locale = welcome.localisation(&sources[&locale_path], &ctx.info.r#mod.name)?;
    let mut outputs = vec![
        ctx.output_generated(TARGET, view)?,
        ctx.output_text(&locale_path, locale)?,
    ];
    for (i, link) in welcome.links.iter().enumerate() {
        let path = format!("GameData/Assets/2D/Interface/Common/y-qr-{}.png", i + 1);
        outputs.push(ctx.output_binary(&path, qr_png(&link.url)?)?);
    }
    Ok(outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn welcome_renders_idempotently_prunes_stale_tokens_and_encodes_valid_qr_png() {
        let vars = serde_json::json!({
            "modTag": "TEST", "author": "Author",
            "links": [{"name": "First", "url": "https://example.com/a"}],
            "alert": {"title": "Notice", "text": "Line 1\nLine 2"}
        });
        let w = Welcome::parse(&vars, "2.9.1").unwrap();
        let src = "private UISpecificOutGameWelcomeDescriptor is BUCKContainerDescriptor(\n    Components = [BUCKTextDescriptor(Text = \"]\")]\n)\n";
        let out = render(src, &w, "sample:welcome").unwrap();
        assert_eq!(render(&out, &w, "sample:welcome").unwrap(), out);
        assert!(out.contains("TextureTEST_QR1"));
        assert!(out.contains("MainMenuAlertPanelTEST"));

        let loc = w
            .localisation(
                "\"TOKEN\";\"REFTEXT\"\n\"KEEP\";\"Ok\"\n\"TESTL9\";\"Stale\"\n\
                 \"TESTUNIT\";\"Untouched\"\n\"TESTLABEL\";\"Preserved\"\n\
                 \"TESTLA\";\"Stale label\"\n\"TESTUA\";\"Stale URL\"\n",
                "Demo",
            )
            .unwrap();
        assert!(
            loc.contains("\"KEEP\";\"Ok\"")
                && loc.contains("\"TESTTIT\";\"Demo 2.9\"")
                && loc.contains("\"TESTUNIT\";\"Untouched\"")
                && loc.contains("\"TESTLABEL\";\"Preserved\"")
                && loc.contains("Line 1\\nLine 2")
                && !loc.contains("Stale")
        );

        assert_eq!(w.localisation(&loc, "Demo").unwrap(), loc);
        let png = qr_png("https://example.com/a").unwrap();
        assert!(png.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]));
        assert_eq!(qr_png("https://example.com/a").unwrap(), png);
        assert!(qr_png(&"a".repeat(107)).is_err());

        let blank_author = Welcome::parse(
            &serde_json::json!({
                "modTag": "TEST",
                "author": "   ",
                "links": [{"name": " First ", "url": " t.ly/abc "}]
            }),
            "2.9.1",
        )
        .unwrap();
        assert_eq!(blank_author.links[0].name, "First");
        assert_eq!(blank_author.links[0].url, "t.ly/abc");
        let no_hint_view = render(src, &blank_author, "sample:welcome").unwrap();
        assert!(!no_hint_view.contains("TESTMT"));
        let no_hint_loc = blank_author.localisation("", "Demo").unwrap();
        assert!(!no_hint_loc.contains("TESTMT"));
    }
}
