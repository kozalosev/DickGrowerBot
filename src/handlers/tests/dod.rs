use domain_types::literal;
use rust_i18n::t;
use sqlx::{Pool, Postgres};
use crate::config::{AppConfig, DickOfDaySelectionMode, IncrementorConfig, MessageGroup};
use crate::domain::primitives::{DaysCount, DisplayName, LanguageCode, Ratio};
use crate::domain::primitives::chat::ChatIdPartiality;
use crate::handlers::{FromRefs, TaggedReply};
use crate::handlers::utils::Incrementor;
use crate::repo;
use crate::repo::test::{create_another_user_and_dick, create_dick, create_user, fresh_db, repos, telegram_user, CHAT_ID_KIND, NAME, USER_ID};
use super::dick_of_day_impl;

const BONUS: u8 = 3;

#[tokio::test]
async fn a_chat_without_players_has_no_candidates() {
    let db = fresh_db().await;

    let reply = elect(&db).await;
    assert_eq!(reply.group, MessageGroup::Notice);
    let no_candidates = t!("commands.dod.no_candidates", locale = "en");
    assert_eq!(reply.text, no_candidates);
}

/// The first election of the day grows its winner; any later one names that winner and grows
/// nobody.
#[tokio::test]
async fn the_winner_gets_the_bonus_once_a_day() {
    let db = fresh_db().await;
    create_user(&db).await;
    create_dick(&db).await;

    let reply = elect(&db).await;
    assert_eq!(reply.group, MessageGroup::Event);
    let result = t!("commands.dod.result", locale = "en",
        uid = USER_ID, name = name().escaped(), growth = BONUS, length = BONUS);
    assert!(reply.text.starts_with(result.as_ref()), "{} doesn't announce the winner", reply.text);

    let reply = elect(&db).await;
    assert_eq!(reply.group, MessageGroup::Notice);
    let already_chosen = t!("commands.dod.already_chosen", locale = "en", name = name().escaped());
    assert!(reply.text.starts_with(already_chosen.as_ref()), "{} doesn't name the winner", reply.text);
    let again = elect(&db).await;
    assert_eq!(again.text, reply.text, "nobody grew in between");
}

/// The exclusion mode never draws the longest player of the chat, and without a ratio it draws
/// among everybody.
#[tokio::test]
async fn the_exclusion_mode_leaves_out_the_longest_player() {
    let mut cfg = config();
    cfg.features.dod_selection_mode = DickOfDaySelectionMode::EXCLUSION;
    cfg.dod_rich_exclusion_ratio = Some(literal!(Ratio = 0.1));
    let db = two_players().await;

    let reply = elect_with(&db, cfg.clone()).await;
    let result = t!("commands.dod.result", locale = "en",
        uid = USER_ID, name = name().escaped(), growth = BONUS, length = BONUS);
    assert!(reply.text.starts_with(result.as_ref()), "{} doesn't announce the shorter player", reply.text);

    cfg.dod_rich_exclusion_ratio = None;
    let db = two_players().await;
    let reply = elect_with(&db, cfg).await;
    assert_eq!(reply.group, MessageGroup::Event);
}

async fn elect(db: &Pool<Postgres>) -> TaggedReply {
    elect_with(db, config()).await
}

async fn elect_with(db: &Pool<Postgres>, cfg: AppConfig) -> TaggedReply {
    let config = IncrementorConfig { dod_bonus_range: BONUS..=BONUS, ..Default::default() };
    let incr = Incrementor::new(config, &repo::PerkStates::new(db.clone()), Vec::new())
        .await.expect("couldn't build the incrementor");
    let user = telegram_user(USER_ID, NAME);
    let chat_id = ChatIdPartiality::from(CHAT_ID_KIND);
    let lang_code = LanguageCode::new("en".to_owned());
    dick_of_day_impl(cfg, &repos(db), incr, FromRefs(&user, &chat_id), &lang_code)
        .await.expect("couldn't elect the Dick of the Day")
}

/// The base player of length 0 and a longer one.
async fn two_players() -> Pool<Postgres> {
    let db = fresh_db().await;
    create_user(&db).await;
    create_dick(&db).await;
    create_another_user_and_dick(&db, &CHAT_ID_KIND.into(), 2, "Longer", 100).await;
    db
}

fn config() -> AppConfig {
    AppConfig { inactivity_days: DaysCount::new(7), ..Default::default() }
}

fn name() -> DisplayName {
    DisplayName::new(NAME.to_owned())
}
