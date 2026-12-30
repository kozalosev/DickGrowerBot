use std::time::Duration;
use domain_types::literal;
use rust_i18n::t;
use sqlx::{Pool, Postgres};
use teloxide::types::InlineQueryResultsButtonKind;
use crate::config::{AppConfig, BattlesFeatureToggles, FeatureToggles};
use crate::domain::primitives::{Bet, LanguageCode, StartParameter, UserId, Username};
use crate::domain::primitives::chat::{ChatIdKind, TelegramChatId};
use crate::metrics::PVP_TYPED_BETS;
use crate::repo::test::{fresh_db, increment_of, repos, set_length, telegram_user, user_id};
use crate::repo::test::{CHAT_ID, CHAT_ID_KIND, NAME, OPPONENT_NAME, OPPONENT_UID, UID, USER_ID};
use crate::test_bot::{self, Chat, TestBot, GROUP_ID};
use super::{check_posted_offer, find_inline_opponent, inline_offer, inline_refusal_explanation};
use super::{Digits, InlineOffer, InlineOfferError, InlineRefusal, PostedOfferRefusal};

const DEFAULT: Bet = Bet::new(10);
const OTHER_CHAT_ID: i64 = -13579;
/// Plays in another chat only.
const STRANGER_UID: i64 = UID + 2;

#[test]
fn an_inline_bet_is_a_number_alone_or_after_pvp() {
    let accepted = [
        ("100", 100),
        ("pvp 100", 100),
        ("Pvp 100", 100),
        ("PVP   100 ", 100),
        ("battle 100", 100),
        ("Attack 100", 100),
        ("fight 100", 100),
        (" 5", 5),
        ("100 cm", 100),
        ("100cm", 100),
        ("100 سانتیمتر", 100),
        ("۱۰۰", 100),
        ("pvp ١٠٠", 100),
        ("１００厘米", 100),
        ("pvp 100公分", 100),
        ("100 см", 100),
        ("pvp 100 См", 100),
        ("Pvp 100см", 100),
    ];
    for (query, bet) in accepted {
        let offer = inline_offer(query, DEFAULT);
        assert_eq!(offer, Some(InlineOffer { bet: Bet::new(bet), opponent: None }), "{query:?}");
    }
}

#[test]
fn the_command_alone_takes_the_default_bet() {
    for query in ["pvp", "Pvp ", " FIGHT"] {
        let offer = inline_offer(query, DEFAULT);
        assert_eq!(offer, Some(InlineOffer { bet: DEFAULT, opponent: None }), "{query:?}");
    }
}

#[test]
fn an_inline_offer_may_name_its_opponent_anywhere() {
    let accepted = [
        ("pvp 100 @some_player", 100),
        ("pvp @some_player 100", 100),
        ("@some_player pvp 100", 100),
        ("100 @some_player", 100),
        ("@some_player 100", 100),
        ("@some_player 100 cm", 100),
        ("pvp 100 см @some_player", 100),
        ("pvp @some_player", DEFAULT.value()),
        ("@some_player", DEFAULT.value()),
    ];
    for (query, bet) in accepted {
        let offer = inline_offer(query, DEFAULT);
        let expected = InlineOffer { bet: Bet::new(bet), opponent: Some("@some_player".to_owned()) };
        assert_eq!(offer, Some(expected), "{query:?}");
    }
}

#[test]
fn an_opponent_is_kept_as_typed() {
    let offer = inline_offer("pvp 10 @ko", DEFAULT);
    assert_eq!(offer, Some(InlineOffer { bet: Bet::new(10), opponent: Some("@ko".to_owned()) }));
}

#[test]
fn a_refusal_button_leads_back_to_its_reason() {
    let lang_code = LanguageCode::default();
    for refusal in [InlineRefusal::Unknown("@some_player".to_owned()), InlineRefusal::SamePerson] {
        let InlineQueryResultsButtonKind::StartParameter(param) = refusal.button(&lang_code).kind else {
            panic!("the button must open the bot")
        };
        assert!(StartParameter::new(param.clone()).is_ok(), "Telegram must take {param}");
        assert!(inline_refusal_explanation(&param, &lang_code).is_some(), "{param}");
    }
    for param in ["", "pvp", "pvp-rejected-", "pvp-rejected-not_enough_initiator", "promo-abc"] {
        assert!(inline_refusal_explanation(param, &lang_code).is_none(), "{param}");
    }
}

#[test]
fn anything_else_holds_no_bet() {
    let refused = ["", "pvp100", "pvp 100 200", "pvp abc", "grow 100", "grow", "grow 100 cm", "pvp cm", "cm", "10%", "10 %", "-5", "abc",
        "pvp 100 @some_player @other", "grow @some_player", "abc @some_player"];
    for query in refused {
        assert_eq!(inline_offer(query, DEFAULT), None, "{query:?}");
    }
}

/// Without a chat the username is looked for among every player; in a chat the bot can tell, among
/// its members only.
#[tokio::test]
async fn an_inline_opponent_is_whoever_holds_the_username_where_it_is_looked_for() {
    use InlineOfferError::*;
    use InlineRefusal::*;

    let db = fresh_db().await;
    seed_players(&db).await;
    let other_chat = ChatIdKind::ID(TelegramChatId::new(OTHER_CHAT_ID));
    let opponent = || Ok(Some(user_id(OPPONENT_UID)));
    let unknown = |named: &str| Err(Unknown(named.to_owned()));
    let cases = [
        ("nobody named", None, None, Ok(None)),
        ("any player", Some("@some_player"), None, opponent()),
        ("in any case", Some("@Some_Player"), None, opponent()),
        ("a member of the chat", Some("@some_player"), Some(&CHAT_ID_KIND), opponent()),
        ("not a member of the chat", Some("@some_player"), Some(&other_chat), unknown("@some_player")),
        ("a player elsewhere", Some("@stranger_player"), None, Ok(Some(user_id(STRANGER_UID)))),
        ("nobody holds it", Some("@nobody_here"), None, unknown("@nobody_here")),
        ("not a username", Some("@ab"), None, unknown("@ab")),
        ("oneself", Some("@test_player"), None, Err(SamePerson)),
    ];
    for (case, named, members_of, expected) in cases {
        let found = find_inline_opponent(&repos(&db), &telegram_user(USER_ID, NAME), named, members_of).await;
        let found: Result<Option<UserId>, InlineRefusal> = match found {
            Ok(opponent) => Ok(opponent.map(|opponent| opponent.uid)),
            Err(Refused(refusal)) => Err(refusal),
            Err(Failed(e)) => panic!("couldn't look the opponent up: {e:#}"),
        };
        assert_eq!(found, expected, "{case}");
    }
}

/// An offer is checked once it is posted only where the bot can tell the chat and the check is on.
/// Elsewhere it stands, and the press checks it.
#[tokio::test]
async fn a_posted_offer_is_checked_only_in_a_chat_the_bot_can_tell() {
    use PostedOfferRefusal::*;

    let db = fresh_db().await;
    seed_players(&db).await;
    let checking = BattlesFeatureToggles { check_inline_offer: true, ..Default::default() };
    let checking_both = BattlesFeatureToggles { check_acceptor_length: true, ..checking };
    let chat = || Some(CHAT_ID_KIND);
    let opponent = Some(user_id(OPPONENT_UID));
    let absent = OpponentAbsent("@stranger_player".to_owned());
    let cases = [
        ("short, chat unknown", 10, 100, checking, None, Some("@some_player"), (opponent, None)),
        ("short, check off", 10, 100, Default::default(), chat(), Some("@some_player"), (opponent, None)),
        ("short initiator", 10, 100, checking, chat(), Some("@some_player"), (opponent, Some(InitiatorShort))),
        ("opponent elsewhere", 100, 100, checking, chat(), Some("@stranger_player"), (None, Some(absent))),
        ("unknown, chat unknown", 100, 100, checking, None, Some("@nobody_here"), (None, None)),
        ("short opponent, unchecked", 100, 10, checking, chat(), Some("@some_player"), (opponent, None)),
        ("short opponent", 100, 10, checking_both, chat(), Some("@some_player"), (opponent, Some(OpponentShort))),
        ("open offer", 100, 10, checking_both, chat(), None, (None, None)),
    ];
    for (case, initiator_length, opponent_length, features, chat, opponent, expected) in cases {
        set_length(&db, UID, CHAT_ID, initiator_length).await;
        set_length(&db, OPPONENT_UID, CHAT_ID, opponent_length).await;
        let offer = InlineOffer { bet: Bet::new(50), opponent: opponent.map(str::to_owned) };
        let initiator = telegram_user(USER_ID, NAME);
        let (opponent, refusal) = check_posted_offer(&repos(&db), features, &chat, &initiator, &offer)
            .await.expect("couldn't check the offer");
        let opponent = opponent.map(|opponent| opponent.uid);
        assert_eq!((opponent, refusal), expected, "{case}");
    }
}

/// A posted offer its initiator is short of turns into the notice why, and goes away as one; an offer
/// they can afford stays as posted and goes away as an offer.
#[tokio::test]
async fn a_posted_offer_stays_only_if_the_initiator_can_afford_it() {
    let bot = TestBot::start(checking_config()).await;
    bot.send(test_bot::message(Chat::Group, "/grow")).await;

    let answer = bot.send(test_bot::chosen_inline_result_for("pvp", "pvp 5")).await;
    assert_eq!(test_bot::methods(&answer), ["EditMessageText"]);
    let refusal = t!("commands.pvp.errors.not_enough.initiator", locale = "en");
    assert_eq!(answer[0].1["text"], refusal.as_ref());
    assert_eq!(scheduled_groups(&bot.db).await, ["notice"]);

    forget_scheduled(&bot.db).await;
    set_length(&bot.db, UID, GROUP_ID, 10).await;
    let answer = bot.send(test_bot::chosen_inline_result_for("pvp", "pvp 5")).await;
    assert!(answer.is_empty(), "{answer:?}");
    assert_eq!(scheduled_groups(&bot.db).await, ["application"]);
}

/// The full list offers a battle at the default bet, whatever was typed to get the list. Such an
/// offer is checked and scheduled like any other.
#[tokio::test]
async fn an_offer_picked_from_the_full_list_is_followed_up() {
    let bot = TestBot::start(checking_config()).await;
    bot.send(test_bot::message(Chat::Group, "/grow")).await;
    let refusal = t!("commands.pvp.errors.not_enough.initiator", locale = "en");

    for query in ["", "abc"] {
        set_length(&bot.db, UID, GROUP_ID, 9).await;
        let answer = bot.send(test_bot::chosen_inline_result_for("pvp", query)).await;
        assert_eq!(test_bot::edited_text(&answer), refusal, "{query:?}");
        assert_eq!(scheduled_groups(&bot.db).await, ["notice"], "{query:?}");
        forget_scheduled(&bot.db).await;

        set_length(&bot.db, UID, GROUP_ID, 10).await;
        let answer = bot.send(test_bot::chosen_inline_result_for("pvp", query)).await;
        assert!(answer.is_empty(), "{query:?}: {answer:?}");
        assert_eq!(scheduled_groups(&bot.db).await, ["application"], "{query:?}");
        forget_scheduled(&bot.db).await;
    }
}

/// A bet is counted when the command comes or the offer is posted, not at each query typed.
#[tokio::test]
async fn a_typed_bet_is_counted_by_its_digits() {
    let bot = TestBot::start(AppConfig::default()).await;
    let counts = || (PVP_TYPED_BETS.count(Digits::Persian), PVP_TYPED_BETS.count(Digits::EasternArabic));
    let (persian, arabic) = counts();

    bot.send(test_bot::inline_query_for("۱۰")).await;
    assert_eq!(counts(), (persian, arabic));
    bot.send(test_bot::chosen_inline_result_for("pvp", "۱۰")).await;
    assert_eq!(counts(), (persian + 1, arabic));
    bot.send(test_bot::message(Chat::Group, "/pvp ١٠")).await;
    assert_eq!(counts(), (persian + 1, arabic + 1));
}

/// An offer to one player says whom it is for, in the list and in the message.
#[tokio::test]
async fn an_offer_to_one_player_names_them() {
    let bot = TestBot::start(AppConfig::default()).await;
    seed_players(&bot.db).await;

    let answer = bot.send(test_bot::inline_query_for("pvp 5 @stranger_player")).await;
    let offer = &answer[0].1["results"][0];
    let title = t!("inline.results.titles.pvp_targeted", locale = "en", username = "@stranger_player", bet = 5);
    assert_eq!(offer["title"], title.as_ref());
    let text = offer["input_message_content"]["message_text"].as_str().expect("an offer without text");
    assert!(text.contains("@stranger_player"), "{text}");

    let buttons = offer["reply_markup"]["inline_keyboard"][0].as_array().expect("an offer without buttons");
    let labels: Vec<_> = buttons.iter().map(|button| button["text"].as_str().unwrap_or_default()).collect();
    assert_eq!(labels, [t!("commands.pvp.button", locale = "en"), t!("commands.pvp.refuse_button", locale = "en")]);
    let accept = buttons[0]["callback_data"].as_str().expect("a button without data");
    let refuse = format!("{accept}:x");
    assert_eq!(buttons[1]["callback_data"], refuse);
}

/// Checks the posted offers against a default bet of 10 and schedules both kinds of answers.
fn checking_config() -> AppConfig {
    let features = FeatureToggles {
        pvp: BattlesFeatureToggles { check_inline_offer: true, ..Default::default() },
        ..FeatureToggles::default()
    };
    let mut config = AppConfig { features, pvp_default_bet: DEFAULT, ..AppConfig::default() };
    config.self_destruction.inline_groups = "notice,application".parse().expect("couldn't parse the groups");
    config.self_destruction.notice = Duration::from_mins(1);
    config.self_destruction.application = Duration::from_mins(5);
    config
}

/// The groups of the messages scheduled to go away.
async fn scheduled_groups(db: &Pool<Postgres>) -> Vec<String> {
    sqlx::query_scalar!(r#"SELECT message_group::text AS "group!" FROM Scheduled_Message_Deletions ORDER BY id"#)
        .fetch_all(db)
        .await.expect("couldn't read the scheduled deletions")
}

async fn forget_scheduled(db: &Pool<Postgres>) {
    sqlx::query!("DELETE FROM Scheduled_Message_Deletions")
        .execute(db)
        .await.expect("couldn't forget the scheduled deletions");
}

/// The initiator, `@test_player`, and the opponent, `@some_player`, in the test chat; the stranger,
/// `@stranger_player`, in another chat only.
async fn seed_players(db: &Pool<Postgres>) {
    let players = [
        (UID, CHAT_ID, NAME, literal!(Username = "test_player")),
        (OPPONENT_UID, CHAT_ID, OPPONENT_NAME, literal!(Username = "some_player")),
        (STRANGER_UID, OTHER_CHAT_ID, "stranger", literal!(Username = "stranger_player")),
    ];
    let repos = repos(db);
    for (uid, chat_id, name, username) in players {
        let chat_id = ChatIdKind::ID(TelegramChatId::new(chat_id));
        repos.users.create_or_update(user_id(uid), name, Some(&username))
            .await.expect("couldn't create the player");
        repos.dicks.create_or_grow(user_id(uid), &chat_id.into(), increment_of(0))
            .await.expect("couldn't create the dick");
    }
}
