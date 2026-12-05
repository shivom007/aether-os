# Aether-OS Pure-Rust User & Operations Guide

Aether-OS is a zero-knowledge, multi-cloud encrypted storage suite written end-to-end in pure Rust (`#![forbid(unsafe_code)]`). All encryption (`Crypto v3`: Argon2id VMK + per-file-version wrapped DEK + AES-256-GCM + HKDF-SHA256), Reed-Solomon erasure coding (`Leopard SIMD`), thumbnail generation, media playback, virtual drive mounting, and catalog persistence run locally on your device.

---

## 1. Prerequisites & Building

### Requirements
- **Rust toolchain**: Rust `1.85+` (`cargo` / `rustc`)
- **Optional runtime tools**:
  - `ffmpeg` and `ffprobe` on `PATH` for native hardware-accelerated video decoding and video frame thumbnails (images and audio work purely in Rust with zero external binaries)
  - Platform keychain service (Windows Credential Manager, macOS Keychain, or Linux Secret Service; or pass `--ephemeral-keyring` for in-memory keys)

### Build Workspace Binaries
```powershell
# Debug build (fast iteration)
cargo build --workspace

# Release build (LTO-optimized desktop app, headless CLI, and remote server)
cargo build --release -p aether-desktop -p aether-engine -p aether-server
```

This produces:
- `target/release/aether-desktop` (native Iced GUI app)
- `target/release/aether-cli` (headless engine CLI)
- `target/release/aether-server` (optional multi-device control plane server)

---

## 2. Using the Desktop App (`aether-desktop`)

### Launching
```powershell
# Standard launch (stores SQLite DB, encrypted media cache, VFS staging, and rolling logs in local app data)
cargo run -p aether-desktop

# Custom database, log directory, and Prometheus /metrics endpoint
cargo run -p aether-desktop -- `
  --db .\vault\aether.db `
  --log-dir .\vault\logs `
  --auto-lock-minutes 15 `
  --metrics-bind 127.0.0.1:9100

# Isolated test session (in-memory keyring wrapping key, no OS keychain writes)
cargo run -p aether-desktop -- --db .\test.db --ephemeral-keyring
```

### CLI Options
| Flag | Default | Description |
| :--- | :--- | :--- |
| `--db <DB>` | `<local_data>/aether.db` | Override the SQLite WAL catalog database path |
| `--ephemeral-keyring` | `false` | Use an in-memory wrapping key instead of the OS Keychain |
| `--auto-lock-minutes <N>` | `15` | Idle auto-lock timeout in minutes (`0` disables automatic locking) |
| `--log-dir <DIR>` | `<local_data>/logs` | Override daily rolling log file directory |
| `--metrics-bind <ADDR>` | disabled | Expose Prometheus `/metrics` on a localhost HTTP address (e.g. `127.0.0.1:9100`) |
| `--remote-url <URL>` | disabled | Optional Mode B `aether-server` URL (e.g. `http://127.0.0.1:8080`) |

### Step-by-Step Desktop Workflow

1. **Link Storage Providers (`Providers`)**
   - **+ Local / NAS Folder**: Pick or enter a directory path for local/SMB/NAS shard storage.
   - **+ S3 / R2 / B2 / MinIO**: Enter display name, provider kind (`S3`, `R2`, `B2`), endpoint URL, region, bucket, access key, secret key, and toggle *Allow HTTP* for local MinIO.
   - **+ Google Drive (OAuth)** / **+ Dropbox (OAuth)**: Enter your OAuth client ID (and optional secret) to start a localhost PKCE browser login flow.
   - Click **Check Health** anytime to measure EWMA latency and status across providers.

2. **Create & Unlock Vaults (`Volumes (K+M)` / `Enterprise Vaults`)**
   - **Standard Volumes (`K+M`)**: Default `10+4` Reed-Solomon erasure coding striped across linked providers; survives up to `M` unavailable or corrupted shards without data loss.
   - **Enterprise Vaults (`1+0`)**: Single-provider passthrough vaults optimized for high-throughput backups and streaming.
   - Unlock any locked volume with your passphrase, optionally enabling **Remember key in OS Keychain** for one-click **Quick Keychain Unlock** later.
   - Use **Panic Lock All** in the sidebar at any time to immediately lock all volumes, wipe cached keys, close active media sessions, purge the encrypted SSD media cache, and unmount all virtual drives.

3. **Browse, Upload, Inspect & Download Files (`Browser`)**
   - Open an unlocked volume to browse decrypted folders and filenames.
   - **Upload**: Click **Upload Files** or drag and drop files directly onto the app window. On upload, media files are automatically probed (`MediaMetadata` v1 `<=16 KiB`) and `<=200px` JPEG thumbnails are encrypted and sealed (`thumbnail_ref`).
   - **File Inspector**: Click **Inspect** on any file to see the decrypted thumbnail preview, Crypto version, Reed-Solomon profile (`10+4 leopard_simd`), healthy shard ratio, and container/track codec metadata.
   - **Download & Transfers**: Click **Download** to save the reconstructed, integrity-verified plaintext atomically. Progress and cancel controls live in the bottom-right **Transfers** dock.

4. **Zero-Disk Native Media Player (`Play` / `Preview`)**
   - Click **Preview** (images) or **Play** (audio/video) on a file row.
   - **Images**: Decoded in pure Rust and rendered on GPU (`pure-rust-image`).
   - **Audio** (`MP3`, `FLAC`, `WAV`, `OGG`, `AAC`, `ALAC`): Demuxed and decoded via `symphonia-native` with live equalizer telemetry and seeking.
   - **Video** (`MP4`, `MKV`, `WebM`, `MOV`): Streamed chunk-by-chunk over an authenticated localhost HTTP Range bridge into hardware-accelerated `ffmpeg-hwaccel` (when `ffmpeg` is on `PATH`) without writing decrypted media to disk.
   - The top bar displays live stream cache counters (`RAM <hits> • SSD <hits> • NET <fetches>`) backed by the 4-chunk RAM ring, 3-chunk lookahead prefetcher, and `AES-256-GCM` encrypted SSD read-ahead cache.

5. **Mount as Native OS Drive (`aether-vfs`)**
   - On any unlocked volume card in **Volumes**, click **Mount Drive**.
   - Afer mounting, the card and **Settings → Active Virtual Drives (VFS)** display the token-gated localhost WebDAV endpoint (`http://127.0.0.1:<port>/<token>`) and your OS attach command:
     - **Windows**: `net use * "http://127.0.0.1:<port>/<token>"`
     - **macOS**: `mount_webdav "http://127.0.0.1:<port>/<token>" "/Volumes/Aether/<name>"`
     - **Linux**: `gio mount "dav://127.0.0.1:<port>/<token>"`
   - Writes through a mounted drive are sealed immediately inside `AES-256-GCM` write-back staging and uploaded via `upload_bytes_pipeline` without leaving plaintext files on disk.
   - Locking the volume, idle auto-lock, **Panic Lock All**, or quitting `aether-desktop` unmounts active drives and purges staging/inode caches automatically.

6. **Operations & Observability (`Workers`, `Observability`, `Settings`)**
   - **Workers**: Pause/resume the durable SQLite background job pool (`DeleteShard`, `BackupShard`, `GcSweep`, `ScrubChunk`), click **Drain Now**, **Retry Failed**, or **Run GC (>24h)**, or trigger **Scrub Shards** directly on any unlocked volume card to verify BLAKE3 digests and self-heal corrupted shards.
   - **Observability**: View live Prometheus exposition metrics (`aether_upload_bytes_total`, `aether_download_bytes_total`, encode/reconstruct histograms, hedge counters, job queue depth).
   - **Settings**: Adjust idle auto-lock timeout (`5m`, `15m`, `30m`, `60m`, `Disabled`), inspect active VFS mounts, and view the SQLite WAL & rolling log paths.

---

## 3. Using the Headless CLI (`aether-cli`)

`aether-cli` drives the exact same `AetherEngine` core for servers, scripts, and CI pipelines.

```powershell
# 1. Link a local or S3-compatible provider
cargo run -p aether-engine --bin aether-cli -- --db .\vault.db provider add-local disk1 .\shards\p1
cargo run -p aether-engine --bin aether-cli -- --db .\vault.db provider add-s3 minio1 `
  --bucket aether --region us-east-1 --access-key minioadmin --secret-key minioadmin `
  --endpoint http://127.0.0.1:9000 --allow-http

cargo run -p aether-engine --bin aether-cli -- --db .\vault.db provider health

# 2. Create an erasure-coded Standard volume (10+4) or Enterprise vault (1+0)
cargo run -p aether-engine --bin aether-cli -- --db .\vault.db volume create "MyVault" `
  --passphrase "strong-passphrase" --kind standard --data-shards 10 --parity-shards 4

cargo run -p aether-engine --bin aether-cli -- --db .\vault.db volume list

# 3. Create folders, upload, list, and download
cargo run -p aether-engine --bin aether-cli -- --db .\vault.db mkdir <VOLUME_ID> "Docs" --passphrase "strong-passphrase"
cargo run -p aether-engine --bin aether-cli -- --db .\vault.db upload <VOLUME_ID> .\secret.pdf --passphrase "strong-passphrase" --mime application/pdf
cargo run -p aether-engine --bin aether-cli -- --db .\vault.db ls <VOLUME_ID> --passphrase "strong-passphrase"
cargo run -p aether-engine --bin aether-cli -- --db .\vault.db download 1 .\restored.pdf --passphrase "strong-passphrase"

# 4. Delete, scrub, garbage-collect, inspect durable jobs, and print metrics
cargo run -p aether-engine --bin aether-cli -- --db .\vault.db rm 1
cargo run -p aether-engine --bin aether-cli -- --db .\vault.db scrub 1
cargo run -p aether-engine --bin aether-cli -- --db .\vault.db gc --max-age-hours 24
cargo run -p aether-engine --bin aether-cli -- --db .\vault.db jobs --drain
cargo run -p aether-engine --bin aether-cli -- --db .\vault.db metrics
```

---

## 4. Running the Remote Control Plane (`aether-server`) & Mode B Sync

For multi-device metadata sync and Android (`apps/android`) API compatibility, run `aether-server`:

```powershell
# SQLite backend (quick local or single-node deployment)
cargo run -p aether-server -- `
  --bind 127.0.0.1:8080 `
  --database-url sqlite://.\aether-server.db `
  --relay-dir .\aether-relay `
  --jwt-secret "replace-with-32-byte-secret"

# PostgreSQL backend (clustered deployment)
$env:DATABASE_URL = "postgres://aether:secret@localhost:5432/aether"
$env:AETHER_JWT_SECRET = "replace-with-32-byte-secret"
cargo run -p aether-server -- --bind 0.0.0.0:8080 --relay-dir /var/lib/aether/relay
```

### Server Endpoints Overview
- **OpenAPI v1 Parity (`/api/v1/*`)**: `/health`, `/auth/{register,verify,login,refresh,logout}`, `/volumes/*`, `/fs/*`, `/providers/*`, `/shards/{allocate,upload,download/{id}}`, `/admin/gc`
- **Mode B Sync & Leases (`/api/v2/*`)**: `GET /api/v2/sync/delta`, `POST /api/v2/sync/push`, `POST /api/v2/transfers/leases`

Then launch desktop in Mode B pointing at the control plane:
```powershell
cargo run -p aether-desktop -- --remote-url http://127.0.0.1:8080
```
See [cutover-guide.md](file:///c:/Users/Shiv%20OM/Downloads/aether-os-main/aether-os/docs/cutover-guide.md) for production Postgres migration and legacy stack decommissioning details.

---

## 5. Building Installers (`packaging/`)

- **Windows (MSI + Authenticode)**:
  ```powershell
  .\packaging\windows\build-installer.ps1 -Version 0.1.0
  ```
- **macOS (`.app` + DMG + Notarization)**:
  ```bash
  ./packaging/macos/build-dmg.sh 0.1.0
  ```
- **Linux (`AppImage` + `.deb`)**:
  ```bash
  ./packaging/linux/build-appimage.sh 0.1.0
  ```
See [packaging/README.md](file:///c:/Users/Shiv%20OM/Downloads/aether-os-main/aether-os/packaging/README.md) for signing environment variables (`WINDOWS_SIGN_THUMBPRINT`, `APPLE_CODESIGN_IDENTITY`, `APPLE_NOTARY_PROFILE`).

---

## 6. Testing, Data Locations & Troubleshooting

### Verification Commands
```powershell
# Run full workspace unit, property, golden-vector, and integration test suite
cargo test --workspace

# Strict lint gate (zero warnings allowed)
cargo clippy --workspace --all-targets -- -D warnings
```

### Default Local Data Paths
Inside `directories::ProjectDirs::from("io", "aether-os", "AetherOS")`:
- **Windows**: `%LOCALAPPDATA%\AetherOS\` (`aether.db`, `media-cache\`, `vfs-staging\`, `logs\aether-desktop.log.*`)
- **macOS**: `~/Library/Application Support/io.aether-os.AetherOS/`
- **Linux**: `~/.local/share/aetheros/`

### Common Troubleshooting
- **Video playback says `ffmpeg not found on PATH`**: Install FFmpeg and ensure `ffmpeg` / `ffprobe` are on your system `PATH`. Audio and image files still play in pure Rust without FFmpeg.
- **Windows `net use` WebDAV mount returns system error**: Ensure the Windows **WebClient** service is running (`sc start WebClient`) and connect to the exact localhost URL shown on the volume card. Note that `http://127.0.0.1:<port>/<token>` requires passing the exact `<token>` path segment; requests to any other path return `403 Forbidden`.
- **Lost passphrase**: Volume passphrases never leave your device and are not recoverable from `aether-server` or provider buckets. Enable *Remember key in OS Keychain* only on trusted personal workstations.
