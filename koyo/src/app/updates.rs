//! Update checks against the GitHub release feed.
//!
//! Checking is manual. Downloading only happens for the Windows installer and
//! only after the asset matches the release `SHA256SUMS`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use gpui_kit::Window;
use gpui_kit::prelude::*;
use sha2::{Digest, Sha256};

use crate::app::{KoyoApp, VERSION};

const RELEASES_URL: &str = "https://github.com/Daffadon/koyo/releases/latest";
const LATEST_DOWNLOAD_URL: &str = "https://github.com/Daffadon/koyo/releases/latest/download";
const WINDOWS_INSTALLER: &str = "koyo-windows-x64-setup.exe";
const MAX_UPDATE_BYTES: usize = 200 * 1024 * 1024;

static USER_AGENT: OnceLock<String> = OnceLock::new();

fn user_agent() -> &'static str {
    USER_AGENT.get_or_init(|| format!("Koyo/{VERSION}"))
}

#[derive(Clone, Debug, Default)]
pub(crate) struct UpdateState {
    pub(crate) checking: bool,
    pub(crate) checked: bool,
    pub(crate) latest: Option<UpdateInfo>,
    pub(crate) downloading: bool,
    pub(crate) message: String,
    pub(crate) error: String,
}

impl UpdateState {
    pub(crate) fn available(&self) -> bool {
        self.latest
            .as_ref()
            .is_some_and(|latest| is_newer(VERSION, &latest.version))
    }

    pub(crate) fn installable(&self) -> bool {
        self.latest
            .as_ref()
            .is_some_and(|latest| latest.download.is_some())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct UpdateInfo {
    pub(crate) version: String,
    pub(crate) page_url: String,
    pub(crate) download: Option<UpdateAsset>,
    pub(crate) checksums: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct UpdateAsset {
    pub(crate) name: String,
    pub(crate) url: String,
}

/// Compare dot-separated versions, accepting a leading `v` and ignoring any
/// pre-release suffix. Bad segments compare as zero.
pub(crate) fn is_newer(current: &str, latest: &str) -> bool {
    fn parts(version: &str) -> Vec<u64> {
        version
            .trim()
            .trim_start_matches(['v', 'V'])
            .split(['-', '+'])
            .next()
            .unwrap_or_default()
            .split('.')
            .map(|part| part.parse::<u64>().unwrap_or(0))
            .collect()
    }
    let current = parts(current);
    let latest = parts(latest);
    for index in 0..current.len().max(latest.len()) {
        let current = current.get(index).copied().unwrap_or(0);
        let latest = latest.get(index).copied().unwrap_or(0);
        if latest != current {
            return latest > current;
        }
    }
    false
}

fn select_download(os: &str) -> Option<UpdateAsset> {
    (os == "windows").then(|| UpdateAsset {
        name: WINDOWS_INSTALLER.into(),
        url: format!("{LATEST_DOWNLOAD_URL}/{WINDOWS_INSTALLER}"),
    })
}

/// Extract the release tag from the final URL of the `releases/latest`
/// redirect, for example `.../releases/tag/v0.3.33`.
fn tag_from_release_url(url: &str) -> Option<&str> {
    let path = url.split(['?', '#']).next()?;
    let tag = path.rsplit('/').next()?;
    let version = tag.strip_prefix(['v', 'V'])?;
    version.split('.').next()?.parse::<u64>().ok()?;
    Some(tag)
}

fn checksum_for(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let (hash, rest) = line.split_once(char::is_whitespace)?;
        let listed = rest.trim().trim_start_matches('*');
        (listed == name).then(|| hash.to_ascii_lowercase())
    })
}

#[cfg(target_os = "windows")]
fn schedule_installer_after_exit(path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt as _;
    let path = path.display().to_string().replace('\'', "''");
    let pid = std::process::id();
    let script = format!(
        "$ErrorActionPreference = 'SilentlyContinue'; \
         $p = Get-Process -Id {pid}; \
         if ($p) {{ [void]$p.WaitForExit(10000) }}; \
         if (Get-Process -Id {pid}) {{ Stop-Process -Id {pid} -Force; Start-Sleep -Milliseconds 500 }}; \
         Start-Process -FilePath '{path}'"
    );
    std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &script,
        ])
        .creation_flags(0x0800_0000)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("Could not schedule the installer: {error}"))
}

#[cfg(not(target_os = "windows"))]
fn schedule_installer_after_exit(_path: &Path) -> Result<(), String> {
    Err("Automatic installer launch is only supported on Windows.".into())
}

async fn fetch_latest() -> Result<UpdateInfo, String> {
    let client = reqwest::Client::new();
    let response = client
        .get(RELEASES_URL)
        .header("User-Agent", user_agent())
        .send()
        .await
        .map_err(|error| format!("Could not reach GitHub releases: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "GitHub releases returned {}.",
            response.status().as_u16()
        ));
    }
    let page_url = response.url().to_string();
    let tag = tag_from_release_url(&page_url)
        .ok_or_else(|| "Could not read the latest release tag.".to_string())?
        .to_string();
    Ok(UpdateInfo {
        version: tag,
        page_url,
        download: select_download(std::env::consts::OS),
        checksums: Some(format!("{LATEST_DOWNLOAD_URL}/SHA256SUMS")),
    })
}

async fn download_installer(asset: UpdateAsset, sums_url: String) -> Result<PathBuf, String> {
    let client = reqwest::Client::new();
    let sums = client
        .get(&sums_url)
        .header("User-Agent", user_agent())
        .send()
        .await
        .map_err(|error| format!("Could not download SHA256SUMS: {error}"))?
        .text()
        .await
        .map_err(|error| format!("Could not read SHA256SUMS: {error}"))?;
    let expected = checksum_for(&sums, &asset.name)
        .ok_or_else(|| format!("SHA256SUMS has no entry for {}.", asset.name))?;
    let mut response = client
        .get(&asset.url)
        .header("User-Agent", user_agent())
        .send()
        .await
        .map_err(|error| format!("Could not download {}: {error}", asset.name))?;
    if !response.status().is_success() {
        return Err(format!(
            "Downloading {} returned {}.",
            asset.name,
            response.status().as_u16()
        ));
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_UPDATE_BYTES as u64)
    {
        return Err("The update file is larger than expected.".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("Could not read {}: {error}", asset.name))?
    {
        if bytes.len() + chunk.len() > MAX_UPDATE_BYTES {
            return Err("The update file is larger than expected.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let digest = Sha256::digest(&bytes);
    let actual = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    if actual != expected {
        return Err("Update checksum did not match SHA256SUMS. Nothing was run.".into());
    }
    let file_name = Path::new(&asset.name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("koyo-update.exe");
    let directory = std::env::temp_dir().join("koyo-updates");
    std::fs::create_dir_all(&directory)
        .map_err(|error| format!("Could not create the update directory: {error}"))?;
    let path = directory.join(file_name);
    std::fs::write(&path, bytes).map_err(|error| format!("Could not save the update: {error}"))?;
    Ok(path)
}

impl KoyoApp {
    pub(crate) fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if self.settings.update.checking || self.settings.update.downloading {
            return;
        }
        self.settings.update.checking = true;
        self.settings.update.message.clear();
        self.settings.update.error.clear();
        cx.notify();

        let handle = self.runtime.spawn(fetch_latest());
        cx.spawn(async move |this, cx| {
            let result = match handle.await {
                Ok(result) => result,
                Err(error) => Err(format!("Update check failed: {error}")),
            };
            let _ = this.update(cx, |this, cx| {
                let state = &mut this.settings.update;
                state.checking = false;
                state.checked = true;
                match result {
                    Ok(info) => {
                        state.message = if is_newer(VERSION, &info.version) {
                            format!(
                                "Koyo {} is available.",
                                info.version.trim_start_matches('v')
                            )
                        } else {
                            "Koyo is up to date.".into()
                        };
                        state.latest = Some(info);
                    }
                    Err(error) => state.error = error,
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn download_update(&mut self, cx: &mut Context<Self>) {
        if self.settings.update.downloading || !self.settings.update.available() {
            return;
        }
        let Some(info) = self.settings.update.latest.clone() else {
            return;
        };
        let Some(asset) = info.download.clone() else {
            cx.open_url(&info.page_url);
            self.settings.update.message =
                "Open the release page to install this platform's build.".into();
            cx.notify();
            return;
        };
        let Some(sums) = info.checksums.clone() else {
            self.settings.update.error =
                "This release has no SHA256SUMS asset; install from the release page.".into();
            cx.notify();
            return;
        };
        self.settings.update.downloading = true;
        self.settings.update.message.clear();
        self.settings.update.error.clear();
        cx.notify();

        let handle = self.runtime.spawn(download_installer(asset, sums));
        cx.spawn(async move |this, cx| {
            let result = match handle.await {
                Ok(result) => result,
                Err(error) => Err(format!("Update download failed: {error}")),
            };
            let _ = this.update(cx, |this, cx| {
                let state = &mut this.settings.update;
                state.downloading = false;
                match result {
                    Ok(path) => {
                        if path
                            .extension()
                            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
                        {
                            match schedule_installer_after_exit(&path) {
                                Ok(()) => {
                                    state.message =
                                        "Update downloaded. Koyo will close, then the installer starts."
                                            .into();
                                    let window_handle = this.window_handle;
                                    let weak = cx.entity().downgrade();
                                    cx.defer(move |cx| {
                                        let _ = cx.update_window(
                                            window_handle,
                                            |_, window, cx| {
                                                let _ = weak.update(cx, |this, cx| {
                                                    this.close_for_update(window, cx);
                                                });
                                            },
                                        );
                                    });
                                }
                                Err(error) => state.error = error,
                            }
                        } else {
                            state.message = format!("Update saved to {}.", path.display());
                            cx.open_url(&info.page_url);
                        }
                    }
                    Err(error) => state.error = error,
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Close through the normal window-close path so state is saved first.
    /// Unsaved work still asks for confirmation; the installer is already
    /// waiting for this process to exit, so it starts either way.
    fn close_for_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.persist_state_sync(cx);
        self.workspace.exit_after_close = true;
        if self.has_unsaved_work(cx) {
            self.settings.update.message = "Confirm closing Koyo to finish the update.".into();
            self.confirm_close(window, cx);
        } else {
            self.workspace.allow_close = true;
            self.exit_for_update();
        }
    }

    /// State is already flushed; skip GPUI teardown and Tokio runtime shutdown
    /// so background DB workers cannot keep koyo.exe locked while the
    /// installer replaces it.
    pub(crate) fn exit_for_update(&self) -> ! {
        log::info!("Koyo {} exiting for update", VERSION);
        std::process::exit(0);
    }
}

#[cfg(test)]
mod tests {
    use super::{checksum_for, is_newer, select_download, tag_from_release_url};

    #[test]
    fn compares_numeric_versions() {
        assert!(is_newer("0.3.28", "v0.3.29"));
        assert!(is_newer("0.3.28", "0.4.0"));
        assert!(!is_newer("0.3.28", "0.3.28"));
        assert!(!is_newer("0.3.29", "0.3.28"));
        assert!(is_newer("0.3.28", "0.3.28-beta") == false);
        assert!(is_newer("1.0", "1.0.1"));
    }

    #[test]
    fn picks_only_the_windows_installer() {
        let selected = select_download("windows").expect("installer");
        assert_eq!(selected.name, "koyo-windows-x64-setup.exe");
        assert!(selected.url.ends_with("/koyo-windows-x64-setup.exe"));
        assert!(select_download("linux").is_none());
    }

    #[test]
    fn reads_tag_from_latest_release_redirect() {
        assert_eq!(
            tag_from_release_url("https://github.com/Daffadon/koyo/releases/tag/v0.3.33"),
            Some("v0.3.33")
        );
        assert_eq!(
            tag_from_release_url("https://github.com/Daffadon/koyo/releases"),
            None
        );
    }

    #[test]
    fn reads_checksum_entries() {
        let sums = "abc123 *koyo-windows-x64-setup.exe\ndef456  other.zip\n";
        assert_eq!(
            checksum_for(sums, "koyo-windows-x64-setup.exe"),
            Some("abc123".into())
        );
        assert_eq!(checksum_for(sums, "missing.exe"), None);
    }
}
