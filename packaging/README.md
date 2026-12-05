# Aether-OS Desktop Packaging & Native Drive Mounting

## Windows (MSI + Authenticode)
- Requires Rust toolchain + WiX Toolset v4 (`wix` on `PATH`) and optional `signtool.exe`.
- Build release binaries and package:
  ```powershell
  .\packaging\windows\build-installer.ps1 -Version 0.1.0
  ```
- Optional Authenticode signing: set `$env:WINDOWS_SIGN_THUMBPRINT` before running.

## macOS (.app + DMG + Notarization)
- Set optional `APPLE_CODESIGN_IDENTITY` and `APPLE_NOTARY_PROFILE` environment variables:
  ```bash
  ./packaging/macos/build-dmg.sh 0.1.0
  ```

## Linux (AppImage + .deb)
- Requires `appimagetool` and/or `dpkg-deb`:
  ```bash
  ./packaging/linux/build-appimage.sh 0.1.0
  ```

## Android (Release APK + R8 + SHA-256)
- Builds ARM64 & x86_64 Rust JNI libraries, runs Android unit tests, enables R8 code shrinking (`apps/android/app/proguard-rules.pro`), and signs the release APK:
  ```powershell
  .\apps\android\packaging\build-android-release.ps1
  ```
- Optional Play/release signing: set `AETHER_KEYSTORE_PATH`, `AETHER_KEYSTORE_PASS`, `AETHER_KEY_ALIAS`, and `AETHER_KEY_PASS` (falls back to debug keystore when unset).

## Native Virtual Drive Mounting (`aether-vfs`)
Unlocked volumes can be mounted from the **Volumes** view (**Mount Drive**). `aether-vfs` binds a localhost-only WebDAV server gated by a per-session 128-bit random token and writes all pending edits through an `AES-256-GCM` encrypted local write-back staging store. Locking a volume, triggering **Panic Lock All**, idle auto-lock timeout, or shutting down `aether-desktop` immediately unmounts active drives and purges staging + dentry caches.

OS attach commands (also shown live in Settings & Volumes cards):
- **Windows:** `net use * "http://127.0.0.1:<port>/<token>"`
- **macOS:** `mount_webdav "http://127.0.0.1:<port>/<token>" "/Volumes/Aether/<volume>"`
- **Linux:** `gio mount "dav://127.0.0.1:<port>/<token>"`
