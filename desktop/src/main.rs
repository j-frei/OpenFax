#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod local;
mod route;
mod ui;
mod update;
mod update_ui;
#[cfg(windows)]
mod windows_ui;

use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};
use openfax::archive::{ArchivedResult, Language, ReportStyle};
use openfax::document::{
    self, Imprint, PageImprint, PreparedRaster, Resolution, ResolutionPreference,
};
use openfax::sip::{check_registration, parse_registrar, CallOptions, RegistrationCheck};
use openfax::workflow::{self, Cancellation, Progress, SendError, SendPresentation};
use openfax::Outcome;
use route::Route;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, OnceLock};
use std::time::{Duration, Instant};

fn main() -> eframe::Result {
    let (exit, restarted) = update::handle_arguments();
    if let Some(status) = exit {
        std::process::exit(status);
    }
    #[cfg(windows)]
    return windows_ui::run(restarted);

    #[cfg(not(windows))]
    eframe::run_native(
        "OpenFax Desktop",
        native_options(),
        Box::new(move |creation| Ok(Box::new(Desktop::new(&creation.egui_ctx, restarted)))),
    )
}

fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("openfax-desktop")
            .with_icon(Arc::clone(app_icon()))
            .with_inner_size([1220.0, 840.0])
            .with_min_inner_size([620.0, 600.0]),
        ..Default::default()
    }
}

fn app_icon() -> &'static Arc<egui::IconData> {
    static ICON: OnceLock<Arc<egui::IconData>> = OnceLock::new();
    ICON.get_or_init(|| {
        Arc::new(
            eframe::icon_data::from_png_bytes(include_bytes!("../assets/openfax.png"))
                .expect("the bundled OpenFax icon is a valid PNG"),
        )
    })
}

fn icon_texture(ctx: &egui::Context, name: &str, icon: &egui::IconData) -> TextureHandle {
    ctx.load_texture(
        name,
        ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba),
        TextureOptions::LINEAR,
    )
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Screen {
    Send,
    History,
    Settings,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum ProfileTab {
    Connection,
    Templates,
    Appearance,
}

#[derive(Default)]
enum ConnectionTest {
    #[default]
    Idle,
    Running {
        stale: bool,
    },
    Finished(io::Result<RegistrationCheck>),
}

impl ConnectionTest {
    fn running(&self) -> bool {
        matches!(self, Self::Running { .. })
    }

    fn invalidate(&mut self) {
        *self = if self.running() {
            Self::Running { stale: true }
        } else {
            Self::Idle
        };
    }

    fn finish(&mut self, result: io::Result<RegistrationCheck>) {
        *self = if matches!(self, Self::Running { stale: false }) {
            Self::Finished(result)
        } else {
            Self::Idle
        };
    }
}

#[derive(Clone)]
struct FaxDocument {
    path: PathBuf,
    raster: Arc<PreparedRaster>,
    resolution: Resolution,
}

impl FaxDocument {
    fn name(&self) -> String {
        self.path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    fn page_count(&self) -> usize {
        self.raster.pages().len()
    }
}

#[derive(Clone, Copy)]
enum HistoryEntry {
    Session(usize),
    Saved(usize),
}

#[derive(Clone)]
enum DeleteRequest {
    Single(PathBuf),
    Matching {
        reports: Vec<PathBuf>,
        sessions: Vec<usize>,
    },
}

struct Attempt {
    document: FaxDocument,
    recipient: String,
    route: Route,
    timeline: Vec<(Progress, Duration)>,
    done: bool,
    aborted: bool,
    delivery: Option<Outcome>,
    report: Option<PathBuf>,
    error: Option<String>,
    removed_from_history: bool,
}

impl Attempt {
    fn outcome(&self) -> Option<Outcome> {
        self.delivery
            .or_else(|| (self.done && !self.aborted).then_some(Outcome::Failed))
    }
}

enum WorkerEvent {
    PasswordsLoaded(local::Settings, bool),
    SettingsSaved(io::Result<(local::Settings, bool)>),
    ConnectionTestFinished(io::Result<RegistrationCheck>),
    UpdateChecked(Result<Option<update::Release>, String>),
    UpdateReady(io::Result<std::process::ChildStdin>),
    Prepared(u64, Result<FaxDocument, String>),
    Progress(Progress, Duration),
    Done(Result<ArchivedResult, SendError>),
    Picked(Picker, Option<PathBuf>),
    History(u64, Result<Vec<local::SavedAttempt>, String>),
    Deleted {
        reports: Vec<PathBuf>,
        failures: Vec<String>,
    },
}

#[derive(Clone, Copy)]
enum Picker {
    Document,
    Archive,
}

#[derive(Clone, Eq, PartialEq)]
struct PreviewRequest {
    path: PathBuf,
    resolution: Resolution,
    strict: bool,
    imprint: PageImprint,
}

struct Desktop {
    #[cfg(windows)]
    startup_smoke_test: bool,
    updater: update_ui::Updater,
    brand_icon: TextureHandle,
    github_icon: TextureHandle,
    screen: Screen,
    source: Option<PathBuf>,
    resolution: Option<Resolution>,
    strict_resolution: bool,
    settings: local::Settings,
    endpoint: Option<usize>,
    edit_endpoint: Option<usize>,
    profile_tab: ProfileTab,
    connection_test: ConnectionTest,
    settings_notice: Option<String>,
    loading_passwords: bool,
    saving_settings: bool,
    saved_attempts: Vec<local::SavedAttempt>,
    history_generation: u64,
    saved_selection: Option<PathBuf>,
    history_page: usize,
    history_outcome: Option<Outcome>,
    confirm_delete: Option<DeleteRequest>,
    deleting: bool,
    history_delete_error: Option<String>,
    history_error: Option<String>,
    route: Route,
    recipient: String,
    recipient_name: String,
    imprint_override: Option<Imprint>,
    report_override: Option<Language>,
    cancellation: Option<Cancellation>,
    close_prompt: bool,
    close_after_abort: bool,
    force_close: bool,
    picker_open: bool,
    document: Option<FaxDocument>,
    error: Option<String>,
    generation: u64,
    preparing: bool,
    desired_preview: Option<PreviewRequest>,
    preview_due: Option<Instant>,
    preview_running: bool,
    tx: mpsc::Sender<WorkerEvent>,
    rx: mpsc::Receiver<WorkerEvent>,
    attempts: Vec<Attempt>,
    show_result: bool,
    selected: Option<usize>,
    search: String,
    page: usize,
    expanded_preview: bool,
    compact_preview: bool,
    texture: Option<(Arc<PreparedRaster>, usize, TextureHandle)>,
}

impl Desktop {
    fn new(ctx: &egui::Context, restarted: bool) -> Self {
        let (settings, error) = match local::Settings::load() {
            Ok(settings) => (settings, None),
            Err(error) => (local::Settings::default(), Some(error.to_string())),
        };
        let mut app = Self::with_settings(ctx, settings, error);
        if app.settings.has_saved_passwords() {
            app.loading_passwords = true;
            let mut settings = app.settings.clone();
            let tx = app.tx.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                let complete = settings.load_passwords();
                let _ = tx.send(WorkerEvent::PasswordsLoaded(settings, complete));
                ctx.request_repaint();
            });
        }
        if !restarted && app.settings.updates_enabled() {
            app.check_for_updates(ctx);
        }
        app
    }

    fn with_settings(
        ctx: &egui::Context,
        settings: local::Settings,
        error: Option<String>,
    ) -> Self {
        ui::configure(ctx);
        let brand_icon = icon_texture(ctx, "OpenFax icon", app_icon());
        let github = eframe::icon_data::from_png_bytes(include_bytes!("../assets/mark-github.png"))
            .expect("the bundled GitHub icon is a valid PNG");
        let github_icon = icon_texture(ctx, "GitHub icon", &github);
        let (tx, rx) = mpsc::channel();
        let mut app = Self {
            #[cfg(windows)]
            startup_smoke_test: false,
            updater: update_ui::Updater::new(),
            brand_icon,
            github_icon,
            screen: Screen::Send,
            source: None,
            resolution: None,
            strict_resolution: false,
            settings,
            endpoint: None,
            edit_endpoint: None,
            profile_tab: ProfileTab::Connection,
            connection_test: ConnectionTest::default(),
            settings_notice: None,
            loading_passwords: false,
            saving_settings: false,
            saved_attempts: Vec::new(),
            history_generation: 0,
            saved_selection: None,
            history_page: 0,
            history_outcome: None,
            confirm_delete: None,
            deleting: false,
            history_delete_error: None,
            history_error: None,
            route: Route::Auto,
            recipient: String::new(),
            recipient_name: String::new(),
            imprint_override: None,
            report_override: None,
            cancellation: None,
            close_prompt: false,
            close_after_abort: false,
            force_close: false,
            picker_open: false,
            document: None,
            error: None,
            generation: 0,
            preparing: false,
            desired_preview: None,
            preview_due: None,
            preview_running: false,
            tx,
            rx,
            attempts: Vec::new(),
            show_result: false,
            selected: None,
            search: String::new(),
            page: 0,
            expanded_preview: false,
            compact_preview: false,
            texture: None,
        };
        let default_endpoint = (!app.settings.endpoints.is_empty()).then_some(0);
        app.select_endpoint(default_endpoint);
        app.edit_endpoint = app.endpoint;
        app.error = error;
        app.refresh_history(ctx);
        app
    }

    fn pick(&mut self, ctx: &egui::Context, picker: Picker) {
        if self.picker_open {
            return;
        }
        self.picker_open = true;
        let pdf_filter = self.language().text("PDF documents", "PDF-Dokumente");
        let ctx = ctx.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let dialog = rfd::FileDialog::new();
            let path = match picker {
                Picker::Document => dialog.add_filter(pdf_filter, &["pdf"]).pick_file(),
                Picker::Archive => dialog.pick_folder(),
            };
            let _ = tx.send(WorkerEvent::Picked(picker, path));
            ctx.request_repaint();
        });
    }

    fn choose_document(&mut self, path: PathBuf) {
        self.imprint_override = None;
        self.report_override = None;
        self.source = Some(path);
        self.desired_preview = None;
        self.generation += 1;
        self.preparing = true;
        self.document = None;
        self.texture = None;
        self.error = None;
        self.page = 0;
        self.compact_preview = false;
    }

    fn new_fax(&mut self) {
        if self.running() {
            return;
        }
        self.show_result = false;
        self.source = None;
        self.document = None;
        self.recipient.clear();
        self.recipient_name.clear();
        self.resolution = None;
        self.strict_resolution = false;
        self.report_override = None;
        self.select_endpoint(self.endpoint);
        self.error = None;
        self.desired_preview = None;
        self.preview_due = None;
        self.preparing = false;
        self.generation += 1;
        self.expanded_preview = false;
        self.compact_preview = false;
        self.texture = None;
        self.page = 0;
    }

    fn effective_imprint(&self, recipient_phone: String) -> PageImprint {
        let endpoint = self
            .endpoint
            .and_then(|index| self.settings.endpoints.get(index));
        PageImprint {
            template: self
                .imprint_override
                .clone()
                .or_else(|| endpoint.map(|e| e.imprint.clone()))
                .unwrap_or_default(),
            recipient_name: self.recipient_name.clone(),
            recipient_phone,
            device_name: endpoint.map(|e| e.name.clone()).unwrap_or_default(),
            date_time: self.settings.fax_date_time(),
        }
    }

    fn preview_request(&self) -> Option<PreviewRequest> {
        let path = self.source.clone()?;
        let mut imprint = self.effective_imprint(dial_digits(&self.recipient).unwrap_or_default());
        if self.screen == Screen::Settings {
            if let Some(endpoint) = self.edited_endpoint() {
                imprint.template = endpoint.imprint.clone();
                imprint.device_name = endpoint.name.clone();
            }
        }
        Some(PreviewRequest {
            path,
            resolution: self.resolution.unwrap_or(Resolution::Fine),
            strict: self.strict_resolution && self.resolution.is_some(),
            imprint,
        })
    }

    fn refresh_preview(&mut self, ctx: &egui::Context) {
        if self.running() || (self.screen == Screen::Send && self.show_result) {
            return;
        }
        let request = self.preview_request();
        if request != self.desired_preview {
            self.generation += 1;
            self.desired_preview = request;
            self.preparing = self.desired_preview.is_some();
            self.error = None;
            // Keep typing responsive and coalesce edits while the preview renders.
            self.preview_due = Some(Instant::now() + Duration::from_millis(150));
        }
        let Some(due) = self.preview_due else { return };
        if self.preview_running {
            return;
        }
        let remaining = due.saturating_duration_since(Instant::now());
        if !remaining.is_zero() {
            ctx.request_repaint_after(remaining);
            return;
        }
        self.preview_due = None;
        if let Some(request) = self.desired_preview.clone() {
            self.render_preview(ctx, request);
        }
    }

    fn render_preview(&mut self, ctx: &egui::Context, request: PreviewRequest) {
        self.preview_running = true;
        let generation = self.generation;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let PreviewRequest {
                path,
                resolution,
                strict,
                imprint,
            } = request;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let render = |grid| document::prepare_pdf_imprinted(&path, grid, &imprint, now);
            let result = match render(resolution) {
                Err(error)
                    if error.kind() == io::ErrorKind::FileTooLarge
                        && !strict
                        && resolution != Resolution::Standard =>
                {
                    render(Resolution::Standard).map(|raster| (raster, Resolution::Standard))
                }
                other => other.map(|raster| (raster, resolution)),
            }
            .map(|(raster, resolution)| FaxDocument {
                path,
                raster: Arc::new(raster),
                resolution,
            })
            .map_err(|error| error.to_string());
            let _ = tx.send(WorkerEvent::Prepared(generation, result));
            ctx.request_repaint();
        });
    }

    fn running(&self) -> bool {
        self.attempts.last().is_some_and(|attempt| !attempt.done)
    }

    fn language(&self) -> Language {
        self.settings.gui_language.unwrap_or_default()
    }

    fn report_language(&self) -> Language {
        self.settings.report_language.unwrap_or_default()
    }

    fn select_endpoint(&mut self, index: Option<usize>) {
        self.endpoint = index.filter(|&index| index < self.settings.endpoints.len());
        self.imprint_override = None;
        self.route = self
            .selected_endpoint()
            .map(|endpoint| endpoint.route)
            .unwrap_or_default();
    }

    fn selected_endpoint(&self) -> Option<&local::Endpoint> {
        self.endpoint
            .and_then(|index| self.settings.endpoints.get(index))
    }

    fn edited_endpoint(&self) -> Option<&local::Endpoint> {
        self.edit_endpoint
            .and_then(|index| self.settings.endpoints.get(index))
    }

    fn can_test_connection(&self) -> bool {
        !self.connection_test.running()
            && !self.running()
            && !self.loading_passwords
            && !self.saving_settings
            && !self.updater.installing()
            && self.edited_endpoint().is_some_and(endpoint_configured)
    }

    fn test_connection(&mut self, ctx: &egui::Context) {
        if !self.can_test_connection() {
            return;
        }
        let endpoint = self.edited_endpoint().expect("validated profile");
        let registrar = parse_registrar(&endpoint.host).expect("validated registrar");
        let username = endpoint.username.clone();
        let password = endpoint.password.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        self.connection_test = ConnectionTest::Running { stale: false };
        std::thread::spawn(move || {
            let result = check_registration(registrar, &username, &password);
            let _ = tx.send(WorkerEvent::ConnectionTestFinished(result));
            ctx.request_repaint();
        });
    }

    fn request_abort(&mut self, close: bool) {
        if let Some(cancel) = &self.cancellation {
            cancel.request();
            self.close_after_abort = close;
        }
    }

    fn ready(&self) -> bool {
        !self.running()
            && !self.updater.installing()
            && !self.show_result
            && self.send_blocker().is_none()
    }

    fn send_blocker(&self) -> Option<&'static str> {
        if self.connection_test.running() {
            return Some("Waiting for the connection test to finish.");
        }
        if self.source.is_none() || self.picker_open {
            return Some("Choose a PDF to send.");
        }
        if self.loading_passwords {
            return Some("Loading SIP passwords…");
        }
        if self.saving_settings {
            return Some("Saving settings…");
        }
        if !self.selected_endpoint().is_some_and(endpoint_configured) {
            return Some("Configure a SIP sending profile in Settings.");
        }
        if dial_digits(&self.recipient).is_none() {
            return Some("Enter a valid fax number.");
        }
        if self.settings.archive_root.as_os_str().is_empty() {
            return Some("Choose an archive folder in Settings.");
        }
        if self.preparing || self.preview_request() != self.desired_preview {
            return Some("Preparing fax preview…");
        }
        if self.document.is_none() {
            return Some("Resolve the preview error before sending.");
        }
        None
    }

    fn start(&mut self, ctx: &egui::Context) {
        if !self.ready() {
            return;
        }
        let recipient = dial_digits(&self.recipient).expect("validated dialing digits");
        let document = self.document.clone().expect("validated preview");
        let route = self.route;
        let source = document.path.clone();
        self.attempts.push(Attempt {
            document,
            recipient: recipient.clone(),
            route,
            timeline: Vec::new(),
            done: false,
            aborted: false,
            delivery: None,
            report: None,
            error: None,
            removed_from_history: false,
        });
        self.selected = Some(self.attempts.len() - 1);
        self.saved_selection = None;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let preference = match (self.resolution, self.strict_resolution) {
            (Some(resolution), true) => ResolutionPreference::Exact(resolution),
            (Some(resolution), false) => ResolutionPreference::Prefer(resolution),
            (None, _) => ResolutionPreference::Automatic,
        };
        let endpoint = self
            .selected_endpoint()
            .cloned()
            .expect("validated SIP endpoint");
        let mode = route.sip_mode();
        let archive = self.settings.archive_root.clone();
        let cancel = Cancellation::default();
        self.cancellation = Some(cancel.clone());
        self.close_after_abort = false;
        let presentation = SendPresentation {
            report: ReportStyle {
                language: self
                    .report_override
                    .unwrap_or_else(|| self.report_language()),
                ..ReportStyle::default()
            },
            report_date_time: self.settings.report_date_time.unwrap_or_default(),
            imprint: self.effective_imprint(recipient.clone()),
            cancel,
        };
        std::thread::spawn(move || {
            let started = Instant::now();
            let progress = |event| {
                let _ = tx.send(WorkerEvent::Progress(event, started.elapsed()));
                ctx.request_repaint();
            };
            let result = workflow::send_sip_linked_with_options(
                CallOptions {
                    registrar: parse_registrar(&endpoint.host).expect("validated registrar"),
                    username: &endpoint.username,
                    password: &endpoint.password,
                    destination: &recipient,
                    mode,
                },
                &source,
                &archive,
                preference,
                presentation,
                progress,
            );
            let _ = tx.send(WorkerEvent::Done(result));
            ctx.request_repaint();
        });
    }

    fn refresh_history(&mut self, ctx: &egui::Context) {
        self.history_generation += 1;
        let generation = self.history_generation;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let root = self.settings.archive_root.clone();
        std::thread::spawn(move || {
            let result = local::saved_attempts(&root).map_err(|error| error.to_string());
            let _ = tx.send(WorkerEvent::History(generation, result));
            ctx.request_repaint();
        });
    }

    fn save_settings(&mut self, ctx: &egui::Context) {
        self.saving_settings = true;
        self.settings_notice = None;
        let mut settings = self.settings.clone();
        let ctx = ctx.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let result = settings
                .save()
                .map(|cleanup_complete| (settings, cleanup_complete));
            let _ = tx.send(WorkerEvent::SettingsSaved(result));
            ctx.request_repaint();
        });
    }

    fn matching_history_entries(&self) -> Vec<HistoryEntry> {
        let search = self.search.trim().to_lowercase();
        let filter = self.history_outcome;
        let matches = |title: &str, recipient: &str, outcome: Option<Outcome>| {
            (filter.is_none() || filter == outcome)
                && (title.to_lowercase().contains(&search) || recipient.contains(&search))
        };
        let archived_reports: std::collections::HashSet<_> = self
            .saved_attempts
            .iter()
            .map(|entry| entry.report.as_path())
            .collect();
        let sessions = self
            .attempts
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(index, attempt)| {
                if attempt.removed_from_history
                    || attempt
                        .report
                        .as_deref()
                        .is_some_and(|report| archived_reports.contains(report))
                    || !matches(
                        &attempt.document.name(),
                        &attempt.recipient,
                        attempt.outcome(),
                    )
                {
                    return None;
                }
                Some(HistoryEntry::Session(index))
            });
        let saved = self
            .saved_attempts
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                let summary = &entry.summary;
                matches(
                    &summary.attempt.source_filename,
                    &summary.attempt.destination,
                    local::delivery_outcome(&summary.delivery),
                )
                .then_some(HistoryEntry::Saved(index))
            });
        sessions.chain(saved).collect()
    }

    fn matching_deletion(&self, entries: &[HistoryEntry]) -> Option<DeleteRequest> {
        let mut reports = Vec::new();
        let mut sessions = Vec::new();
        for &entry in entries {
            match entry {
                HistoryEntry::Saved(index) => {
                    reports.push(self.saved_attempts[index].report.clone())
                }
                HistoryEntry::Session(index) if self.can_delete_history_entry(entry) => {
                    sessions.push(index)
                }
                HistoryEntry::Session(_) => {}
            }
        }
        if reports.is_empty() && sessions.is_empty() {
            return None;
        }
        Some(DeleteRequest::Matching { reports, sessions })
    }

    fn can_delete_history_entry(&self, entry: HistoryEntry) -> bool {
        match entry {
            HistoryEntry::Saved(_) => true,
            HistoryEntry::Session(index) => {
                let attempt = &self.attempts[index];
                attempt.done && attempt.report.is_none()
            }
        }
    }

    fn delete_history(&mut self, ctx: &egui::Context, request: DeleteRequest) {
        if self.deleting {
            return;
        }
        let (mut reports, sessions) = match request {
            DeleteRequest::Single(report) => (vec![report], Vec::new()),
            DeleteRequest::Matching { reports, sessions } => (reports, sessions),
        };
        let current: std::collections::HashSet<_> = self
            .saved_attempts
            .iter()
            .map(|entry| entry.report.as_path())
            .collect();
        reports.retain(|report| current.contains(report.as_path()));
        self.history_delete_error = None;
        for index in sessions {
            if let Some(attempt) = self
                .attempts
                .get_mut(index)
                .filter(|attempt| attempt.done && attempt.report.is_none())
            {
                attempt.removed_from_history = true;
            }
        }
        self.clear_removed_selection();
        if reports.is_empty() {
            return;
        }
        self.deleting = true;
        let root = self.settings.archive_root.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut removed = Vec::new();
            let mut failures = Vec::new();
            for report in reports {
                match local::delete_attempt(&root, &report) {
                    Ok(()) => removed.push(report),
                    Err(error) => failures.push(format!("{}: {error}", report.display())),
                }
            }
            let _ = tx.send(WorkerEvent::Deleted {
                reports: removed,
                failures,
            });
            ctx.request_repaint();
        });
    }

    fn clear_removed_selection(&mut self) {
        if self
            .selected
            .is_some_and(|index| self.attempts[index].removed_from_history)
        {
            self.selected = None;
        }
    }

    fn open_report(&mut self, report: &Path) {
        if let Err(error) = local::open_report(report) {
            self.history_error = Some(error.to_string());
        }
    }

    fn poll_workers(&mut self, ctx: &egui::Context) {
        while let Ok(message) = self.rx.try_recv() {
            match message {
                WorkerEvent::PasswordsLoaded(settings, complete) => {
                    self.loading_passwords = false;
                    self.settings = settings;
                    if !complete {
                        self.settings_notice = Some(ui::tr(self.language(), "Some SIP passwords could not be read. Unlock the system credential store and restart OpenFax, or re-enter the passwords.").into());
                    }
                }
                WorkerEvent::SettingsSaved(result) => {
                    self.saving_settings = false;
                    self.settings_notice = Some(match result {
                        Ok((settings, cleanup_complete)) => {
                            self.settings = settings;
                            let message = if cleanup_complete {
                                "Settings saved."
                            } else {
                                "Settings saved. Some old entries could not be removed from the system credential store."
                            };
                            ui::tr(self.language(), message).into()
                        }
                        Err(error) => format!(
                            "{} {error}",
                            ui::tr(self.language(), "Could not save settings.")
                        ),
                    });
                }
                WorkerEvent::ConnectionTestFinished(result) => self.connection_test.finish(result),
                WorkerEvent::UpdateChecked(result) => self.updater.checked(result),
                WorkerEvent::UpdateReady(result) => self.updater.prepared(result),
                WorkerEvent::Prepared(generation, result) => {
                    self.preview_running = false;
                    if generation == self.generation {
                        self.preparing = false;
                        match result {
                            Ok(document) => {
                                self.page = self.page.min(document.page_count().saturating_sub(1));
                                self.document = Some(document);
                            }
                            Err(error) => {
                                self.document = None;
                                self.error = Some(error);
                            }
                        }
                    }
                }
                WorkerEvent::Progress(event, elapsed) => {
                    if let Some(attempt) = self.attempts.last_mut() {
                        attempt.timeline.push((event, elapsed));
                    }
                }
                WorkerEvent::Done(result) => {
                    let abort_requested = self
                        .cancellation
                        .take()
                        .is_some_and(|cancel| cancel.is_requested());
                    if let Some(attempt) = self.attempts.last_mut() {
                        attempt.done = true;
                        self.show_result = true;
                        self.expanded_preview = false;
                        match result {
                            Ok(archived) => {
                                attempt.delivery = Some(archived.delivery);
                                attempt.report = Some(archived.report_path());
                                attempt.aborted = abort_requested
                                    && archived
                                        .error
                                        .as_deref()
                                        .is_some_and(|error| error.contains("aborted by operator"));
                                attempt.error = archived.error;
                                self.refresh_history(ctx);
                            }
                            Err(error) => {
                                if let SendError::Archive { delivery, .. } = &error {
                                    attempt.delivery = Some(*delivery);
                                }
                                attempt.aborted = matches!(&error, SendError::Setup(source) if source.kind() == io::ErrorKind::Interrupted);
                                attempt.error = Some(error.to_string());
                            }
                        }
                    }
                }
                WorkerEvent::Picked(picker, path) => {
                    self.picker_open = false;
                    match (picker, path) {
                        (Picker::Document, Some(path)) if !self.running() => {
                            self.choose_document(path)
                        }
                        (Picker::Archive, Some(path)) => {
                            self.settings.archive_root = path;
                            self.saved_attempts.clear();
                            self.saved_selection = None;
                            self.history_page = 0;
                            self.refresh_history(ctx);
                        }
                        _ => {}
                    }
                }
                WorkerEvent::History(generation, result)
                    if generation == self.history_generation =>
                {
                    match result {
                        Ok(attempts) => {
                            self.saved_attempts = attempts;
                            self.history_error = None;
                        }
                        Err(error) => self.history_error = Some(error),
                    }
                }
                WorkerEvent::Deleted { reports, failures } => {
                    self.deleting = false;
                    let reports: std::collections::HashSet<_> = reports.into_iter().collect();
                    self.saved_attempts
                        .retain(|entry| !reports.contains(&entry.report));
                    if self
                        .saved_selection
                        .as_ref()
                        .is_some_and(|report| reports.contains(report))
                    {
                        self.saved_selection = None;
                    }
                    // Keep session indices stable while hiding deleted entries.
                    for attempt in &mut self.attempts {
                        if attempt
                            .report
                            .as_ref()
                            .is_some_and(|report| reports.contains(report))
                        {
                            attempt.report = None;
                            attempt.removed_from_history = true;
                        }
                    }
                    self.clear_removed_selection();
                    if !failures.is_empty() {
                        let lang = self.language();
                        let prefix = lang.text(
                            "Some archives could not be deleted.",
                            "Einige Archive konnten nicht gelöscht werden.",
                        );
                        self.history_delete_error =
                            Some(format!("{prefix}\n{}", failures.join("\n")));
                    }
                    self.refresh_history(ctx);
                }
                _ => {}
            }
        }
    }

    fn preview(
        &mut self,
        ctx: &egui::Context,
        document: &FaxDocument,
    ) -> Option<(TextureHandle, f32)> {
        let page = document.raster.pages().get(self.page)?;
        let ratio = (page.width() * document.resolution.lines_per_inch()) as f32
            / (page.lines() * document.resolution.pixels_per_inch()) as f32;
        if let Some((raster, index, texture)) = &self.texture {
            if *index == self.page && Arc::ptr_eq(raster, &document.raster) {
                return Some((texture.clone(), ratio));
            }
        }
        let image = preview_image(page.width(), page.lines(), page.bilevel_pixels(), 1600);
        let texture = ctx.load_texture(
            "Fax raster preview",
            image,
            TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear)),
        );
        self.texture = Some((document.raster.clone(), self.page, texture.clone()));
        Some((texture, ratio))
    }
}

fn preview_image(
    page_width: usize,
    page_lines: usize,
    bilevel: &[u8],
    max_edge: usize,
) -> ColorImage {
    let scale = page_width.max(page_lines).div_ceil(max_edge);
    let width = page_width.div_ceil(scale);
    let height = page_lines.div_ceil(scale);
    let stride = page_width / 8;
    let mut image = ColorImage::filled([width, height], Color32::WHITE);
    for (y, pixels) in image.pixels.chunks_exact_mut(width).enumerate() {
        let top = y * scale;
        let bottom = (top + scale).min(page_lines);
        let rows = &bilevel[top * stride..bottom * stride];
        for (x, pixel) in pixels.iter_mut().enumerate() {
            let left = x * scale;
            let right = (left + scale).min(page_width);
            let first_byte = left / 8;
            let last_byte = right.div_ceil(8);
            let mut ink = 0;
            for row in rows.chunks_exact(stride) {
                for (index, &byte) in row[first_byte..last_byte].iter().enumerate() {
                    let column = (first_byte + index) * 8;
                    let start = left.saturating_sub(column);
                    let end = (right - column).min(8);
                    let mask = (0xff >> start) & (0xff << (8 - end));
                    ink += (byte & mask).count_ones();
                }
            }
            let area = ((bottom - top) * (right - left)) as u32;
            let gray = 255 - (ink * 255 + area / 2) / area;
            *pixel = Color32::from_gray(gray as u8);
        }
    }
    image
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_workers(ctx);
        if self.updater.restarting() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if (self.updater.installing() || self.saving_settings)
            && ctx.input(|input| input.viewport().close_requested())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        if !self.running() && self.close_after_abort {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if self.running()
            && !self.force_close
            && ctx.input(|input| input.viewport().close_requested())
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.close_prompt = true;
        }
        if self.deleting && ctx.input(|input| input.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        if self.screen == Screen::Send && !self.running() && !self.show_result {
            let dropped = ctx.input(|input| {
                input
                    .raw
                    .dropped_files
                    .first()
                    .and_then(|file| file.path.clone())
            });
            if let Some(path) = dropped {
                if is_pdf(&path) {
                    self.choose_document(path);
                } else {
                    self.error = Some(
                        self.language()
                            .text(
                                "Choose a PDF document.",
                                "Bitte ein PDF-Dokument auswählen.",
                            )
                            .into(),
                    );
                }
            }
        }
        self.render(ctx);
        self.render_close_prompt(ctx);
        self.render_delete_confirmation(ctx);
        self.render_update_prompt(ctx);
        self.refresh_preview(ctx);
        #[cfg(windows)]
        {
            windows_ui::keep_cursor_visible(ctx);
            if self.startup_smoke_test {
                if ctx.cumulative_frame_nr() >= 1 {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else {
                    ctx.request_repaint();
                }
            }
        }
    }
}

fn is_pdf(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

fn dial_digits(value: &str) -> Option<String> {
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || b" ()-".contains(&byte))
    {
        return None;
    }
    let digits: String = value.chars().filter(char::is_ascii_digit).collect();
    (1..=32).contains(&digits.len()).then_some(digits)
}

fn endpoint_configured(endpoint: &local::Endpoint) -> bool {
    parse_registrar(&endpoint.host).is_some()
        && !endpoint.username.trim().is_empty()
        && !endpoint.password.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_test_discards_a_stale_result_after_cleanup_finishes() {
        let mut state = ConnectionTest::Running { stale: false };
        state.invalidate();
        assert!(state.running());
        state.finish(Err(io::Error::other("test result for the old profile")));
        assert!(matches!(state, ConnectionTest::Idle));

        state = ConnectionTest::Running { stale: false };
        state.finish(Err(io::Error::other("current test result")));
        assert!(matches!(state, ConnectionTest::Finished(Err(_))));
        state.invalidate();
        assert!(matches!(state, ConnectionTest::Idle));
    }

    #[test]
    fn connection_test_uses_the_profile_being_edited_and_blocks_a_send_while_running() {
        let settings: local::Settings = serde_json::from_str(
            r#"{"version":"0.3.1","endpoints":[{},{"host":"192.0.2.1","username":"fax"}]}"#,
        )
        .unwrap();
        let mut desktop = Desktop::with_settings(&egui::Context::default(), settings, None);
        desktop.settings.endpoints[1].password = "session-password".into();
        assert!(!desktop.can_test_connection());
        desktop.edit_endpoint = Some(1);
        assert!(desktop.can_test_connection());
        assert_eq!(desktop.endpoint, Some(0));
        desktop.connection_test = ConnectionTest::Running { stale: false };
        assert!(!desktop.can_test_connection());
        assert_eq!(
            desktop.send_blocker(),
            Some("Waiting for the connection test to finish.")
        );
    }

    #[test]
    fn preview_keeps_ink_between_sample_points_and_across_byte_boundaries() {
        // A one-pixel rule on the second line and two pels around x=8.
        let pixels = [0, 0, 0xff, 0xff, 0x01, 0x80, 0, 0];
        let image = preview_image(16, 4, &pixels, 6);
        assert_eq!(image.size, [6, 2]);
        assert_eq!(image.pixels[0], Color32::from_gray(170));
        assert_eq!(image.pixels[2], Color32::from_gray(113));
        assert_eq!(image.pixels[5], Color32::from_gray(170));
        assert_eq!(image.pixels[6], Color32::WHITE);
    }

    #[test]
    fn bulk_history_deletion_uses_search_and_outcome_across_pages() {
        let ctx = egui::Context::default();
        let archive = tempfile::tempdir().unwrap();
        let fixture = |name: &str, file: &str, delivery: &str| {
            let directory = archive.path().join(name);
            std::fs::create_dir(&directory).unwrap();
            std::fs::write(directory.join("report.pdf"), b"report").unwrap();
            std::fs::write(directory.join("SHA256SUMS"), b"manifest").unwrap();
            let metadata = serde_json::json!({
                "attempt": { "destination": "1234", "source_filename": file },
                "delivery": delivery,
                "expected_pages": 1,
            });
            std::fs::write(directory.join("metadata.json"), metadata.to_string()).unwrap();
            directory
        };
        let matched: Vec<_> = (0..15)
            .map(|n| fixture(&format!("attempt-{n}"), "invoice.pdf", "failed"))
            .collect();
        let other_file = fixture("other-file", "notes.pdf", "failed");
        let other_outcome = fixture("other-outcome", "invoice.pdf", "confirmed");
        let mut settings = local::Settings::default();
        settings.archive_root = archive.path().to_owned();
        let mut desktop = Desktop::with_settings(&ctx, settings, None);
        desktop.saved_attempts = local::saved_attempts(archive.path()).unwrap();
        desktop.search = "INVOICE".into();
        desktop.history_outcome = Some(Outcome::Failed);
        desktop.history_page = 1;
        let request = desktop
            .matching_deletion(&desktop.matching_history_entries())
            .unwrap();
        let DeleteRequest::Matching { reports, .. } = &request else {
            unreachable!()
        };
        assert_eq!(reports.len(), 15);

        desktop.search.clear();
        desktop.history_outcome = None;
        desktop.delete_history(&ctx, request);
        loop {
            let event = desktop.rx.recv_timeout(Duration::from_secs(5)).unwrap();
            if let WorkerEvent::Deleted { reports, failures } = event {
                assert_eq!(reports.len(), 15);
                assert!(failures.is_empty());
                break;
            }
        }
        assert!(matched.iter().all(|directory| !directory.exists()));
        assert!(other_file.is_dir());
        assert!(other_outcome.is_dir());
    }

    #[test]
    fn settings_preview_uses_its_edited_device_and_send_uses_its_own_device() {
        let ctx = egui::Context::default();
        let mut settings = local::Settings::default();
        settings.endpoints.extend([
            local::Endpoint::new_sip("Send device"),
            local::Endpoint::new_sip("Edited device"),
        ]);
        let mut desktop = Desktop::with_settings(&ctx, settings, None);
        desktop.choose_document(PathBuf::from("source.pdf"));
        desktop.edit_endpoint = Some(1);
        desktop.screen = Screen::Settings;
        assert_eq!(
            desktop.preview_request().unwrap().imprint.device_name,
            "Edited device"
        );
        desktop.screen = Screen::Send;
        assert_eq!(
            desktop.preview_request().unwrap().imprint.device_name,
            "Send device"
        );
        assert_eq!(desktop.endpoint, Some(0));
    }

    #[test]
    fn new_fax_clears_the_previous_job_and_restores_device_defaults() {
        let ctx = egui::Context::default();
        let mut settings = local::Settings::default();
        settings
            .endpoints
            .push(local::Endpoint::new_sip("Test device"));
        let mut desktop = Desktop::with_settings(&ctx, settings, None);
        desktop.choose_document(PathBuf::from("previous.pdf"));
        desktop.recipient = "1234".into();
        desktop.recipient_name = "Previous recipient".into();
        desktop.resolution = Some(Resolution::Standard);
        desktop.strict_resolution = true;
        desktop.route = Route::Audio;
        desktop.imprint_override = Some(Imprint::default());
        desktop.report_override = Some(Language::German);
        desktop.show_result = true;

        desktop.new_fax();
        assert!(!desktop.show_result);
        assert!(desktop.source.is_none());
        assert!(desktop.recipient.is_empty());
        assert!(desktop.recipient_name.is_empty());
        assert_eq!(desktop.resolution, None);
        assert!(!desktop.strict_resolution);
        assert_eq!(desktop.route, Route::Auto);
        assert!(desktop.imprint_override.is_none());
        assert!(desktop.report_override.is_none());
        assert_eq!(desktop.endpoint, Some(0));
    }

    #[test]
    fn editing_device_imprint_and_time_requeues_the_latest_preview() {
        use openfax::{
            datetime::{DateTimeStyle, TimeZone},
            document::{ImprintFont, ImprintPlacement},
        };

        let ctx = egui::Context::default();
        let mut settings = local::Settings::default();
        settings.endpoints.push(local::Endpoint::default());
        let mut desktop = Desktop::with_settings(&ctx, settings, None);
        desktop.choose_document(PathBuf::from("source.pdf"));
        // Simulate one worker still running as the operator edits the imprint.
        desktop.preview_running = true;
        desktop.refresh_preview(&ctx);
        let initial_generation = desktop.generation;
        desktop.settings.endpoints[0].imprint.header = "%datetime".into();
        desktop.settings.endpoints[0].imprint.placement = ImprintPlacement::Overlay;
        desktop.refresh_preview(&ctx);
        desktop.settings.report_date_time = Some(DateTimeStyle {
            zone: TimeZone::Local,
            ..Default::default()
        });
        desktop.refresh_preview(&ctx);
        assert_eq!(desktop.generation, initial_generation + 1);
        desktop.settings.endpoints[0].imprint.header_center = "Fax".into();
        desktop.settings.endpoints[0].imprint.font = ImprintFont::UbuntuLight;
        desktop.refresh_preview(&ctx);
        assert_eq!(desktop.generation, initial_generation + 2);
        desktop.settings.endpoints[0].imprint.margins.top_mm = 15;
        desktop.settings.endpoints[0]
            .imprint
            .overlay_backdrop_percent = 50;
        desktop.refresh_preview(&ctx);
        assert_eq!(desktop.generation, initial_generation + 3);
        desktop.settings.fax_date_time = Some(DateTimeStyle::default());
        desktop.refresh_preview(&ctx);
        let request = desktop.desired_preview.as_ref().unwrap();
        assert_eq!(request.imprint.template.header, "%datetime");
        assert_eq!(request.imprint.template.header_center, "Fax");
        assert_eq!(request.imprint.template.font, ImprintFont::UbuntuLight);
        assert_eq!(request.imprint.template.margins.top_mm, 15);
        assert_eq!(request.imprint.template.overlay_backdrop_percent, 50);
        assert_eq!(
            request.imprint.template.placement,
            ImprintPlacement::Overlay
        );
        assert_eq!(request.imprint.date_time.zone, TimeZone::Utc);
        assert_eq!(desktop.generation, initial_generation + 4);
        assert!(desktop.preview_due.is_some());
        assert!(!desktop.ready());
    }

    #[test]
    fn opens_with_the_first_sip_device_and_ignores_plaintext_passwords() {
        let ctx = egui::Context::default();
        let settings: local::Settings = serde_json::from_str(r#"{
            "version":"0.3.0",
            "endpoints": [
                {"name":"Removed","protocol":"capi","route":"capi"},
                {"name":"Office","protocol":"sip","host":"192.0.2.1","username":"fax","password":"example-password"}
            ]
        }"#).unwrap();
        let mut desktop = Desktop::with_settings(&ctx, settings, None);
        assert_eq!(desktop.settings.endpoints.len(), 1);
        assert_eq!(desktop.endpoint, Some(0));
        assert_eq!(desktop.route, Route::Auto);
        assert!(!endpoint_configured(desktop.selected_endpoint().unwrap()));
        desktop.settings.endpoints[0].password = "session-password".into();
        assert!(endpoint_configured(desktop.selected_endpoint().unwrap()));
        desktop.select_endpoint(Some(1));
        assert!(desktop.selected_endpoint().is_none());
    }

    #[test]
    fn formatting_is_removed_without_silently_changing_dialing_rules() {
        assert_eq!(dial_digits("(030) 555-0104").as_deref(), Some("0305550104"));
        assert_eq!(dial_digits("+49 30 555 0104"), None);
        assert_eq!(dial_digits("123*"), None);
        assert_eq!(dial_digits("  "), None);
    }
}
