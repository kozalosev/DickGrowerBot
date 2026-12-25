use rust_i18n::t;
use sqlx::{Pool, Postgres};
use crate::config::{AppConfig, IncrementorConfig, MessageGroup};
use crate::domain::primitives::{DaysCount, DisplayName, LanguageCode};
use crate::domain::primitives::chat::ChatIdPartiality;
use crate::handlers::{FromRefs, TaggedReply};
use crate::handlers::utils::Incrementor;
use crate::repo;
use crate::repo::test::{create_dick, create_user, fresh_db, repos, telegram_user, CHAT_ID_KIND, NAME, USER_ID};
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

#[tokio::test]
async fn the_winner_gets_the_bonus() {
    let db = fresh_db().await;
    create_user(&db).await;
    create_dick(&db).await;

    let reply = elect(&db).await;
    assert_eq!(reply.group, MessageGroup::Event);
    let result = t!("commands.dod.result", locale = "en",
        uid = USER_ID, name = name().escaped(), growth = BONUS, length = BONUS);
    assert!(reply.text.starts_with(result.as_ref()), "{} doesn't announce the winner", reply.text);
}

/// The second election of the day names the first winner and grows nobody.
#[tokio::test]
async fn a_second_election_names_the_first_winner() {
    let db = fresh_db().await;
    create_user(&db).await;
    create_dick(&db).await;
    elect(&db).await;

    let reply = elect(&db).await;
    assert_eq!(reply.group, MessageGroup::Notice);
    let already_chosen = t!("commands.dod.already_chosen", locale = "en", name = name().escaped());
    assert!(reply.text.starts_with(already_chosen.as_ref()), "{} doesn't name the winner", reply.text);
    let again = elect(&db).await;
    assert_eq!(again.text, reply.text, "nobody grew in between");
}

async fn elect(db: &Pool<Postgres>) -> TaggedReply {
    let config = IncrementorConfig { dod_bonus_range: BONUS..=BONUS, ..Default::default() };
    let incr = Incrementor::new(config, &repo::PerkStates::new(db.clone()), Vec::new())
        .await.expect("couldn't build the incrementor");
    let cfg = AppConfig { inactivity_days: DaysCount::new(7), ..Default::default() };
    let user = telegram_user(USER_ID, NAME);
    let chat_id = ChatIdPartiality::from(CHAT_ID_KIND);
    let lang_code = LanguageCode::new("en".to_owned());
    dick_of_day_impl(cfg, &repos(db), incr, FromRefs(&user, &chat_id), &lang_code)
        .await.expect("couldn't elect the Dick of the Day")
}

fn name() -> DisplayName {
    DisplayName::new(NAME.to_owned())
}
