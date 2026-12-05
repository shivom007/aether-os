#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Legacy Vandermonde golden vector tests (architecture §11.3 item 1).
//!
//! Loads vectors produced by `examples/gen_legacy_vectors.rs`, which encodes with
//! `reed-solomon-erasure` 6.x DIRECTLY (the same crate as the original
//! `packages/wasm-erasure`), independent of `aether_erasure::encode`. This verifies:
//!   * our legacy encode reproduces the genuine legacy shards byte-for-byte
//!   * our legacy reconstruct recovers plaintext after dropping up to M shards
//!
//! Regenerate: `cargo run -p aether-erasure --example gen_legacy_vectors`

use aether_domain::RsCodec;
use aether_erasure::{encode, reconstruct};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize)]
struct Vector {
    k: usize,
    m: usize,
    cipher_size: usize,
    shard_len: usize,
    shards_b64: Vec<String>,
    data_b64: String,
}

fn load() -> Vec<Vector> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/golden/erasure-legacy.json");
    let json = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read {}: {e}. Run the gen_legacy_vectors example", path.display()));
    serde_json::from_str(&json).expect("parse legacy vectors")
}

#[test]
fn legacy_encode_reproduces_golden_shards() {
    for v in load() {
        let data = B64.decode(&v.data_b64).unwrap();
        let enc = encode(RsCodec::VandermondeLegacy, &data, v.k, v.m).unwrap();
        assert_eq!(enc.shard_len, v.shard_len, "shard_len K={} M={}", v.k, v.m);
        assert_eq!(enc.cipher_size, v.cipher_size);
        assert_eq!(enc.shards.len(), v.shards_b64.len());
        for (i, expected_b64) in v.shards_b64.iter().enumerate() {
            let expected = B64.decode(expected_b64).unwrap();
            assert_eq!(enc.shards[i], expected, "shard {i} byte-parity K={} M={}", v.k, v.m);
        }
    }
}

#[test]
fn legacy_reconstruct_after_dropping_up_to_m_shards() {
    for v in load() {
        let data = B64.decode(&v.data_b64).unwrap();
        let shards: Vec<Vec<u8>> = v.shards_b64.iter().map(|s| B64.decode(s).unwrap()).collect();

        // Drop every combination of up to M shards (exhaustive for small profiles,
        // first-M and last-M for larger ones to keep runtime bounded).
        let total = v.k + v.m;
        let drop_sets: Vec<Vec<usize>> = if v.m == 0 {
            vec![vec![]]
        } else if total <= 8 {
            // All subsets of size exactly M.
            combinations(total, v.m)
        } else {
            vec![
                (0..v.m).collect(),                       // first M (all data)
                (v.k..total).collect(),                   // last M (all parity)
                (0..v.m).map(|i| i * 2 % total).collect(),// scattered
            ]
        };

        for drop in drop_sets {
            let avail: Vec<(usize, Vec<u8>)> = shards
                .iter()
                .cloned()
                .enumerate()
                .filter(|(i, _)| !drop.contains(i))
                .collect();
            let out = reconstruct(RsCodec::VandermondeLegacy, &avail, v.k, v.m, v.cipher_size)
                .unwrap_or_else(|e| panic!("reconstruct failed K={} M={} drop={drop:?}: {e}", v.k, v.m));
            assert_eq!(out, data, "K={} M={} drop={drop:?}", v.k, v.m);
        }
    }
}

/// All `choose`-sized subsets of `0..n`.
fn combinations(n: usize, choose: usize) -> Vec<Vec<usize>> {
    let mut result = Vec::new();
    let mut current = Vec::new();
    fn rec(n: usize, choose: usize, start: usize, current: &mut Vec<usize>, out: &mut Vec<Vec<usize>>) {
        if current.len() == choose {
            out.push(current.clone());
            return;
        }
        for i in start..n {
            current.push(i);
            rec(n, choose, i + 1, current, out);
            current.pop();
        }
    }
    rec(n, choose, 0, &mut current, &mut result);
    result
}