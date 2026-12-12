use drift_core::appearance::{Accent, Appearance, Density, Scale, Theme};
use eframe::egui::{self, Color32, Stroke};

pub(super) fn apply(ctx: &egui::Context, appearance: Appearance) {
    ctx.set_theme(match appearance.theme {
        Theme::System => egui::ThemePreference::System,
        Theme::Light => egui::ThemePreference::Light,
        Theme::Dark => egui::ThemePreference::Dark,
    });
    ctx.set_visuals_of(egui::Theme::Dark, visuals(egui::Theme::Dark, appearance));
    ctx.set_visuals_of(egui::Theme::Light, visuals(egui::Theme::Light, appearance));
    ctx.set_zoom_factor(f32::from(appearance.scale.percent()) / 100.0);
}

fn visuals(theme: egui::Theme, appearance: Appearance) -> egui::Visuals {
    let mut visuals = match theme {
        egui::Theme::Dark => egui::Visuals::dark(),
        egui::Theme::Light => egui::Visuals::light(),
    };
    let rgb = Color32::from_rgb;
    let (base, side, panel, selected, border, text, muted, error, warning) =
        match (theme, appearance.high_contrast) {
            (egui::Theme::Dark, false) => (
                rgb(16, 21, 30),
                rgb(21, 28, 39),
                rgb(26, 35, 49),
                rgb(35, 51, 71),
                rgb(42, 57, 75),
                rgb(237, 244, 253),
                rgb(166, 184, 204),
                rgb(255, 173, 174),
                rgb(255, 210, 154),
            ),
            (egui::Theme::Light, false) => (
                rgb(247, 249, 253),
                rgb(232, 239, 247),
                Color32::WHITE,
                rgb(215, 227, 243),
                rgb(172, 189, 210),
                rgb(21, 32, 47),
                rgb(65, 82, 102),
                rgb(156, 21, 35),
                rgb(112, 61, 7),
            ),
            (egui::Theme::Dark, true) => (
                Color32::BLACK,
                rgb(15, 15, 15),
                rgb(10, 10, 10),
                rgb(31, 45, 61),
                Color32::WHITE,
                Color32::WHITE,
                Color32::WHITE,
                rgb(255, 173, 174),
                rgb(255, 210, 154),
            ),
            (egui::Theme::Light, true) => (
                Color32::WHITE,
                rgb(244, 244, 244),
                Color32::WHITE,
                rgb(218, 230, 245),
                Color32::BLACK,
                Color32::BLACK,
                Color32::BLACK,
                rgb(145, 0, 24),
                rgb(104, 51, 0),
            ),
        };
    let accent = match (theme, appearance.accent) {
        (egui::Theme::Dark, Accent::Mint) => rgb(100, 228, 197),
        (egui::Theme::Dark, Accent::Blue) => rgb(146, 196, 255),
        (egui::Theme::Dark, Accent::Amber) => rgb(255, 209, 133),
        (egui::Theme::Light, Accent::Mint) => rgb(0, 96, 77),
        (egui::Theme::Light, Accent::Blue) => rgb(24, 77, 151),
        (egui::Theme::Light, Accent::Amber) => rgb(115, 65, 0),
    };
    visuals.panel_fill = base;
    visuals.window_fill = panel;
    visuals.extreme_bg_color = base;
    visuals.faint_bg_color = side;
    visuals.window_stroke = Stroke::new(1.0, border);
    visuals.override_text_color = Some(text);
    visuals.weak_text_color = Some(muted);
    visuals.hyperlink_color = accent;
    visuals.error_fg_color = error;
    visuals.warn_fg_color = warning;
    visuals.selection.bg_fill = selected;
    visuals.selection.stroke = Stroke::new(1.0, accent);
    visuals.widgets.inactive.bg_fill = panel;
    visuals.widgets.inactive.weak_bg_fill = panel;
    visuals.widgets.hovered.bg_fill = selected;
    visuals.widgets.hovered.weak_bg_fill = selected;
    if appearance.high_contrast {
        for widget in [
            &mut visuals.widgets.noninteractive,
            &mut visuals.widgets.inactive,
        ] {
            widget.bg_stroke = Stroke::new(1.0, border);
        }
        for widget in [
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
            &mut visuals.widgets.open,
        ] {
            widget.bg_stroke = Stroke::new(2.0, accent);
            widget.bg_fill = selected;
            widget.weak_bg_fill = selected;
        }
    }
    visuals
}

pub(super) fn accent_ink(visuals: &egui::Visuals) -> Color32 {
    if visuals.dark_mode {
        Color32::from_rgb(14, 41, 38)
    } else {
        Color32::WHITE
    }
}

pub(super) fn settings(ui: &mut egui::Ui, appearance: &mut Appearance) {
    ui.collapsing("Appearance", |ui| {
        ui.horizontal(|ui| {
            ui.label("Theme");
            ui.selectable_value(&mut appearance.theme, Theme::System, "System");
            ui.selectable_value(&mut appearance.theme, Theme::Light, "Light");
            ui.selectable_value(&mut appearance.theme, Theme::Dark, "Dark");
        });
        ui.horizontal(|ui| {
            ui.label("Accent");
            ui.selectable_value(&mut appearance.accent, Accent::Mint, "Mint");
            ui.selectable_value(&mut appearance.accent, Accent::Blue, "Blue");
            ui.selectable_value(&mut appearance.accent, Accent::Amber, "Amber");
        });
        ui.checkbox(&mut appearance.high_contrast, "High contrast");
        ui.horizontal(|ui| {
            ui.label("Download list density");
            ui.selectable_value(&mut appearance.density, Density::Compact, "Compact");
            ui.selectable_value(&mut appearance.density, Density::Comfortable, "Comfortable");
        });
        ui.horizontal(|ui| {
            ui.label("Interface scale");
            egui::ComboBox::from_id_salt("interface-scale")
                .selected_text(format!("{}%", appearance.scale.percent()))
                .show_ui(ui, |ui| {
                    for scale in [
                        Scale::Normal,
                        Scale::Large,
                        Scale::Larger,
                        Scale::ExtraLarge,
                        Scale::Double,
                    ] {
                        ui.selectable_value(
                            &mut appearance.scale,
                            scale,
                            format!("{}%", scale.percent()),
                        );
                    }
                });
        });
        if ui.button("Restore appearance defaults").clicked() {
            *appearance = Appearance::default();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Color32) -> f64 {
        let linear = |channel: u8| {
            let value = f64::from(channel) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
    }

    fn contrast(a: Color32, b: Color32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_and_accent_choices_meet_normal_text_contrast() {
        for theme in [egui::Theme::Dark, egui::Theme::Light] {
            for high_contrast in [false, true] {
                for accent in [Accent::Mint, Accent::Blue, Accent::Amber] {
                    let appearance = Appearance {
                        accent,
                        high_contrast,
                        ..Appearance::default()
                    };
                    let style = visuals(theme, appearance);
                    for background in [
                        style.panel_fill,
                        style.window_fill,
                        style.faint_bg_color,
                        style.selection.bg_fill,
                    ] {
                        for foreground in [
                            style.text_color(),
                            style.weak_text_color(),
                            style.hyperlink_color,
                            style.warn_fg_color,
                            style.error_fg_color,
                        ] {
                            assert!(contrast(background, foreground) >= 4.5);
                        }
                    }
                    assert!(contrast(accent_ink(&style), style.hyperlink_color) >= 4.5);
                }
            }
        }
    }
}
