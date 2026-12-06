//! Lifecycle manager for mounted encrypted virtual drives.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aether_domain::VolumeId;
use aether_engine::AetherEngine;

use crate::fs::AetherVfs;
use crate::webdav::LocalWebDavServer;
use crate::VfsError;

/// Metadata describing an active virtual drive mount.
#[derive(Debug, Clone)]
pub struct MountInfo {
    /// Mounted volume id.
    pub volume_id: VolumeId,
    /// Human-readable volume name.
    pub volume_name: String,
    /// Token-authenticated localhost WebDAV URL.
    pub endpoint_url: String,
    /// Platform-specific native OS mount command hint (`net use` / `mount_webdav` / `gio mount`).
    pub os_mount_hint: String,
    /// Assigned OS drive letter or mount path (e.g. `"Z:"` on Windows) when attached.
    pub mount_point: Option<String>,
    /// Optional diagnostic note when the local server started but OS drive-letter attachment failed.
    pub mount_warning: Option<String>,
}

struct ActiveMount {
    info: MountInfo,
    server: LocalWebDavServer,
    attached_drive: Option<String>,
}

impl Drop for ActiveMount {
    fn drop(&mut self) {
        if let Some(drive) = self.attached_drive.take() {
            detach_os_drive_sync(&drive);
        }
    }
}

/// Thread-safe registry of active virtual volume mounts with instant unmount-on-lock.
#[derive(Default)]
pub struct MountManager {
    mounts: Mutex<HashMap<VolumeId, ActiveMount>>,
    attach_os_drive: bool,
}

impl MountManager {
    /// Construct a headless [`MountManager`] that binds localhost servers without attaching OS drive letters.
    pub fn new() -> Self {
        Self {
            mounts: Mutex::new(HashMap::new()),
            attach_os_drive: false,
        }
    }

    /// Construct a [`MountManager`] that automatically attaches native OS drive letters (e.g. `Z:` on Windows).
    pub fn with_os_drive() -> Self {
        Self {
            mounts: Mutex::new(HashMap::new()),
            attach_os_drive: true,
        }
    }

    /// Mount an unlocked volume as an authenticated local VFS/WebDAV drive.
    pub async fn mount_volume(
        &self,
        engine: &AetherEngine,
        volume_id: VolumeId,
        volume_name: String,
        staging_root: Option<PathBuf>,
    ) -> Result<MountInfo, VfsError> {
        if let Some(existing) = self
            .mounts
            .lock()
            .map_err(|_| VfsError::Mount("mount registry poisoned".into()))?
            .get(&volume_id)
            .map(|m| m.info.clone())
        {
            return Ok(existing);
        }

        let staging_dir = staging_root.map(|r| r.join(volume_id.as_str()));
        let vfs = Arc::new(AetherVfs::new(engine.clone(), volume_id.clone(), staging_dir)?);
        let server = LocalWebDavServer::start(vfs).await?;
        let endpoint_url = server.endpoint_url().to_owned();
        let os_mount_hint = build_os_mount_hint(&endpoint_url, &volume_name);

        let (mount_point, mount_warning) = if self.attach_os_drive {
            let url_clone = endpoint_url.clone();
            match tokio::task::spawn_blocking(move || attach_os_drive_sync(&url_clone)).await {
                Ok(Ok(Some(drive))) => {
                    tracing::info!(volume_id = %volume_id, drive = %drive, "Attached OS virtual drive");
                    (Some(drive), None)
                }
                Ok(Ok(None)) => (None, None),
                Ok(Err(reason)) => {
                    tracing::warn!(volume_id = %volume_id, reason = %reason, "Failed to attach OS drive letter");
                    (None, Some(reason))
                }
                Err(e) => {
                    let msg = format!("OS drive attach task interrupted: {e}");
                    tracing::warn!(volume_id = %volume_id, %msg);
                    (None, Some(msg))
                }
            }
        } else {
            (None, None)
        };

        let info = MountInfo {
            volume_id: volume_id.clone(),
            volume_name,
            endpoint_url,
            os_mount_hint,
            mount_point: mount_point.clone(),
            mount_warning,
        };

        let mut guard = self
            .mounts
            .lock()
            .map_err(|_| VfsError::Mount("mount registry poisoned".into()))?;
        guard.insert(
            volume_id,
            ActiveMount {
                info: info.clone(),
                server,
                attached_drive: mount_point,
            },
        );
        Ok(info)
    }

    /// Unmount a volume immediately, detaching any OS drive letter, stopping its listener, and purging staged data.
    pub async fn unmount_volume(&self, volume_id: &VolumeId) -> bool {
        let active = self
            .mounts
            .lock()
            .ok()
            .and_then(|mut g| g.remove(volume_id));
        if let Some(mut m) = active {
            if let Some(drive) = m.attached_drive.take() {
                let _ = tokio::task::spawn_blocking(move || detach_os_drive_sync(&drive)).await;
            }
            m.server.shutdown().await;
            true
        } else {
            false
        }
    }

    /// Unmount every active volume (e.g., on Lock All or application shutdown).
    pub async fn unmount_all(&self) -> usize {
        let removed: Vec<ActiveMount> = self
            .mounts
            .lock()
            .ok()
            .map(|mut g| g.drain().map(|(_, v)| v).collect())
            .unwrap_or_default();
        let count = removed.len();
        for mut m in removed {
            if let Some(drive) = m.attached_drive.take() {
                let _ = tokio::task::spawn_blocking(move || detach_os_drive_sync(&drive)).await;
            }
            m.server.shutdown().await;
        }
        count
    }

    /// List currently active mounts.
    pub fn list_mounts(&self) -> Vec<MountInfo> {
        self.mounts
            .lock()
            .ok()
            .map(|g| g.values().map(|m| m.info.clone()).collect())
            .unwrap_or_default()
    }

    /// Check whether `volume_id` is currently mounted.
    pub fn is_mounted(&self, volume_id: &VolumeId) -> bool {
        self.mounts
            .lock()
            .ok()
            .map(|g| g.contains_key(volume_id))
            .unwrap_or(false)
    }
}

fn build_os_mount_hint(endpoint_url: &str, volume_name: &str) -> String {
    if cfg!(target_os = "windows") {
        format!("net use * \"{endpoint_url}\" /persistent:no")
    } else if cfg!(target_os = "macos") {
        let safe_name: String = volume_name
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '_' })
            .collect();
        format!("mount_webdav \"{endpoint_url}\" \"/Volumes/Aether/{safe_name}\"")
    } else {
        let dav_url = endpoint_url.replacen("http://", "dav://", 1);
        format!("gio mount \"{dav_url}\"")
    }
}

/// Extract an assigned Windows drive letter (such as `"Z:"`) from `net use * ...` output.
///
/// Works across English (`Drive Z: is now connected to ...`) and non-English locales by
/// scanning whitespace-delimited tokens for `<ASCII_LETTER>:`.
pub fn parse_net_use_drive_letter(stdout: &str) -> Option<String> {
    for token in stdout.split_whitespace() {
        let clean = token.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != ':');
        let bytes = clean.as_bytes();
        if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            return Some(clean.to_ascii_uppercase());
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn windows_unc_from_endpoint(endpoint_url: &str) -> Option<String> {
    let rest = endpoint_url.strip_prefix("http://")?;
    let (host_port, token) = rest.split_once('/')?;
    let (host, port) = host_port.rsplit_once(':')?;
    let token = token.trim_matches('/');
    if token.is_empty() {
        return None;
    }
    Some(format!("\\\\{host}@{port}\\DavWWWRoot\\{token}"))
}

#[cfg(target_os = "windows")]
fn sanitize_net_use_error(raw: &str) -> String {
    let mut kept = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let lower = t.to_ascii_lowercase();
        if lower.contains("http://") || lower.contains("davwwwroot") {
            continue;
        }
        kept.push(t.to_owned());
    }
    let joined = kept.join(" ");
    if joined.is_empty() {
        "Windows WebClient service could not connect to the local drive".to_owned()
    } else {
        joined
    }
}

#[cfg(target_os = "windows")]
fn run_net_use(args: &[&str]) -> std::io::Result<std::process::Output> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let net_exe = aether_crypto::windows_system_directory()
        .map(|d| d.join("net.exe"))
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "System32 not found"))?;
    let mut cmd = std::process::Command::new(net_exe);
    if let Some(sys32) = aether_crypto::windows_system_directory() {
        cmd.current_dir(sys32);
    }
    cmd.args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
}

#[cfg(target_os = "windows")]
fn attach_os_drive_sync(endpoint_url: &str) -> Result<Option<String>, String> {
    // Prefer UNC WebClient path (`\\127.0.0.1@port\DavWWWRoot\token`) via Win32 WNetUseConnectionW
    // so bearer tokens never appear on child process command lines.
    if let Some(unc) = windows_unc_from_endpoint(endpoint_url) {
        if let Ok(Some(drive)) = aether_crypto::windows_wnet_connect(&unc) {
            return Ok(Some(drive));
        }
    }

    let mut candidates = Vec::new();
    if let Some(unc) = windows_unc_from_endpoint(endpoint_url) {
        candidates.push(unc);
    }
    candidates.push(endpoint_url.to_owned());

    let mut last_err = String::new();
    for target in candidates {
        match run_net_use(&["use", "*", &target, "/persistent:no"]) {
            Ok(out) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                if out.status.success() {
                    if let Some(drive) = parse_net_use_drive_letter(&stdout) {
                        return Ok(Some(drive));
                    }
                    last_err = format!(
                        "Connected, but no drive letter was reported: {}",
                        sanitize_net_use_error(&stdout)
                    );
                } else {
                    let combined = format!("{stderr}\n{stdout}");
                    last_err = sanitize_net_use_error(&combined);
                }
            }
            Err(e) => {
                last_err = format!("Could not run net.exe: {e}");
            }
        }
    }
    Err(last_err)
}

#[cfg(target_os = "windows")]
fn detach_os_drive_sync(drive_letter: &str) {
    if aether_crypto::windows_wnet_disconnect(drive_letter).is_err() {
        let _ = run_net_use(&["use", drive_letter, "/delete", "/y"]);
    }
}

#[cfg(not(target_os = "windows"))]
fn attach_os_drive_sync(_endpoint_url: &str) -> Result<Option<String>, String> {
    Ok(None)
}

#[cfg(not(target_os = "windows"))]
fn detach_os_drive_sync(_drive_letter: &str) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_net_use_drive_letter_handles_english_and_localized_output() {
        assert_eq!(
            parse_net_use_drive_letter(
                "Drive Z: is now connected to \\\\127.0.0.1@54321\\DavWWWRoot\\abc.\n\nThe command completed successfully."
            ),
            Some("Z:".to_owned())
        );
        assert_eq!(
            parse_net_use_drive_letter("Laufwerk y: ist jetzt verbunden mit http://127.0.0.1:9999/t."),
            Some("Y:".to_owned())
        );
        assert_eq!(
            parse_net_use_drive_letter("The command completed successfully."),
            None
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_unc_formats_webclient_path() {
        assert_eq!(
            windows_unc_from_endpoint("http://127.0.0.1:51234/deadbeef"),
            Some("\\\\127.0.0.1@51234\\DavWWWRoot\\deadbeef".to_owned())
        );
    }
}
