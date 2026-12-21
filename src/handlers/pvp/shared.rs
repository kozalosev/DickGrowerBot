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

#[cfg(test)]
mod tests {
    use crate::domain::primitives::{Bet, UserId};
    use crate::handlers::utils::callbacks::CallbackDataWithPrefix;
    use super::BattleCallbackData;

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
}
