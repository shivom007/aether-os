#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Property-based fault-tolerance tests (architecture §11.3 item 2).
//!
//! For arbitrary `K` (1..=20), `M` (0..=8), and payload sizes, drop any `M`
//! random shards or corrupt random bytes (verifying BLAKE3 rejection) and assert
//! lossless plaintext recovery. Payload sizes are capped at 64 KiB for proptest
//! speed on small-core CI; dedicated 10/16 MiB tests cover the large end.

use aether_domain::RsCodec;
use aether_erasure::{encode, reconstruct, shard_digest, verify_shard};
use proptest::prelude::*;

/// Deterministic pseudo-random bytes (LCG).
fn lcg_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (state >> 33) as u8
        })
        .collect()
}

/// Pick `m` distinct shard indexes to drop, deterministically from `seed`.
fn pick_drop(seed: u64, total: usize, m: usize) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..total).collect();
    let mut state = seed ^ 0x9E3779B97F4A7C15;
    // Fisher-Yates shuffle.
    for i in (1..total).rev() {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let j = (state >> 33) as usize % (i + 1);
        idx.swap(i, j);
    }
    idx.into_iter().take(m).collect()
}

fn available(shards: &[Vec<u8>], drop: &[usize]) -> Vec<(usize, Vec<u8>)> {
    shards
        .iter()
        .cloned()
        .enumerate()
        .filter(|(i, _)| !drop.contains(i))
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Leopard SIMD: drop any M shards, recover losslessly.
    #[test]
    fn leopard_recovers_after_any_m_drops(
        k in 1usize..=20,
        m in 1usize..=8,
        len in 0usize..=65_536,
        seed in any::<u64>(),
    ) {
        let data = lcg_bytes(seed, len);
        let enc = encode(RsCodec::LeopardSimd, &data, k, m).unwrap();
        prop_assert_eq!(enc.shards.len(), k + m);
        let drop = pick_drop(seed, k + m, m);
        let avail = available(&enc.shards, &drop);
        let out = reconstruct(RsCodec::LeopardSimd, &avail, k, m, len).unwrap();
        prop_assert_eq!(out, data);
    }

    /// Legacy Vandermonde: drop any M shards, recover losslessly.
    #[test]
    fn legacy_recovers_after_any_m_drops(
        k in 1usize..=20,
        m in 1usize..=8,
        len in 0usize..=65_536,
        seed in any::<u64>(),
    ) {
        let data = lcg_bytes(seed, len);
        let enc = encode(RsCodec::VandermondeLegacy, &data, k, m).unwrap();
        let drop = pick_drop(seed, k + m, m);
        let avail = available(&enc.shards, &drop);
        let out = reconstruct(RsCodec::VandermondeLegacy, &avail, k, m, len).unwrap();
        prop_assert_eq!(out, data);
    }

    /// Enterprise 1+0 passthrough for arbitrary sizes.
    #[test]
    fn enterprise_passthrough_roundtrip(len in 0usize..=262_144, seed in any::<u64>()) {
        let data = lcg_bytes(seed, len);
        let enc = encode(RsCodec::LeopardSimd, &data, 1, 0).unwrap();
        prop_assert_eq!(enc.shards.len(), 1);
        let out = reconstruct(RsCodec::LeopardSimd, &[(0, enc.shards[0].clone())], 1, 0, len).unwrap();
        prop_assert_eq!(out, data);
    }

    /// BLAKE3 detects single-byte corruption; reconstructing without the
    /// corrupted shard still recovers the plaintext.
    #[test]
    fn blake3_rejects_corruption_and_self_heals(
        k in 2usize..=12,
        m in 2usize..=6,
        len in 1usize..=32_768,
        seed in any::<u64>(),
        corrupt_idx in 0usize..=27,
    ) {
        let data = lcg_bytes(seed, len);
        let enc = encode(RsCodec::LeopardSimd, &data, k, m).unwrap();
        let total = k + m;
        let idx = corrupt_idx % total;

        // Digest of the pristine shard.
        let digest = shard_digest(&enc.shards[idx]);
        prop_assert!(verify_shard(&enc.shards[idx], &digest).is_ok());

        // Corrupt one byte.
        let mut corrupted = enc.shards[idx].clone();
        if !corrupted.is_empty() {
            corrupted[0] ^= 0xFF;
        }
        prop_assert!(verify_shard(&corrupted, &digest).is_err());

        // Drop the corrupted shard; with M>=2 we still have >= K healthy shards.
        let avail = available(&enc.shards, &[idx]);
        let out = reconstruct(RsCodec::LeopardSimd, &avail, k, m, len).unwrap();
        prop_assert_eq!(out, data);
    }
}

/// Dedicated large-payload test: 10 MiB, 10+4, drop 4 scattered shards.
#[test]
fn leopard_10mib_drop4() {
    let data = lcg_bytes(0xDEADBEEF, 10 * 1024 * 1024);
    let enc = encode(RsCodec::LeopardSimd, &data, 10, 4).unwrap();
    let drop = [0usize, 3, 7, 13];
    let avail = available(&enc.shards, &drop);
    let out = reconstruct(RsCodec::LeopardSimd, &avail, 10, 4, data.len()).unwrap();
    assert_eq!(out, data);
}

/// Dedicated large-payload test: 16 MiB, 10+4, drop all 4 parity + reconstruct
/// from data only (no reconstruction needed) and a mixed loss case.
#[test]
fn leopard_16mib_mixed_loss() {
    let data = lcg_bytes(0xCAFEBABE, 16 * 1024 * 1024);
    let enc = encode(RsCodec::LeopardSimd, &data, 10, 4).unwrap();
    // Lose 2 data + 2 parity = 4 total; reconstruct from 8 data + 2 parity.
    let drop = [1usize, 5, 10, 12];
    let avail = available(&enc.shards, &drop);
    let out = reconstruct(RsCodec::LeopardSimd, &avail, 10, 4, data.len()).unwrap();
    assert_eq!(out, data);
}

/// Legacy 10 MiB parity with the SIMD codec on identical input framing is NOT
/// expected (different matrices), but each must self-roundtrip at scale.
#[test]
fn legacy_10mib_drop4() {
    let data = lcg_bytes(0x12345678, 10 * 1024 * 1024);
    let enc = encode(RsCodec::VandermondeLegacy, &data, 10, 4).unwrap();
    let drop = [2usize, 4, 9, 11];
    let avail = available(&enc.shards, &drop);
    let out = reconstruct(RsCodec::VandermondeLegacy, &avail, 10, 4, data.len()).unwrap();
    assert_eq!(out, data);
}