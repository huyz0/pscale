//! Loading the oracle corpora: sections as `scripts/pg-oracle.py` splits them, the fixtures
//! recorded from Postgres 17, and the rows of `differences.toml`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use pscale_sql::MemCatalog;
use serde_json::Value;

pub(crate) fn oracle_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/oracle")
}

/// One corpus section, as `scripts/pg-oracle.py` splits it.
pub(crate) struct Section {
    pub(crate) mode: String,
    pub(crate) args: String,
    pub(crate) body: String,
}

pub(crate) fn sections(text: &str) -> Vec<Section> {
    let mut out = Vec::new();
    for (i, part) in text.split("\n--#").enumerate() {
        let part = part.trim_matches('\n');
        if i == 0 && !text.starts_with("--#") {
            out.push(Section {
                mode: "setup".into(),
                args: String::new(),
                body: part.into(),
            });
            continue;
        }
        let part = if i == 0 { &part["--#".len()..] } else { part };
        let (head, body) = part.split_once('\n').unwrap_or((part, ""));
        let mut words = head.split_whitespace();
        let mode = words.next().unwrap_or("rows").to_string();
        let args = words.collect::<Vec<_>>().join(" ");
        out.push(Section {
            mode,
            args,
            body: body.trim().into(),
        });
    }
    out
}

pub(crate) fn corpus_hash(secs: &[Section]) -> String {
    let mut text = Vec::new();
    for s in secs {
        for part in [&s.mode, &s.args, &s.body] {
            text.extend_from_slice(part.as_bytes());
            text.push(0);
        }
    }
    pscale_crypto::sha256(&text)
        .iter()
        .fold(String::new(), |mut h, b| {
            let _ = write!(h, "{b:02x}");
            h
        })
}

/// A corpus, its schema and its fixture's cases, checked fresh.
pub(crate) struct Corpus {
    pub(crate) name: &'static str,
    pub(crate) catalog: MemCatalog,
    pub(crate) cases: Vec<Value>,
}

pub(crate) fn load(name: &'static str) -> Corpus {
    let (secs, cases) = read(name);
    let mut catalog = MemCatalog::new();
    for s in secs.iter().filter(|s| s.mode == "setup") {
        catalog.apply_ddl(&s.body).expect("setup DDL");
    }
    Corpus {
        name,
        catalog,
        cases,
    }
}

/// A corpus's sections and its fixture's cases, checked fresh.
pub(crate) fn read(name: &str) -> (Vec<Section>, Vec<Value>) {
    let dir = oracle_dir();
    let text = std::fs::read_to_string(dir.join(format!("{name}.sql"))).expect("corpus");
    let fixture: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join(format!("{name}.json"))).expect("fixture"),
    )
    .expect("fixture json");
    let secs = sections(&text);
    assert_eq!(
        fixture["corpus_sha256"].as_str(),
        Some(corpus_hash(&secs).as_str()),
        "{name}.json is stale: run scripts/pg-oracle.py record against Postgres 17"
    );
    let version = fixture["server_version"].as_i64().unwrap_or(0);
    assert!(
        (170_000..180_000).contains(&version),
        "{name}.json was recorded from Postgres {version}, not 17"
    );
    let cases = fixture["cases"].as_array().expect("cases").clone();
    let recorded: Vec<&Section> = secs
        .iter()
        .filter(|s| s.mode != "setup" && s.mode != "nosetup")
        .collect();
    assert_eq!(cases.len(), recorded.len(), "{name}: one case per section");
    (secs, cases)
}

/// Per refused feature, the Postgres SQLSTATEs its refusal may stand in for: errors Postgres
/// raises inside the feature itself (a recursive WITH's own rules, say), which pscale cannot
/// raise before it implements the feature. A row's `masks = [..]` lists them, each `CODE` or
/// `CODE:text` for only the messages starting with that text.
pub(crate) fn masks() -> &'static BTreeMap<String, Vec<String>> {
    static MASKS: std::sync::OnceLock<BTreeMap<String, Vec<String>>> = std::sync::OnceLock::new();
    MASKS.get_or_init(|| {
        let text = std::fs::read_to_string(oracle_dir().join("differences.toml"))
            .expect("differences.toml");
        let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut feature = String::new();
        let mut open = false;
        for l in text.lines().map(str::trim) {
            if let Some(f) = l.strip_prefix("feature = \"") {
                feature = f.trim_end_matches('"').to_string();
                continue;
            }
            let list = match l.strip_prefix("masks = [") {
                Some(rest) => rest,
                None if open => l,
                None => continue,
            };
            // The quoted entries are every other piece between quotes.
            let codes = list.split('"').skip(1).step_by(2).map(str::to_string);
            out.entry(feature.clone()).or_default().extend(codes);
            open = !list.ends_with(']');
        }
        out
    })
}

/// The features `differences.toml` lists.
pub(crate) fn differences() -> BTreeMap<String, usize> {
    let text =
        std::fs::read_to_string(oracle_dir().join("differences.toml")).expect("differences.toml");
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("feature = \""))
        .map(|f| (f.trim_end_matches('"').to_string(), 0))
        .collect()
}

/// `oid`, or `record` for the row type of a table, whose number says nothing.
pub fn built_in(oid: u32) -> u32 {
    match oid {
        16384.. => 2249,
        _ => oid,
    }
}
