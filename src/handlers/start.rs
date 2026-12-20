use autometrics::autometrics;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use teloxide::macros::BotCommands;
use teloxide::types::{Message, ReplyMarkup};
use crate::errors::unreachable::is_failure;
use crate::config::ThrottledBot;
use crate::handlers::{pvp, HandlerDeps, HandlerImplResult, HandlerResult, try_activate, PROMO_START_PARAM_PREFIX, reply_html};
use crate::{metrics, reply_html_ephemeral};
use crate::config::MessageGroup::Notice;
use crate::domain::primitives::{PromoCode, DisplayName};
use crate::help::HelpContainer;
use crate::rate_limit::RateLimiter;

#[derive(BotCommands, Clone)]
#[command(rename_rule = "lowercase")]
pub enum StartCommands {
    Start(String),
}

#[autometrics(error_if = is_failure)]
#[tracing::instrument(skip_all, fields(chat_id = msg.chat.id.0, uid = ?crate::handlers::msg_user_id(&msg), lang_code = tracing::field::Empty))]
pub async fn start_cmd_handler(
    bot: ThrottledBot,
    msg: Message,
    cmd: StartCommands,
    help: HelpContainer,
    limiter: RateLimiter,
    deps: HandlerDeps,
) -> HandlerResult {
    let StartCommands::Start(param) = &cmd;
    if !param.starts_with(PROMO_START_PARAM_PREFIX) && limiter.start_exceeded(msg.chat.id.into()).await {
        metrics::START_SPAM_LIMITED.inc();
        return Ok(())
    }

    let HandlerDeps { repos, lang_resolver, self_destruction, .. } = deps;
    let lang_code = lang_resolver.execute().await;
    let answer = if msg.from.as_ref().is_none() {
        tracing::warn!(message = ?msg, "the /start command was invoked without a FROM field");
        Some(HandlerImplResult::OnlyText(help.get_help_message(&lang_code).to_owned()))
    } else {
        match cmd {
            StartCommands::Start(promo_code) if promo_code.starts_with(PROMO_START_PARAM_PREFIX) => {
                metrics::CMD_PROMO.invoked_by_deeplink.inc();
                let user = msg.from.as_ref().expect("user must be present here");
                let encoded_promo_code = promo_code.strip_prefix(PROMO_START_PARAM_PREFIX)
                    .expect("promo start param prefix must be present here");
                let promo_code = decode_promo_code(encoded_promo_code)?;
                try_activate(repos.promo, &limiter, user, promo_code, &lang_code).await?
            }
            StartCommands::Start(param)
                if let Some(explanation) = pvp::inline_refusal_explanation(&param, &lang_code) => {
                Some(HandlerImplResult::OnlyText(explanation))
            }
            StartCommands::Start(_) => {
                metrics::CMD_START_COUNTER.inc();
                let name = DisplayName::new(msg.from.as_ref().unwrap().first_name.clone());
                Some(HandlerImplResult::OnlyText(help.get_start_message(name, &lang_code)))
            }
        }
    };
    if let Some(answer) = answer {
        reply_html_ephemeral!(bot, msg, answer.text(), self_destruction, Notice, lang_code,
            reply_markup = answer.keyboard().map(ReplyMarkup::InlineKeyboard));
    }
    Ok(())
}

fn decode_promo_code(promo_code_base64: &str) -> anyhow::Result<PromoCode> {
    let bytes = URL_SAFE_NO_PAD.decode(promo_code_base64)?;
    let promo_code = String::from_utf8(bytes)?;
    Ok(PromoCode::new(promo_code)?)
}

#[cfg(test)]
mod tests {
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    #[test]
    fn test_encode_decode_promo_code() {
        let code = "TEST_CODE";
        let encoded = URL_SAFE_NO_PAD.encode(code);

        let decoded_bytes = URL_SAFE_NO_PAD.decode(encoded.as_bytes())
            .expect("couldn't decode the encoded promo code");
        let decoded_str = String::from_utf8(decoded_bytes)
            .expect("couldn't convert promo code to a string");

        assert_eq!(code, decoded_str);
    }
}
