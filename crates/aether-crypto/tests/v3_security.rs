#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Security regression: Crypto v2 nonce reuse vs. the v3 remediation
//! (architecture §1.3 defect #1 and §5.3).
//!
//! Under AES-GCM, reusing a `(key, nonce)` pair across two messages leaks
//! `C1 XOR C2 = P1 XOR P2` and compromises GHASH authentication. Legacy v2
//! derives key+nonce solely from `(VMK, volume, chunk_index)`, so two different
//! files in the same volume at the same chunk index reuse the pair. v3 scopes
//! keys to a per-file-version random DEK, eliminating the reuse.

use aether_crypto::{
    decrypt_chunk_v2, decrypt_chunk_v3, encrypt_chunk_v2, encrypt_chunk_v3, generate_file_dek,
    ChunkContext,
};
use aether_domain::{FileUuid, VolumeId};

const SALT: &[u8] = b"0123456789abcdef";

fn xor(a: &[u8], b: &[u8]) -> Vec<u8> {
    a.iter().zip(b.iter()).map(|(x, y)| x ^ y).collect()
}

/// Demonstrates the legacy v2 flaw: two different files at chunk 0 in the same
/// volume encrypt under the SAME (key, nonce), so the ciphertext XOR equals the
/// plaintext XOR. This is exactly the vulnerability v3 fixes.
#[test]
fn v2_nonce_reuse_leaks_plaintext_xor() {
    let vmk = [0x42u8; 32];
    let volume = VolumeId::new();
    let chunk = 0u32;
    let total = 4u32;

    // Two DIFFERENT files (v2 ignores file identity entirely).
    let pt1 = b"file one secret content AAAAAAAA";
    let pt2 = b"file two secret content BBBBBBBB";
    assert_eq!(pt1.len(), pt2.len());

    let ct1 = encrypt_chunk_v2(&vmk, SALT, &volume, chunk, total, pt1).unwrap();
    let ct2 = encrypt_chunk_v2(&vmk, SALT, &volume, chunk, total, pt2).unwrap();

    // Strip the 16-byte GCM tag; compare the ciphertext bodies.
    let body1 = &ct1[..ct1.len() - 16];
    let body2 = &ct2[..ct2.len() - 16];
    let ct_xor = xor(body1, body2);
    let pt_xor = xor(pt1, pt2);

    // The leak: C1 XOR C2 == P1 XOR P2 because the keystream is identical.
    assert_eq!(ct_xor, pt_xor, "v2 must exhibit the nonce-reuse leak (documented flaw)");

    // Also: v2 is fully deterministic — same plaintext yields identical bytes.
    let ct1_again = encrypt_chunk_v2(&vmk, SALT, &volume, chunk, total, pt1).unwrap();
    assert_eq!(ct1, ct1_again, "v2 deterministic nonce");

    // Both still decrypt correctly (the flaw is confidentiality, not correctness).
    assert_eq!(decrypt_chunk_v2(&vmk, SALT, &volume, chunk, total, &ct1).unwrap().as_slice(), pt1);
}

/// Proves v3 eliminates the reuse: two different files get different random
/// DEKs, so their chunk keystreams differ and no plaintext XOR leaks.
#[test]
fn v3_distinct_files_do_not_reuse_nonce() {
    let volume = VolumeId::new();
    let pt1 = b"file one secret content AAAAAAAA";
    let pt2 = b"file two secret content BBBBBBBB";

    let dek1 = generate_file_dek();
    let dek2 = generate_file_dek();
    assert_ne!(dek1.as_ref(), dek2.as_ref(), "fresh DEKs must differ");

    let ctx1 = ChunkContext {
        volume_id: volume.clone(), file_uuid: FileUuid::new(), version: 1, chunk_index: 0, total_chunks: 4,
    };
    let ctx2 = ChunkContext {
        volume_id: volume, file_uuid: FileUuid::new(), version: 1, chunk_index: 0, total_chunks: 4,
    };

    let ct1 = encrypt_chunk_v3(&dek1, SALT, &ctx1, pt1).unwrap();
    let ct2 = encrypt_chunk_v3(&dek2, SALT, &ctx2, pt2).unwrap();

    let body1 = &ct1[..ct1.len() - 16];
    let body2 = &ct2[..ct2.len() - 16];
    let ct_xor = xor(body1, body2);
    let pt_xor = xor(pt1, pt2);

    // With independent keys/nonces, the ciphertext XOR must NOT equal plaintext XOR.
    assert_ne!(ct_xor, pt_xor, "v3 must NOT leak plaintext XOR across files");

    // Each decrypts only under its own DEK + context.
    assert_eq!(decrypt_chunk_v3(&dek1, SALT, &ctx1, pt1.len() as u64, &ct1).unwrap().as_slice(), pt1);
    assert_eq!(decrypt_chunk_v3(&dek2, SALT, &ctx2, pt2.len() as u64, &ct2).unwrap().as_slice(), pt2);
    // Cross-file decryption fails (different DEK and AAD).
    assert!(decrypt_chunk_v3(&dek1, SALT, &ctx2, pt2.len() as u64, &ct2).is_err());
}

/// Even within the SAME file, a new version gets a fresh DEK, so re-uploading
/// identical content does not reuse a (key, nonce) across versions.
#[test]
fn v3_new_version_uses_fresh_dek() {
    let volume = VolumeId::new();
    let file = FileUuid::new();
    let pt = b"same content across versions";

    let dek_v1 = generate_file_dek();
    let dek_v2 = generate_file_dek();
    let ctx_v1 = ChunkContext { volume_id: volume.clone(), file_uuid: file, version: 1, chunk_index: 0, total_chunks: 1 };
    let ctx_v2 = ChunkContext { volume_id: volume, file_uuid: file, version: 2, chunk_index: 0, total_chunks: 1 };

    let ct_v1 = encrypt_chunk_v3(&dek_v1, SALT, &ctx_v1, pt).unwrap();
    let ct_v2 = encrypt_chunk_v3(&dek_v2, SALT, &ctx_v2, pt).unwrap();
    assert_ne!(ct_v1, ct_v2, "different versions must produce different ciphertext");
}

/// AAD binding: swapping a chunk between positions (reorder/splice) fails
/// authentication because the chunk_index is bound into the AAD.
#[test]
fn v3_chunk_reorder_splice_fails() {
    let dek = generate_file_dek();
    let volume = VolumeId::new();
    let file = FileUuid::new();
    let pt = b"chunk payload";

    let ctx0 = ChunkContext { volume_id: volume.clone(), file_uuid: file, version: 1, chunk_index: 0, total_chunks: 2 };
    let ctx1 = ChunkContext { volume_id: volume, file_uuid: file, version: 1, chunk_index: 1, total_chunks: 2 };

    let ct0 = encrypt_chunk_v3(&dek, SALT, &ctx0, pt).unwrap();
    // Try to decrypt chunk 0's ciphertext as if it were chunk 1 -> AAD mismatch.
    assert!(decrypt_chunk_v3(&dek, SALT, &ctx1, pt.len() as u64, &ct0).is_err());
}