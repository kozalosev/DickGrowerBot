use crate::domain::primitives::{LanguageCode, SupportedLanguage};
use crate::domain::primitives::SupportedLanguage::{EN, RU, IT, FA, ZH};

#[test]
fn success() {
    let ru = [
        "RU", "ru", "Ru", "rU", "ru-RU", "RU-ru", "rU-Ru", "Ru-rU",
        "BE", "be", "Be", "bE", "be-BY", "BE-by", "bE-By", "Be-bY",
        "KY", "ky", "Ky", "kY", "ky-KG", "KY-kg",
        "KK", "kk", "Kk", "kK", "kk-KZ", "KK-kz",
        "KA", "ka", "Ka", "kA", "ka-GE", "KA-ge",
        "HY", "hy", "Hy", "hY", "hy-AM", "HY-am"
    ].map(|code| (code, RU));
    let it = [
        "IT", "it", "It", "iT", "it-IT", "IT-it"
    ].map(|code| (code, IT));
    let fa = [
        "FA", "fa", "Fa", "fA", "fa-IR", "FA-ir"
    ].map(|code| (code, FA));
    let zh = [
        "ZH", "zh", "Zh", "zH", "zh-CN", "ZH-cn", "zh-TW", "ZH-tw"
    ].map(|code| (code, ZH));
    let en = [
        "EN", "en", "En", "eN", "en-US", "EN-us", "eN-Us", "En-uS",
        "c", "C", "POSIX"
    ].map(|code| (code, EN));
    let cases = ru.into_iter().chain(it).chain(fa).chain(zh).chain(en);

    for (case, expected) in cases {
        let value = case.to_string();
        let result = LanguageCode::from_maybe_string(Some(&value));
        assert_eq!(result.to_supported_language(), expected, "Case: {case}, result: {result:?}")
    }
}

#[test]
fn empty() {
    for case in [Some(&"".to_string()), None] {
        let result = LanguageCode::from_maybe_string(case);
        assert_eq!(result.to_supported_language(), EN)
    }
}

#[test]
fn a_language_derefs_to_its_code() {
    for lang in SupportedLanguage::ALL {
        let displayed = lang.to_string();
        assert_eq!(&*lang, displayed);
    }
    assert_eq!(&*SupportedLanguage::ZH, "zh");
}
