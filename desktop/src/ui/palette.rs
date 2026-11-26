use eframe::egui::{Color32, Stroke, Theme, Ui, Visuals};

pub(super) struct Palette {
    pub ink: Color32,
    pub muted: Color32,
    pub surface: Color32,
    pub card: Color32,
    pub line: Color32,
    pub outline: Color32,
    pub tint: Color32,
    pub accent: Color32,
    pub danger: Color32,
    pub danger_fill: Color32,
    pub warning: Color32,
    pub partial: Color32,
    input: Color32,
    hover: Color32,
}

const LIGHT: Palette = Palette {
    ink: Color32::from_rgb(24, 49, 43),
    muted: Color32::from_rgb(77, 99, 92),
    surface: Color32::from_rgb(244, 247, 243),
    card: Color32::WHITE,
    line: Color32::from_rgb(211, 223, 214),
    outline: Color32::from_rgb(211, 223, 214),
    tint: Color32::from_rgb(233, 242, 233),
    accent: Color32::from_rgb(23, 99, 79),
    danger: Color32::from_rgb(156, 46, 43),
    danger_fill: Color32::from_rgb(252, 237, 236),
    warning: Color32::from_rgb(127, 61, 34),
    partial: Color32::from_rgb(123, 79, 12),
    input: Color32::WHITE,
    hover: Color32::from_rgb(220, 238, 224),
};

const DARK: Palette = Palette {
    ink: Color32::from_rgb(230, 242, 236),
    muted: Color32::from_rgb(169, 189, 178),
    surface: Color32::from_rgb(19, 33, 30),
    card: Color32::from_rgb(28, 45, 40),
    line: Color32::from_rgb(61, 87, 77),
    outline: Color32::from_rgb(107, 141, 125),
    tint: Color32::from_rgb(37, 61, 53),
    accent: Color32::from_rgb(130, 215, 178),
    danger: Color32::from_rgb(255, 172, 165),
    danger_fill: Color32::from_rgb(65, 40, 38),
    warning: Color32::from_rgb(255, 202, 140),
    partial: Color32::from_rgb(242, 193, 120),
    input: Color32::from_rgb(23, 37, 33),
    hover: Color32::from_rgb(54, 84, 73),
};

impl Palette {
    pub(super) fn of(ui: &Ui) -> &'static Self {
        if ui.visuals().dark_mode {
            &DARK
        } else {
            &LIGHT
        }
    }

    pub(super) fn for_theme(theme: Theme) -> &'static Self {
        match theme {
            Theme::Light => &LIGHT,
            Theme::Dark => &DARK,
        }
    }

    pub(super) fn visuals(theme: Theme) -> Visuals {
        let palette = Self::for_theme(theme);
        let mut visuals = match theme {
            Theme::Light => Visuals::light(),
            Theme::Dark => Visuals::dark(),
        };
        visuals.override_text_color = Some(palette.ink);
        visuals.weak_text_color = Some(palette.muted);
        visuals.panel_fill = palette.surface;
        visuals.window_fill = palette.card;
        visuals.window_stroke = Stroke::new(1.0, palette.line);
        visuals.faint_bg_color = palette.tint;
        visuals.extreme_bg_color = palette.input;
        visuals.code_bg_color = palette.tint;
        visuals.hyperlink_color = palette.accent;
        visuals.warn_fg_color = palette.warning;
        visuals.error_fg_color = palette.danger;
        visuals.selection.bg_fill = palette.hover;
        visuals.selection.stroke = Stroke::new(1.0, palette.accent);
        visuals.text_cursor.stroke = visuals.selection.stroke;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette.line);
        let inactive = &mut visuals.widgets.inactive;
        inactive.bg_fill = palette.tint;
        inactive.weak_bg_fill = palette.tint;
        inactive.bg_stroke = Stroke::new(1.0, palette.outline);
        for state in [
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
            &mut visuals.widgets.open,
        ] {
            state.bg_fill = palette.hover;
            state.weak_bg_fill = palette.hover;
            state.bg_stroke = Stroke::new(1.0, palette.accent);
        }
        visuals
    }
}
