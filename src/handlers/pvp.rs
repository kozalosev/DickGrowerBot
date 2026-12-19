use std::borrow::Cow;
use std::convert::Infallible;
use std::fmt::{Display, Formatter};
use std::str::FromStr;
use autometrics::autometrics;
use anyhow::{anyhow, Context};
use domain_types::traits::SaturatingInto;
use futures::join;
use rand::RngExt;
use rust_i18n::t;
use teloxide::macros::BotCommands;
use teloxide::utils::command::BotCommands as _;
use teloxide::payloads::{AnswerCallbackQuerySetters, AnswerInlineQuerySetters, EditMessageTextInlineSetters};
use teloxide::requests::Requester;
use teloxide::RequestError;
use teloxide::types::{CallbackQuery, ChatId, ChosenInlineResult, InlineKeyboardButton, InlineKeyboardMarkup,
                      InlineQuery, InlineQueryResult, InlineQueryResultArticle, InputMessageContent,
                      InputMessageContentText, Message, MessageEntityKind, ParseMode, ReplyMarkup};
use teloxide::types::User as TeloxideUser;

use crate::config::{AppConfig, FeatureToggles, ThrottledBot};
use crate::domain::primitives::Coefficient;
use crate::handlers::{reply_html, send_error_callback_answer, utils, CallbackButton, HandlerDeps,
    HandlerImplResult, HandlerResult};
use crate::{metrics, reply_html_ephemeral, repo};
use crate::config::{BattlesFeatureToggles, MessageGroup};
use crate::domain::objects::{BattleStats, GrowthResult, User, WinRateAware};
use crate::domain::primitives::{Bet, CharCount, LanguageCode, LengthChange, LoanPayout, UserId, DisplayName, Username};
use crate::domain::primitives::chat::{ChatIdKind, ChatIdPartiality, InlineMessageId, TelegramChatId, TelegramMessageId};
use crate::errors::moot::IgnoreMoot;
use crate::errors::flat::flat;
use crate::errors::flood::{FallBackToAlert, FloodWaitAnswer, ShownIn};
use crate::errors::unreachable::is_failure;
use crate::handlers::utils::callbacks;
use crate::handlers::utils::SelfDestructionService;
use crate::handlers::utils::callbacks::{CallbackDataWithPrefix, InvalidCallbackDataBuilder, NewLayoutValue};
use crate::handlers::utils::locks::BattleLocks;
use crate::metrics::RejectionReason;
use crate::repo::{DeletionTarget, Repositories, UnshownBattleResult, UnshownBattleResults};

// let's calculate time offsets from 22.06.2024
const TIMESTAMP_MILLIS_SINCE_2024: i64 = 1719014400000;

#[derive(BotCommands, Clone)]
#[command(rename_rule = "lowercase")]
pub enum BattleCommands {
    #[command(description = "pvp")]
    Pvp(BattleArgs),
    Battle(BattleArgs),
    Attack(BattleArgs),
    Fight(BattleArgs),
}

impl BattleCommands {
    fn args(self) -> BattleArgs {
        match self {
            Self::Pvp(args) | Self::Battle(args) | Self::Attack(args) | Self::Fight(args) => args,
        }
    }
}

/// What follows a battle command: a bet, an opponent, both in either order, or nothing.
///
/// Only whether there is text besides the bet is kept: who it names is read off the message's
/// entities.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BattleArgs {
    bet: Option<Bet>,
    names_someone: bool,
}

impl FromStr for BattleArgs {
    type Err = Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let (bet, rest) = s.parse().ok()
            .map(|bet| (Some(bet), ""))
            .or_else(|| s.split_once(char::is_whitespace)
                .and_then(|(first, rest)| first.parse().ok().map(|bet| (Some(bet), rest))))
            .or_else(|| s.rsplit_once(char::is_whitespace)
                .and_then(|(rest, last)| last.parse().ok().map(|bet| (Some(bet), rest))))
            .unwrap_or((None, s));
        Ok(Self {
            bet: bet.map(Bet::new),
            names_someone: !rest.trim().is_empty(),
        })
    }
}

pub(crate) struct BattleCallbackData {
    initiator: UserId,
    bet: Bet,

    // used to prevent repeated clicks on the same button
    timestamp: NewLayoutValue<i64>,

    /// The only user who may accept; anyone may when there is none.
    opponent: Option<UserId>,
}

impl BattleCallbackData {
    fn new(initiator: UserId, bet: Bet, opponent: Option<UserId>) -> Self {
        Self {
            initiator, bet,
            timestamp: new_short_timestamp(),
            opponent,
        }
    }
}

impl Display for BattleCallbackData {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}:{}", self.initiator, self.bet, self.timestamp)?;
        self.opponent
            .map_or(Ok(()), |opponent| write!(f, ":{opponent}"))
    }
}

impl CallbackDataWithPrefix for BattleCallbackData {
    fn prefix() -> &'static str {
        "pvp"
    }
}

impl TryFrom<String> for BattleCallbackData {
    type Error = callbacks::InvalidCallbackData;

    fn try_from(data: String) -> Result<Self, Self::Error> {
        let err = InvalidCallbackDataBuilder(&data);
        let mut parts = data.split(':');
        let initiator = callbacks::parse_part(&mut parts, &err, "uid").map(UserId::new)?;
        let bet = callbacks::parse_part(&mut parts, &err, "bet").map(Bet::new)?;
        let timestamp = callbacks::parse_optional_part(&mut parts, &err)?;
        let opponent = parts.next()
            .map(|part| part.parse().map(UserId::new).map_err(|e| err.parsing_err(e)))
            .transpose()?;
        Ok(Self { initiator, bet, timestamp, opponent })
    }
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg), lang_code = tracing::field::Empty))]
pub async fn pvp_cmd_handler(
    bot: ThrottledBot,
    msg: Message,
    cmd: BattleCommands,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { repos, config, self_destruction, lang_resolver } = deps;
    let lang_code = lang_resolver.execute().await;
    metrics::CMD_PVP_COUNTER.chat.inc();

    let from = msg.from.as_ref().ok_or(anyhow!("no FROM field in the PVP command handler"))?;
    let args = cmd.args();
    let answer = match prepare_challenge(&bot, &repos, &msg, from, &args, config.pvp_default_bet).await {
        Ok((bet, opponent)) => {
            let params = BattleParams {
                repos,
                features: config.features.pvp,
                chat_id: msg.chat.id.into(),
                lang_code: lang_code.clone(),
            };
            pvp_impl_start(params, from.into(), bet, opponent).await?
        },
        Err(ChallengeError::Refused(refusal)) => refusal.answer(&lang_code),
        Err(ChallengeError::Failed(e)) => return Err(e.into()),
    };

    let group = if answer.keyboard().is_some() { MessageGroup::Application } else { MessageGroup::Notice };
    reply_html_ephemeral!(bot, msg, answer.text(), self_destruction, group, lang_code,
        reply_markup = answer.keyboard().map(ReplyMarkup::InlineKeyboard));
    Ok(())
}

/// The bet and the opponent of the challenge the command asks for.
async fn prepare_challenge(
    bot: &ThrottledBot,
    repos: &Repositories,
    msg: &Message,
    initiator: &TeloxideUser,
    args: &BattleArgs,
    default_bet: Bet,
) -> Result<(Bet, Option<UserInfo>), ChallengeError> {
    let opponent = match named_opponent(msg, args)? {
        Some(named) => Some(find_opponent(bot, repos, msg.chat.id, initiator, named).await?),
        None => None,
    };
    let bet = args.bet
        .or(opponent.is_some().then_some(default_bet))
        .ok_or(OpponentRefusal::NoBet)?;
    Ok((bet, opponent))
}

/// Why a command didn't become a challenge: a refusal the user is told about, or a failure.
#[derive(derive_more::From)]
enum ChallengeError {
    Refused(OpponentRefusal),
    Failed(anyhow::Error),
}

/// Whom a battle command names: a user picked from the list of members (a text mention), an
/// `@username`, or the author of the message it replies to — in that order.
enum NamedOpponent {
    User(TeloxideUser),
    Username(Username),
}

/// Why a command can't be turned into a challenge.
enum OpponentRefusal {
    /// Neither a bet nor an opponent.
    NoBet,
    /// Text where an opponent would be, which names nobody.
    Unnamed,
    /// A bot, a channel or an anonymous administrator.
    Invalid,
    SamePerson,
    /// Nobody of the chat the bot knows has this username now.
    Unknown(Username),
}

impl OpponentRefusal {
    fn answer(self, lang_code: &LanguageCode) -> HandlerImplResult<BattleCallbackData> {
        let (reason, key) = match &self {
            Self::NoBet => (RejectionReason::MissingArgument, "commands.pvp.errors.no_args"),
            Self::Unnamed => (RejectionReason::InvalidArgument, "commands.pvp.errors.no_args"),
            Self::Invalid => (RejectionReason::InvalidArgument, "commands.pvp.errors.invalid_opponent"),
            Self::SamePerson => (RejectionReason::SamePerson, "commands.pvp.errors.same_person"),
            Self::Unknown(_) => (RejectionReason::NotFound, "commands.pvp.errors.unknown_opponent"),
        };
        let text = match self {
            Self::Unknown(username) => t!(key, locale = lang_code, username = username),
            _ => t!(key, locale = lang_code),
        };
        metrics::CMD_PVP_REJECTED.rejected(reason);
        HandlerImplResult::OnlyText(text.into_owned())
    }
}

/// The opponent the command names, if any. A reply to the opening message of a forum topic isn't a
/// reply to anybody: Telegram sets it on every message of the topic.
fn named_opponent(msg: &Message, args: &BattleArgs) -> Result<Option<NamedOpponent>, OpponentRefusal> {
    if !args.names_someone {
        let Some(reply) = msg.reply_to_message().filter(|reply| reply.forum_topic_created().is_none()) else {
            return Ok(None)
        };
        return match (reply.sender_chat.as_ref(), reply.from.as_ref()) {
            (None, Some(user)) => Ok(Some(NamedOpponent::User(user.clone()))),
            _ => Err(OpponentRefusal::Invalid),
        }
    }
    let entities = msg.parse_entities().unwrap_or_default();
    let text_mention = entities.iter()
        .find_map(|entity| match entity.kind() {
            MessageEntityKind::TextMention { user } => Some(NamedOpponent::User(user.clone())),
            _ => None,
        });
    let mention = || entities.iter()
        .find(|entity| matches!(entity.kind(), MessageEntityKind::Mention))
        .map(|entity| Username::new(entity.text().to_owned())
            .map(NamedOpponent::Username)
            .map_err(|_| OpponentRefusal::Invalid));
    match text_mention {
        Some(named) => Ok(Some(named)),
        None => mention()
            .unwrap_or(Err(OpponentRefusal::Unnamed))
            .map(Some),
    }
}

/// The user the command names, checked to be someone who can be challenged.
///
/// The bot knows a username only from the last time it saw its holder, so Telegram is asked who the
/// member is now, and a username they have let go names nobody.
async fn find_opponent(
    bot: &ThrottledBot,
    repos: &Repositories,
    chat_id: ChatId,
    initiator: &TeloxideUser,
    named: NamedOpponent,
) -> Result<UserInfo, ChallengeError> {
    let user = match named {
        NamedOpponent::User(user) => user,
        NamedOpponent::Username(username) => {
            let chat_id_kind = ChatIdKind::ID(chat_id.into());
            let found = repos.users.find_chat_member_by_username(&chat_id_kind, &username).await?;
            let Some(member) = found else {
                return Err(OpponentRefusal::Unknown(username).into())
            };
            let member = match bot.get_chat_member(chat_id, member.uid.into()).await {
                Ok(member) => member,
                Err(RequestError::Api(e)) => {
                    tracing::warn!(error = flat!(e), "Telegram doesn't know the member found by the username");
                    return Err(OpponentRefusal::Unknown(username).into())
                },
                Err(e) => {
                    let e = anyhow::Error::new(e).context("couldn't check the member found by the username");
                    return Err(e.into())
                },
            };
            let still_holds = member.user.username.as_deref()
                .is_some_and(|current| current.eq_ignore_ascii_case(username.value()));
            if !member.is_present() || !still_holds {
                return Err(OpponentRefusal::Unknown(username).into())
            }
            member.user
        },
    };
    if user.is_bot {
        return Err(OpponentRefusal::Invalid.into())
    }
    if user.id == initiator.id {
        return Err(OpponentRefusal::SamePerson.into())
    }
    Ok(UserInfo::from(&user))
}

pub fn inline_filter(query: InlineQuery, config: AppConfig) -> bool {
    inline_bet(&query.query, config.pvp_default_bet).is_some()
}

pub fn chosen_inline_result_filter(result: ChosenInlineResult, config: AppConfig) -> bool {
    inline_bet(&result.query, config.pvp_default_bet).is_some()
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(uid = query.from.id.0, lang_code = tracing::field::Empty))]
pub async fn pvp_inline_handler(bot: ThrottledBot, query: InlineQuery, deps: HandlerDeps) -> HandlerResult {
    let HandlerDeps { lang_resolver, config, .. } = deps;
    let lang_code = lang_resolver.execute().await;
    metrics::INLINE_COUNTER.invoked();

    let bet = inline_bet(&query.query, config.pvp_default_bet)
        .ok_or(anyhow!("the inline query holds no bet"))?;
    let name = utils::get_full_name(&query.from);
    let res = build_inline_keyboard_article_result(query.from.id.into(), &lang_code, &name, bet);

    let mut answer = bot.answer_inline_query(query.id.clone(), [res])
        .is_personal(true);
    if cfg!(debug_assertions) {
        answer.cache_time.replace(1);
    }
    answer.await.ignore_moot().context("couldn't answer the inline query")?;
    Ok(())
}

pub(super) fn build_inline_keyboard_article_result(
    uid: UserId,
    lang_code: &LanguageCode,
    name: &DisplayName,
    bet: Bet,
) -> InlineQueryResult {
    tracing::debug!(uid = %uid, bet = %bet, "building an inline PvP offer");

    let texts = OfferTexts::new(lang_code, name, bet);
    let content = InputMessageContent::Text(InputMessageContentText::new(texts.text).parse_mode(ParseMode::Html));
    let btn_data = BattleCallbackData::new(uid, bet, None).to_data_string();
    InlineQueryResultArticle::new("pvp", texts.title, content)
        .reply_markup(InlineKeyboardMarkup::new([[
            InlineKeyboardButton::callback(texts.button, btn_data)
        ]]))
        .into()
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(uid = result.from.id.0, lang_code = tracing::field::Empty))]
pub async fn pvp_inline_chosen_handler(
    bot: ThrottledBot,
    result: ChosenInlineResult,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { repos, self_destruction, lang_resolver, config } = deps;
    metrics::INLINE_COUNTER.finished();

    // Telegram posts the offer out of the article, so this is the first (and only) moment the bot
    // learns which message carries it — and the only thing it knows about the chat is whatever the
    // id encodes. The text isn't handed back, so it is built again for the reading time.
    let Some(inline_message_id) = result.inline_message_id.map(InlineMessageId::new) else {
        return Ok(())
    };
    let AppConfig { features, pvp_default_bet, .. } = config;
    let lang_code = lang_resolver.execute().await;
    let chat = determine_offer_chat(features, &inline_message_id);
    let bet = inline_bet(&result.query, pvp_default_bet)
        .ok_or(anyhow!("the chosen inline result holds no bet"))?;
    let name = utils::get_full_name(&result.from);
    let texts = OfferTexts::new(&lang_code, &name, bet);

    if can_afford(&repos, features.pvp, &chat, result.from.id.into(), bet).await? {
        schedule_offer(&self_destruction, inline_message_id, chat, &texts).await;
    } else {
        refuse_offer(&bot, &self_destruction, inline_message_id, chat, &texts).await?;
    }
    Ok(())
}

pub fn callback_filter(query: CallbackQuery) -> bool {
    BattleCallbackData::check_prefix(query)
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = ?crate::handlers::cq_chat_id(&query), uid = query.from.id.0, lang_code = tracing::field::Empty))]
pub async fn pvp_callback_handler(
    bot: ThrottledBot,
    query: CallbackQuery,
    battle_locker: BattleLocks,
    deps: HandlerDeps,
) -> HandlerResult {
    let HandlerDeps { repos, config, self_destruction, lang_resolver } = deps;
    let lang_code = lang_resolver.execute().await;
    let chat_id: ChatIdPartiality = query.message.as_ref()
        .map(|msg| msg.chat().id)
        .map(TelegramChatId::from)
        .or_else(|| config.features.chats_merging
            .then_some(query.inline_message_id.as_ref())
            .flatten()
            .and_then(|msg_id| utils::try_resolve_chat_id(msg_id))
        )
        .map(ChatIdPartiality::from)
        .unwrap_or(ChatIdPartiality::from(query.chat_instance.clone()));

    let callback_data = BattleCallbackData::parse(&query)?;
    if callback_data.initiator == query.from.id {
        metrics::CMD_PVP_REJECTED.rejected(RejectionReason::SamePerson);
        return send_error_callback_answer(bot, query, "commands.pvp.errors.same_person").await;
    }
    if callback_data.opponent.is_some_and(|opponent| opponent != query.from.id) {
        metrics::CMD_PVP_REJECTED.rejected(RejectionReason::AnotherUser);
        return send_error_callback_answer(bot, query, "commands.pvp.errors.not_for_you").await;
    }
    let _battle_guard = match battle_locker.try_lock(&callback_data).await {
        Some(lock) => lock,
        None => {
            metrics::CMD_PVP_REJECTED.rejected(RejectionReason::AlreadyInProgress);
            return send_error_callback_answer(bot, query, "commands.pvp.errors.battle_already_in_progress").await
        },
    };

    let target = offer_message(&query);
    let unshown = if let Some(target) = &target {
        repos.unshown_battles.get(target).await?
    } else {
        None
    };
    let unshown_battles = repos.unshown_battles.clone();
    let shown = if let (Some(target), Some(unshown)) = (&target, unshown) {
        replay_unshown_result(&bot, &query, &unshown_battles, target, unshown).await?
    } else {
        let params = BattleParams {
            repos,
            features: config.features.pvp,
            lang_code,
            chat_id: chat_id.clone(),
        };
        let outcome = pvp_impl_attack(params, callback_data.initiator, query.from.clone().into(), callback_data.bet).await?;
        metrics::CMD_PVP_COUNTER.inline.inc();
        show_battle_outcome(&bot, &query, &unshown_battles, target.as_ref(), outcome).await?
    };
    // An outcome on the message is a record of itself, not an offer waiting to expire.
    if shown == ShownIn::Message {
        keep_offer_message(&self_destruction, &query).await;
    }
    Ok(())
}

/// What came of an answer to a battle offer.
enum BattleOutcome {
    Fought(UnshownBattleResult),
    /// The initiator no longer has the bet, so the offer is over.
    InitiatorShort(String),
    /// The acceptor doesn't have it, and the offer stays open for somebody else.
    AcceptorShort(String),
}

/// Shows the outcome on the offer's message, or in the answer to the query where Telegram doesn't
/// let the bot edit the message. A fought battle shown in the answer is remembered, so the next
/// press shows it again instead of fighting another one.
async fn show_battle_outcome(
    bot: &ThrottledBot,
    query: &CallbackQuery,
    unshown_battles: &UnshownBattleResults,
    target: Option<&DeletionTarget>,
    outcome: BattleOutcome,
) -> anyhow::Result<ShownIn> {
    let params = callbacks::get_params_for_message_edit(query).map_err(|e| anyhow!(e))?;
    let mut answer = bot.answer_callback_query(query.id.clone());
    let shown = match outcome {
        BattleOutcome::Fought(result) => {
            let shown = callbacks::edit_message_text_with_keyboard(bot, params, result.text.clone(), None)
                .await
                .fall_back_to_alert(&mut answer, &result.alert)?;
            if shown == ShownIn::Answer && let Some(target) = target {
                unshown_battles.store(target, &result).await
                    .unwrap_or_else(|e| tracing::error!(error = flat!(e), "couldn't remember a battle result that wasn't shown"));
            }
            shown
        },
        BattleOutcome::InitiatorShort(text) => callbacks::edit_message_text_with_keyboard(bot, params, text.clone(), None)
            .await
            .fall_back_to_alert(&mut answer, &text)?,
        BattleOutcome::AcceptorShort(text) => {
            answer = answer.text(text).show_alert(true);
            ShownIn::Answer
        },
    };
    answer.await.ignore_moot()?;
    Ok(shown)
}

/// Answers a press on an offer whose battle was fought but couldn't be shown: tries to show that
/// result again, and tells it in a notification while Telegram still refuses.
async fn replay_unshown_result(
    bot: &ThrottledBot,
    query: &CallbackQuery,
    unshown_battles: &UnshownBattleResults,
    target: &DeletionTarget,
    result: UnshownBattleResult,
) -> anyhow::Result<ShownIn> {
    let params = callbacks::get_params_for_message_edit(query).map_err(|e| anyhow!(e))?;
    let mut answer = bot.answer_callback_query(query.id.clone());
    let shown = callbacks::edit_message_text_with_keyboard(bot, params, result.text, None)
        .await
        .fall_back_to_notification(&mut answer, &result.alert)?;
    if shown == ShownIn::Message {
        metrics::FLOOD_WAIT_ANSWERS.record(FloodWaitAnswer::ResultShownLater);
        unshown_battles.forget(target).await
            .unwrap_or_else(|e| tracing::error!(error = flat!(e), "couldn't forget a battle result that is shown now"));
    }
    answer.await.ignore_moot()?;
    Ok(shown)
}

/// The offer's message, as its self-destruction addresses it.
fn offer_message(query: &CallbackQuery) -> Option<DeletionTarget> {
    query.message.as_ref()
        .map(|message| DeletionTarget::ChatMessage {
            chat_id: TelegramChatId::from(message.chat().id),
            message_id: TelegramMessageId::from(message.id()),
        })
        .or_else(|| query.inline_message_id.clone()
            .map(|id| DeletionTarget::InlineMessage(InlineMessageId::new(id))))
}

async fn keep_offer_message(self_destruction: &SelfDestructionService, query: &CallbackQuery) {
    match (query.message.as_ref(), query.inline_message_id.as_ref()) {
        (Some(message), _) => self_destruction.cancel_message(message.chat().id, message.id()).await,
        (None, Some(inline_message_id)) =>
            self_destruction.cancel_inline(InlineMessageId::new(inline_message_id.clone())).await,
        (None, None) => {},
    }
}

pub(crate) struct BattleParams {
    repos: Repositories,
    features: BattlesFeatureToggles,
    chat_id: ChatIdPartiality,
    lang_code: LanguageCode,
}

#[derive(Clone)]
pub(crate) struct UserInfo {
    uid: UserId,
    name: DisplayName,
}

impl From<&TeloxideUser> for UserInfo {
    fn from(value: &TeloxideUser) -> Self {
        Self {
            uid: value.id.into(),
            name: utils::get_full_name(value)
        }
    }
}

impl From<TeloxideUser> for UserInfo {
    fn from(value: TeloxideUser) -> Self {
        (&value).into()
    }
}

impl From<User> for UserInfo {
    fn from(value: User) -> Self {
        Self {
            uid: value.uid,
            name: value.name
        }
    }
}

impl UserInfo {
    /// The name as a link to the user, which notifies them.
    fn mention(&self) -> String {
        format!(r#"<a href="tg://user?id={}">{}</a>"#, self.uid, self.name.escaped())
    }
}

#[allow(clippy::from_over_into)]
impl Into<UserId> for UserInfo {
    fn into(self) -> UserId {
        self.uid
    }
}

/// The opponent's length is checked here too, when the press would check it, so that a challenge
/// they couldn't accept isn't posted.
async fn pvp_impl_start(
    p: BattleParams,
    initiator: UserInfo,
    bet: Bet,
    opponent: Option<UserInfo>,
) -> anyhow::Result<HandlerImplResult<BattleCallbackData>> {
    let chat_id_kind = p.chat_id.kind();
    let enough = p.repos.dicks.check_dick(&chat_id_kind, initiator.uid, bet).await?;
    tracing::debug!(uid = %initiator.uid, chat_id = %p.chat_id, bet = %bet, enough, "starting a PvP");

    if !enough {
        metrics::CMD_PVP_REJECTED.rejected(RejectionReason::NotEnoughInitiator);
        let text = t!("commands.pvp.errors.not_enough.initiator", locale = &p.lang_code).into_owned();
        return Ok(HandlerImplResult::OnlyText(text))
    }
    let opponent_short = match &opponent {
        Some(opponent) if p.features.check_acceptor_length => !p.repos.dicks.check_dick(&chat_id_kind, opponent.uid, bet).await?,
        _ => false,
    };
    if opponent_short {
        metrics::CMD_PVP_REJECTED.rejected(RejectionReason::NotEnoughAcceptor);
        let text = t!("commands.pvp.errors.not_enough.opponent", locale = &p.lang_code).into_owned();
        return Ok(HandlerImplResult::OnlyText(text))
    }

    let name = initiator.name.escaped();
    let text = match &opponent {
        Some(opponent) => t!("commands.pvp.results.start_targeted", locale = &p.lang_code,
            name = name, opponent = opponent.mention(), bet = bet),
        None => t!("commands.pvp.results.start", locale = &p.lang_code, name = name, bet = bet),
    }.into_owned();
    let btn_label = t!("commands.pvp.button", locale = &p.lang_code).into_owned();
    let btn_data = BattleCallbackData::new(initiator.uid, bet, opponent.map(|opponent| opponent.uid));
    Ok(HandlerImplResult::WithKeyboard { text, buttons: vec![CallbackButton::new(btn_label, btn_data)] })
}

async fn pvp_impl_attack(
    p: BattleParams,
    initiator: UserId,
    acceptor: UserInfo,
    bet: Bet,
) -> anyhow::Result<BattleOutcome> {
    let chat_id_kind = p.chat_id.kind();
    let (enough_initiator, enough_acceptor) = join!(
       p.repos.dicks.check_dick(&chat_id_kind, initiator, bet),
       p.repos.dicks.check_dick(&chat_id_kind, acceptor.uid, if p.features.check_acceptor_length { bet } else { Bet::new(0) }),
    );
    let (enough_initiator, enough_acceptor) = (enough_initiator?, enough_acceptor?);

    tracing::debug!(chat_id = %p.chat_id, initiator = %initiator, acceptor = %acceptor.uid,
        enough_initiator, enough_acceptor, bet = %bet, "executing the battle");

    let result = if enough_initiator && enough_acceptor {
        let acceptor_uid = acceptor.clone().into();
        let (winner, loser) = choose_winner(initiator, acceptor_uid);
        let (loser_res, winner_res) = p.repos.dicks.move_length(&p.chat_id, loser, winner, bet).await?;

        let battle_stats = p.repos.pvp_stats.send_battle_result(&p.chat_id.kind(), winner, loser, bet).await
            .inspect_err(|e| tracing::error!(winner = %winner, loser = %loser, error = flat!(e), "couldn't send the battle statistics"))
            .ok()
            .filter(|_| p.features.show_stats)
            .map(|BattleStats { winner: winner_stats, loser: loser_stats }| {
                let mut stats_str = t!("commands.pvp.results.stats.text", locale = &p.lang_code,
                    winner_win_rate = winner_stats.win_rate_percentage(), loser_win_rate = loser_stats.win_rate_percentage(),
                    winner_win_streak = winner_stats.win_streak_current, winner_win_streak_max = winner_stats.win_streak_max,
                ).into_owned();
                if loser_stats.prev_win_streak > 1 {
                    stats_str.push('\n');
                    stats_str.push_str(&t!("commands.pvp.results.stats.lost_win_streak", locale = &p.lang_code,
                        lost_win_streak = loser_stats.prev_win_streak));
                }
                stats_str
            })
            .map(|s| format!("\n\n{s}"))
            .unwrap_or_default();
        
        let (winner_res, withheld_part) = pay_for_loan_if_needed(&p, winner, bet).await
            .inspect_err(|e| tracing::error!(error = flat!(e), "couldn't pay for a loan from a battle award"))
            .ok().flatten()
            .filter(|(_, withheld)| *withheld > 0)
            .map(|(res, withheld)| {
                let withheld_part = format!("\n\n{}", t!("commands.pvp.results.withheld", locale = &p.lang_code, payout = withheld));
                (res, withheld_part)
            })
            .unwrap_or((winner_res, String::default()));

        let winner_info = get_user_info(&p.repos.users, winner, &acceptor).await?;
        let loser_info = get_user_info(&p.repos.users, loser, &acceptor).await?;
        let main_part = t!("commands.pvp.results.finish", locale = &p.lang_code,
            winner_name = winner_info.name.escaped(), winner_length = winner_res.new_length, loser_length = loser_res.new_length, bet = bet);
        let alert = t!("commands.pvp.results.alert", locale = &p.lang_code,
            winner_name = winner_info.name.value(), winner_length = winner_res.new_length, loser_length = loser_res.new_length, bet = bet)
            .into_owned();
        let text = if let (Some(winner_pos), Some(loser_pos)) = (winner_res.pos_in_top, loser_res.pos_in_top) {
            let winner_pos = t!("commands.pvp.results.position.winner", locale = &p.lang_code, name = winner_info.name.escaped(), pos = winner_pos);
            let loser_pos = t!("commands.pvp.results.position.loser", locale = &p.lang_code, name = loser_info.name.escaped(), pos = loser_pos);
            format!("{main_part}\n\n{winner_pos}\n{loser_pos}")
        } else {
            main_part.to_string()
        };
        BattleOutcome::Fought(UnshownBattleResult {
            text: format!("{text}{withheld_part}{battle_stats}"),
            alert,
        })
    } else if enough_acceptor {
        metrics::CMD_PVP_REJECTED.rejected(RejectionReason::NotEnoughInitiator);
        let text = t!("commands.pvp.errors.not_enough.initiator", locale = &p.lang_code).into_owned();
        BattleOutcome::InitiatorShort(text)
    } else {
        metrics::CMD_PVP_REJECTED.rejected(RejectionReason::NotEnoughAcceptor);
        let text = t!("commands.pvp.errors.not_enough.acceptor", locale = &p.lang_code).into_owned();
        BattleOutcome::AcceptorShort(text)
    };
    Ok(result)
}

fn choose_winner<T>(initiator: T, acceptor: T) -> (T, T) {
    if rand::rng().random_bool(0.5) {
        (acceptor, initiator)
    } else {
        (initiator, acceptor)
    }
}

async fn get_user_info(users: &repo::Users, user_uid: UserId, acceptor: &UserInfo) -> anyhow::Result<UserInfo> {
    let user = if user_uid == acceptor.uid {
        acceptor.clone()
    } else {
        users.get_user(user_uid).await?
            .ok_or(anyhow!("pvp participant must present in the database!"))?
            .into()
    };
    Ok(user)
}

async fn pay_for_loan_if_needed(
    p: &BattleParams,
    winner_id: UserId,
    award: Bet,
) -> anyhow::Result<Option<(GrowthResult, LoanPayout)>> {
    let chat_id_kind = p.chat_id.kind();
    let loan = match p.repos.loans.get_active_loan(winner_id, &chat_id_kind).await? {
        Some(loan) => loan,
        None => return Ok(None)
    };
    // the ratio is within [0; 1], so the payout never exceeds the award
    let payout_value: i64 = loan.payout_ratio.scale(award.value().into()).round().saturating_into();
    let payout_value = payout_value.min(loan.debt.saturating_into());
    let payout = LoanPayout::new(payout_value.saturating_into());

    p.repos.loans.pay(winner_id, &chat_id_kind, payout).await?;

    let withheld = LengthChange::signed(-i64::from(payout.value()));
    let growth_res = p.repos.dicks.grow_no_attempts_check(&chat_id_kind, winner_id, withheld).await?;
    Ok(Some((growth_res, payout)))
}

fn new_short_timestamp() -> NewLayoutValue<i64> {
    NewLayoutValue::Some(chrono::Utc::now().timestamp_millis() - TIMESTAMP_MILLIS_SINCE_2024)
}

/// The chat an inline offer was posted in, when its id encodes one.
fn determine_offer_chat(features: FeatureToggles, inline_message_id: &InlineMessageId) -> Option<ChatIdKind> {
    features.chats_merging
        .then(|| utils::try_resolve_chat_id(inline_message_id))
        .flatten()
        .map(ChatIdKind::from)
}

/// Whether the initiator's dick covers the bet. With no chat to look in, nobody can tell, so it does.
async fn can_afford(
    repos: &Repositories,
    features: BattlesFeatureToggles,
    chat: &Option<ChatIdKind>,
    uid: UserId,
    bet: Bet,
) -> anyhow::Result<bool> {
    match chat {
        Some(chat) if features.check_inline_offer => repos.dicks.check_dick(chat, uid, bet).await,
        _ => Ok(true),
    }
}

async fn schedule_offer(
    self_destruction: &SelfDestructionService,
    inline_message_id: InlineMessageId,
    chat: Option<ChatIdKind>,
    texts: &OfferTexts<'_>,
) {
    let char_count = CharCount::of(&texts.text);
    self_destruction.schedule_inline(inline_message_id, chat,
        MessageGroup::Application, char_count, texts.lang_code).await;
}

/// Turns the posted offer into a notice that the initiator is short of the bet, which also takes its
/// button away.
async fn refuse_offer(
    bot: &ThrottledBot,
    self_destruction: &SelfDestructionService,
    inline_message_id: InlineMessageId,
    chat: Option<ChatIdKind>,
    texts: &OfferTexts<'_>,
) -> anyhow::Result<()> {
    metrics::CMD_PVP_REJECTED.rejected(RejectionReason::NotEnoughInitiator);
    let text = texts.not_enough();
    let char_count = CharCount::of(&text);
    bot.edit_message_text_inline(inline_message_id.value(), text)
        .parse_mode(ParseMode::Html)
        .await
        .ignore_moot()
        .context("couldn't refuse the inline PvP offer")?;
    self_destruction.schedule_inline(inline_message_id, chat,
        MessageGroup::Notice, char_count, texts.lang_code).await;
    Ok(())
}

/// What an inline offer says: its entry in the list of results, the message posted and its button.
struct OfferTexts<'a> {
    title: Cow<'a, str>,
    text: Cow<'a, str>,
    button: Cow<'a, str>,

    lang_code: &'a LanguageCode,
}

impl<'a> OfferTexts<'a> {
    fn new(lang_code: &'a LanguageCode, name: &DisplayName, bet: Bet) -> Self {
        Self {
            title: t!("inline.results.titles.pvp", locale = lang_code, bet = bet),
            text:  t!("commands.pvp.results.start", locale = lang_code, name = name.escaped(), bet = bet),
            button: t!("commands.pvp.button", locale = lang_code),

            lang_code,
        }
    }

    /// What the offer turns into when the initiator is short of the bet. Only a refusal needs it.
    fn not_enough(&self) -> Cow<'a, str> {
        t!("commands.pvp.errors.not_enough.initiator", locale = self.lang_code)
    }
}

/// The bet an inline query names: a number, alone or after `pvp` or one of its aliases, in any case.
/// The command without a number stands for the default bet.
fn inline_bet(query: &str, default: Bet) -> Option<Bet> {
    let query = query.trim();
    let number = match query.split_once(char::is_whitespace) {
        Some((command, rest)) if is_battle_command(command) => rest.trim_start(),
        None if is_battle_command(query) => return Some(default),
        _ => query,
    };
    number.parse().ok().map(Bet::new)
}

fn is_battle_command(word: &str) -> bool {
    BattleCommands::bot_commands().iter()
        .any(|cmd| cmd.command.trim_start_matches('/').eq_ignore_ascii_case(word))
}

#[cfg(test)]
mod test {
    use teloxide::utils::command::BotCommands;
    use crate::domain::primitives::{Bet, UserId};
    use crate::handlers::utils::callbacks::CallbackDataWithPrefix;
    use serde_json::{json, Value};
    use teloxide::types::CallbackQueryId;
    use crate::errors::flood::{FloodWaitAnswer, ShownIn};
    use crate::fake_telegram::FakeApi;
    use crate::handlers::utils::callbacks::build_callback_query;
    use crate::domain::primitives::chat::InlineMessageId;
    use crate::metrics::FLOOD_WAIT_ANSWERS;
    use crate::repo::{DeletionTarget, UnshownBattleResult, UnshownBattleResults};
    use crate::repo::test::fresh_db;
    use super::{inline_bet, replay_unshown_result, show_battle_outcome, BattleArgs, BattleCallbackData, BattleCommands,
        BattleOutcome};

    const DEFAULT: Bet = Bet::new(10);

    #[test]
    fn a_bet_and_an_opponent_come_in_either_order() {
        let cases = [
            ("", None, false),
            ("100", Some(100), false),
            (" 100 ", Some(100), false),
            ("@kozalo_blog", None, true),
            ("100 @kozalo_blog", Some(100), true),
            ("@kozalo_blog 100", Some(100), true),
            ("  Leonid Kozarin   100 ", Some(100), true),
            ("100 Leonid Kozarin", Some(100), true),
            ("abc", None, true),
        ];
        for (args, bet, names_someone) in cases {
            let parsed: BattleArgs = args.parse().expect("the arguments are never refused");
            assert_eq!(parsed.bet, bet.map(Bet::new), "{args:?}");
            assert_eq!(parsed.names_someone, names_someone, "{args:?}");
        }
    }

    #[test]
    fn a_battle_command_parses_without_arguments_too() {
        let cmd = BattleCommands::parse("/pvp", "DickGrowerBot")
            .expect("a bare /pvp must parse");
        assert_eq!(cmd.args(), BattleArgs::default());

        let cmd = BattleCommands::parse("/fight@DickGrowerBot @kozalo_blog 5", "DickGrowerBot")
            .expect("an alias with both arguments must parse");
        let args = cmd.args();
        assert_eq!(args.bet, Some(Bet::new(5)));
        assert!(args.names_someone);
    }

    #[test]
    fn the_button_carries_the_opponent_when_there_is_one() {
        let open = BattleCallbackData::new(UserId::new(1), Bet::new(5), None);
        let parsed = BattleCallbackData::try_from(open.to_string())
            .expect("couldn't parse an open challenge");
        assert_eq!(parsed.opponent, None);

        let targeted = BattleCallbackData::new(UserId::new(1), Bet::new(5), Some(UserId::new(2)));
        let parsed = BattleCallbackData::try_from(targeted.to_string())
            .expect("couldn't parse a targeted challenge");
        assert_eq!(parsed.initiator, UserId::new(1));
        assert_eq!(parsed.bet, Bet::new(5));
        assert_eq!(parsed.opponent, Some(UserId::new(2)));

        let widest_uid = UserId::new(u64::from(u32::MAX) << 20);
        let widest = BattleCallbackData::new(widest_uid, Bet::new(u32::MAX), Some(widest_uid));
        let data = widest.to_data_string();
        assert!(data.len() <= 64, "Telegram takes up to 64 bytes of callback data, got {}: {data}", data.len());
    }

    #[test]
    fn an_old_button_without_the_opponent_still_parses() {
        let parsed = BattleCallbackData::try_from("1:5:12345".to_owned())
            .expect("couldn't parse a button posted before targeted challenges");
        assert_eq!(parsed.opponent, None);
    }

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
        ];
        for (query, bet) in accepted {
            assert_eq!(inline_bet(query, DEFAULT), Some(Bet::new(bet)), "{query:?}");
        }
    }

    #[test]
    fn the_command_alone_takes_the_default_bet() {
        for query in ["pvp", "Pvp ", " FIGHT"] {
            assert_eq!(inline_bet(query, DEFAULT), Some(DEFAULT), "{query:?}");
        }
    }

    #[test]
    fn anything_else_holds_no_bet() {
        let refused = ["", "pvp100", "pvp 100 200", "pvp abc", "grow 100", "grow", "-5", "abc"];
        for query in refused {
            assert_eq!(inline_bet(query, DEFAULT), None, "{query:?}");
        }
    }

    #[tokio::test]
    async fn a_result_telegram_wont_show_is_remembered_and_told_in_an_alert() {
        let api = FakeApi::start(flood_waited_edits).await;
        let unshown_battles = UnshownBattleResults::new(fresh_db().await);
        let before = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::ResultAlert);

        let outcome = BattleOutcome::Fought(battle_result());
        let shown = show_battle_outcome(&api.bot, &query(), &unshown_battles, Some(&target()), outcome)
            .await.expect("couldn't show the outcome");

        assert_eq!(shown, ShownIn::Answer);
        let remembered = unshown_battles.get(&target())
            .await.expect("couldn't read the unshown result");
        assert_eq!(remembered, Some(battle_result()));
        let answer = answer_body(&api);
        assert_eq!(answer["text"], "the winner is Alice");
        assert_eq!(answer["show_alert"], true);
        let after = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::ResultAlert);
        assert!(after > before, "the alert wasn't counted");
    }

    #[tokio::test]
    async fn a_result_on_its_message_is_not_remembered() {
        let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
        let unshown_battles = UnshownBattleResults::new(fresh_db().await);

        let outcome = BattleOutcome::Fought(battle_result());
        let shown = show_battle_outcome(&api.bot, &query(), &unshown_battles, Some(&target()), outcome)
            .await.expect("couldn't show the outcome");

        assert_eq!(shown, ShownIn::Message);
        let remembered = unshown_battles.get(&target())
            .await.expect("couldn't read the unshown result");
        assert_eq!(remembered, None);
        assert!(answer_body(&api)["text"].is_null());
    }

    #[tokio::test]
    async fn a_later_press_still_refused_tells_the_result_in_a_notification() {
        let api = FakeApi::start(flood_waited_edits).await;
        let unshown_battles = UnshownBattleResults::new(fresh_db().await);
        unshown_battles.store(&target(), &battle_result())
            .await.expect("couldn't store the result");
        let before = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::ResultNotification);

        let shown = replay_unshown_result(&api.bot, &query(), &unshown_battles, &target(), battle_result())
            .await.expect("couldn't replay the result");

        assert_eq!(shown, ShownIn::Answer);
        assert_eq!(api.methods(), ["EditMessageText", "AnswerCallbackQuery"]);
        let answer = answer_body(&api);
        assert_eq!(answer["text"], "the winner is Alice");
        assert!(answer["show_alert"].is_null(), "{answer}");
        let remembered = unshown_battles.get(&target())
            .await.expect("couldn't read the unshown result");
        assert_eq!(remembered, Some(battle_result()));
        let after = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::ResultNotification);
        assert!(after > before, "the notification wasn't counted");
    }

    #[tokio::test]
    async fn a_later_press_shows_the_result_and_forgets_it() {
        let api = FakeApi::start(|_| json!({ "ok": true, "result": true })).await;
        let unshown_battles = UnshownBattleResults::new(fresh_db().await);
        unshown_battles.store(&target(), &battle_result())
            .await.expect("couldn't store the result");
        let before = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::ResultShownLater);

        let shown = replay_unshown_result(&api.bot, &query(), &unshown_battles, &target(), battle_result())
            .await.expect("couldn't replay the result");

        assert_eq!(shown, ShownIn::Message);
        let calls = api.calls();
        let (_, edit) = &calls[0];
        assert_eq!(edit["text"], "<b>Alice</b> won");
        assert!(answer_body(&api)["text"].is_null());
        let remembered = unshown_battles.get(&target())
            .await.expect("couldn't read the unshown result");
        assert_eq!(remembered, None);
        let after = FLOOD_WAIT_ANSWERS.count(FloodWaitAnswer::ResultShownLater);
        assert!(after > before, "the late result wasn't counted");
    }

    const INLINE_MESSAGE_ID: &str = "BAAAAAAAAAAAAAAAAAAAAAAAAAA";

    fn flood_waited_edits(method: &str) -> Value {
        match method {
            "EditMessageText" => json!({
                "ok": false,
                "error_code": 429,
                "description": "Too Many Requests: retry after 23",
                "parameters": { "retry_after": 23 }
            }),
            _ => json!({ "ok": true, "result": true }),
        }
    }

    fn query() -> teloxide::types::CallbackQuery {
        let mut query = build_callback_query("pvp:1:10".to_owned());
        query.id = CallbackQueryId("7".to_owned());
        query.inline_message_id = Some(INLINE_MESSAGE_ID.to_owned());
        query
    }

    fn target() -> DeletionTarget {
        DeletionTarget::InlineMessage(InlineMessageId::new(INLINE_MESSAGE_ID.to_owned()))
    }

    fn battle_result() -> UnshownBattleResult {
        UnshownBattleResult {
            text: "<b>Alice</b> won".to_owned(),
            alert: "the winner is Alice".to_owned(),
        }
    }

    fn answer_body(api: &FakeApi) -> Value {
        api.calls().into_iter()
            .find(|(path, _)| path.ends_with("AnswerCallbackQuery"))
            .map(|(_, body)| body)
            .expect("the query wasn't answered")
    }
}
