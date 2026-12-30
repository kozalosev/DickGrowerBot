#[cfg(test)]
#[path = "tests/perks.rs"]
mod tests;

use chrono::NaiveDate;
use domain_types::traits::{ApproxInto, SaturatingInto};
use enum_dispatch::enum_dispatch;
use crate::domain::primitives::Coefficient;
use rust_i18n::t;
use serde::{Deserialize, Serialize};
use sqlx::types::JsonValue;
use crate::errors::flat::flat;
use crate::handlers::utils::{days_word_ru, AdditionalChange, ChangeSource, ConfigurablePerk, Perk, PerkContext, PerkOutcome};
use crate::config::StreakGrades;
use crate::{config, repo};
use crate::domain::primitives::{DaysCount, LanguageCode, Length, LengthChange, LoanPayout, PerkName, PerkNote, Ratio};
use domain_types::literal;

const HELP_PUSSIES: &str = "help-pussies";
const LOAN_PAYOUT: &str = "loan-payout";
const STREAK: &str = "streak";

/// Every perk the bot knows.
#[enum_dispatch(Perk)]
pub enum AnyPerk {
    HelpPussies(HelpPussiesPerk),
    LoanPayout(LoanPayoutPerk),
    Streak(StreakPerk),
}

pub fn all(cfg: &config::AppConfig) -> Vec<AnyPerk> {
    let perks = &cfg.incrementor.perks;

    vec![
        AnyPerk::HelpPussies(HelpPussiesPerk {
            coefficient: perks.help_pussies_ratio,
        }),
        AnyPerk::LoanPayout(LoanPayoutPerk),
        AnyPerk::Streak(StreakPerk { grades: perks.streak_grades.clone() }),
    ]
}

pub struct HelpPussiesPerk {
    coefficient: Ratio
}

impl Perk for HelpPussiesPerk {
    fn name(&self) -> PerkName {
        literal!(PerkName = HELP_PUSSIES)
    }

    async fn apply(&self, ctx: PerkContext<'_>) -> anyhow::Result<PerkOutcome> {
        if ctx.intent.current_length >= Length::new(0) {
            return Ok(AdditionalChange::zero().into())
        }

        let current_deepness: f64 = ctx.intent.current_length.abs().approx_into();
        let change: i64 = self.coefficient.scale(current_deepness).round().saturating_into();
        Ok(AdditionalChange(LengthChange::signed(change)).into())
    }

    fn enabled(&self) -> bool {
        self.coefficient > literal!(Ratio = 0.0)
    }
}

impl ConfigurablePerk<AnyPerk> for HelpPussiesPerk {
    type Config = Ratio;

    fn get_config(&self) -> Self::Config {
        self.coefficient
    }

    fn find_in(perk: &AnyPerk) -> Option<&Self> {
        match perk {
            AnyPerk::HelpPussies(perk) => Some(perk),
            _ => None,
        }
    }
}

pub struct LoanPayoutPerk;

impl Perk for LoanPayoutPerk {
    fn name(&self) -> PerkName {
        literal!(PerkName = LOAN_PAYOUT)
    }

    async fn apply(&self, ctx: PerkContext<'_>) -> anyhow::Result<PerkOutcome> {
        let dick_id = ctx.dick_id;
        let Some(loan) = repo::Loans::get_active_loan_internal_for_update(ctx.conn, dick_id.0, ctx.chat_id).await? else {
            return Ok(AdditionalChange::zero().into())
        };
        let (debt, payout_coefficient) = (loan.debt, loan.payout_ratio);

        let base_increment = ctx.intent.base_increment.value();
        let payout_value = if base_increment.is_positive() {
            // the coefficient is a Ratio [0; 1], so the payout never exceeds the base increment
            let payout: i64 = payout_coefficient.scale(base_increment.approx_into()).round().saturating_into();
            payout.min(debt.saturating_into())
        } else {
            0
        };
        let payout = u32::try_from(payout_value)
            .map(LoanPayout::new)
            .unwrap_or_else(|e| {
                tracing::error!(payout = payout_value, dick_id = %dick_id, error = flat!(e), "the loan payout is invalid");
                LoanPayout::new(0)
            });
        if payout.is_zero() {
            return Ok(AdditionalChange::zero().into())
        }
        repo::Loans::pay_internal(ctx.conn, ctx.chat_id, dick_id.0, payout).await?;
        Ok(AdditionalChange(LengthChange::signed(-i64::from(payout.value()))).into())
    }
}

/// Adds a centimetre to a growth for every grade its owner's days in a row have reached. A shrink
/// gets the same centimetres, which soften it.
pub struct StreakPerk {
    grades: StreakGrades,
}

/// What a streak needs to remember. `last_grow` is a date rather than a count of days, because the
/// count would be wrong the moment the bot spent a day not running.
#[derive(Serialize, Deserialize)]
struct StreakState {
    streak: DaysCount,
    max: DaysCount,
    last_grow: NaiveDate,
}

impl Perk for StreakPerk {
    fn name(&self) -> PerkName {
        literal!(PerkName = STREAK)
    }

    async fn apply(&self, ctx: PerkContext<'_>) -> anyhow::Result<PerkOutcome> {
        if ctx.source != ChangeSource::Growth {
            return Ok(AdditionalChange::zero().into())
        }

        let previous = ctx.state.and_then(parse_streak);
        let streak = match &previous {
            // the same day again means an extra attempt was spent, not another day of playing
            Some(prev) if prev.last_grow == ctx.today => prev.streak,
            Some(prev) if prev.last_grow.succ_opt() == Some(ctx.today) => prev.streak + 1,
            _ => DaysCount::new(1),
        };
        let max = previous.map_or(streak, |prev| prev.max.max(streak));
        let state = StreakState { streak, max, last_grow: ctx.today };

        let bonus: i64 = self.grades.reached(streak).saturating_into();
        let days = t!("titles.perks.streak.note", locale = ctx.lang_code,
            days = streak, word_days = days_word_ru(streak));
        let note = self.grades.next(streak)
            .map(|next_day| t!("titles.perks.streak.next_grade", locale = ctx.lang_code,
                next_bonus = bonus + 1, next_day = next_day))
            .map_or_else(|| days.to_string(), |next_grade| format!("{days}; {next_grade}"));

        Ok(PerkOutcome {
            change: AdditionalChange(LengthChange::signed(bonus)),
            state: serde_json::to_value(state)
                .inspect_err(|e| tracing::error!(dick_id = %ctx.dick_id, error = flat!(e), "couldn't serialize a streak"))
                .ok(),
            note: Some(PerkNote::new(note)),
        })
    }

    fn stats_line(&self, state: Option<&JsonValue>, lang_code: &LanguageCode) -> Option<String> {
        let state = state.and_then(parse_streak)?;
        Some(t!("commands.stats.streak", locale = lang_code,
            current = state.streak, max = state.max).into_owned())
    }

    fn enabled(&self) -> bool {
        !self.grades.is_empty()
    }
}

impl ConfigurablePerk<AnyPerk> for StreakPerk {
    type Config = StreakGrades;

    fn get_config(&self) -> Self::Config {
        self.grades.clone()
    }

    fn find_in(perk: &AnyPerk) -> Option<&Self> {
        match perk {
            AnyPerk::Streak(perk) => Some(perk),
            _ => None,
        }
    }
}

/// A blob that doesn't parse belongs to an older shape of this perk or to nobody; either way the
/// streak starts over rather than the growth failing.
fn parse_streak(state: &JsonValue) -> Option<StreakState> {
    serde_json::from_value(state.clone())
        .inspect_err(|e| tracing::warn!(error = flat!(e), "couldn't read a stored streak"))
        .ok()
}
