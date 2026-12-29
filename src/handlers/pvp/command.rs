#[cfg(test)]
#[path = "tests/command.rs"]
mod tests;

use std::convert::Infallible;
use std::num::IntErrorKind;
use std::str::FromStr;
use anyhow::anyhow;
use rust_i18n::t;
use teloxide::macros::BotCommands;
use teloxide::requests::Requester;
use teloxide::RequestError;
use teloxide::types::{ChatId, Message, MessageEntityKind, ReplyMarkup};
use teloxide::types::User as TeloxideUser;
use crate::{metrics, reply_html_ephemeral};
use crate::config::{MessageGroup, ThrottledBot};
use crate::domain::primitives::{Bet, LanguageCode, Percentage, Username};
use crate::domain::primitives::chat::ChatIdKind;
use crate::errors::flat::flat;
use crate::errors::unreachable::is_failure;
use crate::handlers::{reply_html, CallbackButton, HandlerDeps, HandlerImplResult, HandlerResult};
use crate::metrics::RejectionReason;
use crate::repo::Repositories;
use crate::instrumentation::{autometrics, span};
use super::battle::BattleParams;
use super::shared::{is_centimeters, with_ascii_digits, without_centimeters, BattleCallbackData, Digits, UserInfo};

/// Chinese keyboards type a full-width sign, Persian and Arabic ones a sign of their own.
const PERCENT_SIGNS: [&str; 3] = ["%", "％", "\u{066a}"];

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
    stake: Option<Result<Stake, StakeOutOfRange>>,
    has_other_text: bool,
}

/// How much the initiator puts at stake: a length, or a share of their own one.
#[derive(Copy, Clone, Debug, PartialEq)]
enum Stake {
    Length(Bet),
    Share(Percentage),
}

/// An integer that no stake can be.
#[derive(Copy, Clone, Debug, PartialEq)]
enum StakeOutOfRange {
    /// Negative or above [`Bet::MAX`].
    Length,
    /// Negative or above 100%.
    Share,
}

impl FromStr for BattleArgs {
    type Err = Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let words: Vec<&str> = s.split_whitespace().collect();
        let (stake, rest) = leading_stake(&words)
            .or_else(|| trailing_stake(&words))
            .map(|(stake, rest)| (Some(stake), rest))
            .unwrap_or((None, &words));
        Ok(Self {
            stake,
            has_other_text: !rest.is_empty(),
        })
    }
}

#[autometrics(error_if = is_failure)]
#[span(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg), lang_code = tracing::field::Empty))]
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
    args.stake.and_then(|_| msg.text().and_then(Digits::of))
        .inspect(|digits| metrics::PVP_TYPED_BETS.record(*digits));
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
    let stake = args.stake
        .transpose()
        .map_err(OpponentRefusal::from)?;
    let opponent = match named_opponent(msg, args)? {
        Some(named) => Some(find_opponent(bot, repos, msg.chat.id, initiator, named).await?),
        None => None,
    };
    let stake = stake
        .or(opponent.is_some().then_some(Stake::Length(default_bet)))
        .ok_or(OpponentRefusal::NoBet)?;
    let bet = match stake {
        Stake::Length(bet) => bet,
        Stake::Share(share) => {
            let length = repos.dicks.fetch_length(initiator.id.into(), &ChatIdKind::ID(msg.chat.id.into())).await?;
            Bet::share_of(length, share)
        },
    };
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
#[cfg_attr(test, derive(Debug, PartialEq))]
enum OpponentRefusal {
    /// Neither a bet nor an opponent.
    NoBet,
    /// A number that can't be a bet.
    BetOutOfRange,
    /// A percentage that can't be a share.
    ShareOutOfRange,
    /// Text where an opponent would be, which names nobody.
    Unnamed,
    /// A bot, a channel or an anonymous administrator.
    Invalid,
    SamePerson,
    /// Nobody of the chat the bot knows has this username now.
    Unknown(Username),
}

impl From<StakeOutOfRange> for OpponentRefusal {
    fn from(value: StakeOutOfRange) -> Self {
        match value {
            StakeOutOfRange::Length => Self::BetOutOfRange,
            StakeOutOfRange::Share => Self::ShareOutOfRange,
        }
    }
}

impl OpponentRefusal {
    fn answer(self, lang_code: &LanguageCode) -> HandlerImplResult<BattleCallbackData> {
        let (reason, key) = match &self {
            Self::NoBet => (RejectionReason::MissingArgument, "commands.pvp.errors.no_args"),
            Self::BetOutOfRange => (RejectionReason::InvalidArgument, "commands.pvp.errors.bet_out_of_range"),
            Self::ShareOutOfRange => (RejectionReason::InvalidArgument, "commands.pvp.errors.share_out_of_range"),
            Self::Unnamed => (RejectionReason::InvalidArgument, "commands.pvp.errors.no_args"),
            Self::Invalid => (RejectionReason::InvalidArgument, "commands.pvp.errors.invalid_opponent"),
            Self::SamePerson => (RejectionReason::SamePerson, "commands.pvp.errors.same_person"),
            Self::Unknown(_) => (RejectionReason::NotFound, "commands.pvp.errors.unknown_opponent"),
        };
        let text = match self {
            Self::Unknown(username) => t!(key, locale = lang_code, username = username),
            Self::BetOutOfRange => t!(key, locale = lang_code, max = Bet::MAX),
            _ => t!(key, locale = lang_code),
        };
        metrics::CMD_PVP_REJECTED.rejected(reason);
        HandlerImplResult::OnlyText(text.into_owned())
    }
}

/// The opponent the command names, if any. A reply to the opening message of a forum topic isn't a
/// reply to anybody: Telegram sets it on every message of the topic.
fn named_opponent(msg: &Message, args: &BattleArgs) -> Result<Option<NamedOpponent>, OpponentRefusal> {
    if !args.has_other_text {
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

/// The stake the words begin with and the words after it. Its unit may be a word of its own.
fn leading_stake<'a, 'w>(words: &'a [&'w str]) -> Option<(Result<Stake, StakeOutOfRange>, &'a [&'w str])> {
    match words {
        [number, unit, rest @ ..] if is_unit(unit) => parse_stake(&format!("{number}{unit}")).map(|stake| (stake, rest)),
        [stake, rest @ ..] => parse_stake(stake).map(|stake| (stake, rest)),
        [] => None,
    }
}

/// The same for the stake the words end with.
fn trailing_stake<'a, 'w>(words: &'a [&'w str]) -> Option<(Result<Stake, StakeOutOfRange>, &'a [&'w str])> {
    match words {
        [rest @ .., number, unit] if is_unit(unit) => parse_stake(&format!("{number}{unit}")).map(|stake| (stake, rest)),
        [rest @ .., stake] => parse_stake(stake).map(|stake| (stake, rest)),
        [] => None,
    }
}

fn is_unit(word: &str) -> bool {
    is_centimeters(word) || PERCENT_SIGNS.contains(&word)
}

/// A stake, an integer out of its range, or `None` for a word that is no integer, with a unit or
/// without.
fn parse_stake(word: &str) -> Option<Result<Stake, StakeOutOfRange>> {
    match PERCENT_SIGNS.iter().find_map(|sign| word.strip_suffix(sign)) {
        Some(number) => parse_integer(number, StakeOutOfRange::Share, |number| i32::try_from(number).ok()
            .and_then(|number| Percentage::new(number).ok())
            .map(Stake::Share)),
        None => parse_integer(&without_centimeters(word), StakeOutOfRange::Length, |number| u32::try_from(number).ok()
            .map(Bet::new)
            .map(Stake::Length)),
    }
}

fn parse_integer(
    word: &str,
    out_of_range: StakeOutOfRange,
    to_stake: impl FnOnce(i128) -> Option<Stake>,
) -> Option<Result<Stake, StakeOutOfRange>> {
    match with_ascii_digits(word).parse() {
        Ok(number) => Some(to_stake(number).ok_or(out_of_range)),
        Err(e) if matches!(e.kind(), IntErrorKind::PosOverflow | IntErrorKind::NegOverflow) => Some(Err(out_of_range)),
        Err(_) => None,
    }
}
