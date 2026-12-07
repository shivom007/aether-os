//! Trusted executable discovery for optional external media tools (`ffmpeg`, `ffprobe`,
//! `nvidia-smi`) resistant to CWD / `%TEMP%` / untrusted-directory binary planting.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Returns `true` if `dir` is an acceptable trusted directory for searching system binaries.
pub fn is_safe_binary_dir(dir: &Path) -> bool {
    if !dir.is_absolute() {
        return false;
    }
    let norm = dir
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace('/', "\\");
    let norm = norm.trim_end_matches('\\');
    if norm.is_empty() || norm.contains("\\temp\\") || norm.ends_with("\\temp") {
        return false;
    }
    let sys_temp = std::env::temp_dir()
        .to_string_lossy()
        .to_ascii_lowercase()
        .replace('/', "\\");
    let sys_temp = sys_temp.trim_end_matches('\\');
    if !sys_temp.is_empty() && (norm == sys_temp || norm.starts_with(&format!("{sys_temp}\\"))) {
        return false;
    }
    for env_key in ["TEMP", "TMP", "TMPDIR"] {
        if let Ok(val) = std::env::var(env_key) {
            let trimmed = val.trim().to_ascii_lowercase().replace('/', "\\");
            let trimmed = trimmed.trim_end_matches('\\');
            if !trimmed.is_empty() && (norm == trimmed || norm.starts_with(&format!("{trimmed}\\"))) {
                return false;
            }
        }
    }
    let blocked_dir = norm.contains("\\aetheros\\vfs-staging") || norm.contains("\\downloads\\");
    #[cfg(not(windows))]
    let blocked_unix = ["\\tmp", "\\var\\tmp", "\\dev\\shm"]
        .iter()
        .any(|p| norm == *p || norm.starts_with(&format!("{p}\\")));
    #[cfg(windows)]
    let blocked_unix = false;
    !(blocked_dir || blocked_unix)
}

/// Resolve an external tool binary cleanly without searching `.` (CWD) or temp staging directories.
pub fn resolve_trusted_binary(tool: &str) -> Option<PathBuf> {
    if tool.is_empty()
        || tool.contains('/')
        || tool.contains('\\')
        || tool.contains("..")
    {
        return None;
    }

    #[cfg(windows)]
    {
        let exe_name = if tool.to_ascii_lowercase().ends_with(".exe") {
            tool.to_owned()
        } else {
            format!("{tool}.exe")
        };

        // Never resolve `nvidia-smi` from arbitrary PATH directories.
        if tool.eq_ignore_ascii_case("nvidia-smi") {
            if let Some(sys32) = aether_crypto::windows_system_directory() {
                let candidate = sys32.join(&exe_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
            for env_key in ["ProgramFiles", "ProgramW6432"] {
                if let Ok(pf) = std::env::var(env_key) {
                    let candidate = PathBuf::from(pf)
                        .join("NVIDIA Corporation")
                        .join("NVSMI")
                        .join(&exe_name);
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
            return None;
        }

        if let Some(sys32) = aether_crypto::windows_system_directory() {
            let candidate = sys32.join(&exe_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }

        for env_key in ["ProgramFiles", "ProgramW6432"] {
            if let Ok(pf) = std::env::var(env_key) {
                for sub in ["ffmpeg\\bin", "Gyan\\FFmpeg\\bin"] {
                    let candidate = PathBuf::from(&pf).join(sub).join(&exe_name);
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
            }
        }

        if let Some(path_os) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_os) {
                if !is_safe_binary_dir(&dir) {
                    continue;
                }
                let candidate = dir.join(&exe_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }

    #[cfg(not(windows))]
    {
        for fixed in ["/usr/bin", "/usr/local/bin", "/bin", "/opt/homebrew/bin"] {
            let candidate = Path::new(fixed).join(tool);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        if let Some(path_os) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_os) {
                if !is_safe_binary_dir(&dir) {
                    continue;
                }
                let candidate = dir.join(tool);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }
}

/// Construct a [`Command`] bound to a trusted absolute executable path and anchored to
/// `System32` (on Windows) or `/` (on Unix) so CWD binaries/DLLs can never be loaded.
pub fn trusted_command(tool: &str) -> Option<Command> {
    let exe = resolve_trusted_binary(tool)?;
    let mut cmd = Command::new(exe);
    #[cfg(windows)]
    if let Some(sys32) = aether_crypto::windows_system_directory() {
        cmd.current_dir(sys32);
    }
    #[cfg(not(windows))]
    cmd.current_dir("/");
    Some(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_relative_and_temp_binary_dirs() {
        assert!(!is_safe_binary_dir(Path::new(".")));
        assert!(!is_safe_binary_dir(Path::new("bin")));
        assert!(!is_safe_binary_dir(&std::env::temp_dir()));
        assert!(resolve_trusted_binary("../evil").is_none());
        assert!(resolve_trusted_binary("aether_nonexistent_tool_xyz").is_none());
    }
}
