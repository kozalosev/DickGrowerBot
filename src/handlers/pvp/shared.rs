#[cfg(test)]
#[path = "tests/shared.rs"]
mod tests;

use std::fmt::{Display, Formatter};
use rust_i18n::t;
use teloxide::types::{InlineKeyboardButtonKind, Message, User as TeloxideUser};
use crate::domain::objects::User;
use crate::domain::primitives::{Bet, DisplayName, LanguageCode, UserId};
use crate::handlers::{utils, CallbackButton};
use crate::handlers::utils::callbacks;
use crate::handlers::utils::callbacks::{CallbackDataWithPrefix, InvalidCallbackDataBuilder, NewLayoutValue};
use super::locks::OfferKey;

// let's calculate time offsets from 22.06.2024
const TIMESTAMP_MILLIS_SINCE_2024: i64 = 1719014400000;
/// The Persian, the Eastern Arabic and the full-width zero; the other digits follow each in order.
const OTHER_ZEROS: [char; 3] = ['\u{06f0}', '\u{0660}', '\u{ff10}'];
/// How players write the unit of a bet in the bot's languages, in lower case.
const CENTIMETERS: [&str; 8] = [
    "cm", "см",
    "سانتی\u{200c}متر", "سانتیمتر", "سانت",
    "厘米", "公分", "釐米",
];

/// The last part of the data on the button that calls the offer off.
const REFUSAL_MARK: &str = "x";

#[derive(Clone)]
pub struct BattleCallbackData {
    pub(super) initiator: UserId,
    pub(super) bet: Bet,

    // used to prevent repeated clicks on the same button
    timestamp: NewLayoutValue<i64>,

    /// The only user who may accept; anyone may when there is none.
    pub(super) opponent: Option<UserId>,
    pub(super) action: BattleAction,
}

/// What a press on the button does to the offer.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum BattleAction {
    Accept,
    Refuse,
}

/// One of the two players of an offer. The `Display` strings are the values of the `side` label of
/// `pvp_offers_called_off_total`.
#[derive(Copy, Clone, Debug, PartialEq, strum_macros::Display, strum_macros::EnumIter)]
#[strum(serialize_all = "snake_case")]
pub enum OfferSide {
    Initiator,
    Opponent,
}

impl BattleCallbackData {
    pub(super) fn new(initiator: UserId, bet: Bet, opponent: Option<UserId>) -> Self {
        Self {
            initiator, bet,
            timestamp: new_short_timestamp(),
            opponent,
            action: BattleAction::Accept,
        }
    }

    /// The button that calls the same offer off.
    pub(super) fn refusal(&self) -> Self {
        Self {
            initiator: self.initiator,
            bet: self.bet,
            timestamp: self.timestamp.clone(),
            opponent: self.opponent,
            action: BattleAction::Refuse,
        }
    }

    /// The same for both buttons of the offer. They take one lock by it, so an offer can't be accepted
    /// and refused at once.
    pub(super) fn offer_key(&self) -> OfferKey {
        OfferKey {
            initiator: self.initiator,
            bet: self.bet,
            timestamp: self.timestamp.clone(),
        }
    }
}

impl Display for BattleCallbackData {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.offer_key())?;
        match (self.opponent, self.action) {
            (None, BattleAction::Accept) => Ok(()),
            (Some(opponent), BattleAction::Accept) => write!(f, ":{opponent}"),
            (None, BattleAction::Refuse) => write!(f, "::{REFUSAL_MARK}"),
            (Some(opponent), BattleAction::Refuse) => write!(f, ":{opponent}:{REFUSAL_MARK}"),
        }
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
            .filter(|part| !part.is_empty())
            .map(|part| part.parse().map(UserId::new).map_err(|e| err.parsing_err(e)))
            .transpose()?;
        let action = match parts.next() {
            None => BattleAction::Accept,
            Some(REFUSAL_MARK) => BattleAction::Refuse,
            Some(_) => return Err(err.split_err()),
        };
        Ok(Self { initiator, bet, timestamp, opponent, action })
    }
}

/// The digits a player types a bet in. The `Display` strings are the values of the `digits` label of
/// `pvp_typed_bets_total`.
#[derive(Copy, Clone, Debug, PartialEq, strum_macros::Display, strum_macros::EnumIter)]
#[strum(serialize_all = "snake_case")]
pub enum Digits {
    Ascii,
    Persian,
    /// The digits of the Arabic script, not 0-9.
    EasternArabic,
    /// 0-9 as wide as a hieroglyph, from Chinese keyboards.
    FullWidth,
}

impl Digits {
    /// The digits of the first number in the text, usernames aside.
    pub(super) fn of(text: &str) -> Option<Self> {
        text.split_whitespace()
            .filter(|word| !word.starts_with('@'))
            .flat_map(str::chars)
            .find_map(|c| match c {
                '0'..='9' => Some(Self::Ascii),
                '\u{06f0}'..='\u{06f9}' => Some(Self::Persian),
                '\u{0660}'..='\u{0669}' => Some(Self::EasternArabic),
                '\u{ff10}'..='\u{ff19}' => Some(Self::FullWidth),
                _ => None,
            })
    }
}

/// The buttons under an offer: to accept it and to call it off.
pub(super) fn offer_buttons(
    initiator: UserId,
    bet: Bet,
    opponent: Option<UserId>,
    lang_code: &LanguageCode,
) -> [CallbackButton<BattleCallbackData>; 2] {
    let accept = BattleCallbackData::new(initiator, bet, opponent);
    let refuse = accept.refusal();
    [
        CallbackButton::new(t!("commands.pvp.button", locale = lang_code).into_owned(), accept),
        CallbackButton::new(t!("commands.pvp.refuse_button", locale = lang_code).into_owned(), refuse),
    ]
}

/// Who offered the battle on this message, read off its button; `None` if it carries no offer.
pub fn offer_initiator(message: &Message) -> Option<UserId> {
    message.reply_markup()?
        .inline_keyboard.iter()
        .flatten()
        .find_map(|button| match &button.kind {
            InlineKeyboardButtonKind::CallbackData(data) => BattleCallbackData::from_data_string(data).ok(),
            _ => None,
        })
        .map(|offer| offer.initiator)
}

#[derive(Clone)]
pub struct UserInfo {
    pub(super) uid: UserId,
    pub(super) name: DisplayName,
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
    pub(super) fn mention(&self) -> String {
        format!(r#"<a href="tg://user?id={}">{}</a>"#, self.uid, self.name.escaped())
    }
}

#[allow(clippy::from_over_into)]
impl Into<UserId> for UserInfo {
    fn into(self) -> UserId {
        self.uid
    }
}

fn new_short_timestamp() -> NewLayoutValue<i64> {
    NewLayoutValue::Some(chrono::Utc::now().timestamp_millis() - TIMESTAMP_MILLIS_SINCE_2024)
}

/// Persian, Arabic and Chinese keyboards may type digits of their own, which `parse` doesn't take.
pub(super) fn with_ascii_digits(word: &str) -> String {
    word.chars()
        .map(|c| OTHER_ZEROS.iter()
            .filter_map(|zero| u32::from(c).checked_sub(u32::from(*zero)))
            .find_map(|digit| char::from_digit(digit, 10))
            .unwrap_or(c))
        .collect()
}

pub(super) fn is_centimeters(word: &str) -> bool {
    CENTIMETERS.contains(&word.to_lowercase().as_str())
}

/// The number of a bet written together with its unit: `10cm` is `10`.
pub(super) fn without_centimeters(word: &str) -> String {
    let word = word.to_lowercase();
    CENTIMETERS.iter()
        .find_map(|unit| word.strip_suffix(unit))
        .unwrap_or(&word)
        .to_owned()
}
