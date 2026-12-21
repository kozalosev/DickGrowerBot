use std::borrow::Cow;
use anyhow::{anyhow, Context};
use autometrics::autometrics;
use rust_i18n::t;
use teloxide::payloads::{AnswerInlineQuerySetters, EditMessageTextInlineSetters};
use teloxide::requests::Requester;
use teloxide::types::{ChosenInlineResult, InlineKeyboardButton, InlineKeyboardMarkup, InlineQuery, InlineQueryResult,
    InlineQueryResultArticle, InlineQueryResultsButton, InlineQueryResultsButtonKind, InputMessageContent,
    InputMessageContentText, ParseMode};
use teloxide::types::User as TeloxideUser;
use teloxide::utils::command::BotCommands as _;
use teloxide::utils::html;
use crate::metrics;
use crate::config::{AppConfig, BattlesFeatureToggles, FeatureToggles, MessageGroup, ThrottledBot};
use crate::domain::primitives::{Bet, CharCount, DisplayName, LanguageCode, UserId, Username};
use crate::domain::primitives::chat::{ChatIdKind, InlineMessageId};
use crate::errors::moot::IgnoreMoot;
use crate::errors::unreachable::is_failure;
use crate::handlers::{utils, HandlerDeps, HandlerResult};
use crate::handlers::utils::SelfDestructionService;
use crate::handlers::utils::callbacks::CallbackDataWithPrefix;
use crate::metrics::RejectionReason;
use crate::repo::Repositories;
use super::command::BattleCommands;
use super::shared::BattleCallbackData;

/// How the `/start` parameter of the button shown instead of a refused inline offer begins. The
/// reason of the refusal follows it.
const INLINE_REFUSAL_START_PREFIX: &str = "pvp-rejected-";

pub fn inline_filter(query: InlineQuery, config: AppConfig) -> bool {
    inline_offer(&query.query, config.pvp_default_bet).is_some()
}

pub fn chosen_inline_result_filter(result: ChosenInlineResult, config: AppConfig) -> bool {
    inline_offer(&result.query, config.pvp_default_bet).is_some()
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(uid = query.from.id.0, lang_code = tracing::field::Empty))]
pub async fn pvp_inline_handler(bot: ThrottledBot, query: InlineQuery, deps: HandlerDeps) -> HandlerResult {
    let HandlerDeps { repos, lang_resolver, config, .. } = deps;
    let lang_code = lang_resolver.execute().await;
    metrics::INLINE_COUNTER.invoked();

    let offer = inline_offer(&query.query, config.pvp_default_bet)
        .ok_or(anyhow!("the inline query holds no bet"))?;
    let answer = match find_inline_opponent(&repos, &query.from, offer.opponent, None).await {
        Ok(opponent) => {
            let name = utils::get_full_name(&query.from);
            let res = build_inline_keyboard_article_result(query.from.id.into(), &lang_code, &name, offer.bet, opponent.as_ref());
            bot.answer_inline_query(query.id.clone(), [res])
        },
        Err(InlineOfferError::Refused(refusal)) => bot.answer_inline_query(query.id.clone(), [])
            .button(refusal.button(&lang_code)),
        Err(InlineOfferError::Failed(e)) => return Err(e.into()),
    };
    let mut answer = answer.is_personal(true);
    if cfg!(debug_assertions) {
        answer.cache_time.replace(1);
    }
    answer.await.ignore_moot().context("couldn't answer the inline query")?;
    Ok(())
}

pub fn build_inline_keyboard_article_result(
    uid: UserId,
    lang_code: &LanguageCode,
    name: &DisplayName,
    bet: Bet,
    opponent: Option<&InlineOpponent>,
) -> InlineQueryResult {
    tracing::debug!(uid = %uid, bet = %bet, "building an inline PvP offer");

    let texts = OfferTexts::new(lang_code, name, bet, opponent.map(|o| &o.username));
    let content = InputMessageContent::Text(InputMessageContentText::new(texts.text).parse_mode(ParseMode::Html));
    let btn_data = BattleCallbackData::new(uid, bet, opponent.map(|p| p.uid)).to_data_string();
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
    let offer = inline_offer(&result.query, pvp_default_bet)
        .ok_or(anyhow!("the chosen inline result holds no bet"))?;
    let (opponent, refusal) = check_posted_offer(&repos, features.pvp, &chat, &result.from, &offer).await?;
    let name = utils::get_full_name(&result.from);
    let texts = OfferTexts::new(&lang_code, &name, offer.bet, opponent.as_ref().map(|o| &o.username));

    match refusal {
        None => schedule_offer(&self_destruction, inline_message_id, chat, &texts).await,
        Some(refusal) => refuse_offer(&bot, &self_destruction, inline_message_id, chat, &texts, refusal).await?,
    }
    Ok(())
}

/// Why the inline offer was refused, in answer to the `/start` its button sends. That is when the
/// refusal counts: the queries before it come one per keystroke. `None` for any other parameter.
pub fn inline_refusal_explanation(start_parameter: &str, lang_code: &LanguageCode) -> Option<String> {
    let reason = start_parameter.strip_prefix(INLINE_REFUSAL_START_PREFIX)?;
    let (reason, key) = InlineRefusal::REASONS.into_iter()
        .find(|(known, _)| <&str>::from(*known) == reason)?;
    metrics::CMD_PVP_REJECTED.rejected(reason);
    Some(t!(key, locale = lang_code).into_owned())
}

/// The chat an inline offer was posted in, when its id encodes one.
fn determine_offer_chat(features: FeatureToggles, inline_message_id: &InlineMessageId) -> Option<ChatIdKind> {
    features.chats_merging
        .then(|| utils::try_resolve_chat_id(inline_message_id))
        .flatten()
        .map(ChatIdKind::from)
}

/// Whom the posted offer is for, and why it can't stand, if it can't. The message is posted already:
/// in a chat the bot can tell, the opponent must have played there; elsewhere a username that changed
/// hands since the query only costs the opponent's check.
async fn check_posted_offer(
    repos: &Repositories,
    features: BattlesFeatureToggles,
    chat: &Option<ChatIdKind>,
    initiator: &TeloxideUser,
    offer: &InlineOffer<'_>,
) -> anyhow::Result<(Option<InlineOpponent>, Option<PostedOfferRefusal>)> {
    use InlineOfferError::*;
    let members_of = chat.as_ref().filter(|_| features.check_inline_offer);
    let opponent = match find_inline_opponent(repos, initiator, offer.opponent, members_of).await {
        Ok(opponent) => opponent,
        Err(Refused(InlineRefusal::Unknown(username))) if members_of.is_some() =>
            return Ok((None, Some(PostedOfferRefusal::OpponentAbsent(username)))),
        Err(Refused(_)) => None,
        Err(Failed(e)) => return Err(e),
    };
    let opponent_uid = opponent.as_ref().map(|opponent| opponent.uid);
    let refusal = short_of_bet(repos, features, chat, initiator.id.into(), opponent_uid, offer.bet).await?;
    Ok((opponent, refusal))
}

/// Who of the two is short of the bet: the initiator, or the opponent when
/// `PVP_CHECK_ACCEPTOR_LENGTH` is on. With no chat to look in, nobody can tell, so nobody is.
async fn short_of_bet(
    repos: &Repositories,
    features: BattlesFeatureToggles,
    chat: &Option<ChatIdKind>,
    initiator: UserId,
    opponent: Option<UserId>,
    bet: Bet,
) -> anyhow::Result<Option<PostedOfferRefusal>> {
    let Some(chat) = chat.as_ref().filter(|_| features.check_inline_offer) else {
        return Ok(None)
    };
    if !repos.dicks.check_dick(chat, initiator, bet).await? {
        return Ok(Some(PostedOfferRefusal::InitiatorShort))
    }
    let opponent_short = match opponent {
        Some(opponent) if features.check_acceptor_length => !repos.dicks.check_dick(chat, opponent, bet).await?,
        _ => false,
    };
    Ok(opponent_short.then_some(PostedOfferRefusal::OpponentShort))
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

/// Turns the posted offer into a notice of why it can't stand, which also takes its button away.
async fn refuse_offer(
    bot: &ThrottledBot,
    self_destruction: &SelfDestructionService,
    inline_message_id: InlineMessageId,
    chat: Option<ChatIdKind>,
    texts: &OfferTexts<'_>,
    refusal: PostedOfferRefusal,
) -> anyhow::Result<()> {
    metrics::CMD_PVP_REJECTED.rejected(refusal.reason());
    let text = texts.refusal(&refusal);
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
    fn new(lang_code: &'a LanguageCode, name: &DisplayName, bet: Bet, opponent: Option<&Username>) -> Self {
        let name = name.escaped();
        let (title, text) = match opponent {
            Some(opponent) => (
                t!("inline.results.titles.pvp_targeted", locale = lang_code, username = opponent, bet = bet),
                t!("commands.pvp.results.start_targeted", locale = lang_code, name = name, opponent = opponent,
                    bet = bet),
            ),
            None => (
                t!("inline.results.titles.pvp", locale = lang_code, bet = bet),
                t!("commands.pvp.results.start", locale = lang_code, name = name, bet = bet),
            ),
        };
        Self {
            title,
            text,
            button: t!("commands.pvp.button", locale = lang_code),

            lang_code,
        }
    }

    /// What the offer turns into when it can't stand. Only a refusal needs it.
    fn refusal(&self, refusal: &PostedOfferRefusal) -> Cow<'a, str> {
        use PostedOfferRefusal::*;
        match refusal {
            InitiatorShort => t!("commands.pvp.errors.not_enough.initiator", locale = self.lang_code),
            OpponentShort => t!("commands.pvp.errors.not_enough.opponent", locale = self.lang_code),
            OpponentAbsent(username) => t!("commands.pvp.errors.unknown_opponent",
                locale = self.lang_code, username = html::escape(username)),
        }
    }
}

/// Why a posted inline offer can't stand.
enum PostedOfferRefusal {
    InitiatorShort,
    OpponentShort,
    /// The opponent hasn't played in the chat the offer was posted to; the username as typed.
    OpponentAbsent(String),
}

impl PostedOfferRefusal {
    fn reason(&self) -> RejectionReason {
        match self {
            Self::InitiatorShort => RejectionReason::NotEnoughInitiator,
            Self::OpponentShort => RejectionReason::NotEnoughAcceptor,
            Self::OpponentAbsent(_) => RejectionReason::NotFound,
        }
    }
}

/// What an inline query asks for: a bet, and the one player it is for after an `@`.
#[derive(Debug, PartialEq)]
struct InlineOffer<'a> {
    bet: Bet,
    /// The word as typed, `@` included.
    opponent: Option<&'a str>,
}

/// The player an inline offer is for.
pub struct InlineOpponent {
    uid: UserId,
    username: Username,
}

/// Why an inline query didn't become an offer: a refusal shown above the empty results, or a failure.
#[derive(derive_more::From)]
enum InlineOfferError {
    Refused(InlineRefusal),
    Failed(anyhow::Error),
}

/// Why an inline query can't become an offer for the player it names.
enum InlineRefusal {
    /// No player the bot knows has this username, or it isn't one.
    Unknown(String),
    SamePerson,
}

impl InlineRefusal {
    /// The reasons a refusal may carry to `/start`, and what `/start` explains for each.
    const REASONS: [(RejectionReason, &str); 2] = [
        (RejectionReason::NotFound, "commands.pvp.inline_refusals.not_found"),
        (RejectionReason::SamePerson, "commands.pvp.inline_refusals.same_person"),
    ];

    fn reason(&self) -> RejectionReason {
        match self {
            Self::Unknown(_) => RejectionReason::NotFound,
            Self::SamePerson => RejectionReason::SamePerson,
        }
    }

    /// An inline answer can't hold a text, so the refusal is the label of the button above the results,
    /// which opens the bot with an explanation.
    fn button(&self, lang_code: &LanguageCode) -> InlineQueryResultsButton {
        let text = match self {
            Self::Unknown(username) => t!("commands.pvp.errors.unknown_player", locale = lang_code, username = username),
            Self::SamePerson => t!("commands.pvp.errors.same_person", locale = lang_code),
        };
        InlineQueryResultsButton {
            text: text.into_owned(),
            kind: InlineQueryResultsButtonKind::StartParameter(format!("{INLINE_REFUSAL_START_PREFIX}{}", self.reason())),
        }
    }
}

/// The player an inline offer names, if any: among the members of `members_of`, or among all the
/// players without it. With no chat to ask Telegram in, the username is only what the bot saw last on
/// whoever has it in `Users`.
async fn find_inline_opponent(
    repos: &Repositories,
    initiator: &TeloxideUser,
    named: Option<&str>,
    members_of: Option<&ChatIdKind>,
) -> Result<Option<InlineOpponent>, InlineOfferError> {
    let Some(named) = named else {
        return Ok(None)
    };
    let found = match Username::new(named.to_owned()) {
        Ok(username) => match members_of {
            Some(chat) => repos.users.find_chat_member_by_username(chat, &username).await?,
            None => repos.users.find_player_by_username(&username).await?,
        }.map(|player| (player, username)),
        Err(_) => None,
    };
    let Some((player, username)) = found else {
        return Err(InlineRefusal::Unknown(named.to_owned()).into())
    };
    if player.uid == UserId::from(initiator.id) {
        return Err(InlineRefusal::SamePerson.into())
    }
    Ok(Some(InlineOpponent { uid: player.uid, username }))
}

/// The offer an inline query asks for: a number, alone or after `pvp` or one of its aliases, in any
/// case, and an `@username` anywhere among them. The command or the username without a number
/// stands for the default bet.
fn inline_offer(query: &str, default: Bet) -> Option<InlineOffer<'_>> {
    let (mentions, words): (Vec<&str>, Vec<&str>) = query.split_whitespace()
        .partition(|word| word.starts_with('@'));
    let opponent = match mentions.as_slice() {
        [] => None,
        [mention] => Some(*mention),
        _ => return None,
    };
    let number = match words.as_slice() {
        [] if opponent.is_some() => None,
        [command] if is_battle_command(command) => None,
        [command, number] if is_battle_command(command) => Some(number),
        [number] => Some(number),
        _ => return None,
    };
    let bet = match number {
        Some(number) => number.parse().ok().map(Bet::new)?,
        None => default,
    };
    Some(InlineOffer { bet, opponent })
}

fn is_battle_command(word: &str) -> bool {
    BattleCommands::bot_commands().iter()
        .any(|cmd| cmd.command.trim_start_matches('/').eq_ignore_ascii_case(word))
}

#[cfg(test)]
mod tests {
    use teloxide::types::InlineQueryResultsButtonKind;
    use crate::domain::primitives::{Bet, LanguageCode, StartParameter};
    use super::{inline_offer, inline_refusal_explanation, InlineOffer, InlineRefusal};

    const DEFAULT: Bet = Bet::new(10);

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
            ("pvp @some_player", DEFAULT.value()),
            ("@some_player", DEFAULT.value()),
        ];
        for (query, bet) in accepted {
            let offer = inline_offer(query, DEFAULT);
            let expected = InlineOffer { bet: Bet::new(bet), opponent: Some("@some_player") };
            assert_eq!(offer, Some(expected), "{query:?}");
        }
    }

    #[test]
    fn an_opponent_is_kept_as_typed() {
        let offer = inline_offer("pvp 10 @ko", DEFAULT);
        assert_eq!(offer, Some(InlineOffer { bet: Bet::new(10), opponent: Some("@ko") }));
    }

    #[test]
    fn a_refusal_button_leads_back_to_its_reason() {
        let lang_code = LanguageCode::new("en".to_owned());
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
        let refused = ["", "pvp100", "pvp 100 200", "pvp abc", "grow 100", "grow", "-5", "abc",
            "pvp 100 @some_player @other", "grow @some_player", "abc @some_player"];
        for query in refused {
            assert_eq!(inline_offer(query, DEFAULT), None, "{query:?}");
        }
    }
}
