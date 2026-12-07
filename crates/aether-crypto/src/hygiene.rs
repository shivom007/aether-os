//! Memory hygiene for unlocked key material (architecture §5.4).
//!
//! Keys live in [`secrecy::SecretBox`] (zeroized on drop, redacted `Debug`).
//! On Unix we call `mlock(2)` and on Windows `VirtualLock` on a best-effort
//! basis so key pages are less likely to reach swap/hibernation files. We
//! intentionally do not call `munlock`/`VirtualUnlock` on sub-page heap slices
//! because unlocking a shared page could unlock unrelated sensitive pages; the
//! process-wide limit is bounded by unlocked key count and cleared on exit.

use std::time::{Duration, Instant};

use aether_domain::VolumeId;
use secrecy::{ExposeSecret, SecretBox};

use crate::KEY_LEN;

/// Best-effort lock of a memory region into physical RAM.
///
/// Returns `true` if the OS accepted the lock (`mlock` on Unix, `VirtualLock` on
/// Windows). Never panics.
#[allow(clippy::needless_pass_by_value)]
pub fn lock_memory_best_effort(region: &[u8]) -> bool {
    if region.is_empty() {
        return true;
    }
    #[cfg(unix)]
    {
        // SAFETY: `region` is a live, valid slice owned by the caller for the
        // duration of this call. `mlock` only reads the address/length.
        #[allow(unsafe_code)]
        unsafe {
            libc::mlock(region.as_ptr().cast::<libc::c_void>(), region.len()) == 0
        }
    }
    #[cfg(windows)]
    {
        // SAFETY: `region` is a live, non-empty slice owned by the caller for the
        // duration of this call. `VirtualLock` only reads the address/length.
        #[allow(unsafe_code)]
        unsafe {
            windows_sys::Win32::System::Memory::VirtualLock(
                region.as_ptr().cast::<core::ffi::c_void>(),
                region.len(),
            ) != 0
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = region;
        false
    }
}

/// An unlocked volume's master key plus idle-tracking state.
///
/// * The key is zeroized automatically when this struct is dropped.
/// * `Debug` never prints key material.
/// * The engine's auto-lock watchdog compares `last_activity` against the idle
///   timeout and drops this struct to lock the volume.
pub struct UnlockedVolumeKey {
    volume_id: VolumeId,
    master_key: SecretBox<[u8; KEY_LEN]>,
    fingerprint: String,
    unlocked_at: Instant,
    last_activity: Instant,
}

impl UnlockedVolumeKey {
    /// Create an unlocked-key entry, attempting to lock the key pages in RAM.
    pub fn new(volume_id: VolumeId, master_key: [u8; KEY_LEN], fingerprint: String) -> Self {
        let boxed = SecretBox::new(Box::new(master_key));
        let _ = lock_memory_best_effort(boxed.expose_secret());
        let now = Instant::now();
        Self {
            volume_id,
            master_key: boxed,
            fingerprint,
            unlocked_at: now,
            last_activity: now,
        }
    }

    /// The volume this key unlocks.
    pub fn volume_id(&self) -> &VolumeId {
        &self.volume_id
    }

    /// Borrow the raw master key (zeroized on drop of the owner).
    pub fn expose_master_key(&self) -> &[u8; KEY_LEN] {
        self.master_key.expose_secret()
    }

    /// The stored key fingerprint (Base64 SHA-256).
    pub fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    /// When the volume was unlocked.
    pub fn unlocked_at(&self) -> Instant {
        self.unlocked_at
    }

    /// Record activity to reset the idle auto-lock timer.
    pub fn touch(&mut self) {
        self.last_activity = Instant::now();
    }

    /// Whether the idle timeout has elapsed since the last activity.
    pub fn is_idle_expired(&self, timeout: Duration) -> bool {
        self.last_activity.elapsed() >= timeout
    }
}

impl std::fmt::Debug for UnlockedVolumeKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UnlockedVolumeKey")
            .field("volume_id", &self.volume_id)
            .field("master_key", &"[REDACTED]")
            .field("fingerprint", &self.fingerprint)
            .field("unlocked_at", &self.unlocked_at)
            .field("last_activity", &self.last_activity)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_redacts_key() {
        let key = UnlockedVolumeKey::new(VolumeId::new(), [0xAB; KEY_LEN], "fp".into());
        let dbg = format!("{key:?}");
        assert!(dbg.contains("[REDACTED]"));
        // The raw key bytes must not appear in any form.
        assert!(!dbg.contains("171"));
    }

    #[test]
    fn idle_tracking() {
        let mut key = UnlockedVolumeKey::new(VolumeId::new(), [1; KEY_LEN], "fp".into());
        assert!(!key.is_idle_expired(Duration::from_secs(3600)));
        std::thread::sleep(Duration::from_millis(2));
        assert!(key.is_idle_expired(Duration::from_millis(1)));
        key.touch();
        assert!(!key.is_idle_expired(Duration::from_secs(3600)));
    }

    #[test]
    fn exposes_key() {
        let raw = [7u8; KEY_LEN];
        let key = UnlockedVolumeKey::new(VolumeId::new(), raw, "fp".into());
        assert_eq!(key.expose_master_key(), &raw);
    }

    #[test]
    fn memory_lock_does_not_panic() {
        let buf = [0x5Au8; 64];
        let locked = lock_memory_best_effort(&buf);
        #[cfg(windows)]
        assert!(locked, "VirtualLock should succeed on small live slice");
        #[cfg(not(windows))]
        let _ = locked;
    }
}
