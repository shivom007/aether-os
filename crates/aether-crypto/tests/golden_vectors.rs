#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Cross-implementation golden vector tests (architecture §11.3 item 1).
//!
//! Loads vectors produced by `tools/gen-golden-vectors.mjs` (a faithful JS
//! reference using @noble/hashes + node:crypto) and verifies the Rust engine
//! reproduces/decrypts them byte-for-byte. This locks:
//!   * Argon2id KDF parity (production params m=65536, t=3, p=4)
//!   * v1 decrypt (random IV)
//!   * v2 encrypt + decrypt byte-parity (deterministic nonce)
//!   * v3 DEK unwrap + chunk encrypt + decrypt
//!   * v3 metadata open
//!
//! Regenerate vectors with `node tools/gen-golden-vectors.mjs`.

use aether_crypto::{
    decrypt_chunk_v1, decrypt_chunk_v2, decrypt_chunk_v3, derive_master_key, encrypt_chunk_v2,
    encrypt_chunk_v3, master_key_fingerprint, open_metadata, unwrap_file_dek, ChunkContext,
    KdfParams,
};
use aether_domain::{FileUuid, VolumeId};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize)]
struct GoldenFile {
    kdf: Vec<KdfVector>,
    v1: Vec<V1Vector>,
    v2: Vec<V2Vector>,
    v3: Vec<V3Vector>,
    metadata: Vec<MetaVector>,
}

#[derive(Deserialize)]
struct KdfVector {
    passphrase: String,
    kdf_salt_b64: String,
    vmk_b64: String,
    fingerprint: String,
}

#[derive(Deserialize)]
struct V1Vector {
    volume_id: String,
    chunk_index: u32,
    vmk_b64: String,
    plaintext_b64: String,
    ciphertext_b64: String,
}

#[derive(Deserialize)]
struct V2Vector {
    volume_id: String,
    kdf_salt_b64: String,
    chunk_index: u32,
    total_chunks: u32,
    vmk_b64: String,
    plaintext_b64: String,
    ciphertext_b64: String,
}

#[derive(Deserialize)]
struct V3Vector {
    volume_id: String,
    file_uuid: String,
    version: u32,
    kdf_salt_b64: String,
    chunk_index: u32,
    total_chunks: u32,
    vmk_b64: String,
    file_dek_b64: String,
    wrapped_dek_b64: String,
    plaintext_b64: String,
    ciphertext_b64: String,
}

#[derive(Deserialize)]
struct MetaVector {
    volume_id: String,
    kdf_salt_b64: String,
    vmk_b64: String,
    plaintext_b64: String,
    sealed_b64: String,
}

fn load() -> GoldenFile {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/golden/crypto-v1-v2-v3.json");
    let json = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read {}: {e}. Run `node tools/gen-golden-vectors.mjs`", path.display()));
    serde_json::from_str(&json).expect("parse golden vectors")
}

fn key32(b64: &str) -> [u8; 32] {
    let v = B64.decode(b64).expect("base64 key");
    v.try_into().expect("32-byte key")
}

fn vol(s: &str) -> VolumeId {
    s.parse().expect("volume id")
}

fn file(s: &str) -> FileUuid {
    s.parse().expect("file uuid")
}

#[test]
fn argon2id_kdf_parity_with_js_reference() {
    let g = load();
    assert!(!g.kdf.is_empty());
    for v in &g.kdf {
        let salt = B64.decode(&v.kdf_salt_b64).unwrap();
        let vmk = derive_master_key(v.passphrase.as_bytes(), &salt, KdfParams::default()).unwrap();
        let expected = key32(&v.vmk_b64);
        assert_eq!(vmk.as_ref(), &expected, "Argon2id VMK mismatch for passphrase {:?}", v.passphrase);
        assert_eq!(master_key_fingerprint(&vmk), v.fingerprint, "fingerprint mismatch");
    }
}

#[test]
fn v1_decrypt_parity() {
    let g = load();
    for v in &g.v1 {
        let vmk = key32(&v.vmk_b64);
        let ct = B64.decode(&v.ciphertext_b64).unwrap();
        let pt = B64.decode(&v.plaintext_b64).unwrap();
        let out = decrypt_chunk_v1(&vmk, &vol(&v.volume_id), v.chunk_index, &ct).unwrap();
        assert_eq!(out.as_slice(), pt.as_slice(), "v1 chunk {}", v.chunk_index);
    }
}

#[test]
fn v2_encrypt_and_decrypt_byte_parity() {
    let g = load();
    for v in &g.v2 {
        let vmk = key32(&v.vmk_b64);
        let salt = B64.decode(&v.kdf_salt_b64).unwrap();
        let pt = B64.decode(&v.plaintext_b64).unwrap();
        let expected_ct = B64.decode(&v.ciphertext_b64).unwrap();
        // Deterministic: Rust encryption must reproduce the JS ciphertext exactly.
        let ct = encrypt_chunk_v2(&vmk, &salt, &vol(&v.volume_id), v.chunk_index, v.total_chunks, &pt).unwrap();
        assert_eq!(ct, expected_ct, "v2 encrypt byte-parity chunk {}", v.chunk_index);
        let out = decrypt_chunk_v2(&vmk, &salt, &vol(&v.volume_id), v.chunk_index, v.total_chunks, &ct).unwrap();
        assert_eq!(out.as_slice(), pt.as_slice());
    }
}

#[test]
fn v3_dek_unwrap_and_chunk_parity() {
    let g = load();
    for v in &g.v3 {
        let vmk = key32(&v.vmk_b64);
        let salt = B64.decode(&v.kdf_salt_b64).unwrap();
        let expected_dek = key32(&v.file_dek_b64);
        let wrapped = B64.decode(&v.wrapped_dek_b64).unwrap();
        let pt = B64.decode(&v.plaintext_b64).unwrap();
        let expected_ct = B64.decode(&v.ciphertext_b64).unwrap();

        // Unwrap the JS-wrapped DEK under the VMK.
        let dek = unwrap_file_dek(&vmk, &vol(&v.volume_id), file(&v.file_uuid), v.version, &wrapped).unwrap();
        assert_eq!(dek.as_ref(), &expected_dek, "v3 DEK unwrap mismatch");

        let ctx = ChunkContext {
            volume_id: vol(&v.volume_id),
            file_uuid: file(&v.file_uuid),
            version: v.version,
            chunk_index: v.chunk_index,
            total_chunks: v.total_chunks,
        };
        // Deterministic chunk encryption must reproduce the JS ciphertext.
        let ct = encrypt_chunk_v3(&dek, &salt, &ctx, &pt).unwrap();
        assert_eq!(ct, expected_ct, "v3 encrypt byte-parity chunk {}", v.chunk_index);
        let out = decrypt_chunk_v3(&dek, &salt, &ctx, pt.len() as u64, &ct).unwrap();
        assert_eq!(out.as_slice(), pt.as_slice());
    }
}

#[test]
fn v3_metadata_open_parity() {
    let g = load();
    for v in &g.metadata {
        let vmk = key32(&v.vmk_b64);
        let salt = B64.decode(&v.kdf_salt_b64).unwrap();
        let sealed = B64.decode(&v.sealed_b64).unwrap();
        let expected = B64.decode(&v.plaintext_b64).unwrap();
        let out = open_metadata(&vmk, &salt, &vol(&v.volume_id), &sealed).unwrap();
        assert_eq!(out.as_slice(), expected.as_slice());
    }
}