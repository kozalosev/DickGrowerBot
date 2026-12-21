use std::convert::Infallible;
use std::str::FromStr;
use anyhow::anyhow;
use autometrics::autometrics;
use rust_i18n::t;
use teloxide::macros::BotCommands;
use teloxide::requests::Requester;
use teloxide::RequestError;
use teloxide::types::{ChatId, Message, MessageEntityKind, ReplyMarkup};
use teloxide::types::User as TeloxideUser;
use crate::{metrics, reply_html_ephemeral};
use crate::config::{MessageGroup, ThrottledBot};
use crate::domain::primitives::{Bet, LanguageCode, Username};
use crate::domain::primitives::chat::ChatIdKind;
use crate::errors::flat::flat;
use crate::errors::unreachable::is_failure;
use crate::handlers::{reply_html, CallbackButton, HandlerDeps, HandlerImplResult, HandlerResult};
use crate::metrics::RejectionReason;
use crate::repo::Repositories;
use super::battle::BattleParams;
use super::shared::{BattleCallbackData, UserInfo};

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

#[cfg(test)]
mod tests {
    use teloxide::utils::command::BotCommands;
    use crate::domain::primitives::Bet;
    use super::{BattleArgs, BattleCommands};

    #[test]
    fn a_bet_and_an_opponent_come_in_either_order() {
        let cases = [
            ("", None, false),
            ("100", Some(100), false),
            (" 100 ", Some(100), false),
            ("@some_player", None, true),
            ("100 @some_player", Some(100), true),
            ("@some_player 100", Some(100), true),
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

        let cmd = BattleCommands::parse("/fight@DickGrowerBot @some_player 5", "DickGrowerBot")
            .expect("an alias with both arguments must parse");
        let args = cmd.args();
        assert_eq!(args.bet, Some(Bet::new(5)));
        assert!(args.names_someone);
    }
}
