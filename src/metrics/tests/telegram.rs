use super::language_label;

#[test]
fn language_label_normalization() {
    assert_eq!(language_label(Some("ru")), "ru");
    assert_eq!(language_label(Some("zh-TW")), "zh-tw");
    assert_eq!(language_label(Some("EN-us")), "en-us");
    assert_eq!(language_label(Some("pt-BR")), "pt-br");
    assert_eq!(language_label(Some("es-419")), "es-419");
    assert_eq!(language_label(Some("  ")), "unknown");
    assert_eq!(language_label(Some("")), "unknown");
    assert_eq!(language_label(Some("x")), "unknown");
    assert_eq!(language_label(Some("123")), "unknown");
    assert_eq!(language_label(None), "unknown");
}
