//! Desktop presentation and keyboard bindings. No engine dependency.
pub mod keys;
pub mod locale;
use drift_core::desktop::{Accent, Desktop, Theme};
use egui::{Color32, Context, Ui, Visuals};
use locale::tr;
const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    theme: Theme,
    pub bg: Color32,
    pub side: Color32,
    pub panel: Color32,
    pub hover: Color32,
    pub line: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub ink: Color32,
    pub red: Color32,
    pub blue: Color32,
    pub amber: Color32,
}
impl Palette {
    pub fn new(desktop: &Desktop, system_light: bool) -> Self {
        let light =
            desktop.theme == Theme::Light || (desktop.theme == Theme::System && system_light);
        let mut colors = if light {
            Self {
                theme: desktop.theme,
                bg: rgb(239, 244, 248),
                side: rgb(225, 234, 241),
                panel: Color32::WHITE,
                hover: rgb(203, 225, 238),
                line: rgb(163, 181, 194),
                text: rgb(19, 34, 45),
                muted: rgb(51, 68, 84),
                accent: rgb(0, 88, 72),
                ink: Color32::WHITE,
                red: rgb(151, 24, 37),
                blue: rgb(15, 63, 142),
                amber: rgb(113, 61, 0),
            }
        } else {
            Self {
                theme: desktop.theme,
                bg: rgb(16, 21, 30),
                side: rgb(21, 28, 39),
                panel: rgb(26, 35, 49),
                hover: rgb(35, 51, 71),
                line: rgb(42, 57, 75),
                text: rgb(237, 244, 253),
                muted: rgb(166, 184, 204),
                accent: rgb(100, 228, 197),
                ink: rgb(14, 41, 38),
                red: rgb(255, 173, 174),
                blue: rgb(141, 187, 255),
                amber: rgb(255, 210, 154),
            }
        };
        if desktop.theme == Theme::Contrast {
            colors.bg = Color32::BLACK;
            colors.side = Color32::BLACK;
            colors.panel = Color32::BLACK;
            colors.line = Color32::WHITE;
            colors.text = Color32::WHITE;
            colors.muted = Color32::WHITE;
        }
        colors.accent = match desktop.accent {
            Accent::Mint => colors.accent,
            Accent::Blue => colors.blue,
            Accent::Amber => colors.amber,
        };
        colors
    }

    pub fn apply(self, ctx: &Context) {
        let mut visuals = if self.ink == Color32::WHITE {
            Visuals::light()
        } else {
            Visuals::dark()
        };
        visuals.panel_fill = self.bg;
        visuals.window_fill = self.panel;
        visuals.extreme_bg_color = self.bg;
        visuals.override_text_color = Some(self.text);
        visuals.weak_text_color = Some(self.muted);
        visuals.warn_fg_color = self.amber;
        visuals.selection.stroke.color = self.accent;
        for widget in [
            &mut visuals.widgets.noninteractive,
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
            &mut visuals.widgets.open,
        ] {
            widget.fg_stroke.color = self.text;
        }
        visuals.widgets.noninteractive.bg_fill = self.panel;
        visuals.widgets.noninteractive.weak_bg_fill = self.panel;
        visuals.widgets.active.bg_fill = self.hover;
        visuals.widgets.active.weak_bg_fill = self.hover;
        visuals.widgets.open.bg_fill = self.hover;
        visuals.widgets.open.weak_bg_fill = self.hover;
        visuals.widgets.inactive.bg_fill = self.panel;
        visuals.widgets.inactive.weak_bg_fill = self.panel;
        visuals.widgets.hovered.bg_fill = self.hover;
        visuals.widgets.hovered.weak_bg_fill = self.hover;
        visuals.selection.bg_fill = self.hover;
        visuals.hyperlink_color = self.accent;
        visuals.error_fg_color = self.red;
        if self.bg == Color32::BLACK {
            visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, self.line);
            visuals.selection.stroke = egui::Stroke::new(2.0, self.accent);
        }
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("drift-colors"), self));
        // egui keeps a separate style for each OS theme. Select the
        // requested style before updating it, even when both palettes
        // currently have the same colors (e.g. Dark and System).
        ctx.set_theme(match self.theme {
            Theme::Dark | Theme::Contrast => egui::ThemePreference::Dark,
            Theme::Light => egui::ThemePreference::Light,
            Theme::System => egui::ThemePreference::System,
        });
        ctx.set_visuals(visuals);
    }
}
pub fn palette(ctx: &Context) -> Palette {
    ctx.data(|d| d.get_temp(egui::Id::unique("drift-colors")))
        .unwrap_or_else(|| Palette::new(&Default::default(), false))
}

pub fn appearance(ui: &mut Ui, d: &mut Desktop) {
    ui.horizontal(|ui| {
        ui.label(tr("Theme"));
        for (theme, label) in [
            (Theme::Dark, tr("Dark")),
            (Theme::Light, tr("Light")),
            (Theme::System, tr("System")),
            (Theme::Contrast, tr("High contrast")),
        ] {
            ui.selectable_value(&mut d.theme, theme, label);
        }
    });
    ui.horizontal(|ui| {
        ui.label("Accent");
        for (accent, label) in [
            (Accent::Mint, "Mint"),
            (Accent::Blue, "Blue"),
            (Accent::Amber, "Amber"),
        ] {
            ui.selectable_value(&mut d.accent, accent, label);
        }
        ui.checkbox(&mut d.compact, "Compact rows");
    });
    ui.add(
        egui::Slider::new(&mut d.zoom, 100..=200)
            .suffix("%")
            .text("Interface scale"),
    );
}

pub fn integration(ui: &mut Ui, d: &mut Desktop) {
    use drift_core::desktop::CloseBehavior;
    ui.checkbox(&mut d.floating, "Floating link drop window");
    ui.checkbox(&mut d.tray, "Show a system tray icon");
    ui.horizontal(|ui| {
        ui.label("When closing the window");
        ui.selectable_value(&mut d.close, CloseBehavior::Exit, "Quit");
        ui.selectable_value(&mut d.close, CloseBehavior::Minimize, "Minimize");
        if ui
            .selectable_value(&mut d.close, CloseBehavior::Tray, "Hide to tray")
            .clicked()
        {
            d.tray = true;
        }
    });
    if !d.tray && d.close == CloseBehavior::Tray {
        d.close = CloseBehavior::Minimize;
    }
    if d.close != CloseBehavior::Exit {
        ui.label("Use Quit to exit. If a tray is unavailable, the window minimizes.");
    }
}

pub fn notifications(ui: &mut Ui, d: &mut Desktop) {
    ui.label(
        "System notifications can appear on your lock screen. Drift omits URLs and file names.",
    );
    ui.horizontal(|ui| {
        ui.checkbox(&mut d.notify_finished, "Download completed");
        ui.add_enabled(
            d.notify_finished,
            egui::Checkbox::new(&mut d.sound_finished, "Play sound"),
        );
    });
    ui.horizontal(|ui| {
        ui.checkbox(&mut d.notify_failed, "Download failed");
        ui.add_enabled(
            d.notify_failed,
            egui::Checkbox::new(&mut d.sound_failed, "Play sound"),
        );
    });
}

#[cfg(test)]
mod contrast {
    use super::*;

    fn luminance(color: Color32) -> f64 {
        assert_eq!(color.a(), 255, "compare opaque colors after compositing");
        let channel = |byte: u8| {
            let value = f64::from(byte) / 255.;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
    }

    #[test]
    fn foreground_contrast_across_desktop_themes_and_widget_states() {
        let mut lowest = f64::INFINITY;
        let mut pairs = 0;
        let mut check = |text: Color32, background: Color32| {
            let (a, b) = (luminance(text), luminance(background));
            let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            assert!(
                ratio >= 4.5,
                "{text:?} over {background:?} gives {ratio:.3}:1"
            );
            lowest = lowest.min(ratio);
            pairs += 1;
        };
        for (theme, light) in [
            (Theme::Light, true),
            (Theme::Dark, false),
            (Theme::Contrast, false),
            (Theme::System, true),
            (Theme::System, false),
        ] {
            for accent in [Accent::Mint, Accent::Blue, Accent::Amber] {
                let colors = Palette::new(
                    &Desktop {
                        theme,
                        accent,
                        ..Desktop::default()
                    },
                    light,
                );
                let ctx = Context::default();
                ctx.options_mut(|options| {
                    options.fallback_theme = if light {
                        egui::Theme::Light
                    } else {
                        egui::Theme::Dark
                    }
                });
                colors.apply(&ctx);
                let v = &ctx.global_style().visuals;
                assert_eq!(v.panel_fill, colors.bg);
                check(colors.ink, colors.accent);
                for background in [colors.bg, colors.side, colors.panel, colors.hover] {
                    for foreground in [
                        colors.text,
                        colors.muted,
                        colors.accent,
                        colors.red,
                        colors.blue,
                        colors.amber,
                    ] {
                        check(foreground, background);
                    }
                }
                for state in [
                    v.widgets.noninteractive,
                    v.widgets.inactive,
                    v.widgets.hovered,
                    v.widgets.active,
                    v.widgets.open,
                ] {
                    for background in [state.bg_fill, state.weak_bg_fill] {
                        check(state.text_color(), background);
                        check(v.text_color(), background);
                        check(v.weak_text_color(), background);
                    }
                }
                for text in [
                    v.selection.stroke.color,
                    v.text_color(),
                    v.weak_text_color(),
                ] {
                    check(text, v.selection.bg_fill);
                }
                for text in [v.hyperlink_color, v.warn_fg_color, v.error_fg_color] {
                    check(text, v.window_fill);
                }
            }
        }
        println!("Verified {pairs} foreground/background checks, minimum {lowest:.3}:1.");
    }
}
