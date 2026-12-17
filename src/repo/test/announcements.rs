use rustc_hash::FxHashMap;
use sqlx::{Pool, Postgres};
use crate::{config, repo};
use crate::config::Announcement;
use crate::domain::primitives::{Counter, LanguageCode, SupportedLanguage};
use crate::domain::primitives::SupportedLanguage::{EN, RU};
use crate::repo::test::{create_user_and_dick_2, fresh_db, CHAT_ID_KIND};

#[tokio::test]
async fn test_configured() {
    let db = fresh_db().await;
    seed_chat_with_player(&db).await;

    // test creation and update
    for i in 1..=2 {
        test_configured_impl(&db, i).await;
    }
}

async fn test_configured_impl(db: &Pool<Postgres>, attempt: u8) {
    // Ensure our announcement will be shown once only:

    let announcements_config = config::AnnouncementsConfig {
        max_shows: Counter::new(1),
        announcements: get_announcements_as_map(attempt)
    };
    let ann_repo = repo::Announcements::new(db.clone(), announcements_config);
    let [en, ru] = get_languages();

    let announcement = ann_repo.get_new(&CHAT_ID_KIND, &en)
        .await.expect("couldn't get an announcement");
    assert!(announcement.is_some());
    assert_eq!(announcement.unwrap(), format!("test {attempt}"));

    let announcement = ann_repo.get_new(&CHAT_ID_KIND, &en)
        .await.expect("couldn't get the announcement the second time");
    assert!(announcement.is_none());

    // The same test but in Russian:

    let announcement = ann_repo.get_new(&CHAT_ID_KIND, &ru)
        .await.expect("couldn't get an announcement in Russian");
    assert!(announcement.is_some());
    assert_eq!(announcement.unwrap(), format!("тест {attempt}"));

    let announcement = ann_repo.get_new(&CHAT_ID_KIND, &ru)
        .await.expect("couldn't get the announcement in Russian the second time");
    assert!(announcement.is_none());
}

#[tokio::test]
async fn test_no_announcements() {
    let db = fresh_db().await;
    let [en, _] = get_languages();
    seed_chat_with_player(&db).await;

    // Ensure we get nothing if properties are not set:

    let announcements_config = config::AnnouncementsConfig {
        max_shows: Counter::new(1),
        announcements: Default::default()
    };
    let ann_repo = repo::Announcements::new(db.clone(), announcements_config);

    let announcement = ann_repo.get_new(&CHAT_ID_KIND, &en)
        .await.expect("couldn't get an announcement");
    assert!(announcement.is_none());

    // Ensure max_shows == 0 disables announcements completely:

    let announcements_config = config::AnnouncementsConfig {
        max_shows: Counter::new(0),
        announcements: get_announcements_as_map(1)
    };
    let ann_repo = repo::Announcements::new(db.clone(), announcements_config);

    let announcement = ann_repo.get_new(&CHAT_ID_KIND, &en)
        .await.expect("couldn't get an announcement");
    assert!(announcement.is_none());
}

/// A code we don't localize falls back to English, so every query must speak about the same row.
#[tokio::test]
async fn test_unsupported_language_falls_back_to_english() {
    let db = fresh_db().await;
    seed_chat_with_player(&db).await;

    let announcements_config = config::AnnouncementsConfig {
        max_shows: Counter::new(2),
        announcements: get_announcements_as_map(1)
    };
    let ann_repo = repo::Announcements::new(db.clone(), announcements_config);
    let pt_br = LanguageCode::new("pt-br".to_owned());

    let announcement = ann_repo.get_new(&CHAT_ID_KIND, &pt_br)
        .await.expect("couldn't create the announcement");
    assert_eq!(announcement, Some("test 1".to_owned()));

    let announcement = ann_repo.get_new(&CHAT_ID_KIND, &pt_br)
        .await.expect("couldn't increment the shown times");
    assert_eq!(announcement, Some("test 1".to_owned()));

    let announcement = ann_repo.get_new(&CHAT_ID_KIND, &pt_br)
        .await.expect("couldn't get the announcement the third time");
    assert_eq!(announcement, None, "the announcement must stop after max_shows");
}

/// A chat that isn't in `Chats` yet gets no announcement, and the next call after it appears does.
#[tokio::test]
async fn test_unknown_chat() {
    let db = fresh_db().await;
    let [en, _] = get_languages();

    let announcements_config = config::AnnouncementsConfig {
        max_shows: Counter::new(1),
        announcements: get_announcements_as_map(1)
    };
    let ann_repo = repo::Announcements::new(db.clone(), announcements_config);

    let announcement = ann_repo.get_new(&CHAT_ID_KIND, &en)
        .await.expect("an unknown chat must not fail");
    assert_eq!(announcement, None);

    seed_chat_with_player(&db).await;
    let announcement = ann_repo.get_new(&CHAT_ID_KIND, &en)
        .await.expect("couldn't get the announcement once the chat exists");
    assert_eq!(announcement, Some("test 1".to_owned()));
}

#[tokio::test]
async fn test_reload() {
    let db = fresh_db().await;
    seed_chat_with_player(&db).await;
    let [en, _] = get_languages();

    let path = write_temp_file("max_shows: 1\ntexts:\n  en: before\n");
    let ann_repo = repo::Announcements::new(db.clone(), config::AnnouncementsConfig::load(&path));

    let announcement = ann_repo.get_new(&CHAT_ID_KIND, &en)
        .await.expect("couldn't get the announcement before the reload");
    assert_eq!(announcement, Some("before".to_owned()));

    // "before" has already been shown once, with max_shows == 1, so a second read must yield
    // nothing unless the reload actually replaced the config:
    write_file(&path, "max_shows: 1\ntexts:\n  en: after\n");
    ann_repo.reload(&path);

    let announcement = ann_repo.get_new(&CHAT_ID_KIND, &en)
        .await.expect("couldn't get the announcement after the reload");
    assert_eq!(announcement, Some("after".to_owned()), "reload must pick up the new text");

    let _ = std::fs::remove_file(&path);
}

fn write_temp_file(content: &str) -> String {
    let path = std::env::temp_dir()
        .join(format!("dgb-announcements-repo-test-{}.yml", std::process::id()))
        .to_str().expect("non-UTF-8 temp path").to_owned();
    write_file(&path, content);
    path
}

fn write_file(path: &str, content: &str) {
    std::fs::write(path, content).expect("couldn't write the temp file");
}

/// A chat with a player in it, which is what an announcement needs to be shown to.
async fn seed_chat_with_player(db: &Pool<Postgres>) {
    let chat_id_part = CHAT_ID_KIND.clone().into();
    create_user_and_dick_2(db, &chat_id_part, "Ann").await;
}

fn get_languages() -> [LanguageCode; 2] {
    ["en", "ru"]
        .map(ToOwned::to_owned)
        .map(LanguageCode::new)
}

fn get_announcements_as_map(n: u8) -> FxHashMap<SupportedLanguage, Announcement> {
    [(EN, format!("test {n}")), (RU, format!("тест {n}"))]
        .map(|(lang, ann)| (lang, Announcement::new(ann).expect("test text couldn't be empty")))
        .into_iter().collect()
}
