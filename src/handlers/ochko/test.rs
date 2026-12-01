use std::io::Cursor;

use serde_json::json;
use teloxide::utils::command::BotCommands;

use crate::fake_telegram::FakeApi;
use crate::repo::test::{CHAT_ID, CHAT_ID_KIND, UID, fresh_db, repos, user_id};

use super::*;

#[test]
fn the_command_accepts_missing_and_invalid_stakes_for_a_usage_reply() {
    for (message, expected) in [
        ("/ochko", ""),
        ("/ochko 0", "0"),
        ("/ochko ten", "ten"),
        ("/ochko 10", "10"),
        ("/blackjack", ""),
        ("/blackjack 10", "10"),
    ] {
        let command = OchkoCommands::parse(message, "DickGrowerBot").unwrap();
        assert_eq!(command.stake(), expected);
    }
}

#[test]
fn only_the_name_in_the_command_menu_depends_on_language() {
    for (lang, name) in [
        ("ru", "/ochko"),
        ("en", "/blackjack"),
        ("it", "/blackjack"),
        ("zh", "/blackjack"),
    ] {
        assert_eq!(
            OchkoCommands::published(lang)
                .into_iter()
                .map(|cmd| cmd.command)
                .collect::<Vec<_>>(),
            [name]
        );
    }
}

#[test]
fn the_photo_fits_the_full_table_and_the_result_caption_is_short() {
    let players = (1..=u64::try_from(TABLE_CAPACITY).unwrap())
        .map(|id| Player::new(UserId::new(id), Username::from("🐱🐱🐱🐱🐱🐱🐱🐱🐱🐱🐱")))
        .collect();
    let mut round = Round::new(players);
    while round.current().is_some() {
        round.play(Play::Stand);
    }
    let png = cards::round(&round).unwrap();
    let reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
    assert!(reader.info().width + reader.info().height <= 10_000);
    for language in ["ru", "en", "it", "fa", "zh", "zh-TW"] {
        let caption = round_caption(
            &round,
            Bet::new(u32::MAX),
            &LanguageCode::from_user(&user(UID, language)),
            Some(&round.payouts(Bet::new(u32::MAX))),
        );
        let text = caption.replace("<b>", "").replace("</b>", "");
        assert!(text.encode_utf16().count() <= 1_024, "{text}");
    }
}

#[tokio::test]
async fn a_callback_from_the_wrong_message_player_or_revision_cannot_move() {
    let api = fake_api().await;
    let tables = OchkoTables::default();
    let mut table = table(&api, &tables, unused_dicks());
    let player = user_id(UID);

    for (msg, uid, action) in [
        (5, UID, Button::Hit(2)),
        (6, UID + 1, Button::Hit(2)),
        (6, UID, Button::Hit(1)),
        (6, UID, Button::Stand(2)),
    ] {
        ochko_callback_handler(api.bot.clone(), query(msg, uid, action), tables.clone())
            .await
            .unwrap();
    }

    assert!(table.wait_for_play(player, 2).await == Play::Stand);
    let alerts: Vec<_> = api
        .calls()
        .into_iter()
        .map(|(_, body)| body["show_alert"].as_bool())
        .collect();
    assert_eq!(alerts, [Some(true), Some(true), Some(true), None]);
}

#[tokio::test(start_paused = true)]
async fn the_lobby_deadline_takes_precedence_over_queued_clicks() {
    let api = fake_api().await;
    let tables = OchkoTables::default();
    let mut table = table(&api, &tables, unused_dicks());
    let deadline = Instant::now() + WAIT;
    tokio::time::advance(WAIT).await;
    ochko_callback_handler(api.bot.clone(), query(6, UID, Button::Start), tables)
        .await
        .unwrap();
    assert!(table.next_click(deadline).await.is_none());
}

#[tokio::test]
async fn the_lobby_lets_only_the_host_start_early_after_a_player_joins() {
    let db = fresh_db().await;
    let repo = repos(&db);
    let guest = user_id(UID + 1);
    repo.users.create_or_update(guest, "Guest").await.unwrap();
    repo.dicks
        .create_or_grow(
            guest,
            &CHAT_ID_KIND.clone().into(),
            LengthChange::signed(10),
        )
        .await
        .unwrap();

    let api = fake_api().await;
    let tables = OchkoTables::default();
    let mut table = table(&api, &tables, repo.dicks);
    let task = tokio::spawn(async move {
        table
            .run(vec![table_player(&user(UID, "en"))], Instant::now() + WAIT)
            .await
    });
    for (uid, action) in [
        (UID, Button::Start),
        (UID + 1, Button::Join),
        (UID + 1, Button::Start),
        (UID, Button::Start),
    ] {
        ochko_callback_handler(api.bot.clone(), query(6, uid, action), tables.clone())
            .await
            .unwrap();
    }

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if api
                .methods()
                .iter()
                .any(|method| method == "EditMessageMedia")
            {
                break;
            }
            assert!(!task.is_finished(), "the table closed without dealing");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the table didn't start early");
    assert_eq!(
        api.methods(),
        [
            "AnswerCallbackQuery",
            "AnswerCallbackQuery",
            "EditMessageCaption",
            "AnswerCallbackQuery",
            "AnswerCallbackQuery",
            "EditMessageMedia",
        ]
    );
    task.abort();
}

fn table(api: &FakeApi, tables: &OchkoTables, dicks: Dicks) -> Table {
    let key = TableKey {
        chat: TelegramChatId::new(CHAT_ID),
        topic: TopicId::GENERAL,
    };
    Table {
        slot: tables.reserve(key).unwrap(),
        message: MessageId(6),
        bot: api.bot.clone(),
        dicks,
        lang: LanguageCode::default(),
        bet: Bet::new(10),
    }
}

fn unused_dicks() -> Dicks {
    Dicks::new(
        sqlx::PgPool::connect_lazy("postgres://unused@localhost/unused").unwrap(),
        Default::default(),
    )
}

fn user(id: i64, lang: &str) -> User {
    serde_json::from_value(json!({
        "id": id, "first_name": "Player", "is_bot": false, "language_code": lang,
    }))
    .unwrap()
}

fn query(message: i32, uid: i64, button: Button) -> CallbackQuery {
    serde_json::from_value(json!({
        "id": "button", "from": user(uid, "en"), "chat_instance": "1",
        "data": button.to_data_string(), "message": message_json(message),
    }))
    .unwrap()
}

fn message_json(id: i32) -> serde_json::Value {
    json!({
        "message_id": id, "date": 1, "chat": { "id": CHAT_ID, "type": "group", "title": "21" },
        "text": "Table",
    })
}

async fn fake_api() -> FakeApi {
    FakeApi::start(|method| match method {
        "AnswerCallbackQuery" => json!({ "ok": true, "result": true }),
        _ => json!({ "ok": true, "result": message_json(6) }),
    })
    .await
}
