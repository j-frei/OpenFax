mod credentials;
mod settings_path;

pub(crate) use settings_path::settings_path;

pub(crate) fn configured_update_repo(executable_directory: &Path) -> Option<String> {
    settings_path::read_locator(executable_directory)?
        .update_repo
        .as_str()
        .map(str::to_owned)
}

use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use openfax::datetime::{DateTimeStyle, TimeFormat, TimeZone};
use openfax::document::{Imprint, ImprintFont, ImprintMargins, ImprintPlacement};

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub(crate) struct Endpoint {
    pub(crate) name: String,
    pub(crate) host: String,
    pub(crate) username: String,
    #[serde(skip)]
    pub(crate) password: String,
    #[serde(skip)]
    pub(crate) password_changed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    credential_id: Option<String>,
    pub(crate) session_only: bool,
    pub(crate) route: crate::Route,
    pub(crate) imprint: Imprint,
}

impl Endpoint {
    pub(crate) fn new_sip(name: &str) -> Self {
        Self {
            name: name.into(),
            imprint: Imprint {
                header: "Sender: $name_sender $phone_sender".into(),
                header_right: "Recipient: $name_dest $phone_dest".into(),
                footer: "$datetime".into(),
                footer_right: "Page $cur_page / $total_page".into(),
                placement: ImprintPlacement::Overlay,
                font: ImprintFont::UbuntuLight,
                margins: ImprintMargins {
                    sides_mm: 6,
                    top_mm: 6,
                    bottom_mm: 6,
                },
                overlay_backdrop_percent: 55,
                ..Imprint::default()
            },
            ..Self::default()
        }
    }
}

impl Default for Endpoint {
    fn default() -> Self {
        Self {
            name: String::new(),
            host: String::new(),
            username: String::new(),
            password: String::new(),
            password_changed: false,
            credential_id: None,
            session_only: false,
            route: crate::Route::Auto,
            imprint: Default::default(),
        }
    }
}

const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Settings {
    #[serde(deserialize_with = "read_config_version")]
    version: String,
    #[serde(default, deserialize_with = "read_sip_profiles")]
    pub(crate) endpoints: Vec<Endpoint>,
    #[serde(default)]
    pub(crate) archive_root: PathBuf,
    pub(crate) gui_language: Option<openfax::archive::Language>,
    pub(crate) report_language: Option<openfax::archive::Language>,
    pub(crate) fax_date_time: Option<DateTimeStyle>,
    pub(crate) report_date_time: Option<DateTimeStyle>,
    pub(crate) check_for_updates: Option<bool>,
    #[serde(skip_serializing)]
    date_time: Option<DateTimeStyle>,
    #[serde(skip_serializing)]
    report: Option<openfax::archive::ReportStyle>,
    #[serde(default, skip_serializing)]
    registrar: String,
    #[serde(default, skip_serializing)]
    username: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: CURRENT_VERSION.into(),
            endpoints: Vec::new(),
            archive_root: PathBuf::new(),
            gui_language: None,
            report_language: None,
            fax_date_time: None,
            report_date_time: None,
            check_for_updates: None,
            date_time: None,
            report: None,
            registrar: String::new(),
            username: String::new(),
        }
    }
}

fn read_config_version<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let version = String::deserialize(deserializer)?;
    semver::Version::parse(&version).map_err(serde::de::Error::custom)?;
    Ok(version)
}

// Read the discriminator before decoding the route of an old profile.
fn read_sip_profiles<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<Endpoint>, D::Error> {
    Vec::<serde_json::Value>::deserialize(deserializer)?
        .into_iter()
        .filter(|entry| {
            entry
                .get("protocol")
                .is_none_or(|protocol| protocol == "sip")
                && entry.get("route").is_none_or(|route| route != "capi")
        })
        .map(|entry| serde_json::from_value(entry).map_err(serde::de::Error::custom))
        .collect()
}

impl Settings {
    pub(crate) fn updates_enabled(&self) -> bool {
        self.check_for_updates.unwrap_or(true)
    }

    pub(crate) fn load() -> io::Result<Self> {
        let mut settings = Self::read(&settings_path()?)?;
        settings.migrate();
        if settings.archive_root.as_os_str().is_empty() {
            settings.archive_root = default_archive_root().unwrap_or_default();
        }
        Ok(settings)
    }

    fn read(path: &Path) -> io::Result<Self> {
        match File::open(path) {
            Ok(file) => Ok(serde_json::from_reader(file.take(64 * 1024))?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn fax_date_time(&self) -> DateTimeStyle {
        self.fax_date_time.unwrap_or(DateTimeStyle {
            zone: TimeZone::Local,
            time: TimeFormat::Hours24,
            ..DateTimeStyle::default()
        })
    }

    fn migrate(&mut self) {
        // Only the language carries over from old report presentation settings.
        // Branding stays out of outgoing pages unless explicitly set on a device.
        let legacy = self
            .report
            .take()
            .map_or(Default::default(), |report| report.language);
        self.gui_language.get_or_insert(legacy);
        self.report_language.get_or_insert(legacy);
        if self.endpoints.is_empty() && !self.registrar.is_empty() {
            self.endpoints.push(Endpoint {
                name: self.registrar.clone(),
                host: std::mem::take(&mut self.registrar),
                username: std::mem::take(&mut self.username),
                ..Endpoint::default()
            });
        }
        if let Some(style) = self.date_time.take() {
            self.fax_date_time.get_or_insert(style);
            self.report_date_time.get_or_insert(style);
        }
    }

    fn write(&mut self, path: &Path) -> io::Result<()> {
        self.version = CURRENT_VERSION.into();
        let parent = path.parent().expect("settings path has a parent");
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(&mut file, self)?;
        file.write_all(b"\n")?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }
}

fn default_archive_root() -> Option<PathBuf> {
    #[cfg(windows)]
    let directory = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let directory = std::env::var_os("XDG_DATA_HOME")
        .filter(|path| Path::new(path).is_absolute())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    Some(directory?.join("openfax").join("archive"))
}

pub(crate) struct SavedAttempt {
    pub(crate) report: PathBuf,
    pub(crate) summary: SavedSummary,
}

#[derive(Deserialize)]
pub(crate) struct SavedSummary {
    pub(crate) attempt: SavedJob,
    pub(crate) delivery: String,
    pub(crate) expected_pages: usize,
    #[serde(default)]
    pub(crate) pages: Vec<SavedPage>,
}

#[derive(Deserialize)]
pub(crate) struct SavedPage {
    pub(crate) submission: String,
}

#[derive(Deserialize)]
pub(crate) struct SavedJob {
    pub(crate) destination: String,
    pub(crate) source_filename: String,
    #[serde(default)]
    pub(crate) prepared_at_unix_seconds: Option<u64>,
}

pub(crate) fn saved_attempts(root: &Path) -> io::Result<Vec<SavedAttempt>> {
    if root.as_os_str().is_empty() || !root.exists() {
        return Ok(Vec::new());
    }
    let mut results = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let directory = entry.path();
        // The manifest is published last when archive finalization succeeds.
        if !directory.join("SHA256SUMS").is_file() {
            continue;
        }
        let Some(report) = ["report.pdf", "report.html"]
            .into_iter()
            .map(|name| directory.join(name))
            .find(|path| path.is_file())
        else {
            continue;
        };
        let summary = read_saved_summary(&directory)?;
        results.push(SavedAttempt { report, summary });
    }
    results.sort_by(|a, b| {
        b.summary
            .attempt
            .prepared_at_unix_seconds
            .cmp(&a.summary.attempt.prepared_at_unix_seconds)
            .then_with(|| b.report.cmp(&a.report))
    });
    Ok(results)
}

fn read_saved_summary(directory: &Path) -> io::Result<SavedSummary> {
    let metadata = File::open(directory.join("metadata.json"))?;
    Ok(serde_json::from_reader(metadata.take(32 * 1024 * 1024))?)
}

pub(crate) fn delete_attempt(root: &Path, report: &Path) -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "The selected archive is no longer available.",
        )
    };
    let directory = report.parent().ok_or_else(invalid)?;
    let root = root.canonicalize()?;
    let metadata = fs::symlink_metadata(directory)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid());
        }
    }
    if !matches!(
        report.file_name().and_then(|name| name.to_str()),
        Some("report.pdf" | "report.html")
    ) || !metadata.is_dir()
        || directory.canonicalize()?.parent() != Some(root.as_path())
    {
        return Err(invalid());
    }
    for path in [
        report.to_owned(),
        directory.join("SHA256SUMS"),
        directory.join("metadata.json"),
    ] {
        if !fs::symlink_metadata(path)?.is_file() {
            return Err(invalid());
        }
    }
    read_saved_summary(directory)?;
    fs::remove_dir_all(directory)
}

pub(crate) fn delivery_outcome(delivery: &str) -> Option<openfax::Outcome> {
    use openfax::Outcome;
    match delivery {
        "confirmed" => Some(Outcome::Confirmed),
        "partial" => Some(Outcome::Partial),
        "unconfirmed" => Some(Outcome::Unconfirmed),
        "failed" => Some(Outcome::Failed),
        _ => None,
    }
}

pub(crate) fn open_report(path: &Path) -> io::Result<()> {
    let path = path.canonicalize()?;
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open").arg(path).spawn()?;
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::null;
        #[link(name = "shell32")]
        extern "system" {
            fn ShellExecuteW(
                owner: *const std::ffi::c_void,
                operation: *const u16,
                file: *const u16,
                parameters: *const u16,
                directory: *const u16,
                show: i32,
            ) -> isize;
        }
        let path = path
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>();
        // SAFETY: ShellExecuteW reads the NUL-terminated path during this call.
        let status = unsafe { ShellExecuteW(null(), null(), path.as_ptr(), null(), null(), 1) };
        if status <= 32 {
            return Err(io::Error::other(format!(
                "could not open PDF (Windows status {status})"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletes_only_the_selected_completed_archive() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("archive");
        let completed = |directory: &Path| {
            fs::create_dir_all(directory).unwrap();
            fs::write(directory.join("report.pdf"), b"report").unwrap();
            fs::write(directory.join("SHA256SUMS"), b"manifest").unwrap();
            fs::write(directory.join("metadata.json"),
                br#"{"attempt":{"destination":"123","source_filename":"job.pdf"},"delivery":"failed","expected_pages":1}"#,
            ).unwrap();
            directory.join("report.pdf")
        };
        let report = completed(&root.join("attempt-1"));
        let retained = completed(&root.join("attempt-2"));
        let legacy_pdf = completed(&root.join("legacy-attempt"));
        let legacy = legacy_pdf.with_file_name("report.html");
        fs::rename(legacy_pdf, &legacy).unwrap();
        let unrelated = completed(&temp.path().join("unrelated"));
        assert!(saved_attempts(&root)
            .unwrap()
            .iter()
            .any(|entry| entry.report == legacy));
        assert!(delete_attempt(&root, &unrelated).is_err());
        assert!(delete_attempt(&root, &report.with_file_name("metadata.json")).is_err());
        #[cfg(unix)]
        {
            let symlink = root.join("linked-attempt");
            std::os::unix::fs::symlink(unrelated.parent().unwrap(), &symlink).unwrap();
            assert!(delete_attempt(&root, &symlink.join("report.pdf")).is_err());
        }
        delete_attempt(&root, &report).unwrap();
        delete_attempt(&root, &legacy).unwrap();
        assert!(!report.parent().unwrap().exists());
        assert!(!legacy.parent().unwrap().exists());
        assert!(retained.is_file());
        assert!(unrelated.is_file());
        assert_eq!(saved_attempts(&root).unwrap().len(), 1);
    }

    #[test]
    fn new_sip_profiles_get_the_suggested_imprint_and_blank_sender_details() {
        let endpoint = Endpoint::new_sip("Office fax");
        assert_eq!(endpoint.name, "Office fax");
        assert_eq!(endpoint.route, crate::Route::Auto);
        assert_eq!(
            endpoint.imprint.header,
            "Sender: $name_sender $phone_sender"
        );
        assert_eq!(
            endpoint.imprint.header_right,
            "Recipient: $name_dest $phone_dest"
        );
        assert_eq!(endpoint.imprint.footer, "$datetime");
        assert_eq!(
            endpoint.imprint.footer_right,
            "Page $cur_page / $total_page"
        );
        assert!(endpoint.imprint.header_center.is_empty());
        assert!(endpoint.imprint.footer_center.is_empty());
        assert!(endpoint.imprint.sender_name.is_empty());
        assert!(endpoint.imprint.sender_phone.is_empty());
        assert_eq!(endpoint.imprint.font, ImprintFont::UbuntuLight);
        assert_eq!(endpoint.imprint.placement, ImprintPlacement::Overlay);
        assert_eq!(
            endpoint.imprint.margins,
            ImprintMargins {
                sides_mm: 6,
                top_mm: 6,
                bottom_mm: 6
            }
        );
        assert_eq!(endpoint.imprint.overlay_backdrop_percent, 55);
    }

    #[test]
    fn loading_saved_profiles_keeps_legacy_imprints() {
        let endpoint: Endpoint =
            serde_json::from_str(r#"{"name":"Existing","imprint":{"header":"%date","footer":""}}"#)
                .unwrap();
        assert_eq!(endpoint.imprint.font_size_pt, 12);
        assert_eq!(
            endpoint.imprint,
            Imprint {
                header: "%date".into(),
                ..Imprint::default()
            }
        );
        let endpoint: Endpoint = serde_json::from_str(r#"{"name":"Older"}"#).unwrap();
        assert_eq!(endpoint.imprint, Imprint::default());
    }

    #[test]
    fn persists_date_time_preferences_without_passwords() {
        use openfax::{
            datetime::{DateFormat, TimeFormat, TimeZone},
            document::ImprintPlacement,
        };
        let mut settings = Settings::default();
        let mut endpoint = Endpoint {
            password: "example-password".into(),
            ..Default::default()
        };
        endpoint.imprint.placement = ImprintPlacement::Overlay;
        endpoint.imprint.font_size_pt = 18;
        endpoint.imprint.margins.top_mm = 13;
        endpoint.imprint.overlay_backdrop_percent = 50;
        settings.endpoints.push(endpoint);
        settings.fax_date_time = Some(DateTimeStyle {
            zone: TimeZone::Local,
            date: DateFormat::DayMonthYear,
            time: TimeFormat::Hours12,
        });
        settings.report_date_time = Some(DateTimeStyle::default());
        let json = serde_json::to_string(&settings).unwrap();
        assert!(!json.contains("example-password"));
        let restored: Settings = serde_json::from_str(&json).unwrap();
        assert!(restored.endpoints[0].password.is_empty());
        assert_eq!(
            restored.endpoints[0].imprint.placement,
            ImprintPlacement::Overlay
        );
        assert_eq!(restored.endpoints[0].imprint.margins.top_mm, 13);
        assert_eq!(restored.endpoints[0].imprint.font_size_pt, 18);
        assert_eq!(restored.endpoints[0].imprint.overlay_backdrop_percent, 50);
        assert_eq!(restored.fax_date_time(), settings.fax_date_time());
        assert_eq!(restored.report_date_time, settings.report_date_time);
    }

    #[test]
    fn migrates_shared_clock_without_overwriting_new_settings() {
        let mut settings: Settings = serde_json::from_str(
            r#"{
                "version": "0.3.0",
                "date_time": {"zone":"local","date":"day_month_year","time":"hours12"},
                "report_date_time": {"zone":"utc"}
            }"#,
        )
        .unwrap();
        let legacy = settings.date_time.unwrap();
        settings.migrate();
        assert_eq!(settings.fax_date_time(), legacy);
        assert_eq!(settings.report_date_time, Some(DateTimeStyle::default()));
        assert!(!serde_json::to_string(&settings)
            .unwrap()
            .contains(r#""date_time""#));

        let mut legacy_only = Settings {
            date_time: Some(legacy),
            ..Settings::default()
        };
        legacy_only.migrate();
        assert_eq!(legacy_only.report_date_time, Some(legacy));
    }

    #[test]
    fn migrates_old_endpoints_without_saving_the_modem_path_or_password() {
        let mut settings: Settings = serde_json::from_str(
            r#"{
            "version":"0.3.0",
            "registrar":"192.0.2.1",
            "username":"fax",
            "capi_host":"192.0.2.2",
            "capi_controller":3,
            "span_dsp":"/old/lib",
            "password":"should-never-persist",
            "report":{"language":"german","header":"historical report branding","footer":"old report footer"}
        }"#,
        )
        .unwrap();
        settings.migrate();
        assert_eq!(settings.endpoints[0].host, "192.0.2.1");
        assert_eq!(
            settings.gui_language,
            Some(openfax::archive::Language::German)
        );
        assert_eq!(
            settings.report_language,
            Some(openfax::archive::Language::German)
        );
        assert!(settings.endpoints[0].imprint.header.is_empty());
        settings.gui_language = Some(openfax::archive::Language::English);
        let output = serde_json::to_string(&settings).unwrap();
        assert!(!output.contains("span_dsp"));
        assert!(!output.contains("password"));
        assert!(!output.contains("capi"));
        let reread: Settings = serde_json::from_str(&output).unwrap();
        assert_eq!(reread.endpoints.len(), 1);
        assert_eq!(
            reread.gui_language,
            Some(openfax::archive::Language::English)
        );
        assert_eq!(
            reread.report_language,
            Some(openfax::archive::Language::German)
        );
        assert!(!output.contains("historical report branding"));
    }

    #[test]
    fn requires_a_version_and_stamps_the_current_version_on_save() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        assert_eq!(Settings::read(&path).unwrap().version, CURRENT_VERSION);
        for json in [r#"{}"#, r#"{"version":"invalid"}"#] {
            fs::write(&path, json).unwrap();
            assert!(Settings::read(&path).is_err());
        }
        fs::write(&path, r#"{"version":"0.3.0"}"#).unwrap();
        let mut settings = Settings::read(&path).unwrap();
        assert_eq!(settings.version, "0.3.0");
        settings.write(&path).unwrap();
        assert_eq!(Settings::read(&path).unwrap().version, CURRENT_VERSION);
    }
}
