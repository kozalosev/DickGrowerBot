#[cfg(test)]
#[path = "tests/announcements.rs"]
mod tests;

use rustc_hash::FxHashMap;
use std::ops::Not;
use std::str::FromStr;
use std::sync::Arc;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use crate::config::env::get_env_value_or_default;
use crate::domain::primitives::{Counter, TextHash, LanguageCode, SupportedLanguage};
use crate::errors::flat::flat;

#[derive(Clone, Default)]
pub struct AnnouncementsConfig {
    pub max_shows: Counter,
    pub announcements: FxHashMap<SupportedLanguage, Announcement>,
}

impl AnnouncementsConfig {
    pub fn from_env() -> Self {
        Self::load(&Self::file_path())
    }

    pub fn file_path() -> String {
        get_env_value_or_default("ANNOUNCEMENTS_FILE", "announcements.yml".to_owned())
    }

    pub fn get(&self, lang_code: &LanguageCode) -> Option<&Announcement> {
        self.announcements.get(&lang_code.to_supported_language())
    }

    /// Loads the announcements from a YAML file (see [`AnnouncementsFile`]). A missing file
    /// yields an empty config (the feature is simply off); any read or parse error is logged
    /// and also degrades to an empty config, so a malformed file never crashes the bot.
    pub fn load(path: &str) -> Self {
        let content = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tracing::info!(path = %path, "no announcements file, the announcements are disabled");
                return Self::default()
            }
            Err(e) => {
                tracing::warn!(path = %path, error = flat!(e), "couldn't read the announcements file");
                return Self::default()
            }
        };
        let file: AnnouncementsFile = serde_saphyr::from_str(&content)
            .inspect_err(|e| tracing::warn!(path = %path, error = flat!(e), "couldn't parse the announcements file"))
            .unwrap_or_default();
        let base: FxHashMap<SupportedLanguage, Announcement> = file.texts.into_iter()
            .filter_map(|(code, text)| SupportedLanguage::from_str(&code)
                .inspect_err(|_| tracing::warn!(code = %code, "skipping an unknown language code of the announcements file"))
                .ok().zip(Announcement::new(text.trim().to_owned())))
            .collect();
        let announcements = Self::apply_fallback(base, file.fallback);
        Self { max_shows: file.max_shows, announcements }
    }

    /// Fills gaps in the per-language announcement map from the `fallback` config: for each
    /// `source -> [targets]` entry, any target that has no announcement of its own borrows the
    /// source's. Sources are resolved from the immutable `base` snapshot, so fallback is
    /// non-transitive and independent of the map's iteration order. A target listed under two
    /// different sources resolves to one of them nondeterministically — list each target under a
    /// single source.
    fn apply_fallback(
        base: FxHashMap<SupportedLanguage, Announcement>,
        fallback: FxHashMap<String, Vec<String>>,
    ) -> FxHashMap<SupportedLanguage, Announcement> {
        let mut announcements = base.clone();
        for (source_code, target_codes) in fallback {
            let source_ann = SupportedLanguage::from_str(&source_code).ok()
                .and_then(|lang| base.get(&lang));
            let Some(source_ann) = source_ann else {
                // unknown source code, or the source has no announcement of its own — nothing to lend
                continue
            };
            for target_code in target_codes {
                match SupportedLanguage::from_str(&target_code) {
                    Ok(target) => { announcements.entry(target).or_insert_with(|| source_ann.clone()); }
                    Err(_) => tracing::warn!(code = %target_code, "skipping an unknown fallback target language of the announcements file"),
                }
            }
        }
        announcements
    }
}

/// The on-disk shape of the announcements file, deserialized from YAML:
///
/// ```yaml
/// max_shows: 5
/// texts:
///   en: |
///     <a href="...">English announcement</a>
///   ru: |
///     <a href="...">Русский текст</a>
/// # show the English text to it/fa/zh when they have no announcement of their own
/// fallback:
///   en: [it, fa, zh]
/// ```
#[derive(Deserialize, Default)]
struct AnnouncementsFile {
    #[serde(default)]
    max_shows: Counter,
    #[serde(default)]
    texts: FxHashMap<String, String>,
    /// Maps a source language to the target languages that borrow its text when they have no
    /// announcement of their own. See [`AnnouncementsConfig::apply_fallback`].
    #[serde(default)]
    fallback: FxHashMap<String, Vec<String>>,
}

#[derive(Clone)]
pub struct Announcement {
    pub text: Arc<String>,
    pub hash: Arc<TextHash>,
}

impl Announcement {
    pub fn new(text: String) -> Option<Self> {
        text.is_empty().not().then(|| Self  {
            hash: Arc::new(TextHash::new(Sha256::digest(text.as_bytes()).to_vec())),
            text: Arc::new(text),
        })
    }
}
