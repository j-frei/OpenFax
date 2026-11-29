mod install;

pub(crate) use install::{handle_arguments, launch};

use reqwest::{blocking::Client, redirect, StatusCode};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

pub(crate) const DEFAULT_REPO: &str = "j-frei/OpenFax";
const MAX_METADATA: u64 = 1024 * 1024;
const MAX_BINARY: u64 = 128 * 1024 * 1024;
const PAYLOAD: &str = "download";
const TEMP_PREFIX: &str = "openfax-update-";

#[derive(Clone)]
pub(crate) struct Release {
    pub(crate) version: Version,
    url: String,
    size: u64,
    digest: String,
}

#[derive(Deserialize)]
struct RemoteRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<RemoteAsset>,
}

#[derive(Deserialize)]
struct RemoteAsset {
    name: String,
    browser_download_url: String,
    state: String,
    size: u64,
    digest: Option<String>,
}

pub(crate) struct Prepared {
    folder: tempfile::TempDir,
    release: Release,
}

pub(crate) fn repository() -> String {
    let override_repo = std::env::var("OPENFAX_UPDATE_REPO").ok();
    let locator_repo = std::env::current_exe()
        .ok()
        .as_deref()
        .and_then(Path::parent)
        .and_then(crate::local::configured_update_repo);
    choose_repository(
        override_repo.as_deref(),
        locator_repo.as_deref(),
        expected_repository(),
    )
    .to_owned()
}

pub(crate) fn expected_repository() -> &'static str {
    option_env!("OPENFAX_BUILD_REPO")
        .and_then(parse_repository)
        .unwrap_or(DEFAULT_REPO)
}

pub(crate) fn repository_differs(repo: &str, expected: &str) -> bool {
    !repo.eq_ignore_ascii_case(expected)
}

fn choose_repository<'a>(
    override_repo: Option<&'a str>,
    locator_repo: Option<&'a str>,
    expected_repo: &'a str,
) -> &'a str {
    override_repo
        .and_then(parse_repository)
        .or_else(|| locator_repo.and_then(parse_repository))
        .unwrap_or(expected_repo)
}

fn parse_repository(value: &str) -> Option<&str> {
    let value = value.trim().trim_end_matches('/');
    let value = if let Some(path) = value
        .strip_prefix("https://github.com/")
        .or_else(|| value.strip_prefix("github.com/"))
    {
        match path.matches('/').count() {
            2 => path.strip_suffix("/releases")?,
            3 => path.strip_suffix("/releases/latest")?,
            _ => path,
        }
    } else {
        value
    };
    let (owner, repo) = value.split_once('/')?;
    let valid = |piece: &str| {
        !matches!(piece, "" | "." | "..")
            && piece.len() <= 100
            && piece
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    };
    // A hostname in the owner position would otherwise accept alternate URL forms.
    (valid(owner) && !owner.contains('.') && valid(repo)).then_some(value)
}

pub(crate) fn asset_name() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Some("OpenFax-Desktop"),
        ("windows", "x86_64") => Some("OpenFax-Desktop.exe"),
        _ => None,
    }
}

fn client(redirect_hosts: &'static [&'static str], timeout: Duration) -> reqwest::Result<Client> {
    Client::builder()
        .user_agent("OpenFax-Desktop")
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .redirect(redirect::Policy::custom(move |attempt| {
            let url = attempt.url();
            if attempt.previous().len() >= 5
                || url.scheme() != "https"
                || !url
                    .host_str()
                    .is_some_and(|host| redirect_hosts.contains(&host))
                || !url.username().is_empty()
                || url.password().is_some()
                || url.port().is_some()
            {
                return attempt.error("unexpected GitHub redirect");
            }
            attempt.follow()
        }))
        .build()
}

pub(crate) fn check(repo: &str) -> Result<Option<Release>, String> {
    let Some(asset) = asset_name() else {
        return Ok(None);
    };
    let response = client(&["api.github.com"], Duration::from_secs(20))
        .and_then(|client| {
            client
                .get(format!(
                    "https://api.github.com/repos/{repo}/releases/latest"
                ))
                .header("Accept", "application/vnd.github+json")
                .header("X-GitHub-Api-Version", "2022-11-28")
                .send()
        })
        .map_err(|error| error.to_string())?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let mut input = Vec::new();
    response
        .error_for_status()
        .map_err(|error| error.to_string())?
        .take(MAX_METADATA + 1)
        .read_to_end(&mut input)
        .map_err(|error| error.to_string())?;
    if input.len() as u64 > MAX_METADATA {
        return Err("GitHub release metadata is too large".into());
    }
    let remote = serde_json::from_slice(&input).map_err(|error| error.to_string())?;
    let current = Version::parse(env!("CARGO_PKG_VERSION")).expect("valid Cargo version");
    select_release(remote, &current, repo, asset)
}

fn select_release(
    remote: RemoteRelease,
    current: &Version,
    repo: &str,
    asset: &str,
) -> Result<Option<Release>, String> {
    if remote.draft || remote.prerelease {
        return Ok(None);
    }
    let Some(tag) = remote.tag_name.strip_prefix('v') else {
        return Ok(None);
    };
    let Ok(version) = Version::parse(tag) else {
        return Ok(None);
    };
    if !version.pre.is_empty()
        || !version.build.is_empty()
        || !version.cmp_precedence(current).is_gt()
    {
        return Ok(None);
    }

    let Some(binary) = remote.assets.into_iter().find(|entry| entry.name == asset) else {
        return Err(format!("Version {version} has no {asset} download"));
    };
    let digest = binary
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .filter(|digest| valid_digest(digest))
        .ok_or("GitHub did not provide a valid SHA-256 digest for the update")?;
    let url = format!(
        "https://github.com/{repo}/releases/download/{}/{asset}",
        remote.tag_name
    );
    if !binary.browser_download_url.eq_ignore_ascii_case(&url)
        || binary.state != "uploaded"
        || !(1..=MAX_BINARY).contains(&binary.size)
    {
        return Err("Unexpected GitHub update asset metadata".into());
    }
    Ok(Some(Release {
        version,
        url: binary.browser_download_url,
        size: binary.size,
        digest: digest.to_ascii_lowercase(),
    }))
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn download(release: Release) -> Result<Prepared, String> {
    let folder = tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .tempdir()
        .map_err(|error| error.to_string())?;
    let response = client(
        &[
            "github.com",
            "release-assets.githubusercontent.com",
            "objects.githubusercontent.com",
        ],
        Duration::from_secs(300),
    )
    .and_then(|client| client.get(&release.url).send())
    .and_then(reqwest::blocking::Response::error_for_status)
    .map_err(|error| error.without_url().to_string())?;
    let mut file =
        File::create_new(folder.path().join(PAYLOAD)).map_err(|error| error.to_string())?;
    copy_checked(response, &mut file, release.size, &release.digest)
        .and_then(|()| file.sync_all())
        .map_err(|error| error.to_string())?;
    Ok(Prepared { folder, release })
}

fn copy_checked(
    input: impl Read,
    mut output: impl Write,
    size: u64,
    digest: &str,
) -> io::Result<()> {
    if !(1..=MAX_BINARY).contains(&size) || !valid_digest(digest) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid update size or digest",
        ));
    }
    let mut hash = Sha256::new();
    let mut input = input.take(size + 1);
    let mut buffer = [0; 32 * 1024];
    let mut total = 0;
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "update download is larger than expected",
            ));
        }
        hash.update(&buffer[..count]);
        output.write_all(&buffer[..count])?;
    }
    if total != size || !hex_digest(hash).eq_ignore_ascii_case(digest) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "update download size or SHA-256 does not match",
        ));
    }
    Ok(())
}

fn hex_digest(hash: Sha256) -> String {
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASSET: &str = "OpenFax-Desktop";
    const SHA_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn remote(tag: &str) -> RemoteRelease {
        RemoteRelease {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets: vec![RemoteAsset {
                name: ASSET.into(),
                browser_download_url: format!(
                    "https://github.com/{DEFAULT_REPO}/releases/download/{tag}/{ASSET}"
                ),
                state: "uploaded".into(),
                size: 3,
                digest: Some(format!("sha256:{SHA_ABC}")),
            }],
        }
    }

    #[test]
    fn repository_override_precedes_locator_and_only_accepts_github_repositories() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("config.json"),
            r#"{"version":"0.3.0","settings_path":123,"update_repo":"https://github.com/community/OpenFax/releases/"}"#,
        )
        .unwrap();
        let locator = crate::local::configured_update_repo(directory.path()).unwrap();
        assert_eq!(
            choose_repository(Some("my-fork/openfax"), Some(&locator), DEFAULT_REPO),
            "my-fork/openfax"
        );
        assert_eq!(
            choose_repository(
                Some("https://wrong-host/OpenFax"),
                Some(&locator),
                DEFAULT_REPO
            ),
            "community/OpenFax"
        );
        assert_eq!(
            choose_repository(None, Some("github.com/a/b/issues"), "fork/OpenFax"),
            "fork/OpenFax"
        );
        assert_eq!(parse_repository("fork/releases"), Some("fork/releases"));
        assert_eq!(
            parse_repository("https://github.com/fork/openfax/releases/latest"),
            Some("fork/openfax")
        );
        for invalid in [
            "http://github.com/a/b",
            "https://github.com/a/b?q=1",
            "a/%2f",
            "a/..",
            "a/b#latest",
        ] {
            assert_eq!(parse_repository(invalid), None);
        }
    }

    #[test]
    fn warns_only_when_the_effective_repository_differs_from_the_build_origin() {
        let expected = "fork/OpenFax";
        let same = choose_repository(
            Some("https://github.com/FORK/openfax/releases"),
            None,
            expected,
        );
        assert!(!repository_differs(same, expected));
        let overridden = choose_repository(None, Some(DEFAULT_REPO), expected);
        assert!(repository_differs(overridden, expected));
        let fallback = choose_repository(Some("invalid"), None, expected);
        assert!(!repository_differs(fallback, expected));
    }

    #[test]
    fn offers_only_a_newer_stable_version_with_the_exact_asset() {
        let current = Version::new(0, 9, 2);
        let choose = |release| select_release(release, &current, DEFAULT_REPO, ASSET);
        assert_eq!(
            choose(remote("v0.10.0")).unwrap().unwrap().version,
            Version::new(0, 10, 0)
        );
        for tag in [
            "v0.8.0",
            "v0.9.2",
            "0.10.0",
            "v0.10.0-rc.1",
            "v0.10.0+build",
        ] {
            assert!(choose(remote(tag)).unwrap().is_none(), "{tag}");
        }
        let mut draft = remote("v0.10.0");
        draft.draft = true;
        assert!(choose(draft).unwrap().is_none());
        let mut prerelease = remote("v0.10.0");
        prerelease.prerelease = true;
        assert!(choose(prerelease).unwrap().is_none());
        let mut wrong_platform = remote("v0.10.0");
        wrong_platform.assets[0].name = "OpenFax-Desktop.exe".into();
        assert!(choose(wrong_platform).is_err());
        let mut bad_hash = remote("v0.10.0");
        bad_hash.assets[0].digest = None;
        assert!(choose(bad_hash).is_err());
        let mut wrong_repo = remote("v0.10.0");
        wrong_repo.assets[0].browser_download_url = wrong_repo.assets[0]
            .browser_download_url
            .replace(DEFAULT_REPO, "other/OpenFax");
        assert!(choose(wrong_repo).is_err());
    }

    #[test]
    #[ignore = "requires a staged release executable and OPENFAX_RELEASE_ASSETS_DIR"]
    fn staged_desktop_asset_matches_release_contract() {
        let directory = std::path::PathBuf::from(
            std::env::var_os("OPENFAX_RELEASE_ASSETS_DIR").expect("staged assets directory"),
        );
        let asset = asset_name().expect("supported release platform");
        let path = directory.join(asset);
        let size = path.metadata().expect("staged executable metadata").len();
        assert!((1..=MAX_BINARY).contains(&size));
        let bytes = std::fs::read(path).expect("read staged executable");
        let digest = hex_digest(Sha256::new_with_prefix(&bytes));

        let version = Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
        let stable = Version::new(version.major, version.minor, version.patch);
        let preview = Version::parse(&format!("{stable}-preview.1")).unwrap();
        let remote = |version: &Version, prerelease| {
            let tag = format!("v{version}");
            RemoteRelease {
                assets: vec![RemoteAsset {
                    name: asset.into(),
                    browser_download_url: format!(
                        "https://github.com/{DEFAULT_REPO}/releases/download/{tag}/{asset}"
                    ),
                    state: "uploaded".into(),
                    size,
                    digest: Some(format!("sha256:{digest}")),
                }],
                tag_name: tag,
                draft: false,
                prerelease,
            }
        };

        assert!(
            select_release(remote(&preview, true), &preview, DEFAULT_REPO, asset)
                .unwrap()
                .is_none()
        );
        let offered = select_release(remote(&stable, false), &preview, DEFAULT_REPO, asset)
            .unwrap()
            .expect("stable update offered to a preview at the same version");
        let installed_preview = Version::parse("0.2.0-preview.1").unwrap();
        let upgrade = select_release(
            remote(&stable, false),
            &installed_preview,
            DEFAULT_REPO,
            asset,
        )
        .unwrap()
        .expect("stable update offered to the first preview");
        assert_eq!(upgrade.version, offered.version);
        copy_checked(bytes.as_slice(), io::sink(), upgrade.size, &upgrade.digest).unwrap();
    }

    #[test]
    fn download_verification_rejects_corruption_and_incorrect_lengths() {
        let mut bytes = Vec::new();
        copy_checked(b"abc".as_slice(), &mut bytes, 3, SHA_ABC).unwrap();
        assert_eq!(bytes, b"abc");
        for bad in [b"abd".as_slice(), b"ab", b"abcd"] {
            assert_eq!(
                copy_checked(bad, io::sink(), 3, SHA_ABC)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
    }

    #[test]
    fn startup_checks_default_to_enabled_and_an_explicit_opt_out_round_trips() {
        use crate::local::Settings;
        let mut settings: Settings = serde_json::from_str(r#"{"version":"0.3.0"}"#).unwrap();
        assert!(settings.updates_enabled());
        settings.check_for_updates = Some(false);
        let saved: Settings =
            serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        assert!(!saved.updates_enabled());
    }
}
