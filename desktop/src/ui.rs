use crate::local::Endpoint;
use crate::{
    dial_digits, endpoint_configured, Attempt, ConnectionTest, DeleteRequest, Desktop, FaxDocument,
    HistoryEntry, Picker, ProfileTab, Screen,
};
use eframe::egui::{
    self, Align, Button, Color32, ComboBox, CornerRadius, Frame, Image, Margin, RichText,
    ScrollArea, Stroke, TextEdit, Ui, Vec2,
};
use openfax::{archive::Language, document::Resolution, workflow::Progress, Outcome};
use std::path::Path;

mod palette;
use palette::Palette;

const PRIMARY_ACTION: Color32 = Color32::from_rgb(23, 99, 79);
const DESTRUCTIVE_ACTION: Color32 = Color32::from_rgb(127, 61, 34);
const SIDEBAR: Color32 = Color32::from_rgb(19, 43, 39);
const SIDEBAR_LIGHT: Color32 = Color32::from_rgb(207, 228, 216);
const SIDEBAR_MUTED: Color32 = Color32::from_rgb(156, 183, 169);
const SIDEBAR_HIGHLIGHT: Color32 = Color32::from_rgb(43, 83, 71);
const PROFILE_COLUMN_WIDTH: f32 = 190.0;

pub fn configure(ctx: &egui::Context) {
    ctx.options_mut(|options| {
        options.theme_preference = egui::ThemePreference::System;
        options.fallback_theme = egui::Theme::Light;
    });
    // Register both styles before the OS theme arrives with the first frame.
    for theme in [egui::Theme::Light, egui::Theme::Dark] {
        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = Vec2::new(10.0, 8.0);
            style.spacing.interact_size.y = 34.0;
            style.spacing.button_padding = Vec2::new(12.0, 6.0);
            style.visuals = Palette::visuals(theme);
        });
    }
}

impl Desktop {
    pub(crate) fn render(&mut self, ctx: &egui::Context) {
        let compact = ctx.screen_rect().width() < 850.0;
        if compact {
            egui::TopBottomPanel::top("navigation")
                .frame(nav_frame())
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        self.brand(ui);
                        self.navigation(ui, false);
                    });
                });
            egui::TopBottomPanel::bottom("version")
                .frame(
                    Frame::new()
                        .fill(SIDEBAR)
                        .inner_margin(Margin::symmetric(16, 5)),
                )
                .show(ctx, |ui| self.version_footer(ui));
        } else {
            egui::SidePanel::left("navigation")
                .exact_width(216.0)
                .frame(nav_frame())
                .show(ctx, |ui| {
                    self.brand(ui);
                    ui.add_space(39.0);
                    self.navigation(ui, true);
                    ui.with_layout(egui::Layout::bottom_up(Align::Min), |ui| {
                        self.version_footer(ui);
                    });
                });
        }

        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(ctx.style().visuals.panel_fill)
                    .inner_margin(24),
            )
            .show(ctx, |ui| {
                ui.set_max_width(ui.available_width().min(1150.0));
                match self.screen {
                    Screen::Send => self.send_screen(ui),
                    Screen::Settings => self.settings_screen(ui),
                    Screen::History => {
                        ScrollArea::vertical()
                            .id_salt("history")
                            .auto_shrink([false, false])
                            .show(ui, |ui| self.history_screen(ui))
                            .inner
                    }
                }
            });
        self.render_enlarged_preview(ctx);
    }

    fn version_footer(&self, ui: &mut Ui) {
        let version = format!(
            "v{} · {}",
            env!("CARGO_PKG_VERSION"),
            self.update_channel_label()
        );
        ui.add(
            egui::Label::new(RichText::new(&version).size(12.0).color(SIDEBAR_MUTED)).truncate(),
        )
        .on_hover_text(version);
    }

    fn brand(&self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.add(Image::new(&self.brand_icon).fit_to_exact_size(Vec2::splat(34.0)));
            ui.label(
                RichText::new("OpenFax")
                    .size(23.0)
                    .strong()
                    .color(Color32::WHITE),
            );
            let label = self.language().text(
                "OpenFax repository on GitHub",
                "OpenFax-Repository auf GitHub öffnen",
            );
            ui.scope(|ui| {
                ui.spacing_mut().button_padding = Vec2::splat(5.0);
                let icon = Image::new(&self.github_icon)
                    .fit_to_exact_size(Vec2::splat(16.0))
                    .tint(SIDEBAR_LIGHT);
                let response = ui.add(
                    Button::new(icon)
                        .min_size(Vec2::splat(28.0))
                        .frame_when_inactive(false)
                        .fill(SIDEBAR_HIGHLIGHT),
                );
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), label)
                });
                if response
                    .on_hover_text(label)
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(format!(
                        "https://github.com/{}",
                        crate::update::DEFAULT_REPO
                    )));
                }
            });
        });
    }

    fn navigation(&mut self, ui: &mut Ui, vertical: bool) {
        let lang = self.language();
        for (screen, label) in [
            (Screen::Send, "Send"),
            (Screen::History, "History"),
            (Screen::Settings, "Settings"),
        ] {
            let selected = self.screen == screen;
            let text = RichText::new(tr(lang, label))
                .size(15.0)
                .strong()
                .color(if selected {
                    Color32::WHITE
                } else {
                    SIDEBAR_LIGHT
                });
            let button = Button::new(text)
                .fill(if selected { SIDEBAR_HIGHLIGHT } else { SIDEBAR })
                .stroke(Stroke::NONE);
            let size = Vec2::new(if vertical { ui.available_width() } else { 98.0 }, 40.0);
            if ui.add_sized(size, button.selected(selected)).clicked() && !selected {
                self.screen = screen;
                self.page = 0;
            }
        }
    }

    fn send_screen(&mut self, ui: &mut Ui) {
        if self.show_result {
            self.send_result(ui);
            return;
        }
        let lang = self.language();
        heading(ui, tr(lang, "Send a fax"));
        let wide = ui.available_width() >= 740.0;
        self.send_actions(ui, wide);
        ui.separator();

        let document = self.document.clone();
        if wide {
            ui.columns(2, |columns| {
                self.send_form_scroll(&mut columns[0]);
                self.preview_card(&mut columns[1], document.as_ref());
            });
        } else if self.compact_preview {
            self.preview_card(ui, document.as_ref());
        } else {
            self.send_form_scroll(ui);
        }
    }

    fn send_form_scroll(&mut self, ui: &mut Ui) {
        ScrollArea::vertical()
            .id_salt("send-form")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.running() {
                    if let Some(attempt) = self.attempts.last() {
                        attempt_details(ui, self.language(), attempt);
                    }
                } else {
                    self.compose(ui);
                }
            });
    }

    fn send_actions(&mut self, ui: &mut Ui, wide: bool) {
        let lang = self.language();
        if let Some(attempt) = self.attempts.last().filter(|attempt| !attempt.done) {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(RichText::new(attempt_status(lang, attempt)).strong());
                supporting(
                    ui,
                    format!("{} · {}", attempt.recipient, attempt.document.name()),
                );
            });
            if let Some((event, elapsed)) = attempt.timeline.last() {
                ui.label(format!(
                    "{} · {:.1} s",
                    progress_label(lang, event),
                    elapsed.as_secs_f32()
                ));
            }
        }
        ui.horizontal_wrapped(|ui| {
            if self.running() {
                let aborting = self
                    .cancellation
                    .as_ref()
                    .is_some_and(|cancel| cancel.is_requested());
                if ui
                    .add_enabled(!aborting, Button::new(tr(lang, "Abort fax")))
                    .clicked()
                {
                    self.request_abort(false);
                }
                if aborting {
                    supporting(ui, tr(lang, "Aborting fax…"));
                }
            } else {
                let send = Button::new(
                    RichText::new(tr(lang, "Send fax"))
                        .color(Color32::WHITE)
                        .strong(),
                )
                .fill(PRIMARY_ACTION);
                if ui.add_enabled(self.ready(), send).clicked() {
                    self.compact_preview = false;
                    self.start(ui.ctx());
                }
                if let Some(reason) = self.send_blocker() {
                    supporting(ui, tr(lang, reason));
                }
            }

            if !wide {
                let setup = if self.running() {
                    tr(lang, "Transmission timeline")
                } else {
                    tr(lang, "Fax setup")
                };
                ui.selectable_value(&mut self.compact_preview, false, setup);
                ui.selectable_value(&mut self.compact_preview, true, tr(lang, "Fax preview"));
            }
        });
    }

    fn send_result(&mut self, ui: &mut Ui) {
        let lang = self.language();
        let Some(attempt) = self.attempts.last() else {
            return;
        };
        let status = attempt_status(lang, attempt);
        let outcome = attempt.outcome();
        let title = attempt.document.name();
        let recipient = attempt.recipient.clone();
        let report = attempt.report.clone();
        let error = attempt.error.clone();
        heading(ui, tr(lang, "Transmission result"));
        ui.add_space(6.0);
        card(ui).show(ui, |ui| {
            full_width(ui);
            status_label(ui, status, outcome);
            ui.label(title);
            supporting(
                ui,
                format!("{} · {recipient}", tr(lang, "Recipient number")),
            );
            if let Some(error) = error {
                ui.label(RichText::new(error).color(Palette::of(ui).warning));
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(report) = report {
                    if ui.button(tr(lang, "Open report")).clicked() {
                        self.open_report(&report);
                    }
                }
                if ui.button(tr(lang, "New fax")).clicked() {
                    self.new_fax();
                }
            });
        });
        if self.show_result {
            if let Some(attempt) = self.attempts.last() {
                ui.add_space(14.0);
                attempt_details(ui, lang, attempt);
            }
        }
    }

    fn compose(&mut self, ui: &mut Ui) {
        let lang = self.language();
        let active = self.running();
        card(ui).show(ui, |ui| {
            full_width(ui);
            heading(ui, tr(lang, "Document"));
            ui.add_space(4.0);
            Frame::new().fill(Palette::of(ui).surface).stroke(Stroke::new(1.0, Palette::of(ui).line)).corner_radius(9).inner_margin(12).show(ui, |ui| {
                full_width(ui);
                let name = self.source.as_ref().and_then(|path| path.file_name()).map_or_else(
                    || tr(lang, "Drop a PDF here").into(),
                    |name| name.to_string_lossy().into_owned(),
                );
                ui.add(egui::Label::new(RichText::new(name).size(16.0).strong()).truncate());
                if let Some(document) = &self.document {
                    supporting(ui, format!("{} · {}", page_label(lang, document.page_count()), lang.text("or drop another PDF", "oder ein anderes PDF ablegen")));
                } else if self.preparing {
                    supporting(ui, tr(lang, "Preparing fax preview…"));
                } else {
                    supporting(ui, tr(lang, "Choose a PDF to send."));
                }
                if ui.add_enabled(!active && !self.picker_open, Button::new(tr(lang, "Choose PDF…"))).clicked() {
                    self.pick(ui.ctx(), Picker::Document);
                }
            });
            if let Some(error) = &self.error {
                ui.label(RichText::new(error).color(Palette::of(ui).warning));
            }
            ui.add_space(10.0);
            ui.separator();
            ui.add_space(5.0);
            heading(ui, tr(lang, "Delivery"));
            ui.add_enabled_ui(!active, |ui| {
                let recipient_label = ui.label(RichText::new(tr(lang, "Recipient number")).strong());
                ui.add_sized([ui.available_width(), 34.0], TextEdit::singleline(&mut self.recipient).hint_text(tr(lang, "Enter the receiving fax number")).vertical_align(Align::Center))
                    .labelled_by(recipient_label.id);
                if !self.recipient.is_empty() && dial_digits(&self.recipient).is_none() {
                    ui.label(RichText::new(tr(lang, "Enter up to 32 dialing digits. Spaces, brackets, and hyphens are allowed.")).color(Palette::of(ui).warning));
                }
                text_field(
                    ui,
                    tr(lang, "Recipient name for fax imprint"),
                    &mut self.recipient_name,
                    false,
                );
                self.connection_fields(ui);
                ui.collapsing(tr(lang, "Advanced for this fax"), |ui| {
                    self.fax_options(ui);
                });
            });
        });
    }

    fn connection_fields(&mut self, ui: &mut Ui) {
        let lang = self.language();

        let previous = self.endpoint;
        let label = ui.label(tr(lang, "Sending profile"));
        let selected = self
            .endpoint
            .and_then(|index| self.settings.endpoints.get(index));
        ComboBox::from_id_salt("send-endpoint")
            .width(ui.available_width())
            .selected_text(selected.map_or(tr(lang, "Select a sending profile"), endpoint_label))
            .show_ui(ui, |ui| {
                for (index, endpoint) in self.settings.endpoints.iter().enumerate() {
                    ui.selectable_value(&mut self.endpoint, Some(index), endpoint_label(endpoint));
                }
            })
            .response
            .labelled_by(label.id);
        if previous != self.endpoint {
            self.select_endpoint(self.endpoint);
        }
        if let Some(endpoint) = self.selected_endpoint() {
            if endpoint_configured(endpoint) {
                supporting(ui, &endpoint.host);
            } else {
                supporting(
                    ui,
                    tr(
                        lang,
                        "Set the registrar, SIP username, and password in Settings.",
                    ),
                );
            }
        }
        if ui
            .button(tr(lang, "Manage sending profiles and archive…"))
            .clicked()
        {
            self.screen = Screen::Settings;
        }
        if self.settings.archive_root.as_os_str().is_empty() {
            supporting(ui, tr(lang, "Choose an archive folder in Settings."));
        }
    }

    fn fax_options(&mut self, ui: &mut Ui) {
        let lang = self.language();
        let mut report = self
            .report_override
            .unwrap_or_else(|| self.report_language());
        let mut use_report = self.report_override.is_some();
        ui.checkbox(&mut use_report, tr(lang, "Override report language"));
        if use_report {
            language_picker(ui, &mut report);
        }
        self.report_override = use_report.then_some(report);

        if let Some(default_imprint) = self
            .selected_endpoint()
            .map(|endpoint| endpoint.imprint.clone())
        {
            route_picker(ui, lang, "job-route", &mut self.route);
            let label = ui.label(tr(lang, "Maximum fax resolution"));
            ComboBox::from_id_salt("resolution")
                .width(ui.available_width())
                .selected_text(
                    self.resolution
                        .map_or(tr(lang, "Automatic"), |grid| resolution_label(lang, grid)),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.resolution, None, tr(lang, "Automatic"));
                    for grid in Resolution::BEST_FIRST {
                        ui.selectable_value(
                            &mut self.resolution,
                            Some(grid),
                            resolution_label(lang, grid),
                        );
                    }
                })
                .response
                .labelled_by(label.id);
            ui.add_enabled_ui(self.resolution.is_some(), |ui| {
                ui.checkbox(
                    &mut self.strict_resolution,
                    tr(lang, "Require this exact resolution"),
                );
            });
            let mut custom = self.imprint_override.is_some();
            ui.checkbox(&mut custom, tr(lang, "Override fax header and footer"));
            if custom {
                let imprint = self.imprint_override.get_or_insert(default_imprint);
                imprint_fields(ui, lang, imprint);
            } else {
                self.imprint_override = None;
            }
        }
    }

    pub(crate) fn render_close_prompt(&mut self, ctx: &egui::Context) {
        if !self.close_prompt || !self.running() {
            self.close_prompt = false;
            return;
        }
        let lang = self.language();
        egui::Modal::new(egui::Id::new("active-fax-close")).show(ctx, |ui| {
            ui.heading(tr(lang, "Fax transmission in progress"));
            ui.label(tr(lang, "Aborting requests call cleanup and saves available evidence. Closing immediately can leave delivery uncertain and the archive incomplete."));
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr(lang, "Keep open")).clicked() {
                    self.close_after_abort = false;
                    self.close_prompt = false;
                }
                if ui.button(tr(lang, "Abort and close")).clicked() {
                    self.request_abort(true);
                    self.close_prompt = false;
                }
                if ui.button(tr(lang, "Force close")).clicked() {
                    self.force_close = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        });
    }

    fn settings_screen(&mut self, ui: &mut Ui) {
        let lang = self.language();
        let save = egui::TopBottomPanel::bottom("settings-actions")
            .resizable(false)
            .frame(
                card(ui)
                    .inner_margin(Margin::symmetric(12, 8))
                    .outer_margin(Margin {
                        top: 8,
                        ..Margin::ZERO
                    }),
            )
            .show_inside(ui, |ui| self.settings_actions(ui, lang))
            .inner;
        ScrollArea::vertical()
            .id_salt("settings")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                screen_header(
                    ui,
                    tr(lang, "Settings"),
                    tr(
                        lang,
                        "Configure sending profiles, language, and the archive report.",
                    ),
                );
                if self.source.is_some() && ui.available_width() >= 740.0 {
                    let document = self.document.clone();
                    ui.columns(2, |columns| {
                        self.settings_form(&mut columns[0], lang);
                        self.preview_card(&mut columns[1], document.as_ref());
                    });
                } else {
                    self.settings_form(ui, lang);
                }
            });
        if save {
            self.save_settings(ui.ctx());
        }
    }

    fn settings_profiles(&mut self, ui: &mut Ui, lang: Language) {
        full_width(ui);
        heading(ui, tr(lang, "SIP sending profiles"));
        let previous_profile = self.edit_endpoint;
        ui.horizontal_wrapped(|ui| {
            let selected = self
                .edit_endpoint
                .and_then(|i| self.settings.endpoints.get(i));
            ComboBox::from_id_salt("edit-endpoint")
                .width(ui.available_width().min(250.0))
                .selected_text(
                    selected.map_or(tr(lang, "Select a sending profile"), endpoint_label),
                )
                .show_ui(ui, |ui| {
                    for (index, endpoint) in self.settings.endpoints.iter().enumerate() {
                        ui.selectable_value(
                            &mut self.edit_endpoint,
                            Some(index),
                            endpoint_label(endpoint),
                        );
                    }
                });
            if ui.button(tr(lang, "Add sending profile")).clicked() {
                self.edit_endpoint = Some(self.settings.endpoints.len());
                self.profile_tab = ProfileTab::Connection;
                self.settings
                    .endpoints
                    .push(Endpoint::new_sip(tr(lang, "New sending profile")));
                if self.endpoint.is_none() {
                    self.select_endpoint(self.edit_endpoint);
                }
            }
        });
        if self.edit_endpoint != previous_profile {
            self.connection_test.invalidate();
        }

        let Some(index) = self.edit_endpoint else {
            return;
        };
        let Some(endpoint) = self.settings.endpoints.get_mut(index) else {
            return;
        };
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            for (tab, label) in [
                (ProfileTab::Connection, tr(lang, "Connection")),
                (ProfileTab::Templates, tr(lang, "Header and footer")),
                (ProfileTab::Appearance, tr(lang, "Print appearance")),
            ] {
                ui.selectable_value(&mut self.profile_tab, tab, label);
            }
        });
        ui.separator();
        let changed = ui
            .push_id((index, self.profile_tab), |ui| {
                match self.profile_tab {
                    ProfileTab::Connection => return profile_connection_fields(ui, lang, endpoint),
                    ProfileTab::Templates => imprint_templates(ui, lang, &mut endpoint.imprint),
                    ProfileTab::Appearance => imprint_appearance(ui, lang, &mut endpoint.imprint),
                }
                false
            })
            .inner;
        if self.profile_tab != ProfileTab::Connection {
            return;
        }
        if changed {
            self.connection_test.invalidate();
        }
        self.connection_test_controls(ui, lang);
        ui.separator();
        let endpoint = &mut self.settings.endpoints[index];
        let previous_route = endpoint.route;
        ui.push_id(index, |ui| {
            route_picker(ui, lang, "device-route", &mut endpoint.route);
        });
        if self.endpoint == Some(index) && endpoint.route != previous_route {
            self.route = endpoint.route;
        }
        ui.add_space(6.0);
        let palette = Palette::of(ui);
        let remove =
            Button::new(RichText::new(tr(lang, "Remove sending profile")).color(palette.danger))
                .fill(palette.danger_fill)
                .stroke(Stroke::new(1.0, palette.danger));
        if ui.add(remove).clicked() {
            self.connection_test.invalidate();
            self.settings.endpoints.remove(index);
            self.edit_endpoint = None;
            if self.endpoint == Some(index) {
                let replacement = (!self.settings.endpoints.is_empty()).then_some(0);
                self.select_endpoint(replacement);
            } else if let Some(selected) =
                self.endpoint.as_mut().filter(|selected| **selected > index)
            {
                *selected -= 1;
            }
        }
    }

    fn connection_test_controls(&mut self, ui: &mut Ui, lang: Language) {
        ui.horizontal_wrapped(|ui| {
            let test = ui.add_enabled(
                self.can_test_connection(),
                Button::new(tr(lang, "Test connection")),
            );
            let test = if self.edited_endpoint().is_some_and(endpoint_configured) {
                test.on_hover_text(tr(lang, "Checks SIP registration with the current credentials."))
            } else {
                test.on_disabled_hover_text(tr(lang, "Enter a valid registrar address, SIP username, and password to test the connection."))
            };
            if test.clicked() {
                self.test_connection(ui.ctx());
            }
            if self.connection_test.running() {
                ui.spinner();
                supporting(ui, tr(lang, "Testing SIP registration…"));
            }
        });
        match &self.connection_test {
            ConnectionTest::Finished(Ok(check)) => {
                let message = format!(
                    "{} {} · {}",
                    tr(lang, "SIP registration confirmed at"),
                    check.registrar,
                    tr(lang, "Temporary contact removed"),
                );
                ui.colored_label(Palette::of(ui).accent, message);
            }
            ConnectionTest::Finished(Err(error)) => {
                ui.colored_label(Palette::of(ui).danger, tr(lang, "Connection test failed."));
                supporting(ui, error.to_string());
            }
            _ => {}
        }
    }

    fn settings_actions(&self, ui: &mut Ui, lang: Language) -> bool {
        let save = ui
            .horizontal_wrapped(|ui| {
                let enabled = !self.running()
                    && !self.loading_passwords
                    && !self.saving_settings
                    && !self.picker_open;
                let save = Button::new(
                    RichText::new(tr(lang, "Save settings"))
                        .color(Color32::WHITE)
                        .strong(),
                )
                .fill(PRIMARY_ACTION);
                let clicked = ui.add_enabled(enabled, save).clicked();
                if let Ok(path) = crate::local::settings_path() {
                    ui.vertical(|ui| {
                        supporting(ui, tr(lang, "Settings file"));
                        ui.add(
                            egui::Label::new(
                                RichText::new(path_label(&path)).color(Palette::of(ui).muted),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    });
                }
                clicked
            })
            .inner;
        if self.loading_passwords {
            supporting(ui, tr(lang, "Loading SIP passwords…"));
        } else if self.saving_settings {
            supporting(ui, tr(lang, "Saving settings…"));
        } else if let Some(notice) = &self.settings_notice {
            supporting(ui, notice);
        }
        save
    }

    fn settings_form(&mut self, ui: &mut Ui, lang: Language) {
        ui.add_enabled_ui(
            !self.running() && !self.loading_passwords && !self.saving_settings,
            |ui| {
                card(ui).show(ui, |ui| self.settings_profiles(ui, lang));
                ui.add_space(12.0);
                card(ui).show(ui, |ui| {
                    full_width(ui);
                    heading(ui, tr(lang, "Language and archive"));
                    ui.label(tr(lang, "Interface language"));
                    language_picker(ui, self.settings.gui_language.get_or_insert(lang));
                    ui.label(tr(lang, "PDF report language"));
                    language_picker(
                        ui,
                        self.settings
                            .report_language
                            .get_or_insert(Language::English),
                    );
                    ui.separator();
                    ui.label(tr(lang, "PDF report date and time"));
                    ui.push_id("report-date-time", |ui| {
                        date_time_fields(
                            ui,
                            lang,
                            self.settings
                                .report_date_time
                                .get_or_insert_with(Default::default),
                        );
                    });
                    ui.separator();
                    ui.label(tr(lang, "Fax header and footer date and time"));
                    let fax_default = self.settings.fax_date_time();
                    ui.push_id("fax-date-time", |ui| {
                        date_time_fields(
                            ui,
                            lang,
                            self.settings.fax_date_time.get_or_insert(fax_default),
                        );
                    });
                    ui.separator();
                    if ui
                        .add_enabled(
                            !self.picker_open,
                            Button::new(tr(lang, "Choose archive folder…")),
                        )
                        .clicked()
                    {
                        self.pick(ui.ctx(), Picker::Archive);
                    }
                    if !self.settings.archive_root.as_os_str().is_empty() {
                        supporting(ui, path_label(&self.settings.archive_root));
                    }
                });
                ui.add_space(12.0);
                card(ui).show(ui, |ui| {
                    full_width(ui);
                    self.render_update_settings(ui);
                });
            },
        );
    }

    fn preview_card(&mut self, ui: &mut Ui, document: Option<&FaxDocument>) {
        let lang = self.language();
        card(ui).show(ui, |ui| {
            full_width(ui);
            heading(ui, tr(lang, "Fax preview"));
            if self.preparing && self.screen != Screen::History {
                supporting(ui, tr(lang, "Rendering PDF…"));
            } else if let Some(document) = document {
                supporting(ui, resolution_label(lang, document.resolution));
            }
            ui.add_space(6.0);
            let preview = document.and_then(|document| self.preview(ui.ctx(), document));
            if let Some((texture, ratio)) = preview {
                let max_height = if self.screen == Screen::Send {
                    (ui.available_height() - 86.0).clamp(100.0, 560.0)
                } else {
                    445.0
                };
                ui.vertical_centered(|ui| {
                    let padding = Vec2::new(14.0, 12.0);
                    let page_size = preview_page_size(
                        ui.available_width() - padding.x * 2.0,
                        max_height,
                        ratio,
                    );
                    let (container, _) =
                        ui.allocate_exact_size(page_size + padding * 2.0, egui::Sense::hover());
                    let page = egui::Rect::from_center_size(container.center(), page_size);
                    ui.painter()
                        .rect_filled(container, 9.0, Palette::of(ui).tint);
                    ui.painter().rect_filled(page, 0.0, Color32::WHITE);
                    ui.painter().rect_stroke(
                        page,
                        0.0,
                        Stroke::new(1.0, Palette::of(ui).line),
                        egui::StrokeKind::Outside,
                    );
                    ui.put(
                        page,
                        Image::new(&texture)
                            .fit_to_exact_size(page_size)
                            .maintain_aspect_ratio(false)
                            .alt_text(format!(
                                "{} {}",
                                lang.text("Prepared fax page", "Vorbereitete Faxseite"),
                                self.page + 1
                            )),
                    );
                });
            } else {
                Frame::new()
                    .fill(Palette::of(ui).tint)
                    .corner_radius(9)
                    .inner_margin(Margin::symmetric(14, 12))
                    .show(ui, |ui| {
                        full_width(ui);
                        ui.vertical_centered(|ui| {
                            ui.add_space(115.0);
                            if self.preparing {
                                ui.spinner();
                            } else {
                                supporting(ui, tr(lang, "A prepared PDF will appear here."));
                            }
                            ui.add_space(115.0);
                        });
                    });
            }
            if let Some(document) = document {
                ui.add_space(7.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(self.page > 0, Button::new(tr(lang, "Previous")))
                        .clicked()
                    {
                        self.page -= 1;
                    }
                    supporting(
                        ui,
                        format!(
                            "{} {} {} {}",
                            lang.text("Page", "Seite"),
                            self.page + 1,
                            lang.text("of", "von"),
                            document.page_count()
                        ),
                    );
                    if ui
                        .add_enabled(
                            self.page + 1 < document.page_count(),
                            Button::new(tr(lang, "Next")),
                        )
                        .clicked()
                    {
                        self.page += 1;
                    }
                    if ui.button(tr(lang, "Enlarge")).clicked() {
                        self.expanded_preview = true;
                    }
                });
            }
        });
    }

    fn render_enlarged_preview(&mut self, ctx: &egui::Context) {
        let lang = self.language();
        if !self.expanded_preview {
            return;
        }
        let document = match self.screen {
            Screen::Send => self.document.clone(),
            Screen::Settings => self.document.clone(),
            Screen::History => None,
        };
        let Some((texture, ratio)) = document.and_then(|doc| self.preview(ctx, &doc)) else {
            self.expanded_preview = false;
            return;
        };
        let width = (ctx.screen_rect().width() - 85.0).min(790.0);
        let height = ctx.screen_rect().height() - 130.0;
        egui::Window::new(format!(
            "{} · {} {}",
            tr(lang, "Fax preview"),
            lang.text("Page", "Seite"),
            self.page + 1
        ))
        .id(egui::Id::new("enlarged_preview"))
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .open(&mut self.expanded_preview)
        .resizable(false)
        .collapsible(false)
        .show(ctx, |ui| {
            ScrollArea::vertical().max_height(height).show(ui, |ui| {
                ui.add(
                    Image::new(&texture)
                        .fit_to_exact_size(Vec2::new(width, width / ratio))
                        .maintain_aspect_ratio(false)
                        .alt_text(format!(
                            "{} {}",
                            lang.text("Prepared fax page", "Vorbereitete Faxseite"),
                            self.page + 1
                        )),
                );
            });
        });
    }

    fn history_screen(&mut self, ui: &mut Ui) {
        let lang = self.language();
        screen_header(
            ui,
            tr(lang, "Transmission history"),
            tr(
                lang,
                "Open saved PDF reports or review the progress of this session’s transmissions.",
            ),
        );
        if ui.available_width() >= 740.0 {
            ui.columns(2, |columns| {
                self.history_list(&mut columns[0]);
                self.history_preview(&mut columns[1]);
            });
        } else if self.saved_selection.is_some() || self.selected.is_some() {
            if ui.button(tr(lang, "Back to attempts")).clicked() {
                self.saved_selection = None;
                self.selected = None;
            }
            self.history_preview(ui);
        } else {
            self.history_list(ui);
        }
    }

    fn history_preview(&mut self, ui: &mut Ui) {
        let lang = self.language();
        let session = self.selected.and_then(|index| self.attempts.get(index));
        let report = self.saved_selection.clone().or_else(|| {
            session
                .and_then(|attempt| attempt.report.as_ref())
                .filter(|report| {
                    self.saved_attempts
                        .iter()
                        .any(|entry| entry.report == **report)
                })
                .cloned()
        });
        if let Some(report) = report {
            let Some(entry) = self
                .saved_attempts
                .iter()
                .find(|entry| entry.report == report)
            else {
                return;
            };
            let filename = entry.summary.attempt.source_filename.clone();
            let details = saved_attempt_details(lang, &entry.summary);
            let outcome = crate::local::delivery_outcome(&entry.summary.delivery);
            let confirmed = entry
                .summary
                .pages
                .iter()
                .filter(|page| page.submission == "confirmed_by_t30")
                .count();
            let confirmation = (confirmed > 0).then(|| {
                format!(
                    "{} {confirmed}/{}",
                    tr(lang, "Pages confirmed by T.30:"),
                    entry.summary.expected_pages
                )
            });
            card(ui).show(ui, |ui| {
                full_width(ui);
                heading(ui, &filename);
                status_label(ui, outcome_label(lang, outcome), outcome);
                supporting(ui, details);
                if let Some(confirmation) = confirmation {
                    ui.label(confirmation);
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.button(tr(lang, "Open report")).clicked() {
                        self.open_report(&report);
                    }
                    if let Some(directory) = report.parent() {
                        if ui.button(tr(lang, "Open archive folder")).clicked() {
                            self.open_report(directory);
                        }
                    }
                });
                if ui
                    .add_enabled(
                        !self.deleting,
                        Button::new(tr(lang, "Delete archived attempt…")),
                    )
                    .clicked()
                {
                    self.confirm_delete = Some(DeleteRequest::Single(report.clone()));
                }
                if self.deleting {
                    supporting(ui, tr(lang, "Deleting archive…"));
                }
            });
            if let Some(attempt) = self
                .attempts
                .iter()
                .find(|a| a.report.as_ref() == Some(&report))
            {
                ui.add_space(14.0);
                attempt_details(ui, lang, attempt);
            }
        } else if let Some(attempt) = self.selected.and_then(|index| self.attempts.get(index)) {
            if !attempt.removed_from_history {
                attempt_details(ui, lang, attempt);
                if let Some(report) = attempt.report.clone() {
                    if ui.button(tr(lang, "Open report")).clicked() {
                        self.open_report(&report);
                    }
                }
            }
        }
    }

    fn history_list(&mut self, ui: &mut Ui) {
        const PAGE_SIZE: usize = 12;
        let lang = self.language();
        card(ui).show(ui, |ui| {
            full_width(ui);
            heading(ui, tr(lang, "Attempts"));
            let label = ui.label(tr(lang, "Search by document or recipient"));
            if ui
                .add_sized(
                    [ui.available_width(), 34.0],
                    TextEdit::singleline(&mut self.search)
                        .vertical_align(Align::Center)
                        .hint_text(tr(lang, "Search history")),
                )
                .labelled_by(label.id)
                .changed()
            {
                self.history_page = 0;
            }
            let entries = ui
                .horizontal_wrapped(|ui| {
                    let previous_filter = self.history_outcome;
                    ComboBox::from_id_salt("history-outcome")
                        .selected_text(previous_filter.map_or_else(
                            || tr(lang, "All outcomes"),
                            |outcome| outcome_label(lang, Some(outcome)),
                        ))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.history_outcome,
                                None,
                                tr(lang, "All outcomes"),
                            );
                            for outcome in [
                                Outcome::Confirmed,
                                Outcome::Failed,
                                Outcome::Partial,
                                Outcome::Unconfirmed,
                            ] {
                                ui.selectable_value(
                                    &mut self.history_outcome,
                                    Some(outcome),
                                    outcome_label(lang, Some(outcome)),
                                );
                            }
                        });
                    if previous_filter != self.history_outcome {
                        self.history_page = 0;
                    }
                    let entries = self.matching_history_entries();
                    let has_deletable = entries
                        .iter()
                        .any(|&entry| self.can_delete_history_entry(entry));
                    let delete_label =
                        if self.search.trim().is_empty() && self.history_outcome.is_none() {
                            tr(lang, "Delete all results…")
                        } else {
                            tr(lang, "Delete matching attempts…")
                        };
                    let palette = Palette::of(ui);
                    let delete = Button::new(RichText::new(delete_label).color(palette.danger))
                        .fill(palette.danger_fill)
                        .stroke(Stroke::new(1.0, palette.danger));
                    if ui
                        .add_enabled(!self.deleting && has_deletable, delete)
                        .clicked()
                    {
                        self.confirm_delete = self.matching_deletion(&entries);
                    }
                    entries
                })
                .inner;
            if let Some(error) = &self.history_error {
                ui.label(RichText::new(error).color(Palette::of(ui).warning));
            }

            if let Some(error) = &self.history_delete_error {
                ui.label(RichText::new(error).color(Palette::of(ui).warning));
            }
            if entries.is_empty() {
                supporting(
                    ui,
                    if self.search.trim().is_empty() && self.history_outcome.is_none() {
                        tr(lang, "No saved reports or session attempts yet.")
                    } else {
                        tr(lang, "No attempts match your filters.")
                    },
                );
                return;
            }
            let total_pages = entries.len().div_ceil(PAGE_SIZE);
            self.history_page = self.history_page.min(total_pages - 1);
            if total_pages > 1 {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(self.history_page > 0, Button::new(tr(lang, "Newer")))
                        .clicked()
                    {
                        self.history_page -= 1;
                    }
                    supporting(ui, format!("{}/{}", self.history_page + 1, total_pages));
                    if ui
                        .add_enabled(
                            self.history_page + 1 < total_pages,
                            Button::new(tr(lang, "Older")),
                        )
                        .clicked()
                    {
                        self.history_page += 1;
                    }
                });
            }

            for entry in entries
                .into_iter()
                .skip(self.history_page * PAGE_SIZE)
                .take(PAGE_SIZE)
            {
                match entry {
                    HistoryEntry::Session(index) => {
                        let attempt = &self.attempts[index];
                        if history_row(
                            ui,
                            lang,
                            &attempt.document.name(),
                            &attempt.recipient,
                            attempt_status(lang, attempt),
                            attempt.outcome(),
                            self.selected == Some(index),
                        ) {
                            self.saved_selection = None;
                            self.selected = Some(index);
                        }
                    }
                    HistoryEntry::Saved(index) => {
                        let attempt = &self.saved_attempts[index];
                        let outcome = crate::local::delivery_outcome(&attempt.summary.delivery);
                        let selected_report = self.saved_selection.as_ref().or_else(|| {
                            self.selected
                                .and_then(|index| self.attempts.get(index))
                                .and_then(|attempt| attempt.report.as_ref())
                        });
                        if history_row(
                            ui,
                            lang,
                            &attempt.summary.attempt.source_filename,
                            &saved_attempt_details(lang, &attempt.summary),
                            outcome_label(lang, outcome),
                            outcome,
                            selected_report == Some(&attempt.report),
                        ) {
                            self.selected = None;
                            self.saved_selection = Some(attempt.report.clone());
                        }
                    }
                }
            }
        });
    }

    pub(crate) fn render_delete_confirmation(&mut self, ctx: &egui::Context) {
        let Some(request) = self.confirm_delete.clone() else {
            return;
        };
        let lang = self.language();
        let (title, summary, explanation, action) = match &request {
            DeleteRequest::Single(report) => {
                let Some(entry) = self
                    .saved_attempts
                    .iter()
                    .find(|entry| entry.report == *report)
                else {
                    self.confirm_delete = None;
                    return;
                };
                let summary = format!(
                    "{} · {} · {}",
                    entry.summary.attempt.source_filename,
                    saved_attempt_details(lang, &entry.summary),
                    outcome_label(
                        lang,
                        crate::local::delivery_outcome(&entry.summary.delivery)
                    )
                );
                ("Delete archived attempt?", summary,
                    "This permanently deletes the report, archived source copy, fax images, and logs for this attempt.",
                    "Delete archive")
            }
            DeleteRequest::Matching { reports, sessions } => {
                let summary = format!(
                    "{} {} · {} {}",
                    reports.len(),
                    tr(lang, "archive bundles"),
                    sessions.len(),
                    tr(lang, "session-only entries")
                );
                ("Delete matching attempts?", summary,
                    "This removes the matching entries across all pages and permanently deletes their local archive bundles.",
                    "Delete matching attempts")
            }
        };
        let modal = egui::Modal::new(egui::Id::new("delete-archive")).show(ctx, |ui| {
            ui.heading(tr(lang, title));
            ui.label(summary);
            ui.label(tr(lang, explanation));
            ui.horizontal_wrapped(|ui| {
                if ui.button(tr(lang, "Cancel")).clicked() {
                    self.confirm_delete = None;
                }
                let delete = Button::new(RichText::new(tr(lang, action)).color(Color32::WHITE))
                    .fill(DESTRUCTIVE_ACTION);
                if ui.add(delete).clicked() {
                    self.confirm_delete = None;
                    self.delete_history(ctx, request);
                }
            });
        });
        if modal.should_close() {
            self.confirm_delete = None;
        }
    }
}

fn preview_page_size(max_width: f32, max_height: f32, ratio: f32) -> Vec2 {
    let width = max_width.clamp(1.0, 400.0).min(max_height * ratio);
    Vec2::new(width, width / ratio)
}

fn history_row(
    ui: &mut Ui,
    lang: Language,
    title: &str,
    summary: &str,
    status: &str,
    outcome: Option<Outcome>,
    selected: bool,
) -> bool {
    let palette = Palette::of(ui);
    Frame::new()
        .fill(if selected { palette.tint } else { palette.card })
        .stroke(Stroke::new(
            1.0,
            if selected {
                palette.accent
            } else {
                palette.line
            },
        ))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(10)
        .show(ui, |ui| {
            full_width(ui);
            ui.add(egui::Label::new(RichText::new(title).size(14.0).strong()).truncate())
                .on_hover_text(title);
            status_label(ui, status, outcome);
            supporting(ui, summary);
            ui.add(Button::new(tr(lang, "View attempt details")).selected(selected))
                .clicked()
        })
        .inner
}

fn status_label(ui: &mut Ui, label: &str, outcome: Option<Outcome>) {
    let palette = Palette::of(ui);
    let color = match outcome {
        Some(Outcome::Confirmed) => palette.accent,
        Some(Outcome::Partial | Outcome::Unconfirmed) => palette.partial,
        Some(Outcome::Failed) => palette.danger,
        None => palette.muted,
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
        ui.painter().circle_filled(rect.center(), 4.0, color);
        ui.label(RichText::new(label).strong().color(color));
    });
}

fn saved_attempt_details(lang: Language, summary: &crate::local::SavedSummary) -> String {
    let details = format!(
        "{} · {}",
        summary.attempt.destination,
        page_label(lang, summary.expected_pages)
    );
    let style = openfax::datetime::DateTimeStyle {
        zone: openfax::datetime::TimeZone::Local,
        ..Default::default()
    };
    summary
        .attempt
        .prepared_at_unix_seconds
        .and_then(|seconds| style.display(seconds).ok())
        .map_or_else(|| details.clone(), |date| format!("{date} · {details}"))
}

fn attempt_details(ui: &mut Ui, lang: Language, attempt: &Attempt) {
    card(ui).show(ui, |ui| {
        full_width(ui);
        heading(ui, tr(lang, "Transmission timeline"));
        supporting(
            ui,
            format!("{} · {}", attempt.recipient, attempt.route.label(lang)),
        );
        status_label(ui, attempt_status(lang, attempt), attempt.outcome());
        if let Some(error) = &attempt.error {
            ui.label(RichText::new(error).color(Palette::of(ui).warning));
        }
        ui.separator();
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = 18.0;
            ui.spacing_mut().item_spacing.y = 4.0;
            ScrollArea::vertical()
                .id_salt("timeline")
                .max_height(275.0)
                .stick_to_bottom(!attempt.done)
                .show(ui, |ui| {
                    for (event, elapsed) in &attempt.timeline {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(
                                RichText::new(format!("{:05.2} s", elapsed.as_secs_f32()))
                                    .monospace()
                                    .color(Palette::of(ui).muted),
                            );
                            ui.label(progress_label(lang, event));
                        });
                    }
                });
        });
    });
}

fn text_field(ui: &mut Ui, title: &str, value: &mut String, password: bool) -> egui::Response {
    let label = ui.label(title);
    ui.add(
        TextEdit::singleline(value)
            .password(password)
            .margin(Margin::symmetric(6, 5))
            .desired_width(f32::INFINITY),
    )
    .labelled_by(label.id)
}

fn attempt_status(lang: Language, attempt: &Attempt) -> &'static str {
    if !attempt.done {
        return tr(lang, "In progress");
    }
    if attempt.aborted {
        return if attempt.delivery == Some(openfax::Outcome::Unconfirmed) {
            lang.text(
                "Aborted. Delivery unconfirmed.",
                "Abgebrochen. Empfang unbestätigt.",
            )
        } else {
            tr(lang, "Aborted by operator")
        };
    }
    outcome_label(lang, attempt.outcome())
}

fn outcome_label(lang: Language, outcome: Option<Outcome>) -> &'static str {
    tr(
        lang,
        match outcome {
            Some(Outcome::Confirmed) => "Confirmed by fax protocol",
            Some(Outcome::Partial) => "Partial delivery",
            Some(Outcome::Unconfirmed) => "Delivery unconfirmed",
            Some(Outcome::Failed) => "Transmission failed",
            None => "Unknown outcome",
        },
    )
}

fn progress_label(lang: Language, event: &Progress) -> String {
    match event {
        Progress::PreparingDocument => tr(lang, "Preparing document").into(),
        Progress::ArchiveReady(_) => tr(lang, "Preparing archive").into(),
        Progress::Connecting => tr(lang, "Connecting to the fax service").into(),
        Progress::Dialing => tr(lang, "Dialing recipient").into(),
        Progress::NegotiatingMedia => tr(lang, "Negotiating fax media").into(),
        Progress::WaitingForT38 => tr(lang, "Waiting for T.38 switch").into(),
        Progress::FaxTransport(mode) => match mode {
            openfax::media::Mode::G711 => tr(lang, "Using fax audio (G.711)").into(),
            openfax::media::Mode::T38 => tr(lang, "Using T.38 fax relay").into(),
            _ => mode.name().into(),
        },
        Progress::Sending => tr(lang, "Transferring fax data").into(),
        Progress::ModemPages { sent, total } => format!(
            "{} {sent}/{total} {}",
            lang.text("Modem reports", "Modem meldet"),
            lang.text("pages sent", "gesendete Seiten")
        ),
        Progress::ClosingConnection => tr(lang, "Closing connection").into(),
        Progress::SavingArchive => tr(lang, "Finalizing report").into(),
        Progress::FaxRasterAccepted(mode) => format!(
            "{} {}",
            lang.text("Receiver accepted", "Von der Gegenstelle bestätigt"),
            mode.label()
        ),
        Progress::FaxRasterFallback(grid) => {
            format!(
                "{} {}",
                lang.text(
                    "Receiver capabilities selected",
                    "Anhand der Empfängerfähigkeiten gewählt"
                ),
                resolution_label(lang, *grid)
            )
        }
        Progress::FaxErrorCorrection(enabled) => if *enabled {
            tr(lang, "ECM negotiated")
        } else {
            tr(lang, "ECM unavailable for this call")
        }
        .into(),
        _ => tr(lang, "Processing fax").into(),
    }
}

fn card(ui: &Ui) -> Frame {
    let palette = Palette::of(ui);
    Frame::new()
        .fill(palette.card)
        .stroke(Stroke::new(1.0, palette.line))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(16)
}

fn nav_frame() -> Frame {
    Frame::new()
        .fill(SIDEBAR)
        .inner_margin(Margin::symmetric(16, 18))
}

fn screen_header(ui: &mut Ui, title: &str, description: &str) {
    ui.heading(RichText::new(title).size(34.0).color(Palette::of(ui).ink));
    ui.label(
        RichText::new(description)
            .size(15.0)
            .color(Palette::of(ui).muted),
    );
    ui.add_space(15.0);
}

fn heading(ui: &mut Ui, text: &str) {
    ui.heading(
        RichText::new(text)
            .size(19.0)
            .strong()
            .color(Palette::of(ui).ink),
    );
}

fn path_label(path: &Path) -> String {
    let text = path.to_string_lossy();
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(std::path::Component::Prefix(prefix)) if prefix.kind().is_verbatim())
    {
        return text.replace('/', "\\");
    }
    text.into_owned()
}

fn supporting(ui: &mut Ui, text: impl Into<String>) {
    ui.label(
        RichText::new(text.into())
            .size(13.0)
            .color(Palette::of(ui).muted),
    );
}

fn full_width(ui: &mut Ui) {
    ui.set_min_width(ui.available_width());
}

fn page_label(lang: Language, pages: usize) -> String {
    if pages == 1 {
        tr(lang, "1 page").into()
    } else {
        format!("{pages} {}", lang.text("pages", "Seiten"))
    }
}

fn endpoint_label(endpoint: &Endpoint) -> &str {
    if endpoint.name.trim().is_empty() {
        &endpoint.host
    } else {
        &endpoint.name
    }
}

fn resolution_label(lang: Language, resolution: Resolution) -> &'static str {
    match resolution {
        Resolution::Standard => lang.text(resolution.label(), "Standard R8 (203 x 98 dpi)"),
        Resolution::Fine => lang.text(resolution.label(), "Fein R8 (203 x 196 dpi)"),
        Resolution::Superfine => lang.text(resolution.label(), "Superfein R8 (203 x 391 dpi)"),
        _ => resolution.label(),
    }
}

fn language_picker(ui: &mut Ui, language: &mut Language) {
    ui.horizontal_wrapped(|ui| {
        ui.radio_value(language, Language::English, "English");
        ui.radio_value(language, Language::German, "Deutsch");
    });
}

fn route_picker(ui: &mut Ui, lang: Language, id: &str, route: &mut crate::Route) {
    let label = ui.label(tr(lang, "Fax route"));
    ComboBox::from_id_salt(id)
        .width(ui.available_width())
        .selected_text(route.label(lang))
        .show_ui(ui, |ui| {
            for candidate in crate::Route::ALL {
                ui.selectable_value(route, candidate, candidate.label(lang));
            }
        })
        .response
        .labelled_by(label.id);
    supporting(ui, route.help(lang));
}

fn imprint_fields(ui: &mut Ui, lang: Language, imprint: &mut openfax::document::Imprint) {
    imprint_templates(ui, lang, imprint);
    ui.separator();
    imprint_appearance(ui, lang, imprint);
}

fn profile_connection_fields(ui: &mut Ui, lang: Language, endpoint: &mut Endpoint) -> bool {
    let identity_changed = profile_text_fields(
        ui,
        [
            (tr(lang, "Sending profile name"), &mut endpoint.name),
            (tr(lang, "Registrar IP (optional port)"), &mut endpoint.host),
        ],
    );
    let mut username = |ui: &mut Ui| {
        text_field(ui, tr(lang, "SIP username"), &mut endpoint.username, false).changed()
    };
    let mut password = |ui: &mut Ui| {
        text_field(ui, tr(lang, "SIP password"), &mut endpoint.password, true).changed()
    };
    let (username_changed, password_changed) = if ui.available_width() >= 2.0 * PROFILE_COLUMN_WIDTH
    {
        ui.columns_const(|[left, right]| (username(left), password(right)))
    } else {
        (username(ui), password(ui))
    };
    endpoint.password_changed |= password_changed;
    ui.checkbox(
        &mut endpoint.session_only,
        tr(lang, "Keep SIP password for this session only"),
    );
    supporting(
        ui,
        tr(lang, "Saved passwords go in the system credential store."),
    );
    identity_changed || username_changed || password_changed
}

fn profile_text_fields<const N: usize>(ui: &mut Ui, fields: [(&str, &mut String); N]) -> bool {
    let mut changed = false;
    if ui.available_width() >= PROFILE_COLUMN_WIDTH * N as f32 {
        ui.columns_const(|columns: &mut [Ui; N]| {
            for (column, (label, value)) in columns.iter_mut().zip(fields) {
                changed |= text_field(column, label, value, false).changed();
            }
        });
    } else {
        for (label, value) in fields {
            changed |= text_field(ui, label, value, false).changed();
        }
    }
    changed
}

fn imprint_templates(ui: &mut Ui, lang: Language, imprint: &mut openfax::document::Imprint) {
    profile_text_fields(
        ui,
        [
            (tr(lang, "Sender name"), &mut imprint.sender_name),
            (tr(lang, "Sender fax number"), &mut imprint.sender_phone),
        ],
    );
    ui.add_space(6.0);
    profile_text_fields(
        ui,
        [
            (tr(lang, "Fax header (left)"), &mut imprint.header),
            (tr(lang, "Fax header (center)"), &mut imprint.header_center),
            (tr(lang, "Fax header (right)"), &mut imprint.header_right),
        ],
    );
    ui.add_space(6.0);
    profile_text_fields(
        ui,
        [
            (tr(lang, "Fax footer (left)"), &mut imprint.footer),
            (tr(lang, "Fax footer (center)"), &mut imprint.footer_center),
            (tr(lang, "Fax footer (right)"), &mut imprint.footer_right),
        ],
    );
    supporting(ui, "$date  $time  $datetime  $timezone  $name_sender  $phone_sender  $name_dest  $phone_dest  $device  $cur_page / $total_page");
}

fn imprint_appearance(ui: &mut Ui, lang: Language, imprint: &mut openfax::document::Imprint) {
    use openfax::document::{Imprint, ImprintFont, ImprintMargins, ImprintPlacement};
    let font = ui.label(tr(lang, "Header and footer font"));
    ComboBox::from_id_salt("imprint-font")
        .selected_text(imprint.font.label())
        .show_ui(ui, |ui| {
            for face in ImprintFont::ALL {
                ui.selectable_value(&mut imprint.font, face, face.label());
            }
        })
        .response
        .labelled_by(font.id);
    ui.horizontal(|ui| {
        let size = ui.label(lang.text("Font size", "Schriftgröße"));
        ui.add(
            egui::DragValue::new(&mut imprint.font_size_pt)
                .range(Imprint::MIN_FONT_SIZE_PT..=Imprint::MAX_FONT_SIZE_PT)
                .suffix(" pt"),
        )
        .labelled_by(size.id);
    });
    let placement = ui.label(lang.text(
        "Header and footer placement",
        "Platzierung der Kopf- und Fußzeile",
    ));
    ui.horizontal_wrapped(|ui| {
        ui.radio_value(
            &mut imprint.placement,
            ImprintPlacement::FitPage,
            lang.text(
                "Scale page to make room",
                "Seite verkleinern, um Platz zu schaffen",
            ),
        )
        .labelled_by(placement.id);
        ui.radio_value(
            &mut imprint.placement,
            ImprintPlacement::Overlay,
            lang.text("Overlay text", "Text überlagern"),
        )
        .labelled_by(placement.id);
    });
    ui.label(lang.text("Print margins", "Druckränder"));
    ui.horizontal_wrapped(|ui| {
        for (label, value) in [
            (
                lang.text("Sides", "Seitlich"),
                &mut imprint.margins.sides_mm,
            ),
            (lang.text("Top", "Oben"), &mut imprint.margins.top_mm),
            (lang.text("Bottom", "Unten"), &mut imprint.margins.bottom_mm),
        ] {
            ui.horizontal(|ui| {
                let label = ui.label(label);
                ui.add(
                    egui::DragValue::new(value)
                        .range(0..=ImprintMargins::MAX_MM)
                        .suffix(" mm"),
                )
                .labelled_by(label.id);
            });
        }
    });
    if imprint.placement == ImprintPlacement::Overlay {
        let label = ui.label(lang.text(
            "Overlay backdrop opacity",
            "Deckkraft des Overlay-Hintergrunds",
        ));
        ui.add(egui::Slider::new(&mut imprint.overlay_backdrop_percent, 0..=100).suffix(" %"))
            .labelled_by(label.id);
        supporting(ui, lang.text(
            "0% keeps the document ink. 50% lightens dark areas beneath the text.",
            "Bei 0 % bleibt der Dokumentinhalt sichtbar. 50 % hellt dunkle Flächen unter dem Text auf.",
        ));
    }
}

fn date_time_fields(ui: &mut Ui, lang: Language, style: &mut openfax::datetime::DateTimeStyle) {
    use openfax::datetime::{DateFormat, TimeFormat, TimeZone};
    let zone = ui.label(lang.text("Time zone", "Zeitzone"));
    ui.horizontal_wrapped(|ui| {
        ui.radio_value(&mut style.zone, TimeZone::Utc, "UTC")
            .labelled_by(zone.id);
        ui.radio_value(
            &mut style.zone,
            TimeZone::Local,
            lang.text("Local time", "Ortszeit"),
        )
        .labelled_by(zone.id);
    });
    let date = ui.label(lang.text("Date format", "Datumsformat"));
    ComboBox::from_id_salt("date-format")
        .selected_text(style.date.example())
        .show_ui(ui, |ui| {
            for format in DateFormat::ALL {
                ui.selectable_value(&mut style.date, format, format.example());
            }
        })
        .response
        .labelled_by(date.id);
    let time = ui.label(lang.text("Time format", "Uhrzeitformat"));
    ComboBox::from_id_salt("time-format")
        .selected_text(style.time.example())
        .show_ui(ui, |ui| {
            for format in TimeFormat::ALL {
                ui.selectable_value(&mut style.time, format, format.example());
            }
        })
        .response
        .labelled_by(time.id);
}

pub(super) fn tr(lang: Language, english: &str) -> &str {
    if lang == Language::English {
        return english;
    }
    match english {
        "Fax setup" => "Faxeinstellungen",
        "Back to attempts" => "Zurück zu den Sendeversuchen",
        "Configure a SIP sending profile in Settings." => "Richten Sie in den Einstellungen ein SIP-Sendeprofil ein.",
        "Enter a valid fax number." => "Geben Sie eine gültige Faxnummer ein.",
        "Resolve the preview error before sending." => "Beheben Sie den Vorschaufehler vor dem Senden.",
        "Pages confirmed by T.30:" => "Durch T.30 bestätigte Seiten:",
        "Open archive folder" => "Archivordner öffnen",
        "Delete archived attempt…" => "Archivierten Sendeversuch löschen…",
        "Newer" => "Neuere",
        "Older" => "Ältere",
        "All outcomes" => "Alle Ergebnisse",
        "No attempts match your filters." => "Keine Sendeversuche entsprechen den Filtern.",
        "Transmission result" => "Sendeergebnis",
        "New fax" => "Neues Fax",
        "Delete archived attempt?" => "Archivierten Sendeversuch löschen?",
        "This permanently deletes the report, archived source copy, fax images, and logs for this attempt." => "Der Bericht, die archivierte Kopie des Originals, die Faxbilder und die Protokolle dieses Versuchs werden endgültig gelöscht.",
        "Cancel" => "Abbrechen",
        "Delete matching attempts…" => "Passende Sendeversuche löschen…",
        "Delete all results…" => "Alle Ergebnisse löschen…",
        "Delete matching attempts?" => "Passende Sendeversuche löschen?",
        "Delete matching attempts" => "Passende Sendeversuche löschen",
        "archive bundles" => "Archive",
        "session-only entries" => "Einträge dieser Sitzung ohne Archiv",
        "This removes the matching entries across all pages and permanently deletes their local archive bundles." => "Alle passenden Einträge auf allen Seiten werden entfernt. Ihre lokalen Archive werden endgültig gelöscht.",
        "Delete archive" => "Archiv löschen",
        "Deleting archive…" => "Archiv wird gelöscht…",
        "Send" => "Senden",
        "History" => "Verlauf",
        "Settings" => "Einstellungen",
        "Send a fax" => "Fax senden",
        "Choose a PDF, check the preview, and select a delivery route." => "PDF auswählen, Vorschau prüfen und Übertragungsweg wählen.",
        "Document" => "Dokument",
        "Drop a PDF here" => "PDF hier ablegen",
        "Preparing fax preview…" => "Faxvorschau wird erstellt…",
        "Choose PDF…" => "PDF auswählen…",
        "PDF documents" => "PDF-Dokumente",
        "Delivery" => "Übertragung",
        "Recipient number" => "Zielrufnummer",
        "Enter the receiving fax number" => "Rufnummer des empfangenden Faxgeräts eingeben",
        "Enter up to 32 dialing digits. Spaces, brackets, and hyphens are allowed." => "Bis zu 32 Ziffern eingeben. Leerzeichen, Klammern und Bindestriche sind erlaubt.",
        "Fax route" => "Übertragungsweg",
        "Maximum fax resolution" => "Maximale Faxauflösung",
        "Automatic" => "Automatisch",
        "Require this exact resolution" => "Genau diese Auflösung verlangen",
        "Uses the best available grid up to this limit. ECM is negotiated automatically." => "Verwendet die beste verfügbare Auflösung bis zu diesem Limit. ECM wird automatisch ausgehandelt.",
        "Send fax" => "Fax senden",
        "Transmission progress" => "Übertragungsfortschritt",
        "Fax preview" => "Faxvorschau",
        "Rendering PDF…" => "PDF wird gerendert…",
        "A prepared PDF will appear here." => "Das vorbereitete PDF erscheint hier.",
        "Previous" => "Zurück",
        "Next" => "Weiter",
        "Enlarge" => "Vergrößern",
        "Transmission history" => "Übertragungsverlauf",
        "Open saved PDF reports or review the progress of this session’s transmissions." => "Gespeicherte PDF-Berichte öffnen oder den Verlauf dieser Sitzung ansehen.",
        "Open report" => "Bericht öffnen",
        "View attempt details" => "Details zum Sendeversuch anzeigen",
        "Attempts" => "Sendeversuche",
        "Search by document or recipient" => "Nach Dokument oder Empfänger suchen",
        "Search history" => "Verlauf durchsuchen",
        "Session activity" => "Aktuelle Sitzung",
        "In progress" => "In Bearbeitung",
        "No saved reports or session attempts yet." => "Noch keine gespeicherten Berichte oder Sendeversuche.",
        "Transmission timeline" => "Übertragungsverlauf",
        "Confirmed by fax protocol" => "Durch Faxprotokoll bestätigt",
        "Partial delivery" => "Teilweise übertragen",
        "Delivery unconfirmed" => "Übertragung unbestätigt",
        "Transmission failed" => "Übertragung fehlgeschlagen",
        "Unknown outcome" => "Ergebnis unbekannt",
        "Preparing document" => "Dokument wird vorbereitet",
        "Preparing archive" => "Archiv wird vorbereitet",
        "Connecting to the fax service" => "Verbindung zum Faxdienst wird aufgebaut",
        "Dialing recipient" => "Zielrufnummer wird gewählt",
        "Negotiating fax media" => "Faxmodus wird ausgehandelt",
        "Waiting for T.38 switch" => "Warten auf T.38-Wechsel",
        "Transferring fax data" => "Faxdaten werden übertragen",
        "Closing connection" => "Verbindung wird beendet",
        "Finalizing report" => "Bericht wird gespeichert",
        "ECM negotiated" => "ECM ausgehandelt",
        "ECM unavailable for this call" => "ECM für diesen Anruf nicht verfügbar",
        "Processing fax" => "Fax wird verarbeitet",
        "1 page" => "1 Seite",
        "Using fax audio (G.711)" => "Faxübertragung per Audio (G.711)",
        "Using T.38 fax relay" => "Faxübertragung per T.38",
        "SIP sending profiles" => "SIP-Sendeprofile",
        "Connection" => "Verbindung",
        "Test connection" => "Verbindung testen",
        "Enter a valid registrar address, SIP username, and password to test the connection." => "Geben Sie zum Verbindungstest eine gültige Registrar-Adresse, einen SIP-Benutzernamen und ein Passwort ein.",
        "Checks SIP registration with the current credentials." => "Prüft die SIP-Registrierung mit den aktuellen Zugangsdaten.",
        "Testing SIP registration…" => "SIP-Registrierung wird geprüft …",
        "SIP registration confirmed at" => "SIP-Registrierung bestätigt bei",
        "Temporary contact removed" => "Temporärer Kontakt entfernt",
        "Connection test failed." => "Verbindungstest fehlgeschlagen.",
        "Waiting for the connection test to finish." => "Verbindungstest läuft. Bitte warten.",
        "Header and footer" => "Kopf- und Fußzeile",
        "Print appearance" => "Druckbild",
        "SIP password" => "SIP-Passwort",
        "Keep SIP password for this session only" => "SIP-Passwort nur für diese Sitzung behalten",
        "Saved passwords go in the system credential store." => "Gespeicherte Passwörter werden im Passwortspeicher des Systems abgelegt.",
        "Loading SIP passwords…" => "SIP-Passwörter werden geladen …",
        "Saving settings…" => "Einstellungen werden gespeichert …",
        "Some SIP passwords could not be read. Unlock the system credential store and restart OpenFax, or re-enter the passwords." => "Einige SIP-Passwörter konnten nicht gelesen werden. Entsperren Sie den Passwortspeicher des Systems und starten Sie OpenFax neu, oder geben Sie die Passwörter erneut ein.",
        "Settings saved. Some old entries could not be removed from the system credential store." => "Einstellungen gespeichert. Einige alte Einträge konnten nicht aus dem Passwortspeicher des Systems entfernt werden.",
        "Set the registrar, SIP username, and password in Settings." => "Registrar, SIP-Benutzername und Passwort in den Einstellungen hinterlegen.",
        "PDF report date and time" => "Datum und Uhrzeit im PDF-Bericht",
        "Fax header and footer date and time" => "Datum und Uhrzeit in der Fax-Kopf- und Fußzeile",
        "Sending profile" => "Sendeprofil",
        "Select a sending profile" => "Sendeprofil auswählen",
        "Manage sending profiles and archive…" => "Sendeprofile und Archiv verwalten…",
        "Choose an archive folder in Settings." => "In den Einstellungen einen Archivordner auswählen.",
        "Configure sending profiles, language, and the archive report." => "Sendeprofile, Sprache und Archivbericht konfigurieren.",
        "Add sending profile" => "Sendeprofil hinzufügen",
        "New sending profile" => "Neues Sendeprofil",
        "Sending profile name" => "Name des Sendeprofils",
        "Registrar IP (optional port)" => "Registrar-IP (optional mit Port)",
        "SIP username" => "SIP-Benutzername",
        "Remove sending profile" => "Sendeprofil entfernen",
        "Language and PDF report" => "Sprache und PDF-Bericht",
        "Choose archive folder…" => "Archivordner auswählen…",
        "Save settings" => "Einstellungen speichern",
        "Settings saved." => "Einstellungen gespeichert.",
        "Could not save settings." => "Einstellungen konnten nicht gespeichert werden.",
        "Choose a PDF to send." => "Wählen Sie ein PDF zum Senden.",
        "Advanced for this fax" => "Optionen für dieses Fax",
        "Recipient name for fax imprint" => "Empfängername für Kopf- und Fußzeile",
        "Override report language" => "Berichtssprache überschreiben",
        "Override fax header and footer" => "Kopf- und Fußzeile überschreiben",
        "Language and archive" => "Sprache und Archiv",
        "Interface language" => "Sprache der Benutzeroberfläche",
        "PDF report language" => "Sprache des PDF-Berichts",
        "Settings file" => "Einstellungsdatei",
        "Sender name" => "Absendername",
        "Sender fax number" => "Faxnummer des Absenders",
        "Fax header (left)" => "Fax-Kopfzeile (links)",
        "Fax header (center)" => "Fax-Kopfzeile (mittig)",
        "Fax header (right)" => "Fax-Kopfzeile (rechts)",
        "Fax footer (left)" => "Fax-Fußzeile (links)",
        "Fax footer (center)" => "Fax-Fußzeile (mittig)",
        "Fax footer (right)" => "Fax-Fußzeile (rechts)",
        "Header and footer font" => "Schrift für Kopf- und Fußzeile",
        "Fax transmission in progress" => "Faxübertragung läuft",
        "Aborting requests call cleanup and saves available evidence. Closing immediately can leave delivery uncertain and the archive incomplete." => "Beim Abbruch wird die Verbindung getrennt und der verfügbare Nachweis gespeichert. Beim sofortigen Schließen können der Empfang unklar und das Archiv unvollständig bleiben.",
        "Keep open" => "Offen lassen",
        "Abort and close" => "Abbrechen und schließen",
        "Force close" => "Sofort schließen",
        "Abort fax" => "Fax abbrechen",
        "Aborting fax…" => "Fax wird abgebrochen…",
        "Aborted by operator" => "Manuell abgebrochen",
        _ => english,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_outline_survives_startup_and_system_theme_changes() {
        let ctx = egui::Context::default();
        configure(&ctx);
        let mut value = String::new();

        for system_theme in [None, Some(egui::Theme::Dark), Some(egui::Theme::Light)] {
            let input = egui::RawInput {
                system_theme,
                ..Default::default()
            };
            let mut field = egui::Rect::NOTHING;
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    field = text_field(ui, "Recipient", &mut value, false).rect;
                });
            });

            let theme = system_theme.unwrap_or(egui::Theme::Light);
            let palette = Palette::for_theme(theme);
            let visuals = Palette::visuals(theme);
            assert_eq!(ctx.theme(), theme);
            assert_eq!(ctx.style().visuals.panel_fill, palette.surface);
            assert!(
                output.shapes.iter().any(|shape| matches!(
                    &shape.shape,
                    egui::Shape::Rect(rect) if rect.rect == field
                        && rect.fill == visuals.extreme_bg_color
                        && rect.stroke == Stroke::new(1.0, palette.outline)
                )),
                "input outline missing with system theme {system_theme:?}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn path_labels_use_windows_separators_for_old_settings_and_portable_paths() {
        assert_eq!(
            path_label(Path::new(
                r"C:\Users\Example\AppData\Roaming\openfax/settings.json"
            )),
            r"C:\Users\Example\AppData\Roaming\openfax\settings.json",
        );
        assert_eq!(
            path_label(Path::new(r"\\server\share\openfax/archive")),
            r"\\server\share\openfax\archive",
        );
        let verbatim = r"\\?\C:\openfax\settings.json";
        assert_eq!(path_label(Path::new(verbatim)), verbatim);
    }

    #[test]
    fn preview_fits_the_fax_aspect_ratio_even_in_a_wide_column() {
        let portrait = 210.0 / 297.0;
        let wide = preview_page_size(900.0, 500.0, portrait);
        let narrow = preview_page_size(250.0, 500.0, portrait);
        assert!((wide.y - 500.0).abs() < 0.01);
        assert_eq!(narrow.x, 250.0);
        for page in [wide, narrow] {
            assert!((page.x / page.y - portrait).abs() < 0.001);
        }
        assert_eq!(preview_page_size(900.0, 500.0, 1.5).x, 400.0);
    }
}
