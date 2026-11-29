use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

const OVERRIDE: &str = "OPENFAX_SETTINGS_PATH";
const LOCATOR: &str = "config.json";

#[derive(serde::Deserialize)]
pub(super) struct Locator {
    #[serde(rename = "version", deserialize_with = "super::read_config_version")]
    _version: String,
    #[serde(default)]
    pub(super) settings_path: serde_json::Value,
    #[serde(default)]
    pub(super) update_repo: serde_json::Value,
}

pub(super) fn read_locator(directory: &Path) -> Option<Locator> {
    let path = directory.join(LOCATOR);
    if !path.is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?.take(16 * 1024 + 1);
    let mut input = Vec::new();
    file.read_to_end(&mut input).ok()?;
    if input.len() > 16 * 1024 {
        return None;
    }
    serde_json::from_slice(&input).ok()
}

pub(crate) fn settings_path() -> io::Result<PathBuf> {
    static SELECTED: OnceLock<Option<PathBuf>> = OnceLock::new();
    SELECTED
        .get_or_init(|| {
            let executable = env::current_exe().ok();
            let directory = executable.as_deref().and_then(Path::parent);
            let override_path = env::var(OVERRIDE).ok();
            resolve_override(override_path.as_deref(), directory, |name| {
                env::var_os(name)
            })
            .or_else(default_settings_path)
        })
        .clone()
        .ok_or_else(|| io::Error::other("could not determine the local settings directory"))
}

fn resolve_override(
    override_path: Option<&str>,
    executable_directory: Option<&Path>,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    let resolve = |value| resolve_file(value, executable_directory, &lookup);
    if let Some(path) = override_path.and_then(resolve) {
        return Some(path);
    }

    let directory = executable_directory?;
    let locator_path = directory.join(LOCATOR);
    let path = resolve(read_locator(directory)?.settings_path.as_str()?)?;
    if path == locator_path
        || fs::canonicalize(&path).ok().is_some_and(|resolved| {
            fs::canonicalize(&locator_path).is_ok_and(|locator| resolved == locator)
        })
    {
        return None;
    }
    Some(path)
}

fn resolve_file(
    value: &str,
    executable_directory: Option<&Path>,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    if value.trim().is_empty() || value.chars().any(char::is_control) {
        return None;
    }
    let path = PathBuf::from(expand(value, lookup)?);
    let path = if path.is_absolute() {
        path
    } else if path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_))) {
        return None;
    } else {
        executable_directory?.join(path)
    };
    let path = path.parent()?.join(path.file_name()?);

    match fs::metadata(&path) {
        Ok(metadata) => return metadata.is_file().then_some(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    for parent in path.ancestors().skip(1) {
        match fs::metadata(parent) {
            Ok(metadata) => return metadata.is_dir().then_some(path),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    None
}

fn expand(mut input: &str, lookup: impl Fn(&str) -> Option<OsString>) -> Option<OsString> {
    let mut path = OsString::new();
    while let Some(marker) = input.find(['$', '%']) {
        path.push(&input[..marker]);
        let (marker, rest) = input[marker..].split_at(1);
        let variable = match marker {
            "$" => {
                if let Some(braced) = rest.strip_prefix('{') {
                    let (name, remainder) = braced.split_once('}')?;
                    if name.is_empty() || !name.chars().all(variable_char) {
                        return None;
                    }
                    Some((name, remainder))
                } else {
                    let end = rest.find(|ch| !variable_char(ch)).unwrap_or(rest.len());
                    (end > 0).then(|| rest.split_at(end))
                }
            }
            _ => rest
                .split_once('%')
                .filter(|(name, _)| !name.is_empty() && name.chars().all(variable_char)),
        };
        if let Some((name, remainder)) = variable {
            let value = lookup(name).filter(|value| !value.is_empty())?;
            path.push(value);
            input = remainder;
        } else {
            path.push(marker);
            input = rest;
        }
    }
    path.push(input);
    Some(path)
}

fn variable_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn default_settings_path() -> Option<PathBuf> {
    #[cfg(windows)]
    let directory = env::var_os("APPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let directory = env::var_os("XDG_CONFIG_HOME")
        .filter(|path| Path::new(path).is_absolute())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")));
    directory.map(|directory| directory.join("openfax").join("settings.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_environment_before_the_portable_locator() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path();
        fs::write(
            directory.join(LOCATOR),
            r#"{"version":"0.3.0","settings_path":"portable/settings.json"}"#,
        )
        .unwrap();
        let lookup = |name: &str| {
            matches!(name, "HOME" | "userprofile").then(|| directory.as_os_str().to_owned())
        };
        for value in [
            "$HOME/profile.json",
            "${HOME}/profile.json",
            "%userprofile%/profile.json",
        ] {
            assert_eq!(
                resolve_override(Some(value), Some(directory), lookup),
                Some(directory.join("profile.json"))
            );
        }
        for value in [
            None,
            Some("  "),
            Some("$UNSET/file.json"),
            directory.to_str(),
        ] {
            assert_eq!(
                resolve_override(value, Some(directory), lookup),
                Some(directory.join("portable/settings.json"))
            );
        }
        fs::write(
            directory.join(LOCATOR),
            r#"{"version":"0.3.0","settings_path":"config.json"}"#,
        )
        .unwrap();
        assert_eq!(resolve_override(None, Some(directory), lookup), None);
        fs::write(directory.join(LOCATOR), r#"{"settings_path":"other.json"}"#).unwrap();
        assert_eq!(resolve_override(None, Some(directory), lookup), None);
        fs::write(directory.join(LOCATOR), "invalid JSON").unwrap();
        assert_eq!(resolve_override(None, Some(directory), lookup), None);
    }
}
