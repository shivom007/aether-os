// Cross-implementation golden vector generator for aether-crypto.
//
// Implements the EXACT v1/v2/v3 envelope formats from architecture §5.2 using:
//   - @noble/hashes argon2id  (matches the Rust `argon2` crate, RFC 9106, v0x13)
//   - @noble/hashes hkdf/sha256 (matches Rust `hkdf` + `sha2`; empty salt = empty,
//     NOT HashLen zeros — see RustCrypto/KDFs#15)
//   - node:crypto AES-256-GCM (matches WebCrypto & Rust `aes-gcm`: CT || 16B tag)
//
// The Rust integration test (crates/aether-crypto/tests/golden_vectors.rs) loads
// the emitted JSON and verifies KDF parity, v1 decrypt, v2 encrypt+decrypt
// byte-parity, v3 DEK unwrap + chunk encrypt+decrypt, and metadata open.
//
// Run: node tools/gen-golden-vectors.mjs
// Out: testdata/golden/crypto-v1-v2-v3.json
//
// NOTE: These vectors are generated from a faithful JS reference implementation
// of the architecture spec. When the real apps/web/lib/crypto/core.ts and
// core-v2.ts are available, regenerate from them to lock the exact legacy bytes.

import { argon2id } from '@noble/hashes/argon2';
import { hkdf } from '@noble/hashes/hkdf';
import { sha256 } from '@noble/hashes/sha2';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const OUT = path.join(__dirname, '..', 'testdata', 'golden', 'crypto-v1-v2-v3.json');

const b64 = (buf) => Buffer.from(buf).toString('base64');
const utf8 = (s) => new TextEncoder().encode(s);

// --- AES-256-GCM helpers (CT || 16B tag, matching WebCrypto/Rust) ---
function aesGcmEncrypt(key, nonce, aad, plaintext) {
  const c = crypto.createCipheriv('aes-256-gcm', Buffer.from(key), Buffer.from(nonce));
  if (aad && aad.length) c.setAAD(Buffer.from(aad));
  const ct = Buffer.concat([c.update(Buffer.from(plaintext)), c.final()]);
  return Buffer.concat([ct, c.getAuthTag()]);
}

// --- HKDF (noble): empty salt stays empty (Some(&[]) in Rust) ---
const hkdfKey = (ikm, salt, info, len) => hkdf(sha256, ikm, salt, utf8(info), len);

// --- Key hierarchy per architecture §5.2 ---
function deriveVmk(passphrase, salt) {
  return argon2id(utf8(passphrase), salt, { t: 3, m: 65536, p: 4, dkLen: 32 });
}
const fingerprint = (vmk) => b64(sha256(vmk));

function v1ChunkKey(vmk, vol, chunk) {
  return hkdfKey(vmk, new Uint8Array(0), `aether:v1:${vol}:${chunk}`, 32);
}
function v2KeyNonce(vmk, salt, vol, chunk) {
  const okm = hkdfKey(vmk, salt, `aether:v2:${vol}:${chunk}:key_and_nonce`, 44);
  return { key: okm.slice(0, 32), nonce: okm.slice(32, 44) };
}
function v3KeyNonce(dek, salt, vol, file, ver, chunk) {
  const okm = hkdfKey(dek, salt, `aether:v3:${vol}:${file}:${ver}:${chunk}`, 44);
  return { key: okm.slice(0, 32), nonce: okm.slice(32, 44) };
}

// Fixed test VMK (avoids repeated Argon2 for chunk vectors). KDF parity is
// tested separately in the `kdf` section with real passphrases.
const VMK = sha256(utf8('aether-golden-test-vmk'));
const SALT = utf8('0123456789abcdef'); // 16-byte KDF salt
const VOL = '11111111-2222-3333-4444-555555555555';
const FILE = 'aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee';

function encryptV1(vmk, vol, chunk, plaintext) {
  const key = v1ChunkKey(vmk, vol, chunk);
  const iv = crypto.randomBytes(12);
  const ct = aesGcmEncrypt(key, iv, null, plaintext);
  return Buffer.concat([iv, ct]); // [IV || CT || tag]
}
function encryptV2(vmk, salt, vol, chunk, total, plaintext) {
  const { key, nonce } = v2KeyNonce(vmk, salt, vol, chunk);
  const aad = utf8(`aether:v2:${vol}:${chunk}:${total}`);
  return aesGcmEncrypt(key, nonce, aad, plaintext); // [CT || tag]
}
function wrapDek(vmk, vol, file, ver, dek) {
  const nonce = crypto.randomBytes(12);
  const aad = utf8(`aether:v3:dek:${vol}:${file}:${ver}`);
  const ct = aesGcmEncrypt(vmk, nonce, aad, dek);
  return Buffer.concat([nonce, ct]); // [nonce || CT || tag]
}
function encryptV3(dek, salt, vol, file, ver, chunk, total, plaintext) {
  const { key, nonce } = v3KeyNonce(dek, salt, vol, file, ver, chunk);
  const aad = utf8(`aether:v3:${vol}:${file}:${ver}:${chunk}:${total}:${plaintext.length}`);
  return aesGcmEncrypt(key, nonce, aad, plaintext); // [CT || tag]
}
function sealMeta(vmk, salt, vol, jsonBytes) {
  const info = `aether:v3:meta:${vol}`;
  const key = hkdfKey(vmk, salt, info, 32);
  const nonce = crypto.randomBytes(12);
  const ct = aesGcmEncrypt(key, nonce, utf8(info), jsonBytes);
  return Buffer.concat([nonce, ct]);
}

// --- Build vectors ---
const kdf = [
  { passphrase: 'correct horse battery staple', kdf_salt_b64: b64(SALT) },
  { passphrase: 'pässwörd-with-ünicode-🔐', kdf_salt_b64: b64(crypto.randomBytes(32)) },
].map((v) => {
  const salt = Buffer.from(v.kdf_salt_b64, 'base64');
  const vmk = deriveVmk(v.passphrase, salt);
  return { ...v, vmk_b64: b64(vmk), fingerprint: fingerprint(vmk) };
});

const v1 = [0, 1, 999999].map((chunk) => {
  const pt = utf8(`legacy v1 chunk ${chunk} payload — the quick brown fox.`);
  return {
    volume_id: VOL, chunk_index: chunk, vmk_b64: b64(VMK),
    plaintext_b64: b64(pt), ciphertext_b64: b64(encryptV1(VMK, VOL, chunk, pt)),
  };
});

const v2 = [0, 1, 2].map((chunk) => {
  const pt = utf8(`legacy v2 chunk ${chunk} — deterministic nonce (flawed).`);
  return {
    volume_id: VOL, kdf_salt_b64: b64(SALT), chunk_index: chunk, total_chunks: 4,
    vmk_b64: b64(VMK), plaintext_b64: b64(pt),
    ciphertext_b64: b64(encryptV2(VMK, SALT, VOL, chunk, 4, pt)),
  };
});

const v3 = [0, 1, 2].map((chunk) => {
  const dek = sha256(utf8(`aether-golden-file-dek-${chunk}`)); // fixed per-vector DEK
  const ver = 1, total = 4;
  const pt = utf8(`v3 chunk ${chunk} — per-file DEK, scoped HKDF + AAD.`);
  return {
    volume_id: VOL, file_uuid: FILE, version: ver, kdf_salt_b64: b64(SALT),
    chunk_index: chunk, total_chunks: total, vmk_b64: b64(VMK),
    file_dek_b64: b64(dek), wrapped_dek_b64: b64(wrapDek(VMK, VOL, FILE, ver, dek)),
    plaintext_b64: b64(pt), ciphertext_b64: b64(encryptV3(dek, SALT, VOL, FILE, ver, chunk, total, pt)),
  };
});

const metadata = [
  utf8(JSON.stringify({ name: 'secret-report.pdf', mime_type: 'application/pdf' })),
  utf8(JSON.stringify({ name: '家庭照片.jpg', mime_type: 'image/jpeg', media_metadata: null })),
].map((jsonBytes) => ({
  volume_id: VOL, kdf_salt_b64: b64(SALT), vmk_b64: b64(VMK),
  plaintext_b64: b64(jsonBytes), sealed_b64: b64(sealMeta(VMK, SALT, VOL, jsonBytes)),
}));

const out = {
  meta: {
    generator: 'tools/gen-golden-vectors.mjs',
    spec: 'rust-desktop-architecture.md §5.2',
    argon2: { algorithm: 'argon2id', version: '0x13', m_kib: 65536, t: 3, p: 4, dk_len: 32 },
    note: 'JS reference implementation; regenerate from apps/web/lib/crypto when available.',
  },
  kdf, v1, v2, v3, metadata,
};

fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, JSON.stringify(out, null, 2));
console.log(`Wrote golden vectors to ${OUT}`);
console.log(`  kdf=${kdf.length} v1=${v1.length} v2=${v2.length} v3=${v3.length} metadata=${metadata.length}`);
