use crate::{update, Desktop, WorkerEvent};
use eframe::egui;
use std::io;
use std::process::ChildStdin;

enum Status {
    Idle,
    Checking,
    UpToDate,
    Available(update::Release),
    Downloading,
    Restarting { _wait_for_shutdown: ChildStdin },
    Error(String),
}

pub(crate) struct Updater {
    repository: String,
    status: Status,
    prompt: bool,
}

impl Updater {
    pub(crate) fn new() -> Self {
        Self {
            repository: update::repository(),
            status: Status::Idle,
            prompt: false,
        }
    }

    pub(crate) fn checked(&mut self, result: Result<Option<update::Release>, String>) {
        self.prompt = matches!(result, Ok(Some(_)));
        self.status = match result {
            Ok(Some(release)) => Status::Available(release),
            Ok(None) => Status::UpToDate,
            Err(error) => Status::Error(error),
        };
    }

    pub(crate) fn prepared(&mut self, result: io::Result<ChildStdin>) {
        self.status = match result {
            Ok(pipe) => Status::Restarting {
                _wait_for_shutdown: pipe,
            },
            Err(error) => Status::Error(error.to_string()),
        };
    }

    pub(crate) fn installing(&self) -> bool {
        matches!(self.status, Status::Downloading | Status::Restarting { .. })
    }

    pub(crate) fn restarting(&self) -> bool {
        matches!(self.status, Status::Restarting { .. })
    }
}

impl Desktop {
    pub(crate) fn update_channel_label(&self) -> String {
        format!(
            "{} · {}",
            self.language().text("Stable", "Stabil"),
            self.updater.repository,
        )
    }

    fn render_update_origin_warning(&self, ui: &mut egui::Ui) {
        let expected = update::expected_repository();
        if !update::repository_differs(&self.updater.repository, expected) {
            return;
        }
        let lang = self.language();
        ui.label(
            egui::RichText::new(lang.text(
                "Warning: The update source differs from this build’s expected origin.",
                "Warnung: Die Update-Quelle weicht vom erwarteten Ursprung dieses Builds ab.",
            ))
            .strong()
            .color(ui.visuals().warn_fg_color),
        );
        ui.label(format!(
            "{} {}",
            lang.text("Expected repository:", "Erwartetes Repository:"),
            expected
        ));
        ui.label(lang.text(
            "Install only if you trust the configured repository to supply the replacement executable.",
            "Installieren Sie das Update nur, wenn Sie dem konfigurierten Repository als Quelle für die neue Programmdatei vertrauen.",
        ));
    }

    pub(crate) fn check_for_updates(&mut self, ctx: &egui::Context) {
        if update::asset_name().is_none()
            || matches!(self.updater.status, Status::Checking)
            || self.updater.installing()
        {
            return;
        }
        self.updater.status = Status::Checking;
        self.updater.prompt = false;
        let repo = self.updater.repository.clone();
        let ctx = ctx.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(WorkerEvent::UpdateChecked(update::check(&repo)));
            ctx.request_repaint();
        });
    }

    fn start_update(&mut self, ctx: &egui::Context, release: update::Release) {
        if self.running()
            || self.connection_test.running()
            || self.picker_open
            || self.deleting
            || self.saving_settings
        {
            return;
        }
        self.updater.status = Status::Downloading;
        self.updater.prompt = false;
        let lang = self.language();
        let ctx = ctx.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = update::download(release)
                .map_err(io::Error::other)
                .and_then(|prepared| update::launch(prepared, lang));
            let _ = tx.send(WorkerEvent::UpdateReady(result));
            ctx.request_repaint();
        });
    }

    pub(crate) fn render_update_settings(&mut self, ui: &mut egui::Ui) {
        let lang = self.language();
        ui.heading(lang.text("Software updates", "Software-Updates"));
        ui.label(format!(
            "OpenFax {} · {}",
            env!("CARGO_PKG_VERSION"),
            self.update_channel_label(),
        ));
        self.render_update_origin_warning(ui);
        let supported = update::asset_name().is_some();
        ui.add_enabled_ui(supported, |ui| {
            ui.checkbox(
                self.settings.check_for_updates.get_or_insert(true),
                lang.text(
                    "Check for updates on startup",
                    "Beim Start nach Updates suchen",
                ),
            );
            if ui
                .add_enabled(
                    !matches!(self.updater.status, Status::Checking) && !self.updater.installing(),
                    egui::Button::new(lang.text("Check now", "Jetzt prüfen")),
                )
                .clicked()
            {
                self.check_for_updates(ui.ctx());
            }
        });
        if !supported {
            ui.label(lang.text(
                "Automatic installation is unavailable on this platform.",
                "Die automatische Installation ist auf dieser Plattform nicht verfügbar.",
            ));
            return;
        }
        match &self.updater.status {
            Status::Checking => {
                ui.label(lang.text("Checking GitHub…", "GitHub wird geprüft …"));
            }
            Status::UpToDate => {
                ui.label(lang.text(
                    "No newer stable release found.",
                    "Keine neuere stabile Version gefunden.",
                ));
            }
            Status::Available(release) => {
                let button = format!(
                    "{} {}",
                    lang.text("Review update to", "Update prüfen auf"),
                    release.version,
                );
                if ui.button(button).clicked() {
                    self.updater.prompt = true;
                }
            }
            Status::Error(error) => {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    lang.text(
                        "The update could not be checked or downloaded.",
                        "Das Update konnte nicht geprüft oder heruntergeladen werden.",
                    ),
                );
                ui.label(error);
            }
            _ => {}
        }
    }

    pub(crate) fn render_update_prompt(&mut self, ctx: &egui::Context) {
        let lang = self.language();
        if matches!(self.updater.status, Status::Downloading) {
            egui::Modal::new(egui::Id::new("openfax-update-download")).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(lang.text(
                        "Downloading and verifying the update…",
                        "Das Update wird heruntergeladen und geprüft …",
                    ));
                });
            });
            return;
        }
        if !self.updater.prompt
            || self.running()
            || self.connection_test.running()
            || self.saving_settings
            || self.picker_open
            || self.deleting
            || self.confirm_delete.is_some()
        {
            return;
        }
        let Status::Available(release) = &self.updater.status else {
            return;
        };
        let release = release.clone();
        let mut install = false;
        let mut dismiss = false;
        let modal = egui::Modal::new(egui::Id::new("openfax-update-available")).show(ctx, |ui| {
            ui.set_max_width(380.0);
            ui.heading(format!(
                "{} {}",
                lang.text("Update available", "Update verfügbar"),
                release.version,
            ));
            ui.label(self.update_channel_label());
            self.render_update_origin_warning(ui);
            ui.label(lang.text(
                "OpenFax will download and verify the update, then restart. Save any settings changes before continuing. The current fax draft will be cleared. Administrator approval may be required.",
                "OpenFax lädt das Update herunter, prüft es und startet dann neu. Bitte vorher geänderte Einstellungen speichern. Der aktuelle Faxentwurf wird verworfen. Gegebenenfalls sind Administratorrechte erforderlich.",
            ));
            ui.horizontal(|ui| {
                dismiss = ui.button(lang.text("Later", "Später")).clicked();
                install = ui
                    .button(lang.text("Download and install", "Herunterladen und installieren"))
                    .clicked();
            });
        });
        if install {
            self.start_update(ctx, release);
            // Show errors and the source repository in Settings if the worker fails.
            self.screen = crate::Screen::Settings;
        } else if dismiss || modal.should_close() {
            self.updater.prompt = false;
        }
    }
}
