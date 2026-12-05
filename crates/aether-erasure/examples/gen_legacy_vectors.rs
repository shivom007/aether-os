//! Generate frozen golden test vectors for the **legacy Vandermonde** codec.
//!
//! This uses `reed-solomon-erasure` 6.x directly (the same crate the original
//! `packages/wasm-erasure` used), independent of `aether_erasure::encode`, so the
//! integration test verifies our reconstruct path against genuine legacy output.
//!
//! Run: `cargo run -p aether-erasure --example gen_legacy_vectors`
//! Output: `testdata/golden/erasure-legacy.json`
//!
//! NOTE: When the real `packages/wasm-erasure` source is available, regenerate
//! these vectors from it to also lock the exact WASM framing. The framing here
//! (ceil(len/K), zero-padded tail) matches the architecture's `cipher_size`
//! semantics.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::PathBuf;

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use reed_solomon_erasure::galois_8::ReedSolomon;
use serde::Serialize;

#[derive(Serialize)]
struct Vector {
    k: usize,
    m: usize,
    cipher_size: usize,
    shard_len: usize,
    /// Base64 of each of the K+M shards (data first, then parity).
    shards_b64: Vec<String>,
    /// Base64 of the original ciphertext.
    data_b64: String,
}

/// Deterministic pseudo-random bytes (LCG) so vectors are reproducible.
fn lcg_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed;
    (0..len)
        .map(|_| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (state >> 33) as u8
        })
        .collect()
}

fn make_vector(k: usize, m: usize, len: usize, seed: u64) -> Vector {
    let data = lcg_bytes(seed, len);
    let shard_len = if m == 0 { len } else { len.div_ceil(k) };

    let shards: Vec<Vec<u8>> = if m == 0 {
        vec![data.clone()]
    } else {
        let mut all: Vec<Vec<u8>> = (0..k)
            .map(|i| {
                let start = i * shard_len;
                let mut s = vec![0u8; shard_len];
                if start < data.len() {
                    let end = (start + shard_len).min(data.len());
                    s[..end - start].copy_from_slice(&data[start..end]);
                }
                s
            })
            .collect();
        all.extend(vec![vec![0u8; shard_len]; m]);
        let rs = ReedSolomon::new(k, m).expect("valid profile");
        rs.encode(&mut all).expect("encode");
        all
    };

    Vector {
        k,
        m,
        cipher_size: len,
        shard_len,
        shards_b64: shards.iter().map(|s| B64.encode(s)).collect(),
        data_b64: B64.encode(&data),
    }
}

fn main() {
    let cases = [
        (10usize, 4usize, 10_000usize, 1u64),
        (10, 4, 7_777, 2),
        (10, 4, 1, 3),
        (4, 2, 4_096, 4),
        (6, 3, 12_345, 5),
        (3, 5, 999, 6),
        (1, 0, 1_000, 7),
        (2, 1, 2, 8),
    ];
    let vectors: Vec<Vector> = cases
        .iter()
        .map(|&(k, m, len, seed)| make_vector(k, m, len, seed))
        .collect();

    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out_dir = manifest.join("../../testdata/golden");
    fs::create_dir_all(&out_dir).expect("create golden dir");
    let out_path = out_dir.join("erasure-legacy.json");
    let json = serde_json::to_string_pretty(&vectors).expect("serialize");
    fs::write(&out_path, json).expect("write vectors");
    println!("Wrote {} legacy vectors to {}", vectors.len(), out_path.display());
}
