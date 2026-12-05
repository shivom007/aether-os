# Aether-OS Pure-Rust Desktop System Architecture

**Status:** Proposed Target Architecture  
**Scope:** End-to-End Native Rust Desktop Application (UI, Cryptography, Erasure Coding, Storage Providers, Media Engine, VFS, Local Persistence, and Optional Remote Sync Control Plane)  
**Baseline Codebase:** `apps/web` (Next.js / NextAuth), `services/api` (Go Fiber + Temporal), `packages/wasm-erasure` (Rust/WASM), `packages/contracts` (OpenAPI 3.1.0)

---

## 1. Executive Summary & Architectural Goals

Aether-OS is a zero-knowledge **Virtual Cloud Aggregator (VCA)** that shards, encrypts, and distributes user files across heterogeneous cloud storage providers (Google Drive, Dropbox, AWS S3, Cloudflare R2, Backblaze B2, MinIO, GCS, Azure Blob) using dynamic Reed-Solomon erasure coding (`K+M`) for standard multi-cloud vaults and direct `1+0` passthrough for single-provider Enterprise Vaults.

This document specifies the complete re-architecture of Aether-OS into a **100% pure-Rust native desktop application**—eliminating Node.js, Next.js, NextAuth BFF hops, WebViews/Electron, browser Service Workers, and the Go/Temporal backend runtime for local-first desktop execution—while preserving full data compatibility with existing **Crypto v1/v2** volumes and **OpenAPI v1** metadata contracts.

### 1.1 As-Is vs. To-Be Architecture Comparison

| Subsystem | Current Implementation (As-Is) | Pure-Rust Desktop Target (To-Be) | Primary Benefit |
| :--- | :--- | :--- | :--- |
| **Desktop / Client UI** | Next.js React (`apps/web`), Zustand, Tailwind, Web Workers | **Iced** (`wgpu` GPU renderer + `tiny-skia` software fallback) via `aether-ui` | Zero JS/WebView overhead, ~30–60 MiB idle RAM, native OS integration, 60–120 FPS |
| **Client Cryptography** | WebCrypto + `packages/wasm-erasure` (`argon2` in single-threaded WASM) | Native **`aether-crypto`** (`argon2` SIMD, `aes-gcm`, `hkdf`, `zeroize`, OS `mlock`) | Hardware AES-NI/ARMv8 Crypto, true memory zeroing, OS Keychain unlock, fixes v2 nonce reuse |
| **Erasure Coding** | `reed-solomon-erasure 6.0` inside Web Worker WASM | **`reed-solomon-simd`** (AVX2/AVX-512/NEON) on a dedicated `rayon` pool | 5x–15x higher RS encode/reconstruct throughput without blocking UI or async I/O |
| **Data Transfer Path** | Double-hop: Browser -> Next.js BFF -> Go Fiber (`UploadShardHandler`) -> Provider | **Direct Streaming**: Desktop Engine -> Provider API (`reqwest` / `aws-sdk-s3`) | Eliminates proxy bottlenecks, cuts latency in half, supports 50 GiB+ files with <256 MiB RAM |
| **Media Probing & Playback** | `MediaInfoModule.wasm` + Service Worker `/stream/:inodeId` + HTML5 `<video>` | **`aether-media`**: `symphonia`/`ffmpeg-next` + `AetherSeekableStream` + HW decode -> `wgpu::Texture` | Removes browser codec restrictions (MKV/HEVC/AC3/DTS) and Service Worker tab-lifecycle fragility |
| **Metadata & Job Durability** | Go GORM (SQLite/Postgres) + detached delete goroutines + Go Temporal (`cmd/worker`) | **`aether-store`**: Embedded SQLite (WAL) + transactional outbox durable job runner | Zero external daemon requirements; crash-safe physical shard deletion, GC, and R2 backups |
| **Provider Integration** | Go `StorageProvider` (`aws_s3.go`, `google_drive.go`, `dropbox.go` buffering via `io.ReadAll`) | **`aether-providers`**: Streaming `ByteStream` adapters, chunked sessions, OAuth PKCE loopback | Zero full-shard buffering on Dropbox, real health checks, token-refresh mutexes |
| **Remote Multi-Device Sync** | Go Fiber API (`services/api/cmd/api`) + NextAuth 60s HS256 BFF assertions | Optional **`aether-server`** (`axum` + `sqlx` Postgres) sharing core Rust crates | Single language across client and server; direct revocable client auth without BFF hop |

### 1.2 Core Engineering Invariants

1. **Strict Zero-Knowledge Boundary:** Plaintext file bytes, unencrypted thumbnails, Volume Master Keys, and File Data Encryption Keys (DEKs) never leave the client device. Remote servers (if enabled) store only ciphertext metadata, wrapped key metadata/salts, and shard location pointers.
2. **Bounded Memory Under Arbitrary File Sizes:** Uploading or downloading a 50 GiB Enterprise Vault file or 5 GiB Standard Volume file must remain bounded under **256 MiB** of active buffer RAM via backpressure-controlled bounded channels (`tokio::sync::mpsc::channel(N)`).
3. **Backward Read Compatibility + Cryptographic Remediation:** Existing `v1` and `v2` encrypted chunks remain readable without re-encryption, while all newly created volumes and uploads default to **Crypto v3** to eliminate cross-file deterministic nonce reuse.
4. **Crash-Safe Durability:** Every destructive or multi-step external side effect (physical shard deletion, R2 backup replication, orphaned shard GC) is persisted in a SQLite transactional outbox before execution.
5. **Non-Blocking UI Guarantee:** The `aether-ui` thread never performs disk I/O, SQL queries, cryptographic KDF/encryption, or network requests. All work crosses typed async channels into `aether-engine`.

### 1.3 Concrete Bugs & Limitations in the Current Codebase Resolved Here

Codebase inspection identified eight specific defects in the current TypeScript/Go implementation that this Rust architecture explicitly eliminates:

| # | Current Defect / Limitation | Current Location | Resolution in Rust Architecture |
| :--- | :--- | :--- | :--- |
| 1 | **Critical Crypto v2 Nonce Reuse:** `derive_chunk_key_v2` derives both key and nonce solely from `aether:v2:{volumeId}:{chunkIndex}:key_and_nonce` without `fileId` or `versionId`, reusing `(key, nonce)` across different files in the same volume at identical chunk indices. | `apps/web/lib/crypto/core-v2.ts` | **Crypto v3** generates a fresh 256-bit random `FileDEK` per file version (wrapped by the Volume Master Key) and scopes chunk HKDF + AAD to `(volume_id, file_uuid, version, chunk_index, total_chunks, plain_size)`. |
| 2 | **Hardcoded 5 MiB Streaming Chunk Size:** `StreamingEngine` hardcodes `CHUNK_SIZE = 5 * 1024 * 1024` even though `UploadZoneGlobal` chooses 5, 10, 16, 32, or 64 MiB chunks dynamically. | `apps/web/components/browser/streaming-engine.tsx` vs `upload-zone-global.tsx` | Persist `chunk_size`, `plain_size`, `cipher_size`, and `crypto_version` on every `chunks` / `file_versions` row so decoders never guess chunk geometry. |
| 3 | **Resumable Upload Assumes 14 Shards:** `RegisterFile` checks `len(chunk.Shards) == 14`, breaking Enterprise (`1+0`) and custom `K+M` resumable uploads. | `services/api/internal/handlers/fs.go` | Check `healthy_shards == chunk.data_shards + chunk.parity_shards` instead of a magic constant `14`. |
| 4 | **Detached Delete Goroutine Loss:** `DeleteFile` deletes DB rows synchronously and launches an unpersisted goroutine for cloud shard deletion; process termination leaves orphaned shards on cloud providers. | `services/api/internal/handlers/fs.go` | Enqueue physical deletion tasks inside the same SQLite transaction as metadata deletion using the durable `jobs` outbox table. |
| 5 | **Full-Shard RAM Buffering in Dropbox:** `DropboxProvider.UploadShard` calls `io.ReadAll(data)` into a `[]byte` before uploading. | `services/api/internal/providers/dropbox.go` | Use Dropbox `/files/upload_session/start`, `append_v2`, and `finish` with bounded 4–8 MiB streaming slices. |
| 6 | **Shallow Unauthenticated Health Probes:** `CheckProviderHealth` and `ProviderLatency` send `Authorization: Bearer invalid_token` only for Google Drive and Dropbox, skipping S3/R2/B2. | `services/api/internal/handlers/providers.go` | Implement per-adapter authenticated probes (`HeadBucket` for S3, `drive/v3/about` with refreshed OAuth token, `users/get_current_account` for Dropbox) + EWMA latency tracking. |
| 7 | **Plaintext Directory & File Metadata:** `Folder.Name`, `File.Name`, `MimeType`, and `MediaMetadata` are stored unencrypted. | `services/api/internal/models/models.go` | Add encrypted metadata envelopes (`encrypted_meta` sealed with Volume Master Key) for v3 volumes. |
| 8 | **Double-Hop Network & Browser Codec Ceilings:** Browser uploads traverse Next.js BFF + Go API, and browser `<video>` blocks MKV/HEVC/AC3/DTS playback. | `apps/web/components/browser/secure-video-player.tsx` | Direct desktop-to-provider I/O and native hardware-accelerated media decode rendering directly into `wgpu::Texture`. |

---

## 2. System Topology & Deployment Modes

Aether-OS supports two first-class deployment modes from a single compiled desktop binary (`aether-desktop`), selectable per user profile or workspace.

### 2.1 Mode A: Local-First Standalone Desktop (Default)

- **Zero External Infrastructure:** Runs entirely inside a single native desktop process. No Node.js server, no Go API, no Temporal cluster, and no external database required.
- **Embedded Persistence:** Uses an embedded **SQLite** database (`WAL` mode + foreign keys enforced) inside the OS application data directory (`%LOCALAPPDATA%\AetherOS\` on Windows, `~/Library/Application Support/AetherOS/` on macOS, `~/.local/share/aether-os/` on Linux).
- **Direct Data & Auth Plane:** Cloud provider OAuth tokens and S3/R2/B2 credentials are encrypted locally using an OS-keychain-backed master wrapping key and stored in SQLite. All shard uploads, downloads, health checks, and background repairs go directly from the user's machine to the linked cloud providers.
- **Portable Encrypted Catalog Backup:** Optionally snapshots and encrypts the local SQLite catalog (using the user's root key) to a designated cloud bucket/folder so a user can restore their entire filesystem index onto a fresh machine without a central Aether server.

### 2.2 Mode B: Connected Multi-Device / Enterprise Sync

- **Pure-Rust Remote Control Plane (`aether-server`):** Organizations or multi-device users connect the desktop client to a self-hosted or managed `aether-server` (`axum` + PostgreSQL), replacing the legacy Go Fiber API + Next.js BFF + Temporal worker stack.
- **Direct Data Plane vs. Relay Fallback:** By default, `aether-server` coordinates metadata, delta sync cursors, and short-lived pre-signed URLs or delegated provider grants while the desktop app streams shards directly to cloud providers. If a corporate firewall blocks direct provider endpoints, the user can toggle **Relay Mode**, routing shard streams through `aether-server`'s zero-knowledge streaming proxy.
- **Shared Core Crates:** `aether-server` compiles against the exact same `aether-domain`, `aether-crypto` (envelope types), `aether-erasure` (metadata math), and `aether-providers` crates as the desktop app.

### 2.3 High-Level Runtime Architecture

```mermaid
flowchart TB
    subgraph OS["Host Operating System"]
        Keychain["OS Keychain / DPAPI / SecretService"]
        LocalFS["Local Disk & Encrypted SSD Cache"]
        VFS["Optional FUSE / WinFsp Drive Mount"]
    end

    subgraph App["aether-desktop Process"]
        subgraph UI["UI Thread (Iced / wgpu)"]
            Views["Views: Dashboard, Browser, Vaults, Workers, Observability"]
            VideoWidget["Custom wgpu::Texture Video Shader Widget"]
        end

        subgraph Channels["Typed Async Bridge"]
            CmdChan["mpsc::Sender(EngineCommand)"]
            EvtChan["broadcast / watch(EngineEvent, TransferSnapshot)"]
        end

        subgraph Engine["aether-engine (Tokio Multi-Thread Runtime)"]
            Orchestrator["Transfer & Sync Orchestrator"]
            Hedger["Self-Tuning Hedged Shard Fetcher"]
            JobRunner["Durable Outbox Worker Pool & GC / Scrubber"]
            MediaEngine["aether-media (Demux, HW Decode, Thumbnails)"]
            Metrics["In-Process Metrics & Tracing Registry"]
        end

        subgraph Compute["CPU Compute Isolation (Rayon ThreadPool)"]
            Crypto["aether-crypto (Argon2id, HKDF, AES-256-GCM, Zeroize)"]
            RS["aether-erasure (reed-solomon-simd AVX2/NEON)"]
        end

        subgraph Store["aether-store"]
            SQLite["SQLite WAL (Catalog, Chunks, Shards, Jobs)"]
            Cache["Bounded RAM Ring Buffer & Encrypted Chunk LRU"]
        end

        subgraph Providers["aether-providers (reqwest / aws-sdk-s3)"]
            S3["S3 / R2 / B2 / GCS / Azure"]
            GDrive["Google Drive v3 (Resumable)"]
            Dropbox["Dropbox v2 (Upload Sessions)"]
            LocalProv["Local / NAS Directory Adapter"]
        end
    end

    subgraph External["External Services"]
        Cloud["Cloud Storage Providers"]
        Server["Optional aether-server (axum + PostgreSQL)"]
    end

    Views -->|"EngineCommand"| CmdChan --> Orchestrator
    Orchestrator -->|"EngineEvent"| EvtChan --> Views
    MediaEngine -->|"Decoded GPU Frame"| VideoWidget

    Orchestrator <--> Crypto
    Orchestrator <--> RS
    Orchestrator <--> SQLite
    Orchestrator <--> Cache
    Orchestrator <--> Providers
    JobRunner <--> SQLite
    JobRunner <--> Providers
    Engine <--> Keychain
    Engine <--> LocalFS
    VFS <--> Orchestrator
    Providers <--> Cloud
    Orchestrator <-.->|"Optional Sync / Relay"| Server
```

---

## 3. Cargo Workspace & Crate Architecture

The repository migrates into a unified Cargo workspace under `crates/` (retiring `apps/web` and `services/api` once parity and cutover are complete). The existing `packages/wasm-erasure` crate is promoted into `crates/aether-crypto` and `crates/aether-erasure`, with an optional `wasm` Cargo feature if browser tooling is temporarily retained during migration.

### 3.1 Workspace Layout

```text
Cargo.toml                     # Workspace manifest, shared lints, release LTO profile
crates/
  aether-domain/               # Pure domain types, IDs, errors, OpenAPI DTOs, MediaMetadata v1
  aether-crypto/               # Argon2id, HKDF-SHA256, AES-256-GCM (v1/v2/v3), Zeroizing wrappers
  aether-erasure/              # reed-solomon-simd encoder/reconstructor, BLAKE3 shard framing, hedging math
  aether-providers/            # StorageProvider trait, S3/R2/B2, GDrive, Dropbox, Local, OAuth PKCE loopback
  aether-store/                # SQLite WAL migrations, repositories, encrypted chunk cache, outbox store
  aether-media/                # Native media probe (symphonia/ffmpeg), encrypted thumbnails, seekable stream, HW decode
  aether-vfs/                  # Optional FUSE (fuser) and Windows (winfsp-rs) virtual drive mount
  aether-engine/               # Core orchestrator, upload/download pipelines, durable job runner, metrics
  aether-sync/                 # Optional client sync engine for Mode B (delta catalog sync + auth tokens)
  aether-server/               # Optional pure-Rust remote API & backup worker (axum + sqlx Postgres)
  aether-ui/                   # Iced pure-Rust UI views, theme system, wgpu video shader, tray controller
  aether-desktop/              # Desktop binary entrypoint: CLI args, tracing init, OS keyring wiring, Iced boot
```

### 3.2 Acyclic Crate Dependency Graph

```mermaid
flowchart TD
    Desktop["aether-desktop (Binary Entrypoint)"] --> UI["aether-ui"]
    Desktop --> Engine["aether-engine"]
    Desktop --> VFS["aether-vfs"]

    UI --> Domain["aether-domain"]
    UI --> Media["aether-media (GPU Frame Sink)"]

    VFS --> Engine
    VFS --> Domain

    Engine --> Domain
    Engine --> Crypto["aether-crypto"]
    Engine --> Erasure["aether-erasure"]
    Engine --> Providers["aether-providers"]
    Engine --> Store["aether-store"]
    Engine --> Media
    Engine --> Sync["aether-sync"]

    Server["aether-server (Optional Remote API)"] --> Domain
    Server --> Crypto
    Server --> Erasure
    Server --> Providers

    Sync --> Domain
    Sync --> Crypto
    Media --> Domain
    Media --> Crypto
    Store --> Domain
    Store --> Crypto
    Providers --> Domain
    Erasure --> Domain
    Crypto --> Domain
```

### 3.3 Crate Responsibilities & Key Dependencies

| Crate | Core Responsibility | Key Crates |
| :--- | :--- | :--- |
| `aether-domain` | Canonical structs (`Volume`, `Folder`, `File`, `FileVersion`, `Chunk`, `Shard`, `UserProvider`, `Job`, `MediaMetadata`), typed errors, policy enums | `serde`, `uuid`, `chrono`, `thiserror`, `bytes` |
| `aether-crypto` | Master key derivation (Argon2id), v1/v2/v3 chunk KDF & AEAD, file DEK wrapping, metadata sealing, memory zeroization | `argon2`, `aes-gcm`, `hkdf`, `sha2`, `blake3`, `rand`, `zeroize`, `secrecy` |
| `aether-erasure` | Dynamic `K+M` Reed-Solomon encoding/reconstruction, shard verification headers, self-tuning hedged fetch state machine | `reed-solomon-simd`, `blake3`, `rayon`, `tokio-util` |
| `aether-providers` | Streaming `StorageProvider` trait, rate limiting, circuit breakers, EWMA latency, OAuth2 PKCE loopback server | `reqwest`, `aws-sdk-s3`, `oauth2`, `governor`, `futures`, `tokio` |
| `aether-store` | SQLite WAL schema & migrations, encrypted credential storage, bounded disk LRU chunk cache, transactional job outbox | `sqlx` (sqlite + runtime-tokio), `keyring` |
| `aether-media` | Native container/track probing, JPEG thumbnail generation & encryption, `AetherSeekableStream`, HW-accelerated video decode | `symphonia`, `ffmpeg-next` (or `gstreamer`), `image`, `wgpu` |
| `aether-vfs` | Mount unlocked volumes as local OS drives with virtual inode mapping and read-through chunk cache | `fuser` (Unix), `winfsp` (Windows) |
| `aether-engine` | Bounded-channel upload/download pipelines, sliding-window chunking, durable job scheduler, GC, scrubbing, Prometheus metrics | `tokio`, `rayon`, `tracing`, `metrics`, `metrics-exporter-prometheus` |
| `aether-sync` | Remote Mode B HTTP/WebSocket sync client, conflict resolution, revocable token lifecycle | `reqwest`, `tokio-tungstenite` |
| `aether-server` | Remote control plane API (OpenAPI v1 parity + v2 sync), optional streaming relay, Postgres persistence, background R2 backups | `axum`, `tower-http`, `sqlx` (postgres), `jsonwebtoken` |
| `aether-ui` | Pure-Rust declarative desktop UI, virtualized lists, drag-and-drop, modals, custom `wgpu` video canvas, system tray | `iced`, `wgpu`, `tray-icon`, `rfd` |

---

## 4. Pure-Rust Desktop UI Layer (`aether-ui`)

### 4.1 Framework Trade-Off Evaluation

| Framework | Rendering Backend | Architecture | Ecosystem & Maturity | Verdict for Aether-OS |
| :--- | :--- | :--- | :--- | :--- |
| **Iced** | `wgpu` (Vulkan/Metal/DX12) + `tiny-skia` software fallback | Elm / MVU (`State`, `Message`, `update`, `view`, `Subscription`) | Mature pure-Rust desktop ecosystem (Pop!_OS COSMIC); native `tokio` async tasks; custom `Shader` widget exposes raw `wgpu` | **Recommended Primary Choice.** Clean MVU isolation, first-class Tokio integration, permissive MIT license, direct `wgpu::Texture` video surface. |
| **GPUI** | Custom Metal / DirectX / Vulkan GPU compositor | Entity-based retained tree | Blazing fast (Zed editor), rich layout primitives, but Linux/Windows parity and external widget ecosystem are still stabilizing | **Clean Fallback Option.** Because `aether-ui` depends only on `EngineCommand`/`EngineEvent`, swapping Iced for GPUI affects only `aether-ui`. |
| **Slint** | Skia / FemtoVG / Software | `.slint` declarative DSL + Rust bindings | Polished widgets, commercial/GPL dual licensing considerations for proprietary builds | Rejected as primary due to DSL separation & licensing friction vs. pure Rust MIT stack. |
| **egui** | `eframe` / `glow` / `wgpu` | Immediate mode | Great for dev tools, weaker native text shaping, accessibility, and complex virtualized file tables | Used internally only if needed for debug overlays; unsuitable for primary consumer/enterprise UI. |
| **Tauri / Electron** | OS WebView / Chromium | JS/TS frontend + Rust IPC | Violates the **100% pure-Rust from UI to backend** requirement; retains WebView RAM and IPC serialization overhead | **Explicitly Rejected.** |

### 4.2 UI-to-Engine Hexagonal Contract

`aether-ui` owns zero business logic, zero database handles, and zero cryptographic keys. It communicates with `aether-engine` strictly over typed async channels:

```rust
// crates/aether-engine/src/contract.rs

#[derive(Debug, Clone)]
pub enum EngineCommand {
    // Vault & Crypto Session
    CreateVolume { name: String, description: String, kind: VolumeKind, target_provider_id: Option<i64>, passphrase: SecretString },
    UnlockVolume { volume_id: VolumeId, passphrase: SecretString, remember_in_keychain: bool },
    LockVolume { volume_id: VolumeId },
    LockAllVolumes,

    // Filesystem Navigation & Mutations
    ListDirectory { volume_id: VolumeId, parent_id: Option<i64> },
    CreateFolder { volume_id: VolumeId, parent_id: Option<i64>, name: String },
    DeleteFile { file_id: i64 },
    DeleteFolder { folder_id: i64 },

    // Transfers & Streaming
    EnqueueUploads { volume_id: VolumeId, parent_id: Option<i64>, paths: Vec<PathBuf> },
    CancelTransfer { transfer_id: Uuid },
    EnqueueDownload { file_id: i64, destination: PathBuf },
    OpenMediaStream { file_id: i64 },
    SeekMediaStream { stream_id: Uuid, position_bytes: u64 },
    CloseMediaStream { stream_id: Uuid },

    // Providers & Workers
    StartOAuthLink { provider: OAuthProviderKind },
    LinkS3Provider { config: S3CredentialsInput },
    UnlinkProvider { provider_id: i64 },
    ProbeAllProviders,
    SetWorkerPoolPaused { paused: bool },
    RetryFailedJobs,
    RunGarbageCollection,
    MountVirtualDrive { volume_id: VolumeId, mount_point: PathBuf },
    UnmountVirtualDrive { volume_id: VolumeId },
}

#[derive(Debug, Clone)]
pub enum EngineEvent {
    VolumeStateChanged { volume_id: VolumeId, unlocked: bool },
    DirectoryLoaded { volume_id: VolumeId, parent_id: Option<i64>, folders: Vec<FolderView>, files: Vec<FileView> },
    TransferUpdated(TransferSnapshot),
    ProviderHealthUpdated(Vec<ProviderHealthView>),
    WorkerJobEvent(JobEventView),
    MetricsSnapshot(MetricsSummary),
    Toast { level: ToastLevel, message: String },
}
```

- **Throttled Progress Updates:** Upload/download progress uses a `tokio::sync::watch<HashMap<Uuid, TransferSnapshot>>` sampled at most every 50 ms (20 Hz) so high-speed local NVMe or 10 Gbps transfers never flood Iced's `update()` loop.
- **Native OS Affordances:**
  - `rfd` (Rusty File Dialogs) for native OS open/save pickers.
  - Native Iced window drag-and-drop (`iced::Event::Window(window::Event::FileDropped(path))`) allowing direct folder/file drops from Windows Explorer, macOS Finder, or Linux file managers without reading entire files into memory.
  - `tray-icon` for background transfer status, quick vault lock ("Panic Lock"), and minimize-to-tray behavior.

### 4.3 Desktop Screen & Feature Parity Map

All views from `apps/web/components/shell/sidebar-nav.tsx` are implemented natively with keyboard shortcuts (`Ctrl/Cmd+K` command palette, `Ctrl/Cmd+L` lock all vaults, `Space` quick media preview):

1. **Dashboard:** Storage capacity across providers, active volume summary, recent files, active transfer overview, and health alert banner.
2. **Standard Volumes (`K+M`):** Create/manage multi-provider erasure-coded volumes (`10+4` default or custom `K+M`), chunk-map visualizer, passphrase lock/unlock status, and auto-lock timer indicator.
3. **Enterprise Vaults (`1+0`):** Single-provider high-throughput vaults pinned to a `target_provider_id` with zero parity overhead (`data_shards=1, parity_shards=0`) and up to 64 MiB chunk streaming.
4. **Virtualized File Browser:** Split tree sidebar + virtualized table/grid (`iced::widget::scrollable` with row recycling for 100k+ entries), decrypted thumbnail cache (`image::Handle`), file detail inspector (chunk/shard distribution map, version history, media track metadata).
5. **Native Media Player:** Embedded custom `wgpu::Shader` viewport backed by `aether-media`, scrub bar, audio track selector, subtitle support, and hardware-accelerated decoding for MKV/MP4/WebM/FLAC/MP3.
6. **Floating Global Transfer Drawer:** Unified upload + download queue with per-file stage (`queued`, `encrypting`, `encoding`, `uploading`, `complete`, `error`, `cancelled`), throughput MB/s, pause/cancel/retry, and clear-completed.
7. **Storage Providers:** Linked provider cards, live EWMA latency & health status, S3/R2/B2/MinIO credential modal, one-click Google Drive / Dropbox OAuth2 PKCE browser launch with automatic loopback callback capture.
8. **Worker Pipeline & Job Stream:** Live view of the durable job pool, pause/resume toggle, retry-failed button, queue depth chart, and streaming job table.
9. **Native Observability Console:** Live in-process Prometheus exposition viewer, encode latency histogram, upload/download throughput sparklines, and SQLite WAL / cache telemetry.
10. **Settings & Security:** Auto-lock idle timeout, OS Keychain integration toggle, local encrypted read-ahead cache quota, optional Remote Sync server configuration, and VFS mount preferences.

---

## 5. Zero-Knowledge Cryptography & Security Model (`aether-crypto`)

### 5.1 Key Hierarchy

```mermaid
flowchart TD
    Pass["User Volume Passphrase"] --> Argon["Argon2id (m=65536 KiB, t=3, p=4, 32B)"]
    Salt["Volume kdf_salt (16B or 32B)"] --> Argon
    Argon --> VMK["Volume Master Key (Zeroizing 32B)"]

    VMK -->|"SHA-256"| FP["master_key_fingerprint (Base64)"]
    VMK -->|"AES-256-GCM Key Wrap"| WrappedDEK["v3: Per-File Random 32B FileDEK"]
    VMK -->|"Optional DPAPI / Keychain Seal"| Keychain["OS Keychain Entry"]

    WrappedDEK -->|"HKDF-SHA256 (v3)"| ChunkKeyV3["Chunk Key (32B) + Det. Nonce (12B)"]
    VMK -->|"HKDF-SHA256 (v1/v2 Legacy)"| ChunkKeyLegacy["Legacy Chunk Key (v1/v2)"]
```

### 5.2 Cryptographic Engine Specifications (v1, v2, and v3)

To preserve 100% backward compatibility with existing Aether-OS volumes while eliminating the critical v2 nonce-reuse flaw, `aether-crypto` implements a version-dispatched `CryptoEngine` enum:

| Engine | Master KDF | Key Hierarchy | Nonce Construction | AES-256-GCM AAD | Status |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **v1 (Legacy)** | Argon2id v0x13 (`m=65536, t=3, p=4`, 32B) | `HKDF-SHA256(ikm=VMK, salt=empty, info="aether:v1:{volId}:{chunkIdx}")` -> 32B key | Random 12B IV prepended to ciphertext (`[12B IV \|\| CT \|\| 16B Tag]`) | None | Read/Decrypt Legacy; Thumbnails use `chunkIndex=999999` (`ivB64:ctB64`) |
| **v2 (Legacy)** | Argon2id v0x13 (`m=65536, t=3, p=4`, 32B) | `HKDF-SHA256(ikm=VMK, salt=kdfSalt, info="aether:v2:{volId}:{chunkIdx}:key_and_nonce")` -> 44B | Bytes `[32..44]` of HKDF output (**Caution:** shared across files in same volume) | `"aether:v2:{volId}:{chunkIdx}:{totalChunks}"` | Read-only Legacy (warn user & offer background re-wrap/migration to v3) |
| **v3 (Default)** | Argon2id v0x13 (`m=65536, t=3, p=4`, 32B) | Random 32B `FileDEK` per `FileVersion`, wrapped by `VMK`; Chunk HKDF uses `ikm=FileDEK`, `salt=kdfSalt`, `info="aether:v3:{volId}:{fileUuid}:{version}:{chunkIdx}"` -> 44B | Bytes `[32..44]` of file/version-scoped HKDF output (unique per file, version, and chunk) | `"aether:v3:{volId}:{fileUuid}:{version}:{chunkIdx}:{totalChunks}:{plainSize}"` | **Active Default** for all new volumes and uploads |

### 5.3 Why Crypto v3 Eliminates the v2 Nonce-Reuse Vulnerability

In `apps/web/lib/crypto/core-v2.ts`:
- `derive_chunk_key_v2` computes `HKDF-SHA256` with `info = "aether:v2:{volumeId}:{chunkIndex}:key_and_nonce"`.
- Because neither `fileId` nor `versionId` appears in the `info` string or `salt`, **every file in the same volume at `chunkIndex = 0` is encrypted under the exact same AES-256-GCM `(key, nonce)` pair**. Under AES-GCM, a single `(key, nonce)` reuse allows XOR recovery of plaintexts (`C1 XOR C2 = P1 XOR P2`) and breaks GHASH authentication key secrecy.

**Crypto v3 Fix:**
1. On every new file or new file version, `aether-crypto` generates a CSPRNG 32-byte `FileDEK` (`OsRng`) and wraps it using `VMK` with a random 12-byte nonce (`wrapped_dek = [12B nonce || AES-GCM(VMK, file_dek, aad="aether:v3:dek:{volId}:{fileUuid}:{version}")]`).
2. Per-chunk keys and nonces are derived from `FileDEK` (never directly from `VMK`) with `fileUuid`, `version`, and `chunkIndex` in the HKDF `info` string.
3. The AAD binds `plainSize` as well as `totalChunks`, preventing chunk truncation, reordering, or cross-file splice attacks.
4. **Encrypted Metadata Envelopes:** In v3 volumes, `Folder.Name`, `File.Name`, `MimeType`, and `MediaMetadata` are serialized as JSON, encrypted with `VMK` (`info="aether:v3:meta:{volId}"`) using random 12-byte nonces, and stored in `encrypted_meta`, leaving only opaque UUIDs and byte sizes visible in remote databases.

### 5.4 Rust Memory Hygiene & OS Keychain Security

```rust
use zeroize::{Zeroize, Zeroizing};
use secrecy::{SecretBox, ExposeSecret};

pub struct UnlockedVolumeKey {
    volume_id: VolumeId,
    master_key: SecretBox<[u8; 32]>, // Zeroized automatically on Drop
    fingerprint: String,
    unlocked_at: Instant,
    last_activity: Instant,
}
```

- **No Swap Leakage:** Raw key buffers (`[u8; 32]`) are allocated inside `Zeroizing` / `SecretBox` wrappers and locked in physical RAM via `VirtualLock` (Windows) or `mlock` (Unix) when permitted by OS limits, preventing keys from hitting swap/hibernation files.
- **No Panic or Debug Leaks:** Key structs implement custom `Debug` returning `"[REDACTED]"` so `tracing` logs or panic backtraces never serialize key material.
- **Idle Auto-Lock & Panic Lock:** A background watchdog in `aether-engine` clears unlocked `VolumeMasterKey` entries after a configurable idle timeout (default: 15 minutes), on OS sleep/screen-lock events, or immediately on tray **"Lock All Vaults"**.
- **OS Keychain Integration (`keyring` crate):**
  - Stores encrypted-at-rest master key wrap tokens or user-opted "Remember Volume Passphrase" in Windows Credential Manager (DPAPI), macOS Keychain (with optional Touch ID/LocalAuthentication prompt), or Linux Secret Service (`libsecret`).
  - Stores local SQLite credential-encryption key (replacing the `.env` `PROVIDER_ENCRYPTION_KEY` in standalone desktop mode).

### 5.5 Authentication in Mode A vs. Mode B

- **Mode A (Standalone):** Local user profile with optional OS-level/app-level master passphrase; no JWTs or BFF assertions needed.
- **Mode B (Connected to `aether-server`):** Desktop authenticates directly to `POST /api/v1/auth/login` using the client-derived auth hash (`Argon2id` or legacy `SHA-256(password || lowercase(email))` during migration), receives a revocable session token (`auth_version`-checked), and stores the token in the OS Keychain—eliminating NextAuth and the 60-second BFF assertion layer completely.

---

## 6. SIMD Erasure Coding & Self-Tuning Hedged I/O (`aether-erasure`)

### 6.1 Native SIMD Reed-Solomon Engine

- **Crate:** `reed-solomon-simd` (GF($2^8$) systematic Reed-Solomon with runtime CPU feature detection for AVX-512, AVX2, SSSE3, and ARM NEON), replacing `reed-solomon-erasure 6.0`.
- **Interoperability Requirement:** Before replacing `reed-solomon-erasure`, `aether-erasure` enforces a golden test suite verifying byte-for-byte parity output compatibility on `K=10, M=4` and arbitrary `K+M` shards against `packages/wasm-erasure/src/lib.rs` (or preserves `reed-solomon-erasure` as a fallback codec tag `rs_codec = "gf8_vandermonde"` vs `"gf8_simd_leopard"` in chunk metadata if Vandermonde matrix coefficients differ). *Note:* Because `reed-solomon-simd` uses Leopard/FFT basis over GF($2^8$) while `reed-solomon-erasure` uses Vandermonde matrices, **legacy chunks encoded by `wasm-erasure` must be decoded using `reed-solomon-erasure`**, and new chunks tagged `rs_codec = "leopard_simd"` use `reed-solomon-simd`. Keeping both behind an enum guarantees zero data loss across existing volumes!
- **Per-Shard Integrity Framing (v3):** Each shard optionally carries a 32-byte **BLAKE3** digest recorded in the `shards.blake3_hash` column. On download, any shard failing BLAKE3 verification is immediately rejected before Reed-Solomon reconstruction, preventing silent cloud corruption from poisoning reconstructed plaintext and enqueueing an automatic self-healing repair job.

### 6.2 Dedicated `rayon` Compute Pool Isolation

CPU-heavy Argon2id KDF, AES-256-GCM encryption, and Reed-Solomon matrix operations never run on Tokio worker threads:

```rust
pub struct ComputePools {
    /// Dedicated pool sized to max(1, num_cpus - 2) so UI & Tokio I/O stay responsive
    crypto_rs_pool: Arc<rayon::ThreadPool>,
}
```

Async tasks in `aether-engine` submit work via `tokio::sync::oneshot` + `crypto_rs_pool.spawn(...)`, yielding immediately back to the Tokio executor.

### 6.3 Self-Tuning Dynamic Hedging State Machine

Replaces the JavaScript `fetchMinimumShards` logic in `apps/web/lib/erasure.ts` with a cancellation-safe Rust async state machine using `FuturesUnordered` and `tokio_util::sync::CancellationToken`:

1. Sort available healthy shards by `shard_index` ascending (prioritizing primary data shards `0..K-1` over parity shards `K..K+M-1`).
2. Spawn `K` concurrent shard download futures (`ShardFetchTask`), bounded by per-provider concurrency limits.
3. Track elapsed time from batch start (`t0 = Instant::now()`).
4. On the **first** shard completion (`fastest_ms = t0.elapsed()`):
   - Arm a hedge timer: `margin = max(fastest_ms * 0.5, Duration::from_millis(200))`.
5. Wait in `tokio::select!` across:
   - `ShardFetchTask` completions: store shard bytes (verify BLAKE3 if present). If `success_count == data_shards`, trigger `cancel_token.cancel()` to immediately drop all remaining TCP/TLS HTTP streams and return the `K` shards.
   - `ShardFetchTask` failures: increment `fail_count`; if `fail_count > available_shards.len() - data_shards`, abort and return `InsufficientShardsError`; otherwise immediately spawn the next unstarted shard (`next_to_fetch`).
   - Hedge timer expiration: while `success_count < data_shards` and `next_to_fetch < available_shards.len()`, immediately launch all remaining parity shards to race slow/straggler providers.

---

## 7. Cloud Storage Provider Abstraction (`aether-providers`)

### 7.1 Streaming `StorageProvider` Trait

To eliminate the memory bloat in `services/api/internal/providers/dropbox.go` (`io.ReadAll`) and `aws_s3.go` / `google_drive.go`, all providers implement an async streaming trait using `bytes::Bytes` chunks:

```rust
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Bytes, ProviderError>> + Send>>;

#[async_trait]
pub trait StorageProvider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn strategy(&self) -> ProviderStrategy;

    /// Stream shard bytes directly to the cloud provider without buffering the full shard in RAM.
    async fn upload_shard(
        &self,
        shard_name: &str,
        content_len: u64,
        stream: ByteStream,
        cancel: CancellationToken,
    ) -> Result<UploadReceipt, ProviderError>;

    /// Stream shard bytes from the cloud provider (supports byte-range reads where available).
    async fn download_shard(
        &self,
        provider_file_id: &str,
        range: Option<Range<u64>>,
        cancel: CancellationToken,
    ) -> Result<ByteStream, ProviderError>;

    async fn delete_shard(&self, provider_file_id: &str) -> Result<(), ProviderError>;

    /// Authenticated probe returning real API reachability, latency, and quota metadata.
    async fn check_health(&self) -> Result<HealthReport, ProviderError>;
}
```

### 7.2 Concrete Provider Adapters

| Adapter | Underlying SDK / Protocol | Upload Streaming Mechanism | Retry & Rate-Limit Handling |
| :--- | :--- | :--- | :--- |
| **S3-Compatible** (AWS S3, Cloudflare R2, Backblaze B2, MinIO, GCS S3-interop) | `aws-sdk-s3` (or `object_store`) | `ByteStream::from_stream` for single `PutObject` (<64 MiB) or S3 Multipart Upload for large Enterprise shards | Exponential backoff with jitter; honors HTTP `503 SlowDown` |
| **Google Drive v3** | `reqwest` + `oauth2` | Resumable Upload Protocol (`uploadType=resumable`, `PUT` Content-Range chunks of 8 MiB) | `429`/`403 rateLimitExceeded` exponential backoff + single-flight token refresh |
| **Dropbox v2** | `reqwest` + `oauth2` | Chunked Upload Session (`/2/files/upload_session/start` -> `append_v2` in 8 MiB slices -> `finish`) | Honors `Retry-After` header and `too_many_write_operations` without buffering full shard |
| **Azure Blob Storage** | `reqwest` / `azure_storage_blobs` | Block Blob `Put Block` + `Put Block List` streaming | Standard exponential backoff |
| **Local / NAS Directory** | `tokio::fs` | Buffered `BufWriter` atomic temp-file write + rename (useful for offline testing & local NAS redundancy) | Immediate I/O error mapping |

### 7.3 Per-Provider Strategy, Rate Limiting & Single-Flight OAuth

- **Strategy Defaults** (aligned with `apps/web/lib/provider-strategy.ts` and `upload-zone-global.tsx`):
  - `GoogleDrive`: `64 MiB` enterprise chunk, `max_concurrency = 2`, resumable enabled, exponential backoff.
  - `Dropbox`: `32 MiB` enterprise chunk, `max_concurrency = 4`, upload-session enabled, exponential backoff.
  - `S3 / R2 / B2 / Azure`: `16 MiB` enterprise chunk, `max_concurrency = 10`, minimal jittered backoff.
- **Concurrency & Rate-Limit Controls:** Each linked `UserProvider` instance holds a `tokio::sync::Semaphore` (enforcing `max_concurrency`), a `governor` token-bucket rate limiter, a circuit breaker (opening after consecutive 5xx/auth failures), and an **EWMA latency tracker** updated on every real shard request.
- **Single-Flight OAuth2 PKCE Desktop Flow:**
  1. Desktop starts an ephemeral loopback HTTP listener on `127.0.0.1:0/callback`.
  2. Opens the system browser to Google/Dropbox OAuth2 authorization URL with `code_challenge` (PKCE S256) and random `state`.
  3. Captures the callback `code`, exchanges it for `access_token` + `refresh_token`, seals the JSON config into SQLite (encrypted by the OS-keychain-backed local key), and closes the loopback listener.
  4. **Token Refresh Synchronization:** Each OAuth provider wraps token state in `Arc<tokio::sync::Mutex<OAuthTokenState>>`. When 14 concurrent shards detect an expired token, only one task refreshes it and persists the new `access_token`/`refresh_token`/`expiry` to SQLite, preventing refresh-token invalidation races.

---

## 8. End-to-End Data Pipelines, Native Media Engine & Virtual Filesystem

### 8.1 Bounded-Memory Upload Pipeline

All uploads execute as a 3-stage streaming pipeline connected by bounded `tokio::sync::mpsc` channels (`capacity = 2` chunks for Standard `10+4`, `capacity = 4` chunks for Enterprise `1+0`):

```mermaid
sequenceDiagram
    participant UI as "aether-ui (Iced)"
    participant Eng as "aether-engine"
    participant Media as "aether-media"
    participant Disk as "Local File (tokio::fs)"
    participant Pool as "Rayon (Crypto + RS)"
    participant Prov as "aether-providers"
    participant DB as "aether-store (SQLite)"

    UI->>Eng: "EnqueueUploads(volume_id, paths)"
    Eng->>Media: "Probe metadata + generate encrypted JPEG thumbnail"
    Eng->>DB: "RegisterFile (resumable check: healthy == K + M)"
    loop "For each pending chunk i"
        Eng->>Disk: "Read chunk_size bytes into Zeroizing buffer"
        Disk-->>Pool: "Send plaintext slice (bounded channel)"
        Pool->>Pool: "Derive FileDEK/ChunkKey + AES-256-GCM + RS(K+M) + BLAKE3"
        Pool-->>Eng: "Return K+M shards"
        Eng->>DB: "Allocate pending shard rows"
        par "Concurrent bounded shard uploads"
            Eng->>Prov: "Stream shard 0..K+M-1"
            Prov-->>Eng: "UploadReceipt (provider_file_id)"
        end
        Eng->>DB: "Mark chunk shards healthy (+ enqueue R2 backup job if enabled)"
        Eng-->>UI: "watch::send(TransferSnapshot)"
    end
```

- **Memory Budget Calculation:**
  - Standard `10+4` volume with `10 MiB` chunks and `MAX_CHUNK_CONCURRENCY = 1` (channel depth `2`):
    - At most 2 chunks in flight across read/encode/upload (`~20 MiB` plaintext + `~28 MiB` encoded shards) = **~48 MiB** per active file.
  - Enterprise `1+0` volume with `64 MiB` chunks and `MAX_CHUNK_CONCURRENCY = 3`:
    - Streaming chunks in `8 MiB` provider frames keeps active heap under **~210 MiB** even for 50 GiB files.
- **Resumable Uploads:** Fixing `services/api/internal/handlers/fs.go`, chunk completion checks `healthy_shards == chunk.data_shards + chunk.parity_shards`, enabling seamless resume for `10+4`, `1+0`, and custom `K+M` profiles.

### 8.2 Sliding-Window Download Pipeline

1. Query `File` + latest `FileVersion` + `Chunks` + `Shards` from `aether-store` (or `aether-sync` in Mode B).
2. Read exact `chunk_size`, `plain_size`, `cipher_size`, `crypto_version`, `rs_codec`, and `wrapped_dek` per chunk.
3. Maintain a sliding window (`W = 3` concurrent chunks) of hedged shard downloads (`fetch_minimum_shards`).
4. As chunk `i` completes network fetch, dispatch it to `rayon` for RS reconstruction and AEAD decryption, immediately launching chunk `i + W` on Tokio.
5. Write decrypted chunk `i` strictly in order to `<destination>.aetherpart` via `tokio::fs::File`, immediately dropping the `Zeroizing<Vec<u8>>` buffer.
6. Flush, fsync, and atomically rename `<destination>.aetherpart` -> `<destination>`.

### 8.3 Native Media Engine (`aether-media`)

Replaces both `MediaInfoModule.wasm` (`apps/web/lib/media/*`) and the fragile browser Service Worker `/stream/:inodeId` (`apps/web/public/sw.js` + `streaming-engine.tsx`):

1. **Upload Preflight Probing:** Uses `symphonia` (pure Rust for MP4/MKV/WebM/MP3/FLAC/OGG/AAC) with optional `ffmpeg-next` fallback to populate the exact `MediaMetadata` schema (`schema_version: 1`, `container`, `duration_seconds`, `tracks[]` within the 16 KiB limit) and generate a 200px JPEG encrypted thumbnail (`image` crate).
2. **`AetherSeekableStream` (`AsyncRead + AsyncSeek + Send`):**
   - Translates arbitrary byte offsets (`pos`) into `(chunk_index, offset_in_chunk)` using the persisted `chunk_size` array (never assuming 5 MiB).
   - Backed by a **4-chunk RAM ring buffer** + optional **encrypted local SSD read-ahead cache** (bounded LRU, e.g., 2 GiB max, encrypted with a local ephemeral key).
   - Runs a **3-chunk lookahead prefetcher** (`PREFETCH_WINDOW = 3`) cancelling out-of-range prefetches immediately when the user seeks.
3. **Hardware-Accelerated Native Playback to Iced `wgpu`:**
   - Demuxes and decodes video/audio via `ffmpeg-next` (or `gstreamer-rs`) using OS hardware decoders (`D3D11VA`/`DXVA2` on Windows, `VideoToolbox` on macOS, `VAAPI`/`NVDEC` on Linux), outputting audio via `cpal`/`rodio` and video frames directly into a `wgpu::Texture` rendered by an Iced custom `Shader` widget.
   - Eliminates all browser codec errors (`unsupported-audio`, `unsupported-video` for MKV/HEVC/AC3/DTS) while keeping zero plaintext media files on disk.

### 8.4 Optional Native Virtual Filesystem (`aether-vfs`)

Unlocked volumes can optionally be mounted as native OS drives (e.g., `Z:\` on Windows via `winfsp-rs`, `/Volumes/Aether/<name>` on macOS and `~/Aether/<name>` on Linux via `fuser`):
- **Metadata Mapping:** Maps `Folder` and `File` records to OS inodes, respecting v3 decrypted filenames only while the volume is unlocked.
- **Random-Access Reads:** Delegates OS `read(offset, len)` calls directly to `AetherSeekableStream` so external apps (VLC, DaVinci Resolve, PDF readers) can open encrypted cloud files seamlessly.
- **Write-Back Staging:** Intercepts writes into a local encrypted staging directory (`%LOCALAPPDATA%\AetherOS\vfs-staging`) and enqueues an automatic chunked upload on `flush`/`release`.
- **Auto-Unmount on Lock:** Locking a volume cleanly unmounts the virtual drive and purges decrypted dentry caches.

---

## 9. Local Persistence, Durable Job Engine & Background Workers (`aether-store` & `aether-engine`)

### 9.1 SQLite WAL Schema (and PostgreSQL Parity)

SQLite is configured with `PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;`. Schema additions resolve all current metadata gaps (`crypto_version`, `wrapped_dek`, `encrypted_meta`, `chunk_size`, `plain_size`, `cipher_size`, `rs_codec`, `blake3_hash`):

```sql
CREATE TABLE volumes (
    id                      TEXT PRIMARY KEY, -- UUID
    name                    TEXT NOT NULL,
    description             TEXT NOT NULL DEFAULT '',
    master_key_fingerprint  TEXT NOT NULL,
    kdf_salt                TEXT NOT NULL,    -- Base64
    crypto_version          INTEGER NOT NULL DEFAULT 3, -- 1, 2, or 3
    volume_type             TEXT NOT NULL DEFAULT 'standard', -- 'standard' | 'enterprise'
    target_provider_id      INTEGER REFERENCES user_providers(id),
    default_data_shards     INTEGER NOT NULL DEFAULT 10,
    default_parity_shards   INTEGER NOT NULL DEFAULT 4,
    encrypted_meta          BLOB,             -- v3 sealed volume metadata
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE TABLE folders (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    uuid            TEXT NOT NULL UNIQUE,
    volume_id       TEXT NOT NULL REFERENCES volumes(id),
    parent_id       INTEGER REFERENCES folders(id),
    name            TEXT NOT NULL,            -- Plaintext in v1/v2; opaque placeholder in v3
    encrypted_meta  BLOB,                     -- v3 AES-GCM sealed { name }
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE TABLE files (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    uuid            TEXT NOT NULL UNIQUE,
    volume_id       TEXT NOT NULL REFERENCES volumes(id),
    folder_id       INTEGER REFERENCES folders(id),
    name            TEXT NOT NULL,
    size_bytes      INTEGER NOT NULL,
    mime_type       TEXT NOT NULL DEFAULT 'application/octet-stream',
    thumbnail_ref   TEXT,                     -- Local cache key, R2 key, or inline sealed blob
    fingerprint     TEXT,                     -- Resumable upload SHA-256 fingerprint
    media_metadata  TEXT,                     -- JSON MediaMetadata v1 (<=16KB)
    encrypted_meta  BLOB,                     -- v3 AES-GCM sealed { name, mime_type, media_metadata }
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE TABLE file_versions (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    file_id         INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    version         INTEGER NOT NULL,
    size_bytes      INTEGER NOT NULL,
    crypto_version  INTEGER NOT NULL DEFAULT 3,
    wrapped_dek     BLOB,                     -- v3: 32B FileDEK wrapped by Volume Master Key
    created_at      TEXT NOT NULL
);

CREATE TABLE chunks (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    file_version_id INTEGER NOT NULL REFERENCES file_versions(id) ON DELETE CASCADE,
    chunk_index     INTEGER NOT NULL,
    chunk_size      INTEGER NOT NULL,         -- Exact configured chunk boundary for this version
    plain_size      INTEGER NOT NULL,         -- Unencrypted plaintext byte count
    cipher_size     INTEGER NOT NULL,         -- Encrypted payload size before RS padding
    data_shards     INTEGER NOT NULL,
    parity_shards   INTEGER NOT NULL,
    rs_codec        TEXT NOT NULL DEFAULT 'leopard_simd', -- 'vandermonde_legacy' | 'leopard_simd'
    UNIQUE(file_version_id, chunk_index)
);

CREATE TABLE shards (
    id                INTEGER PRIMARY KEY AUTOINCREMENT,
    chunk_id          INTEGER NOT NULL REFERENCES chunks(id) ON DELETE CASCADE,
    shard_index       INTEGER NOT NULL,
    provider_id       INTEGER NOT NULL REFERENCES user_providers(id),
    provider_file_id  TEXT NOT NULL,
    blake3_hash       BLOB,                   -- 32-byte shard integrity digest
    status            TEXT NOT NULL DEFAULT 'pending', -- 'pending' | 'healthy' | 'missing' | 'corrupted'
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL,
    UNIQUE(chunk_id, shard_index)
);

CREATE TABLE user_providers (
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    provider_kind    TEXT NOT NULL,           -- 's3' | 'r2' | 'b2' | 'gdrive' | 'dropbox' | 'azure' | 'local'
    display_name     TEXT NOT NULL,
    encrypted_config BLOB NOT NULL,           -- Sealed with OS-keychain local wrapping key
    status           TEXT NOT NULL DEFAULT 'unknown',
    ewma_latency_ms  INTEGER,
    last_checked_at  TEXT,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);

CREATE TABLE shard_backups (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    shard_id    INTEGER NOT NULL UNIQUE REFERENCES shards(id) ON DELETE CASCADE,
    provider_id INTEGER NOT NULL REFERENCES user_providers(id),
    object_key  TEXT NOT NULL,
    created_at  TEXT NOT NULL
);

-- Durable Transactional Outbox & Background Job Queue
CREATE TABLE jobs (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    job_type     TEXT NOT NULL,               -- 'delete_shard' | 'backup_shard' | 'scrub_chunk' | 'gc_sweep'
    payload_json TEXT NOT NULL,
    status       TEXT NOT NULL DEFAULT 'queued', -- 'queued' | 'running' | 'completed' | 'failed' | 'paused'
    attempts     INTEGER NOT NULL DEFAULT 0,
    max_attempts INTEGER NOT NULL DEFAULT 10,
    next_run_at  TEXT NOT NULL,
    locked_by    TEXT,
    last_error   TEXT,
    created_at   TEXT NOT NULL,
    updated_at   TEXT NOT NULL
);
```

### 9.2 Embedded Durable Job Engine (Replacing Go Goroutines & Temporal)

In standalone desktop mode, Aether-OS cannot require users to run a Temporal cluster (`services/api/cmd/worker`). Instead, `aether-engine` runs an embedded SQLite transactional outbox worker pool:

- **Transactional Enqueue:** Deleting a file deletes its `files`/`chunks`/`shards` rows and inserts `delete_shard` jobs in the **same SQLite `BEGIN IMMEDIATE` transaction**. Even if the user kills the app 1 millisecond later, physical cloud deletion resumes cleanly on next launch.
- **Retry Policy:** Mirrors `BackupShardWorkflow` (`services/api/internal/handlers/backups.go`): initial delay `5s`, backoff factor `2.0x`, max interval `5m`, up to `10` attempts before moving to `failed` (visible in the Workers UI with one-click **Retry failed**).
- **Pause/Resume & Live Events:** Respects the UI **Pause pool / Resume pool** control and emits `JobEventView` updates to `aether-ui`.

### 9.3 Built-In Background Maintenance Jobs

1. **Physical Shard Deletion (`delete_shard`):** Removes primary provider objects, R2/backup copies, and S3 thumbnails reliably with retries.
2. **Secondary Backup Replication (`backup_shard`):** Replicates newly uploaded healthy shards to a designated R2 or secondary backup bucket (matching `UploadBackupActivity` without Temporal overhead).
3. **Scheduled Garbage Collection (`gc_sweep`):** Runs every 12 hours (and on manual trigger), purging `pending` shards older than 24 hours and any orphaned backup objects.
4. **Proactive Shard Scrubbing & Self-Healing (`scrub_chunk`):** Periodically verifies shard existence and `blake3_hash` digests across providers; if a shard is `missing` or `corrupted` and at least `K` healthy shards remain, automatically reconstructs and re-uploads the damaged shard onto a healthy provider.

---

## 10. Optional Remote Rust Control Plane (`aether-server`)

For teams or multi-device sync (Mode B), `crates/aether-server` provides a pure-Rust drop-in replacement for `services/api`:

- **HTTP & WebSocket Stack:** `axum` + `tower` + `tower-http` (tracing, CORS, rate limiting via `tower_governor`, streaming multipart/octet-stream bodies without buffering).
- **Database & Durable Workers:** `sqlx` (compile-time checked PostgreSQL queries) + `apalis` (Postgres-backed durable job queue for R2 shard backups, GC, and email/webhook alerts, or optional `temporal-sdk-core` bridge if an enterprise already runs Temporal).
- **API Contract Compatibility:**
  - Exposes all `/api/v1/*` routes defined in `packages/contracts/openapi/aether-api.yaml` (`/health`, `/auth/*`, `/volumes/*`, `/fs/*`, `/providers/*`, `/shards/*`, `/admin/gc`) so existing Android (`apps/android`) or legacy clients continue working unmodified.
  - Adds `/api/v2/sync/delta` (cursor-based incremental catalog sync) and `/api/v2/transfers/leases` (direct client-to-provider upload/download coordination so shards bypass `aether-server` unless Relay Mode is requested).
- **Direct Client Auth:** Replaces NextAuth + 60s HS256 BFF assertions with direct revocable session tokens checked against `users.auth_version`, supporting both existing `bcrypt` (`auth_hash_version = 2`) and upgraded `Argon2id` server-side verifiers.

---

## 11. Observability, Performance Budgets & Testing Strategy

### 11.1 Observability & Telemetry

- **Structured Logging (`tracing`):** Uses `tracing-subscriber` with non-blocking rolling file appenders (`%LOCALAPPDATA%\AetherOS\logs\aether.log`) and compile-time/runtime `EnvFilter`. Sensitive fields (passphrases, tokens, keys) are structurally excluded.
- **In-Process Metrics (`metrics` + `metrics-exporter-prometheus`):** Exposes counters and histograms directly to the native **Observability** UI view (and optionally on `127.0.0.1:<port>/metrics` if enabled):
  - `aether_upload_bytes_total`, `aether_download_bytes_total`
  - `aether_crypto_encrypt_duration_ms`, `aether_erasure_encode_duration_ms`, `aether_erasure_reconstruct_duration_ms`
  - `aether_provider_request_duration_ms{provider, op, status}`
  - `aether_hedge_triggered_total`, `aether_hedge_won_total`
  - `aether_job_queue_depth{status}`

### 11.2 Quantitative Performance & Memory Budgets

| Metric | Target Budget | Verification Method |
| :--- | :--- | :--- |
| **Cold App Startup** | `< 350 ms` to interactive unlock screen | Release build wall-clock trace (`aether-desktop`) |
| **Idle Memory Footprint** | `< 75 MiB` RSS (UI + SQLite + idle Tokio/Rayon) | OS process RSS measurement |
| **Active 50 GiB Upload / Download RAM** | `< 256 MiB` peak RSS | Bounded channel backpressure stress test |
| **UI Frame Pacing Under Heavy Load** | `>= 60 FPS` (frame time `< 16.6 ms`) during 100% CPU encode | Iced frame-time profiler while uploading 10 GiB |
| **Argon2id Master Key Derivation** | `250–600 ms` (`m=65536, t=3, p=4`, native multi-thread) | Criterion benchmark on reference x86_64/ARM64 CPU |
| **RS Encode / Reconstruct (`10+4`, 10 MiB)** | `< 15 ms` (`> 650 MiB/s` on AVX2/NEON) | Criterion benchmark (`reed-solomon-simd`) |
| **Encrypted Video Seek Latency** | `< 400 ms` (cached/prefetched chunk) / `< 1.5 s` (cold hedged fetch) | `aether-media` seek integration benchmark |

### 11.3 Testing & Verification Pyramid

1. **Cross-Implementation Golden Crypto & Erasure Tests:**
   - Freeze exact test vectors generated by `apps/web/lib/crypto/core.ts` (v1), `core-v2.ts` (v2), and `packages/wasm-erasure` (`reed-solomon-erasure 6.0`). Verify `aether-crypto` and `aether-erasure` decrypt and reconstruct 100% of legacy vectors identically.
2. **Property-Based Fault Tolerance (`proptest`):**
   - For arbitrary `K` (`1..=20`), `M` (`0..=8`), and payload sizes (`0..=16 MiB`), drop any `M` random shards or corrupt random bytes (verifying BLAKE3 rejection) and assert lossless plaintext recovery.
3. **Chaos Mock Provider & Hedging Tests:**
   - Simulate a `LocalMockProvider` injecting artificial latency spikes (2,000 ms stragglers), HTTP 429 `Retry-After`, and mid-stream socket drops; verify self-tuning hedging triggers at `fastest + max(0.5 * fastest, 200ms)` and cancels redundant streams.
4. **SQLite Crash-Recovery Tests:**
   - Simulate abrupt termination mid-upload and mid-delete; verify resumable chunk detection (`healthy == K + M`), transactional outbox recovery (`delete_shard`), and 24h GC cleanup.
5. **UI & End-to-End Headless Tests:**
   - Unit-test Iced `State::update(&mut self, Message)` state transitions deterministically without requiring a GPU window, plus automated Playwright/headless integration against `aether-server` + local MinIO (`infra/minio`).

---

## 12. Phased Migration & Implementation Roadmap

| Phase | Scope & Crates | Key Deliverables | Exit Criteria |
| :--- | :--- | :--- | :--- |
| **Phase 1: Core Crypto & Erasure Foundation** | `aether-domain`, `aether-crypto`, `aether-erasure` | Workspace setup; Crypto v1/v2 read-compat + v3 DEK/HKDF/AAD; `reed-solomon-simd` + Vandermonde legacy decoder; `zeroize` hygiene | 100% golden vector pass against JS/WASM baseline; `proptest` RS suite passing; Criterion benchmarks meet budgets |
| **Phase 2: Storage, Providers & Headless Engine** | `aether-store`, `aether-providers`, `aether-engine` | SQLite WAL schema & migrations; S3/R2/B2, GDrive, Dropbox, Local streaming adapters; OAuth PKCE loopback; bounded upload/download pipelines; durable job outbox; headless CLI | Upload/download 10 GiB file via CLI to MinIO/GDrive/Dropbox with `<256 MiB` RAM; crash-safe delete & resume verified |
| **Phase 3: Pure-Rust Desktop UI MVP** | `aether-ui`, `aether-desktop` | Iced shell, Dashboard, Standard Volumes (`K+M`), Enterprise Vaults (`1+0`), Virtualized File Browser + drag-drop, Providers + OAuth UI, Global Transfer Drawer, OS Keychain integration | Full non-media parity with `apps/web`; UI stays `>=60 FPS` during active multi-GB transfers |
| **Phase 4: Native Media Engine** | `aether-media`, `aether-ui` video widget | Native container/track probing, encrypted JPEG thumbnails, `AetherSeekableStream` + 3-chunk prefetcher + encrypted SSD cache, HW-accelerated video decode to `wgpu::Texture` | Smooth playback & `<1.5s` seek on encrypted MKV/MP4/HEVC/AC3 videos inside native window |
| **Phase 5: Operations, VFS & Packaging** | `aether-vfs`, `aether-ui` ops views, packaging | Workers & Observability views; Prometheus exposition; proactive shard scrubber/healer; `WinFsp`/`FUSE` drive mount; system tray + panic lock; MSI/DMG/AppImage installers & code signing | End-to-end self-healing verified on corrupted provider shard; native drive mount works with external apps |
| **Phase 6: Remote Rust Control Plane & Cutover** | `aether-sync`, `aether-server` | `axum` + `sqlx` Postgres API with OpenAPI v1 parity + v2 delta sync + optional relay; Android (`apps/android`) compatibility check; retire `services/api` and `apps/web` | Existing Android & Desktop clients pass full integration suite against `aether-server` |
