//! Fluent messages for the desktop. No queue, path or URL is ever
//! passed through this formatter. Cache only the small built-in catalogs.
mod counts;
pub mod display;
pub use counts::{copied_links, selected_downloads};
use drift_core::desktop::Desktop;
use egui::{Context, FontData, FontDefinitions, FontFamily, Ui};
use fluent_bundle::{FluentBundle, FluentResource};
use std::{cell::Cell, collections::HashMap, sync::OnceLock};
use unic_langid::LanguageIdentifier;

struct Message {
    visual: String,
    logical: String,
}
type Messages = HashMap<&'static str, Message>;
struct Catalog {
    tag: &'static str,
    name: &'static str,
    source: &'static str,
    messages: OnceLock<Messages>,
    counts: counts::Counts,
}
const EN: &str = include_str!("../locales/en.ftl");
macro_rules! catalogs {
    ($(($tag:literal,$language:literal)),+ $(,)?) => {
        static LANGUAGES: [Catalog; [$($tag,)+ "en-XA"].len()] = [
            $(Catalog {
                tag: $tag,
                name: $language,
                source: include_str!(concat!("../locales/", $tag, ".ftl")),
                counts: counts::Counts::new(include_str!(concat!("../counts/", $tag, ".ftl"))),
                messages: OnceLock::new(),
            },)+
            Catalog {
                tag: "en-XA",
                name: "Expanded English",
                source: EN,
                counts: counts::Counts::new(include_str!("../counts/en.ftl")),
                messages: OnceLock::new(),
            },
        ];
    };
}
drift_core::desktop_languages!(catalogs);
thread_local! {
    static SELECTED: Cell<&'static Catalog>=const {Cell::new(&LANGUAGES[0])};
}

fn visual(tag: &str, text: &str) -> String {
    if tag == "en-XA" {
        return format!("[{text}{}]", "~".repeat(text.chars().count().div_ceil(3)));
    }
    if !is_rtl(tag) {
        return text.into();
    }
    // egui currently lays out fixed labels left-to-right. Use visual order
    // only for display strings, never editable text or identifiers.
    let shaped = if tag == "he" {
        text.to_string()
    } else {
        arabic_reshaper::arabic_reshape(text)
    };
    let bidi = unicode_bidi::BidiInfo::new(&shaped, Some(unicode_bidi::Level::rtl()));
    match bidi.paragraphs.first() {
        Some(p) => bidi.reorder_line(p, p.range.clone()).into_owned(),
        None => String::new(),
    }
}
fn is_rtl(tag: &str) -> bool {
    matches!(tag, "ar" | "ur" | "fa" | "he")
}
pub fn rtl() -> bool {
    SELECTED.with(|selected| is_rtl(selected.get().tag))
}
fn resolve(tag: &str) -> &'static Catalog {
    LANGUAGES
        .iter()
        .find(|c| c.tag == tag)
        .unwrap_or(&LANGUAGES[0])
}
impl Catalog {
    fn load(&self) -> Result<Messages, String> {
        let language = self
            .tag
            .parse::<LanguageIdentifier>()
            .map_err(|e| e.to_string())?;
        let mut bundle = FluentBundle::new(vec![language]);
        let resource =
            FluentResource::try_new(self.source.to_string()).map_err(|(_, e)| format!("{e:?}"))?;
        bundle
            .add_resource(resource)
            .map_err(|e| format!("{e:?}"))?;
        let mut messages = Messages::new();
        for line in EN.lines() {
            let (key, english) = line.split_once(" = ").ok_or_else(|| line.to_string())?;
            let msg = bundle.get_message(key).ok_or_else(|| key.to_string())?;
            let mut errors = Vec::new();
            let translated = bundle.format_pattern(
                msg.value().ok_or_else(|| key.to_string())?,
                None,
                &mut errors,
            );
            if !errors.is_empty() || translated.is_empty() || translated.contains(char::is_control)
            {
                return Err(format!("{} {key} {errors:?}", self.tag));
            }
            let visual = visual(self.tag, &translated);
            let logical = if self.tag == "en-XA" {
                visual.clone()
            } else {
                translated.into_owned()
            };
            messages.insert(english, Message { visual, logical });
        }
        Ok(messages)
    }
}

pub fn tr(english: &'static str) -> &'static str {
    SELECTED.with(|selected| {
        let catalog = selected.get();
        if catalog.tag == "en" {
            return english;
        }
        catalog
            .messages
            .get_or_init(|| catalog.load().unwrap_or_default())
            .get(english)
            .map_or(english, |message| message.visual.as_str())
    })
}

/// Native menus and notifications perform their own bidi layout. Resolve on the
/// UI thread and send only the resulting static label across the platform API.
pub fn native(tag: &str, english: &'static str) -> &'static str {
    let catalog = resolve(tag);
    catalog
        .messages
        .get_or_init(|| catalog.load().unwrap_or_default())
        .get(english)
        .map_or(english, |message| message.logical.as_str())
}

fn fallback(tag: &str) -> Option<FontData> {
    let candidates: &[(&str, u32)] = match tag {
        "zh-CN" | "zh-TW" | "ja" | "ko" => {
            let (face, win, mac) = match tag {
                "ja" => (
                    0,
                    "C:/Windows/Fonts/meiryo.ttc",
                    "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
                ),
                "ko" => (
                    1,
                    "C:/Windows/Fonts/malgun.ttf",
                    "/System/Library/Fonts/AppleSDGothicNeo.ttc",
                ),
                "zh-TW" => (
                    3,
                    "C:/Windows/Fonts/msjh.ttc",
                    "/System/Library/Fonts/PingFang.ttc",
                ),
                _ => (
                    2,
                    "C:/Windows/Fonts/msyh.ttc",
                    "/System/Library/Fonts/PingFang.ttc",
                ),
            };
            return load_font(&[
                (
                    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
                    face,
                ),
                (win, 0),
                (mac, 0),
            ]);
        }
        "hi" => &[
            (
                "/usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf",
                0,
            ),
            ("C:/Windows/Fonts/Nirmala.ttf", 0),
            ("/System/Library/Fonts/Kohinoor.ttc", 0),
        ],
        "ar" | "fa" | "ur" | "he" => &[
            ("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0),
            ("C:/Windows/Fonts/arial.ttf", 0),
            ("/System/Library/Fonts/Supplemental/Arial.ttf", 0),
        ],
        _ => &[],
    };
    load_font(candidates)
}
fn load_font(candidates: &[(&str, u32)]) -> Option<FontData> {
    for (path, index) in candidates {
        if let Ok(data) = std::fs::read(path) {
            let mut font = FontData::from_owned(data);
            font.index = *index;
            return Some(font);
        }
    }
    None
}
pub fn select(ctx: &Context, code: &str, last: &mut Option<&'static str>) {
    let locale = resolve(code);
    SELECTED.with(|current| current.set(locale));
    if *last == Some(locale.tag) {
        return;
    }
    if locale.tag != "en" || last.is_some() {
        let mut definitions = FontDefinitions::default();
        if let Some(font) = fallback(locale.tag) {
            let name = "drift-script".to_string();
            definitions.font_data.insert(name.clone(), font.into());
            definitions
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .push(name);
        }
        ctx.set_fonts(definitions);
    }
    *last = Some(locale.tag);
}
pub fn editor(ui: &mut Ui, desktop: &mut Desktop) {
    ui.horizontal_wrapped(|ui| {
        ui.label(tr("Language"));
        egui::ComboBox::from_id_salt("language")
            .selected_text(resolve(&desktop.language).tag)
            .show_ui(ui, |ui| {
                for c in &LANGUAGES {
                    let label = visual(c.tag, c.name);
                    ui.selectable_value(
                        &mut desktop.language,
                        c.tag.into(),
                        format!("{}   {label}", c.tag),
                    );
                }
            });
    });
    ui.label("Translations are in preview. Some controls use English.");
}

pub fn tags() -> impl Iterator<Item = &'static str> {
    LANGUAGES.iter().map(|c| c.tag)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalogs_cover_core_labels_and_expanded_english() {
        assert!(LANGUAGES.len() >= 31);
        for catalog in &LANGUAGES {
            let messages = catalog
                .load()
                .unwrap_or_else(|e| panic!("{} {e}", catalog.tag));
            assert_eq!(messages.len(), EN.lines().count());
            assert_eq!(catalog.source.lines().count(), messages.len());
            assert!(messages.values().all(|s| {
                [&s.visual, &s.logical]
                    .into_iter()
                    .all(|text| !text.is_empty() && !text.contains('\u{fffd}'))
            }));
        }
        assert_eq!(resolve("missing").tag, "en");
        let ctx = Context::default();
        let mut last = None;
        for (tag, expected) in [("es", "Pausar"), ("fr", "Pause"), ("en", "Pause")] {
            select(&ctx, tag, &mut last);
            assert_eq!(tr("Pause"), expected);
        }
        select(&ctx, "en-XA", &mut last);
        assert!(tr("Settings").len() > "Settings".len());
        select(&ctx, "ar", &mut last);
        assert!(rtl());
        assert_eq!(native("ar", "Show Drift"), "إظهار Drift");
        assert_ne!(tr("Show Drift"), native("ar", "Show Drift"));
        assert_eq!(native("en-XA", "Show Drift"), visual("en-XA", "Show Drift"));
        assert_eq!(native("missing", "Show Drift"), "Show Drift");
        assert!(tr("Close Drift").contains("Drift"));
        select(&ctx, "en", &mut last);
    }
}
