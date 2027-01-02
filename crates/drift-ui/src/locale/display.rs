//! Format display-only values. Keep editable text and protocol data untouched.
use super::SELECTED;

type Text = &'static str;

#[derive(Clone, Copy)]
struct Format {
    date: Text,
    digits: Text,
    decimal: Text,
    percent: Text,
    group: Text,
    step: usize,
    min_digits: usize,
}

impl Format {
    const fn new(
        date: Text,
        digits: Text,
        decimal: Text,
        percent: Text,
        group: Text,
        step: usize,
        min_digits: usize,
    ) -> Self {
        Self {
            date,
            digits,
            decimal,
            percent,
            group,
            step,
            min_digits,
        }
    }

    fn for_tag(tag: &str) -> Self {
        include!("../formats.rs")
    }

    fn digits(self, value: String) -> String {
        if self.digits == "0123456789" {
            return value;
        }
        value
            .chars()
            .map(|c| match c.to_digit(10) {
                Some(n) => self.digits.chars().nth(n as usize).unwrap_or(c),
                None => c,
            })
            .collect()
    }

    fn count(self, value: usize) -> String {
        let mut text = value.to_string();
        if text.len() >= self.min_digits {
            let mut pos = text.len() - 3;
            while pos != 0 {
                text.insert_str(pos, self.group);
                pos = pos.saturating_sub(self.step);
            }
        }
        self.digits(text)
    }

    fn number(self, text: String) -> String {
        self.digits(if self.decimal == "." {
            text
        } else {
            text.replace('.', self.decimal)
        })
    }

    fn percent(self, text: String) -> String {
        self.percent.replace('#', &self.number(text))
    }
}

fn current() -> Format {
    SELECTED.with(|locale| Format::for_tag(locale.get().tag))
}

pub fn timestamp(render: impl FnOnce(Text) -> String) -> String {
    let fmt = current();
    fmt.digits(render(fmt.date))
}

pub fn count(n: usize) -> String {
    current().count(n)
}

pub fn number(text: String) -> String {
    current().number(text)
}

pub fn percent(text: String) -> String {
    current().percent(text)
}

#[test]
fn registered_locales_have_complete_display_conventions() {
    for tag in super::tags() {
        let format = Format::for_tag(tag);
        assert_eq!(format.digits.chars().count(), 10);
        assert_eq!(format.percent.matches('#').count(), 1);
        for component in ["%Y", "%m", "%d", "%H", "%M"] {
            assert_eq!(format.date.matches(component).count(), 1);
        }
        assert_eq!(format.count(42), format.digits("42".into()));
        assert!(!format.count(usize::MAX).starts_with(format.group));
    }
    let fr = Format::for_tag("fr");
    assert_eq!(fr.date, "%d/%m/%Y %H:%M");
    assert_eq!(fr.percent("12.5".into()), "12,5\u{a0}%");
    assert_eq!(fr.count(12345), "12\u{202f}345");
    assert_eq!(Format::for_tag("hi").count(12345678), "1,23,45,678");
    assert_eq!(Format::for_tag("tr").percent("54".into()), "%54");
    assert_eq!(Format::for_tag("fa").percent("12.5".into()), "۱۲٫۵٪");
    assert_eq!(Format::for_tag("es").count(1234), "1234");
    assert_eq!(Format::for_tag("es").count(12345), "12.345");
    assert_eq!(Format::for_tag("ja").date, "%Y/%m/%d %H:%M");
}
