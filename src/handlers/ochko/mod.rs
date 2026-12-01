mod cards;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use autometrics::autometrics;
use rust_i18n::t;
use rustc_hash::FxHashMap;
use teloxide::macros::BotCommands;
use teloxide::payloads::{AnswerCallbackQuerySetters, EditMessageCaptionSetters, SendPhotoSetters};
use teloxide::requests::Requester;
use teloxide::types::{
    BotCommand, CallbackQuery, CallbackQueryId, ChatId, InlineKeyboardButton, InlineKeyboardMarkup,
    InputFile, InputMedia, InputMediaPhoto, Message, MessageId, ParseMode, ReplyParameters, User,
};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until};

use crate::config::{MessageGroup, ThrottledBot};
use crate::domain::objects::ochko::{Play, Player, Round, TABLE_CAPACITY, TARGET};
use crate::domain::primitives::chat::{TelegramChatId, TopicId};
use crate::domain::primitives::{Bet, LanguageCode, LengthChange, UserId, Username};
use crate::errors::flat::flat;
use crate::errors::moot::IgnoreMoot;
use crate::handlers::utils::callbacks::{
    CallbackDataWithPrefix, InvalidCallbackData, InvalidCallbackDataBuilder,
};
use crate::handlers::utils::{get_full_name, is_forum};
use crate::metrics::{self, RejectionReason};
use crate::reply_html_ephemeral;
use crate::repo::Dicks;

use super::{HandlerDeps, HandlerResult, reply_html};

const WAIT: Duration = Duration::from_mins(1);

#[derive(BotCommands, Clone)]
#[command(rename_rule = "lowercase")]
pub enum OchkoCommands {
    #[command(description = "ochko")]
    Ochko(String),
    #[command(description = "ochko")]
    Blackjack(String),
}

impl OchkoCommands {
    pub fn published(lang_code: &str) -> Vec<BotCommand> {
        use teloxide::utils::command::BotCommands as _;

        let name = if lang_code == "ru" {
            "/ochko"
        } else {
            "/blackjack"
        };
        Self::bot_commands()
            .into_iter()
            .filter(|cmd| cmd.command == name)
            .collect()
    }

    fn stake(&self) -> &str {
        match self {
            Self::Ochko(stake) | Self::Blackjack(stake) => stake.trim(),
        }
    }
}

#[derive(Clone, Default)]
pub struct OchkoTables(Arc<Mutex<FxHashMap<TableKey, mpsc::Sender<Click>>>>);

#[derive(Clone, Copy, Hash, Eq, PartialEq)]
struct TableKey {
    chat: TelegramChatId,
    topic: TopicId,
}

struct TableSlot {
    tables: OchkoTables,
    key: TableKey,
    clicks: mpsc::Receiver<Click>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, derive_more::Display)]
enum Button {
    #[display("join")]
    Join,
    #[display("start")]
    Start,
    #[display("hit:{_0}")]
    Hit(u32),
    #[display("stand:{_0}")]
    Stand(u32),
}

struct Click {
    id: CallbackQueryId,
    message: MessageId,
    player: Player,
    button: Button,
    lang: LanguageCode,
}

struct Table {
    slot: TableSlot,
    message: MessageId,
    bot: ThrottledBot,
    dicks: Dicks,
    lang: LanguageCode,
    bet: Bet,
}

#[autometrics]
#[tracing::instrument(skip_all, fields(chat_id = msg.chat.id.0, uid = ?super::msg_user_id(&msg), lang_code = tracing::field::Empty))]
pub async fn ochko_cmd_handler(
    bot: ThrottledBot,
    msg: Message,
    cmd: OchkoCommands,
    deps: HandlerDeps,
    tables: OchkoTables,
) -> HandlerResult {
    metrics::CMD_OCHKO_COUNTER.invoked();
    let HandlerDeps {
        repos,
        lang_resolver,
        self_destruction,
        ..
    } = deps;
    let lang = lang_resolver.execute().await;
    let user = msg
        .from
        .as_ref()
        .context("no sender for the ochko command")?;
    let host = table_player(user);
    let stake = cmd.stake();
    let bet = stake
        .parse::<u32>()
        .ok()
        .filter(|&value| value > 0)
        .map(Bet::new);
    let key = TableKey::from(&msg);

    let result = match bet {
        None if stake.is_empty() => Err((
            "commands.ochko.errors.usage",
            RejectionReason::MissingArgument,
        )),
        None => Err((
            "commands.ochko.errors.usage",
            RejectionReason::InvalidArgument,
        )),
        Some(bet) if !can_afford(&repos.dicks, key, host.uid, bet).await? => Err((
            "commands.ochko.errors.not_enough",
            RejectionReason::NotEnoughInitiator,
        )),
        Some(bet) => match tables.reserve(key) {
            Some(slot) => Ok((bet, slot)),
            None => Err((
                "commands.ochko.errors.existing",
                RejectionReason::AlreadyInProgress,
            )),
        },
    };
    let (bet, slot) = match result {
        Ok(table) => table,
        Err((message, reason)) => {
            metrics::CMD_OCHKO_REJECTED.rejected(reason);
            reply_html_ephemeral!(
                bot,
                msg,
                t!(message, locale = &lang),
                self_destruction,
                MessageGroup::Notice,
                lang
            );
            return Ok(());
        }
    };

    let players = vec![host];
    let mut request = bot
        .send_photo(msg.chat.id, photo(cards::lobby()?))
        .caption(lobby_caption(&players, bet, &lang))
        .parse_mode(ParseMode::Html)
        .reply_markup(lobby_keyboard(&lang))
        .reply_parameters(ReplyParameters::new(msg.id).allow_sending_without_reply());
    if is_forum(&msg.chat)
        && let Some(thread) = msg.thread_id
    {
        request = request.message_thread_id(thread);
    }
    let sent = request.await.context("couldn't send the ochko table")?;

    let mut table = Table {
        slot,
        message: sent.id,
        bot,
        dicks: repos.dicks,
        lang,
        bet,
    };
    let deadline = Instant::now() + WAIT;
    tokio::spawn(async move {
        if let Err(err) = table.run(players, deadline).await {
            tracing::error!(error = flat!(err), chat_id = %key.chat, "couldn't run the ochko table");
            let text = t!("commands.ochko.results.interrupted", locale = &table.lang);
            if let Err(err) = table
                .edit_caption(text.into_owned(), None)
                .await
                .ignore_moot()
            {
                tracing::warn!(error = flat!(err), chat_id = %key.chat, "couldn't close the ochko message");
            }
        }
        table.slot.clicks.close();
        while let Some(click) = table.slot.clicks.recv().await {
            click
                .answer(&table.bot, Some("commands.ochko.errors.closed"))
                .await;
        }
    });
    Ok(())
}

pub fn callback_filter(query: CallbackQuery) -> bool {
    Button::check_prefix(query)
}

#[autometrics]
#[tracing::instrument(skip_all, fields(chat_id = ?super::cq_chat_id(&query), uid = query.from.id.0))]
pub async fn ochko_callback_handler(
    bot: ThrottledBot,
    query: CallbackQuery,
    tables: OchkoTables,
) -> HandlerResult {
    let button = Button::parse(&query)?;
    let sender = query
        .regular_message()
        .and_then(|msg| tables.sender(TableKey::from(msg)));
    let mut click = Click {
        message: query
            .message
            .as_ref()
            .map(|msg| msg.id())
            .unwrap_or(MessageId(0)),
        id: query.id,
        player: table_player(&query.from),
        lang: LanguageCode::from_user(&query.from),
        button,
    };
    if let Some(sender) = sender {
        match sender.try_send(click) {
            Ok(()) => return Ok(()),
            Err(mpsc::error::TrySendError::Full(click)) => {
                click.answer(&bot, Some("commands.ochko.errors.busy")).await;
                return Ok(());
            }
            Err(mpsc::error::TrySendError::Closed(returned)) => click = returned,
        }
    }
    click
        .answer(&bot, Some("commands.ochko.errors.closed"))
        .await;
    Ok(())
}

impl Table {
    async fn run(&mut self, mut players: Vec<Player>, deadline: Instant) -> anyhow::Result<()> {
        let host = players[0].uid;
        while let Some(click) = self.next_click(deadline).await {
            match click.button {
                Button::Start if click.player.uid != host => {
                    click
                        .answer(&self.bot, Some("commands.ochko.errors.host_only"))
                        .await
                }
                Button::Start if players.len() < 2 => {
                    click
                        .answer(&self.bot, Some("commands.ochko.errors.need_players"))
                        .await
                }
                Button::Start => {
                    click.answer(&self.bot, None).await;
                    break;
                }
                Button::Join => {
                    if self.join(&players, &click).await? {
                        click.answer(&self.bot, None).await;
                        players.push(click.player);
                        self.edit_caption(
                            lobby_caption(&players, self.bet, &self.lang),
                            Some(lobby_keyboard(&self.lang)),
                        )
                        .await?;
                    }
                }
                _ => {
                    click
                        .answer(&self.bot, Some("commands.ochko.errors.closed"))
                        .await
                }
            }
        }

        if players.len() < 2 {
            metrics::CMD_OCHKO_REJECTED.rejected(RejectionReason::NoCandidates);
            let text = t!("commands.ochko.results.no_players", locale = &self.lang);
            self.edit_caption(text.into_owned(), None)
                .await
                .ignore_moot()?;
            return Ok(());
        }
        self.play(Round::new(players)).await
    }

    async fn join(&self, players: &[Player], click: &Click) -> anyhow::Result<bool> {
        let key = if players.iter().any(|player| player.uid == click.player.uid) {
            "commands.ochko.errors.already_joined"
        } else if players.len() >= TABLE_CAPACITY {
            "commands.ochko.errors.full"
        } else if !can_afford(&self.dicks, self.slot.key, click.player.uid, self.bet).await? {
            "commands.ochko.errors.not_enough"
        } else {
            return Ok(true);
        };
        click.answer(&self.bot, Some(key)).await;
        Ok(false)
    }

    async fn play(&mut self, mut round: Round) -> anyhow::Result<()> {
        while let Some(index) = round.current() {
            let caption = round_caption(&round, self.bet, &self.lang, None);
            self.edit_board(
                &round,
                &caption,
                Some(turn_keyboard(round.revision(), &self.lang)),
            )
            .await?;
            let action = self
                .wait_for_play(round.players()[index].uid, round.revision())
                .await;
            round.play(action);
        }

        let changes = round.payouts(self.bet);
        let payouts = round
            .players()
            .iter()
            .map(|player| player.uid)
            .zip(changes.iter().copied())
            .collect();
        let chat = self.slot.key.chat.into();
        let settled = self.dicks.settle_ochko(&chat, self.bet, payouts).await?;
        if settled {
            metrics::CMD_OCHKO_COUNTER.finished();
        } else {
            metrics::CMD_OCHKO_REJECTED.rejected(RejectionReason::NotEnoughAcceptor);
        }
        let caption = round_caption(
            &round,
            self.bet,
            &self.lang,
            settled.then_some(changes.as_slice()),
        );
        if let Err(err) = self.edit_board(&round, &caption, None).await {
            tracing::warn!(error = flat!(err), chat_id = %self.slot.key.chat, "couldn't show the final ochko cards");
            self.edit_caption(caption, None).await.ignore_moot()?;
        }
        Ok(())
    }

    async fn wait_for_play(&mut self, player: UserId, revision: u32) -> Play {
        let deadline = Instant::now() + WAIT;
        while let Some(click) = self.next_click(deadline).await {
            let (play, seen_revision) = match click.button {
                Button::Hit(revision) => (Play::Hit, revision),
                Button::Stand(revision) => (Play::Stand, revision),
                _ => {
                    click
                        .answer(&self.bot, Some("commands.ochko.errors.lobby_closed"))
                        .await;
                    continue;
                }
            };

            if seen_revision != revision {
                click
                    .answer(&self.bot, Some("commands.ochko.errors.stale_move"))
                    .await;
            } else if click.player.uid != player {
                click
                    .answer(&self.bot, Some("commands.ochko.errors.not_your_turn"))
                    .await;
            } else {
                click.answer(&self.bot, None).await;
                return play;
            }
        }
        Play::Stand
    }

    async fn next_click(&mut self, deadline: Instant) -> Option<Click> {
        loop {
            let click = tokio::select! {
                biased;
                () = sleep_until(deadline) => return None,
                click = self.slot.clicks.recv() => click?,
            };
            if click.message == self.message {
                return Some(click);
            }
            click
                .answer(&self.bot, Some("commands.ochko.errors.closed"))
                .await;
        }
    }

    async fn edit_caption(
        &self,
        caption: String,
        keyboard: Option<InlineKeyboardMarkup>,
    ) -> Result<Message, teloxide::RequestError> {
        let mut request = self
            .bot
            .edit_message_caption(ChatId::from(self.slot.key.chat), self.message)
            .caption(caption)
            .parse_mode(ParseMode::Html);
        request.reply_markup = keyboard;
        request.await
    }

    async fn edit_board(
        &self,
        round: &Round,
        caption: &str,
        keyboard: Option<InlineKeyboardMarkup>,
    ) -> anyhow::Result<()> {
        let media = InputMediaPhoto::new(photo(cards::round(round)?))
            .caption(caption)
            .parse_mode(ParseMode::Html);
        let mut request = self.bot.edit_message_media(
            ChatId::from(self.slot.key.chat),
            self.message,
            InputMedia::Photo(media),
        );
        request.reply_markup = keyboard;
        request.await.context("couldn't update the ochko cards")?;
        Ok(())
    }
}

impl OchkoTables {
    fn reserve(&self, key: TableKey) -> Option<TableSlot> {
        use std::collections::hash_map::Entry;
        let mut tables = self.0.lock().expect("ochko tables lock");
        let Entry::Vacant(entry) = tables.entry(key) else {
            return None;
        };
        let (sender, clicks) = mpsc::channel(64);
        entry.insert(sender);
        Some(TableSlot {
            tables: self.clone(),
            key,
            clicks,
        })
    }

    fn sender(&self, key: TableKey) -> Option<mpsc::Sender<Click>> {
        self.0.lock().expect("ochko tables lock").get(&key).cloned()
    }
}

impl Drop for TableSlot {
    fn drop(&mut self) {
        self.tables
            .0
            .lock()
            .expect("ochko tables lock")
            .remove(&self.key);
    }
}

impl From<&Message> for TableKey {
    fn from(message: &Message) -> Self {
        let thread = message.thread_id.filter(|_| is_forum(&message.chat));
        Self {
            chat: message.chat.id.into(),
            topic: thread.into(),
        }
    }
}

impl CallbackDataWithPrefix for Button {
    fn prefix() -> &'static str {
        "ochko"
    }
}

impl TryFrom<String> for Button {
    type Error = InvalidCallbackData;

    fn try_from(data: String) -> Result<Self, Self::Error> {
        let error = InvalidCallbackDataBuilder(&data);
        match data.as_str() {
            "join" => Ok(Self::Join),
            "start" => Ok(Self::Start),
            _ => {
                let (action, revision) = data.split_once(':').ok_or_else(|| error.split_err())?;
                let revision = revision
                    .parse()
                    .map_err(|err: std::num::ParseIntError| error.parsing_err(err))?;
                match action {
                    "hit" => Ok(Self::Hit(revision)),
                    "stand" => Ok(Self::Stand(revision)),
                    _ => Err(error.split_err()),
                }
            }
        }
    }
}

impl Click {
    async fn answer(&self, bot: &ThrottledBot, key: Option<&str>) {
        let mut answer = bot.answer_callback_query(self.id.clone());
        if let Some(key) = key {
            answer = answer.show_alert(true).text(t!(key, locale = &self.lang));
        }
        if let Err(err) = answer.await.ignore_moot() {
            tracing::warn!(
                error = flat!(err),
                uid = self.player.uid.value(),
                "couldn't answer the ochko button"
            );
        }
    }
}

async fn can_afford(dicks: &Dicks, key: TableKey, user: UserId, bet: Bet) -> anyhow::Result<bool> {
    Ok(dicks.fetch_length(user, &key.chat.into()).await?.value() >= i64::from(bet.value()))
}

fn table_player(user: &User) -> Player {
    let name = get_full_name(user);
    let mut units_left = 22;
    let mut short = String::new();
    for character in name.value().chars().filter(|c| !c.is_control()) {
        if character.len_utf16() > units_left {
            break;
        }
        units_left -= character.len_utf16();
        short.push(character);
    }
    Player::new(user.into(), Username::new(short))
}

fn lobby_caption(players: &[Player], bet: Bet, lang: &LanguageCode) -> String {
    use std::fmt::Write as _;
    let mut text = t!(
        "commands.ochko.lobby",
        locale = lang,
        bet = bet,
        count = players.len(),
        capacity = TABLE_CAPACITY
    )
    .into_owned();
    for (index, player) in players.iter().enumerate() {
        let marker = if index == 0 { "♛" } else { "•" };
        let _ = write!(text, "\n{marker} {}", player.name.escaped());
    }
    text
}

fn round_caption(
    round: &Round,
    bet: Bet,
    lang: &LanguageCode,
    changes: Option<&[LengthChange]>,
) -> String {
    use std::fmt::Write as _;
    let current = round.current();
    let draw = changes.is_some_and(|changes| changes.iter().all(|change| change.is_zero()));
    let mut text = match (current, changes) {
        (Some(_), _) => t!("commands.ochko.turn", locale = lang, bet = bet),
        (None, None) => t!("commands.ochko.results.unfunded", locale = lang),
        (None, Some(_)) if draw => {
            t!("commands.ochko.results.draw", locale = lang)
        }
        (None, Some(_)) => t!("commands.ochko.results.finish", locale = lang, bet = bet),
    }
    .into_owned();

    let dealer = t!(
        "commands.ochko.dealer",
        locale = lang,
        score = round.visible_dealer_score()
    );
    let _ = write!(text, "\n{dealer}");
    for (index, player) in round.players().iter().enumerate() {
        let score = player.score();
        let change = changes.map(|changes| changes[index].value());
        let marker = if current == Some(index) {
            "▶"
        } else if change.is_some_and(|change| change > 0) {
            "🏆"
        } else if score > TARGET {
            "✗"
        } else {
            "•"
        };
        let _ = write!(
            text,
            "\n{marker} <b>{:02}</b> {} · {score}",
            index + 1,
            player.name.escaped()
        );
        if let Some(change) = change {
            let _ = write!(text, " · {change:+}");
        }
    }
    text
}

fn lobby_keyboard(lang: &LanguageCode) -> InlineKeyboardMarkup {
    InlineKeyboardMarkup::new([[
        InlineKeyboardButton::callback(
            t!("commands.ochko.buttons.join", locale = lang),
            Button::Join.to_data_string(),
        ),
        InlineKeyboardButton::callback(
            t!("commands.ochko.buttons.start", locale = lang),
            Button::Start.to_data_string(),
        ),
    ]])
}

fn turn_keyboard(revision: u32, lang: &LanguageCode) -> InlineKeyboardMarkup {
    InlineKeyboardMarkup::new([[
        InlineKeyboardButton::callback(
            t!("commands.ochko.buttons.hit", locale = lang),
            Button::Hit(revision).to_data_string(),
        ),
        InlineKeyboardButton::callback(
            t!("commands.ochko.buttons.stand", locale = lang),
            Button::Stand(revision).to_data_string(),
        ),
    ]])
}

fn photo(bytes: Vec<u8>) -> InputFile {
    InputFile::memory(bytes).file_name("ochko.png")
}

#[cfg(test)]
mod test;
