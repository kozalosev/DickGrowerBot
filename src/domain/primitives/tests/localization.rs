use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use regex::Regex;
use rust_i18n::t;
use serde_json::Value;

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

/// A text missing from a locale is silently shown in English. A regional variant may leave a text to its
/// language, and a translation may have more placeholders than the English text, but not fewer.
#[test]
fn every_locale_has_every_text() {
    let english = texts_of("en");
    let locales = rust_i18n::available_locales!();
    assert!(locales.len() > 1, "only {locales:?}");

    let problems: Vec<_> = locales.iter()
        .flat_map(|locale| {
            let language = locale.split('-').next().unwrap_or(locale);
            let mut texts = texts_of(language);
            texts.extend(texts_of(locale));
            english.iter()
                .filter_map(|(key, text)| match texts.get(key) {
                    None => Some(format!("{locale}: no {key}")),
                    Some(translated) if !placeholders(text).is_subset(&placeholders(translated)) =>
                        Some(format!("{locale}: a placeholder is lost in {key}")),
                    Some(_) => None,
                })
                .collect::<Vec<_>>()
        })
        .collect();
    assert!(problems.is_empty(), "{problems:#?}");
}

/// The texts of one locale file by their keys.
fn texts_of(locale: &str) -> BTreeMap<String, String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("locales/{locale}.yml"));
    let content = fs::read_to_string(path).expect("a readable locale");
    let sections: BTreeMap<String, Value> = serde_saphyr::from_str(&content).expect("a valid locale");
    sections.into_iter()
        .flat_map(|(key, value)| flatten(key, value))
        .collect()
}

fn flatten(key: String, value: Value) -> Vec<(String, String)> {
    match value {
        Value::Object(children) => children.into_iter()
            .flat_map(|(child, value)| flatten(format!("{key}.{child}"), value))
            .collect(),
        Value::String(text) => vec![(key, text)],
        other => panic!("{key} is not a text: {other}"),
    }
}

fn placeholders(text: &str) -> BTreeSet<&str> {
    text.split("%{")
        .skip(1)
        .filter_map(|rest| rest.split_once('}'))
        .map(|(name, _)| name)
        .collect()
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
