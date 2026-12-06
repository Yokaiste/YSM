use std::collections::{HashMap, HashSet};
use ymb_sdk::localisation::replace_row;
pub use ymb_sdk::localisation::row;
use ymb_sdk::{Context, GeneratedFile, Result, TestResult, ensure};

pub struct Localisation {
    lines: Vec<String>,
    newline: &'static str,
    bom: bool,
    index: HashMap<String, Vec<usize>>,
}

fn validate_token(token: &str) -> Result<()> {
    ensure(
        token != "TOKEN",
        "TOKEN is reserved for the localisation header.",
        "Choose a different token or modTag.",
    )?;
    ensure(
        !token.trim().is_empty()
            && token.encode_utf16().count() <= 10
            && !token.chars().any(char::is_control)
            && !token.contains(['"', ';']),
        format!(
            "Localisation token {token:?} must contain 1 to 10 characters on one line without quotes or semicolons."
        ),
        "Shorten the token or modTag, keeping references to the same token together.",
    )
}

impl Localisation {
    pub fn parse(content: &str) -> Self {
        let bom = content.starts_with('\u{feff}');
        let content = content.strip_prefix('\u{feff}').unwrap_or(content);
        let mut lines: Vec<String> = content.split_inclusive('\n').map(str::to_owned).collect();
        if lines.is_empty() {
            lines.push("\"TOKEN\";\"REFTEXT\"\n".into());
        }
        let index = Self::index_rows(&lines);
        let newline = if lines[0].ends_with("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        Self {
            lines,
            index,
            newline,
            bom,
        }
    }

    fn index_rows(lines: &[String]) -> HashMap<String, Vec<usize>> {
        let mut index = HashMap::new();
        for (position, line) in lines.iter().enumerate() {
            if let Some((token, _)) = row(line) {
                index.entry(token).or_insert_with(Vec::new).push(position);
            }
        }
        index
    }

    pub fn upsert(&mut self, token: &str, text: &str) {
        if let Some(positions) = self.index.get_mut(token) {
            let first = positions[0];
            self.lines[first] = replace_row(&self.lines[first], token, text);
            for duplicate in positions.drain(1..) {
                self.lines[duplicate].clear();
            }
            return;
        }
        let mut ending = self.newline;
        if let Some(last) = self.lines.iter_mut().rev().find(|line| !line.is_empty())
            && !last.ends_with('\n')
        {
            last.push_str(self.newline);
            ending = "";
        }
        self.index.insert(token.to_owned(), vec![self.lines.len()]);
        self.lines.push(replace_row(ending, token, text));
    }

    pub fn remove(&mut self, tokens: &HashSet<String>) {
        if tokens.is_empty() {
            return;
        }
        self.lines.retain(|line| {
            !line.is_empty() && row(line).is_none_or(|(token, _)| !tokens.contains(&token))
        });
        self.index = Self::index_rows(&self.lines);
    }

    pub fn contains(&self, token: &str) -> bool {
        self.index.contains_key(token)
    }

    pub fn tokens(&self) -> impl Iterator<Item = &str> {
        self.index.keys().map(String::as_str)
    }

    pub fn render(&self) -> String {
        let mut text = String::from(if self.bom { "\u{feff}" } else { "" });
        for line in &self.lines {
            text.push_str(line);
        }
        text
    }

    pub fn merge(&mut self, source: &str, mod_tag: &str) -> Result<()> {
        ensure(
            !source.trim().is_empty(),
            "Missing localisation.csv.",
            "Restore localisation.csv beside the owning patch.",
        )?;
        let mut seen = HashSet::new();
        for line in source.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let (raw_token, raw_text) = row(line).ok_or_else(|| {
                ymb_sdk::failure(
                    format!("Localisation row needs two quoted CSV fields: {line}"),
                    "Separate the fields with a semicolon and double embedded quotes.",
                )
            })?;
            let token = raw_token.replace("${modTag}", mod_tag);
            let text = raw_text.replace("${modTag}", mod_tag);
            if token == "TOKEN" && text == "REFTEXT" {
                continue;
            }
            validate_token(&token)?;
            ensure(
                seen.insert(token.clone()),
                format!("Duplicate localisation token {token:?}."),
                "Keep one row per token in this feature's localisation.csv.",
            )?;
            self.upsert(&token, &text);
        }
        Ok(())
    }
}

pub fn target(ctx: &Context, dictionary: &str) -> Result<String> {
    let root: String = ctx.value("modRootName")?;
    Ok(format!("GameData/Localisation/{root}/{dictionary}.csv"))
}

fn seed_dictionary(current: Result<String>, identity: Option<(&str, &str)>) -> Result<String> {
    let current = match current {
        Ok(text) => text,
        Err(error) if error.code.as_deref() == Some("E8") => String::new(),
        Err(error) => return Err(error),
    };
    if identity.is_none() && !current.is_empty() {
        return Ok(current);
    }
    let mut state = Localisation::parse(&current);
    if let Some((tag, name)) = identity {
        state.upsert(tag, name);
    }
    Ok(state.render())
}

pub fn seed(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    let tag: String = ctx.value("modTag")?;
    validate_token(&tag)?;
    let mut outputs = Vec::with_capacity(2);
    for dictionary in ["UNITS", "INTERFACE_OUTGAME"] {
        let path = target(ctx, dictionary)?;
        let current = ctx.read_target(&path);
        let identity = (dictionary == "INTERFACE_OUTGAME")
            .then_some((tag.as_str(), ctx.info.r#mod.name.as_str()));
        outputs.push(ctx.output_text(&path, seed_dictionary(current, identity)?)?);
    }
    Ok(outputs)
}

pub fn merge_feature(ctx: &mut Context, dictionary: &str) -> Result<Vec<GeneratedFile>> {
    let path = target(ctx, dictionary)?;
    let current = ctx.read_target(&path)?;
    let source = ctx.read_owned_text("localisation.csv")?;
    let tag: String = ctx.value("modTag")?;
    let mut state = Localisation::parse(&current);
    state.merge(&source, &tag)?;
    Ok(vec![ctx.output_text(&path, state.render())?])
}

pub fn match_constants(ctx: &mut Context) -> Result<Vec<GeneratedFile>> {
    merge_feature(ctx, "INTERFACE_OUTGAME")
}

fn check() -> Result<()> {
    let mut state = Localisation::parse("");
    state.upsert("SAMPLE", "Sample \"Army\"");
    state.merge(
        "\"TOKEN\";\"REFTEXT\"\n\"${modTag}_OPT\";\"Keep\"\n",
        "SAMPLE",
    )?;
    let text = state.render();
    ensure(
        text.contains("\"SAMPLE\";\"Sample \"\"Army\"\"\"")
            && text.contains("\"SAMPLE_OPT\";\"Keep\""),
        "Localisation escaping or merge failed.",
        "Preserve quoted CSV and existing rows.",
    )?;
    state.merge(
        "\"TOKEN\";\"REFTEXT\"\n\"${modTag}_OPT\";\"Keep\"\n",
        "SAMPLE",
    )?;
    ensure(
        state.render() == text,
        "Localisation merge was not idempotent.",
        "Upsert by token.",
    )?;
    for invalid in [
        "",
        "bad row",
        "\"TOKEN\";\"Not a header\"",
        "\"A\";\"B\";\"C\"",
        "\"\";\"Empty token\"",
        "\"TOO_LONG_TOKEN\";\"Text\"",
        "\"A\";\"First\"\n\"A\";\"Second\"",
        "\"${modTag}_OPT\";\"Text\"",
    ] {
        ensure(
            state.merge(invalid, "TOO_LONG").is_err(),
            "Invalid localisation accepted.",
            "Require two quoted fields.",
        )?;
    }
    let mut crlf = Localisation::parse("\"TOKEN\";\"REFTEXT\"\r\n\"A\";\"old\"\r\n");
    crlf.upsert("A", "new\nline");
    ensure(
        crlf.render() == "\"TOKEN\";\"REFTEXT\"\r\n\"A\";\"new\\nline\"\r\n",
        "CSV newline handling changed.",
        "Keep file line endings and escape cell newlines.",
    )?;
    crlf.remove(&HashSet::from(["A".into()]));
    ensure(
        !crlf.render().contains("new"),
        "CSV row removal failed.",
        "Rebuild the token index after removal.",
    )
}

pub fn checks(_: &mut Context) -> Result<Vec<TestResult>> {
    check()?;
    Ok(vec![TestResult::passed(
        "Localisation identity, escaping, merging, and line endings",
    )])
}

#[test]
fn editing_dictionary_rows_preserves_other_bytes_and_merges_owned_duplicates() {
    let source = "\u{feff}\"TOKEN\";\"REFTEXT\"\r\n\"KEEP\";\"First\"\n\"A\";\"old\"\r\n\"KEEP\";\"Second\"\n\"A\";\"duplicate\"\r\n\"B\";\"old\"";
    let mut state = Localisation::parse(source);
    assert_eq!(state.render(), source);
    state
        .merge(
            "\u{feff}\"TOKEN\";\"REFTEXT\"\r\n\"A\";\"new\"\n\"B\";\"new\"\n",
            "TEST",
        )
        .unwrap();
    assert_eq!(
        state.render(),
        "\u{feff}\"TOKEN\";\"REFTEXT\"\r\n\"KEEP\";\"First\"\n\"A\";\"new\"\r\n\"KEEP\";\"Second\"\n\"B\";\"new\""
    );
    state.upsert("C", "added");
    assert!(state.render().ends_with("\"B\";\"new\"\r\n\"C\";\"added\""));
}

#[test]
fn seeding_preserves_existing_rows_and_only_creates_missing_dictionaries() {
    let existing = "\"TOKEN\";\"REFTEXT\"\r\n\"OTHER\";\"Keep\"\r\n";
    assert_eq!(
        seed_dictionary(Ok(existing.into()), None).unwrap(),
        existing
    );
    assert_eq!(
        seed_dictionary(Ok(existing.into()), Some(("TEST", "Title"))).unwrap(),
        format!("{existing}\"TEST\";\"Title\"\r\n")
    );
    let missing = ymb_sdk::failure("Missing input", "Check the path").code("E8");
    assert_eq!(
        seed_dictionary(Err(missing), None).unwrap(),
        "\"TOKEN\";\"REFTEXT\"\n"
    );
    assert!(seed_dictionary(Err(ymb_sdk::failure("Read failed", "Retry")), None).is_err());
}

#[test]
fn localisation_contract() {
    check().unwrap();
    assert!(validate_token("TOKEN").is_err());
    assert!(validate_token("LINE\nBREAK").is_err());
    assert!(validate_token("A\"B").is_err());
    assert!(validate_token("A;B").is_err());
    // Post-parse substitution must preserve embedded quotes inside modTag replacements safely.
    let mut loc = Localisation::parse("");
    loc.merge(
        "\"TOKEN\";\"REFTEXT\"\n\"ROW\";\"Title ${modTag}\"\n",
        "A\"B",
    )
    .unwrap();
    assert!(loc.render().contains("\"ROW\";\"Title A\"\"B\""));
}
