use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use regex::Regex;
use rust_i18n::t;

/// `t!` gives a missing key back as the text, so a mistyped one would be shown to the user. A key put
/// together at runtime isn't seen here.
#[test]
fn every_key_in_the_code_has_a_text() {
    let keys = keys_in_the_code();
    assert!(keys.contains("commands.pvp.button"), "the search finds nothing: {keys:?}");

    let missing: Vec<_> = keys.iter()
        .filter(|key| t!(key.as_str(), locale = "en") == key.as_str())
        .collect();
    assert!(missing.is_empty(), "no text in locales/en.yml: {missing:?}");
}

/// The literals that begin with a section of the locale file and are dotted like a key.
fn keys_in_the_code() -> BTreeSet<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let locale = fs::read_to_string(root.join("locales/en.yml")).expect("a readable locale");
    let sections = Regex::new(r"(?m)^(\w+):").expect("a valid pattern")
        .captures_iter(&locale)
        .map(|section| section[1].to_owned())
        .collect::<Vec<_>>()
        .join("|");
    let key = Regex::new(&format!(r#""((?:{sections})(?:\.\w+)+)""#)).expect("a valid pattern");

    source_files(&root.join("src")).iter()
        .map(|path| fs::read_to_string(path).expect("a readable source file"))
        .flat_map(|source| key.captures_iter(&source).map(|found| found[1].to_owned()).collect::<Vec<_>>())
        .collect()
}

/// Every source file but the tests, which may name a key that doesn't exist.
fn source_files(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir).expect("a readable directory")
        .map(|entry| entry.expect("a readable entry").path())
        .filter(|path| !path.ends_with("tests") && !path.ends_with("test"))
        .flat_map(|path| if path.is_dir() { source_files(&path) } else { vec![path] })
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .collect()
}
