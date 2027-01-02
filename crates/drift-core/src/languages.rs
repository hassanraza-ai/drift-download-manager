//! One list of supported locale identifiers for settings and embedded catalogs.
#[macro_export]
macro_rules! desktop_languages {
    ($emit:ident) => {
        $emit! {
            ("en", "English"),
            ("es", "Español"),
            ("fr", "Français"),
            ("de", "Deutsch"),
            ("pt-BR", "Português (Brasil)"),
            ("it", "Italiano"),
            ("nl", "Nederlands"),
            ("pl", "Polski"),
            ("ru", "Russian / Русский"),
            ("uk", "Ukrainian / Українська"),
            ("tr", "Türkçe"),
            ("id", "Bahasa Indonesia"),
            ("vi", "Tiếng Việt"),
            ("ro", "Română"),
            ("cs", "Čeština"),
            ("sv", "Svenska"),
            ("da", "Dansk"),
            ("fi", "Suomi"),
            ("hu", "Magyar"),
            ("el", "Greek / Ελληνικά"),
            ("bg", "Bulgarian / Български"),
            ("ja", "Japanese / 日本語"),
            ("ko", "Korean / 한국어"),
            ("zh-CN", "Simplified Chinese / 简体中文"),
            ("zh-TW", "Traditional Chinese / 繁體中文"),
            ("ar", "Arabic / العربية"),
            ("fa", "Persian / فارسی"),
            ("ur", "Urdu / اردو"),
            ("he", "Hebrew / עברית"),
            ("hi", "Hindi / हिन्दी"),
            ("ms", "Bahasa Melayu"),
        }
    };
}

macro_rules! tags {
    ($(($tag:literal, $language:literal)),+ $(,)?) => {
        pub const TAGS: &[&str] = &[$($tag,)+ "en-XA"];
    };
}
desktop_languages!(tags);
