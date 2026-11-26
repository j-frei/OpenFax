use super::{copy_checked, hex_digest, valid_digest, Prepared, PAYLOAD, TEMP_PREFIX};
use openfax::archive::Language;
use sha2::{Digest, Sha256};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};

const COORDINATE: &str = "--openfax-update-coordinate";
const REPLACE: &str = "--openfax-update-replace";
const RESTARTED: &str = "--openfax-update-restarted";
#[cfg(windows)]
const HELPER: &str = "openfax-updater.exe";

struct Install {
    target: PathBuf,
    folder: PathBuf,
    size: u64,
    digest: String,
    installed_digest: String,
}

pub(crate) fn launch(prepared: Prepared, language: Language) -> io::Result<ChildStdin> {
    let target = env::current_exe()?;
    let install = Install {
        installed_digest: file_digest(&target)?,
        target,
        folder: std::path::absolute(prepared.folder.path())?,
        size: prepared.release.size,
        digest: prepared.release.digest,
    };
    #[cfg(not(windows))]
    let helper = &install.target;
    #[cfg(windows)]
    let helper = &{
        let helper = install.folder.join(HELPER);
        fs::copy(&install.target, &helper)?;
        helper
    };

    let mut child = Command::new(helper)
        .args(install.arguments(COORDINATE))
        .arg(if language == Language::German {
            "de"
        } else {
            "en"
        })
        .stdin(Stdio::piped())
        .spawn()?;
    // Keep the child waiting until the desktop window has shut down.
    let _ = prepared.folder.keep();
    Ok(child.stdin.take().expect("updater stdin is piped"))
}

/// Returns an exit status for helper invocations. A restarted GUI skips one automatic check.
pub(crate) fn handle_arguments() -> (Option<i32>, bool) {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.first().and_then(|arg| arg.to_str()) {
        Some(RESTARTED) => {
            if let [_, folder] = args.as_slice() {
                let folder = PathBuf::from(folder);
                std::thread::spawn(move || cleanup(&folder));
            }
            (None, true)
        }
        Some(COORDINATE) => {
            let lang = if args.get(6).is_some_and(|value| value == "de") {
                Language::German
            } else {
                Language::English
            };
            let result = Install::parse(&args[..args.len().min(6)]).and_then(|install| {
                if !is_update_folder(&install.folder) {
                    return Err(io::Error::other("invalid update staging directory"));
                }
                // Windows cannot replace an in-use .exe. Commit only once the caller
                // closes its pipe, then allow a short grace period for the image lock.
                io::copy(&mut io::stdin().lock(), &mut io::sink())?;
                install.coordinate(lang)
            });
            if let Err(error) = &result {
                show_error(lang, error);
            }
            (Some(i32::from(result.is_err())), false)
        }
        Some(REPLACE) => {
            let result = Install::parse(&args).and_then(|install| {
                #[cfg(not(windows))]
                if env::current_exe()? != install.target {
                    return Err(io::Error::other("invalid privileged update target"));
                }
                install.replace()
            });
            if let Err(error) = &result {
                eprintln!("{error}");
            }
            (Some(i32::from(result.is_err())), false)
        }
        _ => (None, false),
    }
}

impl Install {
    fn parse(args: &[OsString]) -> io::Result<Self> {
        let [_, target, folder, size, digest, installed_digest] = args else {
            return Err(io::Error::other("invalid update arguments"));
        };
        let size = size.to_str().and_then(|size| size.parse().ok());
        let digest = digest.to_str().filter(|hash| valid_digest(hash));
        let installed_digest = installed_digest.to_str().filter(|hash| valid_digest(hash));
        match (size, digest, installed_digest) {
            (Some(size), Some(digest), Some(installed_digest))
                if Path::new(target).is_absolute() && Path::new(folder).is_absolute() =>
            {
                Ok(Self {
                    target: target.into(),
                    folder: folder.into(),
                    size,
                    digest: digest.into(),
                    installed_digest: installed_digest.into(),
                })
            }
            _ => Err(io::Error::other("invalid update arguments")),
        }
    }

    fn arguments(&self, mode: &str) -> [OsString; 6] {
        [
            mode.into(),
            self.target.clone().into_os_string(),
            self.folder.clone().into_os_string(),
            self.size.to_string().into(),
            self.digest.clone().into(),
            self.installed_digest.clone().into(),
        ]
    }

    fn coordinate(&self, lang: Language) -> io::Result<()> {
        if let Err(error) = self.replace().or_else(|error| {
            if error.kind() == io::ErrorKind::PermissionDenied {
                self.elevated_replace()
            } else {
                Err(error)
            }
        }) {
            show_error(lang, &error);
        }
        // The coordinator always runs with the original desktop's permissions.
        Command::new(&self.target)
            .arg(RESTARTED)
            .arg(&self.folder)
            .spawn()?;
        Ok(())
    }

    fn replace(&self) -> io::Result<()> {
        let old = fs::symlink_metadata(&self.target)?;
        if !old.is_file() {
            return Err(io::Error::other(
                "the installed executable is no longer a regular file",
            ));
        }
        let directory = self
            .target
            .parent()
            .ok_or_else(|| io::Error::other("invalid executable path"))?;
        let payload = File::open(self.folder.join(PAYLOAD))?;
        let mut staged = tempfile::NamedTempFile::new_in(directory)?;
        copy_checked(payload, &mut staged, self.size, &self.digest)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{chown, MetadataExt, PermissionsExt};
            let staged_meta = staged.as_file().metadata()?;
            if staged_meta.uid() != old.uid() || staged_meta.gid() != old.gid() {
                chown(staged.path(), Some(old.uid()), Some(old.gid()))?;
            }
            staged
                .as_file()
                .set_permissions(fs::Permissions::from_mode(old.mode() & 0o777))?;
        }
        staged.flush()?;
        staged.as_file().sync_all()?;
        let installed = File::open(&self.target)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            installed.try_lock().map_err(io::Error::from)?;
            let locked = installed.metadata()?;
            let current = fs::symlink_metadata(&self.target)?;
            if (locked.dev(), locked.ino()) != (current.dev(), current.ino()) {
                return Err(io::Error::other(
                    "the installed executable changed while the update was pending",
                ));
            }
        }
        if digest_file(&installed)? != self.installed_digest {
            return Err(io::Error::other(
                "the installed executable changed while the update was pending",
            ));
        }
        #[cfg(windows)]
        drop(installed);
        persist(staged, &self.target)
    }

    #[cfg(not(windows))]
    fn elevated_replace(&self) -> io::Result<()> {
        let output = Command::new("/usr/bin/pkexec")
            .arg("--disable-internal-agent")
            .arg(&self.target)
            .args(self.arguments(REPLACE))
            .output()
            .map_err(|error| {
                io::Error::other(format!(
                    "could not request administrator access with pkexec: {error}"
                ))
            })?;
        if output.status.success() {
            return Ok(());
        }
        let details = String::from_utf8_lossy(&output.stderr);
        Err(io::Error::other(format!(
            "administrator update did not complete ({}): {}",
            output.status,
            details.trim(),
        )))
    }

    #[cfg(windows)]
    fn elevated_replace(&self) -> io::Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::{
            Foundation::{CloseHandle, WAIT_OBJECT_0},
            System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE},
            UI::{
                Shell::{
                    ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
                },
                WindowsAndMessaging::SW_HIDE,
            },
        };
        let helper = self.folder.join(HELPER);
        // Deny writes and deletion of the temporary helper while asking for elevation.
        let guard = File::options()
            .read(true)
            .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
            .open(&helper)?;
        if digest_file(&guard)? != self.installed_digest {
            return Err(io::Error::other(
                "the update helper changed before elevation",
            ));
        }
        let file = wide(helper.as_os_str());
        let verb = wide(OsStr::new("runas"));
        let parameters = quote_windows(&self.arguments(REPLACE))?;
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: verb.as_ptr(),
            lpFile: file.as_ptr(),
            lpParameters: parameters.as_ptr(),
            nShow: SW_HIDE,
            ..Default::default()
        };
        // All strings remain live through ShellExecuteExW. The coordinator owns
        // and closes the returned process handle after the elevated helper exits.
        unsafe {
            if ShellExecuteExW(&mut info) == 0 {
                return Err(io::Error::last_os_error());
            }
            if info.hProcess.is_null() {
                return Err(io::Error::other("administrator update did not start"));
            }
            let mut code = 1;
            let status = WaitForSingleObject(info.hProcess, INFINITE) == WAIT_OBJECT_0
                && GetExitCodeProcess(info.hProcess, &mut code) != 0;
            let error = (!status).then(io::Error::last_os_error);
            CloseHandle(info.hProcess);
            if let Some(error) = error {
                return Err(error);
            }
            if code != 0 {
                return Err(io::Error::other(format!(
                    "administrator update failed (exit {code})"
                )));
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
fn wide(value: &OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    value.encode_wide().chain([0]).collect()
}

#[cfg(windows)]
fn quote_windows(arguments: &[OsString]) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let mut line = Vec::new();
    for argument in arguments {
        if !line.is_empty() {
            line.push(b' ' as u16);
        }
        line.push(b'"' as u16);
        let start = line.len();
        line.extend(argument.encode_wide());
        if line[start..].iter().any(|&ch| ch == 0 || ch == b'"' as u16) {
            return Err(io::Error::other("invalid Windows update path"));
        }
        let slashes = line[start..]
            .iter()
            .rev()
            .take_while(|&&ch| ch == b'\\' as u16)
            .count();
        line.extend(std::iter::repeat_n(b'\\' as u16, slashes));
        line.push(b'"' as u16);
    }
    line.push(0);
    Ok(line)
}

fn file_digest(path: &Path) -> io::Result<String> {
    digest_file(File::open(path)?)
}

fn digest_file(mut file: impl Read) -> io::Result<String> {
    let mut hash = Sha256::new();
    let mut buffer = [0; 32 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            return Ok(hex_digest(hash));
        }
        hash.update(&buffer[..count]);
    }
}

fn persist(staged: tempfile::NamedTempFile, target: &Path) -> io::Result<()> {
    #[cfg(windows)]
    let mut staged = staged;
    #[cfg(windows)]
    for _ in 0..25 {
        match staged.persist(target) {
            Ok(_) => return Ok(()),
            Err(error) if matches!(error.error.raw_os_error(), Some(5 | 32 | 33)) => {
                staged = error.file;
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            Err(error) => return Err(error.error),
        }
    }
    staged
        .persist(target)
        .map(|_| ())
        .map_err(|error| error.error)
}

fn is_update_folder(folder: &Path) -> bool {
    let name = folder
        .file_name()
        .and_then(OsStr::to_str)
        .and_then(|name| name.strip_prefix(TEMP_PREFIX));
    name.is_some_and(|suffix| {
        suffix.len() >= 6 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    }) && folder
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .zip(env::temp_dir().canonicalize().ok())
        .is_some_and(|(parent, temp)| parent == temp)
        && fs::symlink_metadata(folder).is_ok_and(|metadata| metadata.is_dir())
}

fn cleanup(folder: &Path) {
    if !is_update_folder(folder) {
        return;
    }
    let _ = fs::remove_file(folder.join(PAYLOAD));
    #[cfg(windows)]
    for _ in 0..25 {
        if fs::remove_file(folder.join(HELPER)).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let _ = fs::remove_dir(folder);
}

fn show_error(lang: Language, error: &io::Error) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title(lang.text("OpenFax update failed", "OpenFax-Update fehlgeschlagen"))
        .set_description(error.to_string())
        .show();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_keeps_old_executable_until_payload_and_destination_are_verified() {
        let staging = tempfile::tempdir().unwrap();
        let installed = tempfile::tempdir().unwrap();
        let target = installed.path().join("OpenFax Desktop.exe");
        let payload = staging.path().join(PAYLOAD);
        fs::write(&target, b"old executable").unwrap();
        fs::write(&payload, b"new executable").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o751)).unwrap();
        }
        let mut install = Install {
            size: 14,
            target: target.clone(),
            folder: staging.path().into(),
            digest: "0".repeat(64),
            installed_digest: file_digest(&target).unwrap(),
        };
        assert_eq!(
            install.replace().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read(&target).unwrap(), b"old executable");

        install.digest = file_digest(&payload).unwrap();
        fs::write(&target, b"another version").unwrap();
        assert!(install.replace().is_err());
        assert_eq!(fs::read(&target).unwrap(), b"another version");

        fs::write(&target, b"old executable").unwrap();
        install.replace().unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new executable");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&target).unwrap().permissions().mode() & 0o777,
                0o751
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn elevated_windows_arguments_quote_spaces_and_a_trailing_backslash() {
        let encoded = quote_windows(&[
            r"C:\Program Files\OpenFax\fax.exe".into(),
            r"C:\dir\".into(),
        ])
        .unwrap();
        assert_eq!(
            String::from_utf16(&encoded[..encoded.len() - 1]).unwrap(),
            r#""C:\Program Files\OpenFax\fax.exe" "C:\dir\\""#
        );
    }
}
