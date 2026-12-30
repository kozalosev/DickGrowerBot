use domain_types::literal;
use crate::domain::primitives::{FloatPercentage, LanguageCode, Username};
use crate::help::{render_help_messages, Context};

#[test]
fn channels_and_chats_are_rendered_with_an_at_sign() {
    let help = render_help_messages(context())
        .expect("the help must render");

    let ru = help.get_help_message(&LanguageCode::new("ru".to_owned()));
    assert!(ru.contains("канал @kozaloru,"), "{ru}");
    assert!(ru.contains("пишите @kozalo_chat_ru,"), "{ru}");

    let en = help.get_help_message(&LanguageCode::default());
    assert!(en.contains("Subscribe to @kozalo_blog "), "{en}");
    assert!(en.contains("write to @kozalo_chat_en,"), "{en}");
}

#[test]
fn optional_features_are_mentioned_only_when_they_are_there() {
    let shown = render_help_messages(context())
        .expect("the help must render");
    let hidden = render_help_messages(Context {
        support_enabled: false,
        cleanup_enabled: false,
        shrink_enabled: false,
        auction_bot: None,
        streak_bonus_grades: String::new(),
        ..context()
    }).expect("the help must render");

    for lang in ["en", "ru", "it", "fa", "zh"] {
        let lang_code = LanguageCode::new(lang.to_owned());
        let without = hidden.get_help_message(&lang_code);
        assert!(!without.contains("/support"), "{lang}: {without}");
        assert!(!without.contains("/promo"), "{lang}: {without}");
        assert!(!without.contains("/cleanup"), "{lang}: {without}");
        assert!(!without.contains("/keep"), "{lang}: {without}");
        assert!(!without.contains("/mentions"), "{lang}: {without}");
        assert!(!without.contains("<b></b>"), "{lang}: {without}");

        let with = shown.get_help_message(&lang_code);
        assert!(with.contains("/support"), "{lang}: {with}");
        assert!(with.contains("/cleanup"), "{lang}: {with}");
        assert!(with.contains("/keep"), "{lang}: {with}");
        assert!(with.contains("/mentions"), "{lang}: {with}");
        assert!(with.contains("<b>2, 4, 8, 16, 32</b>"), "{lang}: {with}");
        assert!(with.contains("@DickAuctionBot"), "{lang}: {with}");
        assert!(with.contains("/promo"), "{lang}: {with}");
    }
}

fn context() -> Context {
    Context {
        grow_min: "-5".to_owned(),
        grow_max: "10".to_owned(),
        competitor_bots: String::new(),
        admin_channel_ru: literal!(Username = "kozaloru"),
        admin_channel_en: literal!(Username = "kozalo_blog"),
        admin_chat_ru: literal!(Username = "kozalo_chat_ru"),
        admin_chat_en: literal!(Username = "kozalo_chat_en"),
        git_repo: String::new(),
        support_enabled: true,
        cleanup_enabled: true,
        shrink_enabled: true,
        auction_bot: Some(literal!(Username = "DickAuctionBot")),
        help_pussies_percentage: literal!(FloatPercentage = 0.0),
        streak_bonus_grades: "2, 4, 8, 16, 32".to_owned(),
    }
}
