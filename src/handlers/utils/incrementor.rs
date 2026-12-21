#[cfg(test)]
#[path = "tests/incrementor.rs"]
mod tests;

use rustc_hash::FxHashMap;
use std::ops::RangeInclusive;
use domain_types::traits::SaturatingInto;
use std::sync::Arc;
use anyhow::Context;
use chrono::NaiveDate;
use derive_more::Display;
use enum_dispatch::enum_dispatch;
use num_traits::PrimInt;
use rand::distr::uniform::SampleUniform;
use rand::RngExt;
use rust_i18n::t;
use sqlx::types::JsonValue;
use sqlx::PgConnection;
use crate::errors::flat::flat;
use crate::repo::{self, GrowthTx};
use crate::config::IncrementorConfig;
use crate::domain::objects::PerkStateUpdate;
use crate::domain::primitives::chat::{ChatIdKind, InternalChatId};
use crate::domain::primitives::{DaysCount, LanguageCode, Length, LengthChange, PerkId, PerkName, PerkNote, Ratio, SignedLengthChange, UserId};
use crate::errors::details::Details;
use crate::handlers::perks::AnyPerk;
use domain_types::literal;

const MAX_REROLLS: usize = 10;

pub struct Incrementor<P = AnyPerk> {
    config: IncrementorConfig,
    perks: Arc<[RegisteredPerk<P>]>,
    perk_states: repo::PerkStates,
}

#[enum_dispatch]
pub trait Perk: Send + Sync + 'static {
    fn name(&self) -> PerkName;
    async fn apply(&self, ctx: PerkContext<'_>) -> anyhow::Result<PerkOutcome>;

    /// What the perk has to say about its owner in `/stats`. Nothing, unless it says otherwise.
    fn stats_line(&self, _state: Option<&JsonValue>, _lang_code: &LanguageCode) -> Option<String> {
        None
    }

    fn enabled(&self) -> bool {
        true
    }
}

/// A perk whose settings are worth showing outside the incrementor, found among the perks of type `P`.
pub trait ConfigurablePerk<P>: Sized {
    type Config;

    fn get_config(&self) -> Self::Config;
    fn find_in(perk: &P) -> Option<&Self>;
}

#[derive(Display, Clone, Hash, PartialEq)]
#[display("(user_id={_0}, chat_id={_1})")]
pub struct DickId(pub(crate) UserId, pub(crate) ChatIdKind);

#[derive(Copy, Clone)]
pub struct ChangeIntent {
    pub current_length: Length,
    pub base_increment: LengthChange,
}

/// What the change is for. A Dick of the Day award is not a growth, however much it looks like one
/// from the length's point of view, so a perk about playing every day must be able to tell them
/// apart.
#[derive(Copy, Clone, PartialEq)]
pub enum ChangeSource {
    Growth,
    DickOfDay,
}

/// Everything a perk is given: the change it may alter, what it stored the last time, and the day
/// the database is having.
///
/// `conn` is the transaction of the growth. Whatever a perk writes through it is kept only if the
/// attempt is, and undone together with the rest when the base is rolled again.
pub struct PerkContext<'a> {
    pub dick_id: &'a DickId,
    pub chat_id: InternalChatId,
    pub intent: ChangeIntent,
    pub source: ChangeSource,
    pub state: Option<&'a JsonValue>,
    pub today: NaiveDate,
    pub lang_code: &'a LanguageCode,
    pub conn: &'a mut PgConnection,
}

/// What a perk made of it. The state is stored by the caller, in the same attempt as everything
/// else the perk wrote.
pub struct PerkOutcome {
    pub change: AdditionalChange,
    pub state: Option<JsonValue>,
    /// Extra detail for the "perks affected the result" line, e.g. how long a streak has grown to.
    /// Shown only next to a non-zero change.
    pub note: Option<PerkNote>,
}

impl From<AdditionalChange> for PerkOutcome {
    fn from(change: AdditionalChange) -> Self {
        Self { change, state: None, note: None }
    }
}

#[derive(Copy, Clone)]
pub struct AdditionalChange(pub LengthChange);

impl AdditionalChange {
    pub fn zero() -> Self {
        Self(LengthChange::signed(0))
    }
}

/// What one perk did to the roll, for the "perks affected the result" line.
#[derive(Debug)]
pub struct PerkEffect {
    pub change: SignedLengthChange,
    pub note: Option<PerkNote>,
}

pub struct Increment {
    pub base: LengthChange,
    pub by_perks: FxHashMap<PerkName, PerkEffect>,
    pub total: LengthChange,
}

struct RegisteredPerk<P> {
    id: PerkId,
    perk: P,
}

type BaseIncrement = SignedLengthChange;

impl BaseIncrement {
    fn only(self) -> Increment {
        Increment::of_base(LengthChange::from(self))
    }
}

impl<P> Clone for Incrementor<P> {
    fn clone(&self) -> Self {
        Self {
            config: self.config.clone(),
            perks: Arc::clone(&self.perks),
            perk_states: self.perk_states.clone(),
        }
    }
}

impl<P: Perk> Incrementor<P> {
    pub async fn new(
        config: IncrementorConfig,
        perk_states: &repo::PerkStates,
        perks: Vec<P>,
    ) -> anyhow::Result<Self> {
        let (enabled, disabled): (Vec<_>, Vec<_>) = perks
            .into_iter()
            .partition(|perk| perk.enabled() && config.perks.enabled(&perk.name()));
        let enabled_names: Vec<PerkName> = enabled.iter().map(|perk| perk.name()).collect();
        let disabled_names: Vec<PerkName> = disabled.iter().map(|perk| perk.name()).collect();
        tracing::info!(enabled = ?enabled_names, disabled = ?disabled_names, "perks are configured");

        let ids = perk_states.register_all(&enabled_names).await?;
        let perks = enabled.into_iter()
            .map(|perk| {
                let name = perk.name();
                let id = ids.get(&name)
                    .copied()
                    .ok_or_else(|| Details::new("the perk was not given an id")
                        .perks([name.clone()]))?;
                Ok(RegisteredPerk { id, perk })
            })
            .collect::<anyhow::Result<Arc<[_]>>>()?;

        Ok(Self {
            config,
            perks,
            perk_states: perk_states.clone(),
        })
    }

    pub fn get_config(&self) -> IncrementorConfig {
        self.config.clone()
    }

    pub fn find_perk_config<C: ConfigurablePerk<P>>(&self) -> Option<C::Config> {
        self.perks.iter()
            .find_map(|registered| C::find_in(&registered.perk))
            .map(C::get_config)
    }

    /// What the perks have to add to `/stats`. Their states are read once and handed out, so a
    /// perk with nothing to say costs nothing.
    pub async fn perks_stats_lines(&self, dick: &DickId, lang_code: &LanguageCode) -> Vec<String> {
        if self.perks.is_empty() {
            return Vec::default()
        }
        let Ok(snapshot) = self.perk_states.read(dick.0, &dick.1).await
            .inspect_err(|e| tracing::error!(dick = %dick, error = flat!(e), "couldn't read the perk states for the statistics"))
        else {
            return Vec::default()
        };
        self.perks.iter()
            .filter_map(|registered| registered.perk.stats_line(snapshot.of(registered.id), lang_code))
            .collect()
    }

    #[cfg(test)]
    fn set_perks(&mut self, perks: Vec<P>) {
        self.perks = perks.into_iter()
            .enumerate()
            .map(|(n, perk)| RegisteredPerk {
                id: PerkId::new(n.saturating_into()),
                perk,
            })
            .collect();
    }

    /// The growth of the dick, which is the transaction `growth` holds. The caller commits it with
    /// the total, or drops it to undo everything the perks wrote.
    pub async fn growth_increment(
        &self,
        growth_tx: &mut GrowthTx,
        days_since_registration: DaysCount,
        lang_code: &LanguageCode,
    ) -> Increment {
        let grow_shrink_ratio = if days_since_registration > self.config.newcomers_grace_days {
            self.config.grow_shrink_ratio
        } else {
            literal!(Ratio = 1.0)
        };
        self.nonzero_increment(growth_tx, ChangeSource::Growth, lang_code, || {
            let base_incr = get_base_increment(self.config.growth_range.clone(), grow_shrink_ratio);
            SignedLengthChange::new(base_incr.into())
        }).await
    }

    pub async fn dod_increment(&self, growth_tx: &mut GrowthTx, lang_code: &LanguageCode) -> Increment {
        self.nonzero_increment(growth_tx, ChangeSource::DickOfDay, lang_code, || {
            let base_incr = rand::rng().random_range(self.config.dod_bonus_range.clone());
            SignedLengthChange::new(base_incr.into())
        }).await
    }

    /// Rolls the base again for as long as the perks cancel it out. Any failure along the way
    /// ends the rerolls and the perks are skipped.
    async fn nonzero_increment(
        &self,
        growth_tx: &mut GrowthTx,
        source: ChangeSource,
        lang_code: &LanguageCode,
        roll_base: impl Fn() -> BaseIncrement,
    ) -> Increment {
        let dick = DickId(growth_tx.key().uid, growth_tx.key().chat_kind.clone());
        for _ in 0..MAX_REROLLS {
            match self.try_base(growth_tx, &dick, roll_base(), source, lang_code).await {
                Ok(Some(increment)) => return increment,
                Ok(None) => tracing::debug!(%dick, "perks cancelled the increment, rerolling the base"),
                Err(e) => {
                    tracing::error!(%dick, error = flat!(e), "couldn't apply the perks");
                    break
                },
            }
        }
        tracing::warn!(%dick, "the perks were skipped");
        roll_base().only()
    }

    /// One attempt is a savepoint: it is released when the perks leave something of the roll, and
    /// rolled back with whatever the perks wrote when they leave nothing or fail.
    async fn try_base(
        &self,
        growth_tx: &mut GrowthTx,
        dick: &DickId,
        base: BaseIncrement,
        source: ChangeSource,
        lang_code: &LanguageCode,
    ) -> anyhow::Result<Option<Increment>> {
        let chat_id = growth_tx.key().chat_id;
        let mut attempt = growth_tx.attempt().await?;
        match self.add_additional_incr(&mut attempt, dick, chat_id, base, source, lang_code).await {
            Ok(increment) if !increment.total.is_zero() => {
                attempt.commit().await?;
                Ok(Some(increment))
            },
            Ok(_) => {
                attempt.rollback().await?;
                Ok(None)
            },
            Err(e) => {
                let _ = attempt.rollback().await;
                Err(e)
            },
        }
    }

    async fn add_additional_incr(
        &self,
        conn: &mut PgConnection,
        dick: &DickId,
        chat_id: InternalChatId,
        base_increment: BaseIncrement,
        source: ChangeSource,
        lang_code: &LanguageCode,
    ) -> anyhow::Result<Increment> {
        let current_length = repo::Dicks::fetch_length_internal(conn, dick.0, chat_id).await?;
        let states = repo::PerkStates::read_internal(conn, dick.0, chat_id).await?;
        let base = LengthChange::from(base_increment);
        let change_intent = ChangeIntent {
            base_increment: base,
            current_length,
        };

        let mut additional_change = SignedLengthChange::new(0);
        let mut by_perks = FxHashMap::default();
        let mut perk_states = Vec::new();
        for RegisteredPerk { id, perk } in self.perks.iter() {
            let ctx = PerkContext {
                dick_id: dick,
                chat_id,
                intent: change_intent,
                source,
                state: states.of(*id),
                today: states.today,
                lang_code,
                conn: &mut *conn,
            };
            let PerkOutcome { change: AdditionalChange(ac), state, note } = perk.apply(ctx).await?;
            if let Some(state) = state {
                perk_states.push(PerkStateUpdate { perk_id: *id, state });
            }
            if !ac.is_zero() {
                let change = SignedLengthChange::new(ac.value());
                by_perks.insert(perk.name(), PerkEffect { change, note });
            }
            // saturating addition: a perk pushing the sum out of i64 bounds clamps it
            // instead of wrapping; the checked addition below still decides the outcome
            additional_change += ac.value()
        }

        let total = (base + additional_change)
            .context("an overflow in the increment calculation")?;
        repo::PerkStates::write_all_internal(conn, chat_id, dick.0, &perk_states).await?;
        Ok(Increment { base, by_perks, total })
    }
}

impl Increment {
    fn of_base(base: LengthChange) -> Self {
        Self {
            base,
            by_perks: FxHashMap::default(),
            total: base,
        }
    }

    pub fn perks_part_of_answer(&self, lang_code: &str) -> String {
        if self.base.value() != self.total.value() {
            let top_line = t!("titles.perks.top_line", locale = lang_code);
            let perks = self.by_perks.iter()
                .map(|(perk, effect)| {
                    let t_key = format!("titles.perks.{perk}.name");
                    let name = t!(&t_key, locale = lang_code);
                    let value = effect.change;
                    match &effect.note {
                        Some(note) => format!("— {name} ({value:+}, {note})"),
                        None => format!("— {name} ({value:+})"),
                    }
                })
                .collect::<Vec<String>>()
                .join("\n");
            format!("\n\n{top_line}:\n{perks}")
        } else {
            String::default()
        }
    }
}

fn get_base_increment<T>(range: RangeInclusive<T>, sign_ratio: Ratio) -> T
where
    T: PrimInt + PartialOrd + SampleUniform + From<i8>
{
    let percent: u32 = (sign_ratio.value() * 100.0).round().saturating_into();
    let sign_ratio_percent = match percent {
        ..=0 => 0,
        100.. => 100,
        x => x
    };
    let mut rng = rand::rng();
    let zero = <T as From<i8>>::from(0);
    if range.start() > &zero {
        return rng.random_range(range)
    }
    let positive = rng.random_ratio(sign_ratio_percent, 100);
    if positive {
        let end = *range.end();
        let one = <T as From<i8>>::from(1);
        rng.random_range(one..=end)
    } else {
        let start = *range.start();
        let minus_one = <T as From<i8>>::from(-1);
        rng.random_range(start..=minus_one)
    }
}
