# Aether-OS Pure-Rust Control Plane & Cutover Guide (Phase 6)

This guide covers deploying `aether-server` (`crates/aether-server`), configuring Android (`apps/android`) and Desktop (`aether-desktop`) Mode B clients (`crates/aether-sync`), and decommissioning the legacy Go/Next.js stack (`services/api`, `apps/web`).

---

## 1. Starting the Pure-Rust Control Plane (`aether-server`)

### Standalone SQLite Mode
```bash
cargo run --release -p aether-server -- \
  --bind 127.0.0.1:8080 \
  --database-url sqlite://./aether-server.db \
  --relay-dir ./aether-relay
```

### Clustered PostgreSQL Mode
```bash
DATABASE_URL="postgres://aether:secret@db.internal:5432/aether" \
AETHER_JWT_SECRET="$(openssl rand -hex 32)" \
aether-server --bind 0.0.0.0:8080 --relay-dir /var/lib/aether/relay
```

Automatic migrations run cleanly for both backends (`migrations/sqlite/` and `migrations/postgres/`).

---

## 2. API Parity & Authentication Migration

`aether-server` implements the complete OpenAPI v1 contract (`packages/contracts/openapi/aether-api.yaml`) plus Mode B v2 endpoints:

- **`/api/v1/health`** (`GET`)
- **`/api/v1/auth/*`**: `register`, `verify`, `login`, `refresh`, `logout`
  - Verifies both legacy `bcrypt` (`auth_hash_version = 2`) and modern `Argon2id` (`auth_hash_version = 3`).
  - Transparently upgrades verified legacy `bcrypt` hashes to `Argon2id` on login/verify.
  - Calling `/api/v1/auth/logout` increments `users.auth_version`, immediately revoking all outstanding session JWTs.
- **`/api/v1/volumes/*`**, **`/api/v1/fs/*`**, **`/api/v1/providers/*`**, **`/api/v1/shards/*`**, **`/api/v1/admin/gc`**
- **`/api/v2/sync/delta`** (`GET`), **`/api/v2/sync/push`** (`POST`), **`/api/v2/transfers/leases`** (`POST`)

---

## 3. Android & Desktop Cutover Verification

1. **Android (`apps/android`)**: Point the API base URL to `https://<host>/api/v1` and verify health, login, volume listing, folder/file metadata, and shard allocate/upload/download against `aether-server`.
2. **Desktop (`aether-desktop` + `aether-sync`)**: Launch with `--remote-url https://<host>` so local `AetherStore` volume catalogs synchronize incrementally via monotonic `/api/v2/sync/delta` checkpoints.
3. **Final Cutover**: Once Android and Desktop telemetry shows zero fallback traffic to `services/api`, archive or remove legacy `services/api` and `apps/web` from deployment manifests.
