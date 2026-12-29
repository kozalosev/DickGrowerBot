#[cfg(test)]
#[path = "tests/shared.rs"]
mod tests;

use std::fmt::{Display, Formatter};
use teloxide::types::User as TeloxideUser;
use crate::domain::objects::User;
use crate::domain::primitives::{Bet, DisplayName, UserId};
use crate::handlers::utils;
use crate::handlers::utils::callbacks;
use crate::handlers::utils::callbacks::{CallbackDataWithPrefix, InvalidCallbackDataBuilder, NewLayoutValue};

// let's calculate time offsets from 22.06.2024
const TIMESTAMP_MILLIS_SINCE_2024: i64 = 1719014400000;

pub struct BattleCallbackData {
    pub(super) initiator: UserId,
    pub(super) bet: Bet,

    // used to prevent repeated clicks on the same button
    timestamp: NewLayoutValue<i64>,

    /// The only user who may accept; anyone may when there is none.
    pub(super) opponent: Option<UserId>,
}

impl BattleCallbackData {
    pub(super) fn new(initiator: UserId, bet: Bet, opponent: Option<UserId>) -> Self {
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
