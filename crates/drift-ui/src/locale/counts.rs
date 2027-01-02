//! Cardinal selections use the numeric value, while the visible number follows
//! the same grouping and digit conventions as the rest of the desktop.
use super::{SELECTED, display, visual};
use fluent_bundle::{FluentArgs, FluentResource, concurrent::FluentBundle};
use std::sync::OnceLock;

type Bundle = FluentBundle<FluentResource>;

pub(super) struct Counts {
    source: &'static str,
    bundle: OnceLock<Option<Bundle>>,
}

impl Counts {
    pub(super) const fn new(source: &'static str) -> Self {
        Self {
            source,
            bundle: OnceLock::new(),
        }
    }

    fn load(&self, tag: &str) -> Option<Bundle> {
        let mut bundle = Bundle::new_concurrent(vec![tag.parse().ok()?]);
        // Only numeric arguments enter these templates. Reorder the complete
        // result once for egui, without inserting invisible isolation markers.
        bundle.set_use_isolating(false);
        bundle
            .add_resource(FluentResource::try_new(self.source.into()).ok()?)
            .ok()?;
        Some(bundle)
    }

    fn render(&self, tag: &str, key: &str, n: usize, formatted: &str) -> Option<String> {
        let bundle = self.bundle.get_or_init(|| self.load(tag)).as_ref()?;
        let pattern = bundle.get_message(key)?.value()?;
        let mut args = FluentArgs::new();
        args.set("count", n);
        args.set("formatted", formatted);
        let mut errors = Vec::new();
        let output = bundle.format_pattern(pattern, Some(&args), &mut errors);
        (errors.is_empty() && output.contains(formatted)).then(|| visual(tag, &output))
    }
}

fn caption(key: &str, n: usize) -> String {
    let formatted = display::count(n);
    SELECTED.with(|selected| {
        let locale = selected.get();
        locale
            .counts
            .render(locale.tag, key, n, &formatted)
            .or_else(|| super::LANGUAGES[0].counts.render("en", key, n, &formatted))
            .unwrap_or(formatted)
    })
}

pub fn selected_downloads(n: usize) -> String {
    caption("selected-downloads", n)
}

pub fn copied_links(n: usize) -> String {
    caption("copied-links", n)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::locale::{LANGUAGES, resolve};

    #[test]
    fn all_captions_render_without_fallback() {
        for locale in &LANGUAGES {
            SELECTED.set(locale);
            for n in [0, 1, 2, 3, 5, 11, 21, 22, 1000, 1234567] {
                let formatted = display::count(n);
                for key in ["copied-links", "selected-downloads"] {
                    let text = locale
                        .counts
                        .render(locale.tag, key, n, &formatted)
                        .unwrap_or_else(|| panic!("{} {key} {n}", locale.tag));
                    assert!(!text.contains(['{', '}', '\u{2068}', '\u{2069}']));
                    assert!(!text.contains(char::is_control));
                    assert!(text.contains(&formatted), "{text}");
                }
            }
        }
        SELECTED.set(resolve("en"));
    }

    #[test]
    fn grammatical_number_and_visible_digits_are_independent() {
        SELECTED.set(resolve("en"));
        assert_eq!(copied_links(1), "1 link copied to clipboard");
        assert_eq!(copied_links(2), "2 links copied to clipboard");
        SELECTED.set(resolve("ru"));
        assert_eq!(selected_downloads(21), "Выбрана 21 загрузка");
        assert_eq!(selected_downloads(22), "Выбрано 22 загрузки");
        assert_eq!(selected_downloads(11), "Выбрано 11 загрузок");
        SELECTED.set(resolve("hi"));
        assert!(copied_links(1234567).contains("12,34,567"));
        SELECTED.set(resolve("en-XA"));
        assert!(selected_downloads(2).ends_with("~]"));
        SELECTED.set(resolve("en"));
    }
}
