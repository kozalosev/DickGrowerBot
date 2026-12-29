#[cfg(test)]
#[path = "tests/battle.rs"]
mod tests;

use anyhow::anyhow;
use domain_types::traits::SaturatingInto;
use futures::join;
use rand::RngExt;
use rust_i18n::t;
use crate::{metrics, repo};
use crate::config::BattlesFeatureToggles;
use crate::domain::objects::{BattleStats, GrowthResult, WinRateAware};
use crate::domain::primitives::{Bet, Coefficient, LanguageCode, LengthChange, LoanPayout, UserId};
use crate::domain::primitives::chat::ChatIdPartiality;
use crate::errors::flat::flat;
use crate::metrics::RejectionReason;
use crate::repo::{Repositories, UnshownBattleResult};
use super::shared::UserInfo;

pub struct BattleParams {
    pub(super) repos: Repositories,
    pub(super) features: BattlesFeatureToggles,
    pub(super) chat_id: ChatIdPartiality,
    pub(super) lang_code: LanguageCode,
}

/// What came of an answer to a battle offer.
pub(super) enum BattleOutcome {
    Fought(UnshownBattleResult),
    /// The initiator no longer has the bet, so the offer is over.
    InitiatorShort(String),
    /// The acceptor doesn't have it, and the offer stays open for somebody else.
    AcceptorShort(String),
}

pub(super) async fn pvp_impl_attack(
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
        BattleOutcome::Fought(fight(&p, winner, loser, &acceptor, bet).await?)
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

/// Moves the bet from the loser to the winner and describes what came of it.
async fn fight(
    p: &BattleParams,
    winner: UserId,
    loser: UserId,
    acceptor: &UserInfo,
    bet: Bet,
) -> anyhow::Result<UnshownBattleResult> {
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

    let (winner_res, withheld_part) = pay_for_loan_if_needed(p, winner, bet).await
        .inspect_err(|e| tracing::error!(error = flat!(e), "couldn't pay for a loan from a battle award"))
        .ok().flatten()
        .filter(|(_, withheld)| *withheld > 0)
        .map(|(res, withheld)| {
            let withheld_part = format!("\n\n{}", t!("commands.pvp.results.withheld", locale = &p.lang_code, payout = withheld));
            (res, withheld_part)
        })
        .unwrap_or((winner_res, String::default()));

    let winner_info = get_user_info(&p.repos.users, winner, acceptor).await?;
    let loser_info = get_user_info(&p.repos.users, loser, acceptor).await?;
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
    Ok(UnshownBattleResult {
        text: format!("{text}{withheld_part}{battle_stats}"),
        alert,
    })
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
