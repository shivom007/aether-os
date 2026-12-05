//! Dual-codec encode/reconstruct with explicit framing (architecture §6.1).

use aether_domain::RsCodec;
use reed_solomon_erasure::galois_8::ReedSolomon as LegacyRs;

use crate::{validate_profile, ErasureError};

/// Result of encoding one ciphertext chunk into `K+M` shards.
#[derive(Debug, Clone)]
pub struct EncodedChunk {
    /// `K+M` shards, each exactly `shard_len` bytes (except empty/passthrough).
    pub shards: Vec<Vec<u8>>,
    /// Per-shard byte length.
    pub shard_len: usize,
    /// Original ciphertext length before zero padding.
    pub cipher_size: usize,
    /// Codec used; persist this on the chunk row.
    pub codec: RsCodec,
}

/// Round `n` up to the next multiple of 64 (Leopard SIMD alignment).
fn round_up_64(n: usize) -> usize {
    (n + 63) & !63
}

/// Compute the per-shard length for a codec and ciphertext size.
fn shard_len_for(codec: RsCodec, cipher_len: usize, k: usize) -> usize {
    let ceil = cipher_len.div_ceil(k);
    match codec {
        // Legacy Vandermonde accepts arbitrary lengths; use the exact ceiling.
        RsCodec::VandermondeLegacy => ceil.max(1),
        // Leopard requires non-zero even sizes; 64-byte alignment is SIMD-friendly.
        RsCodec::LeopardSimd => round_up_64(ceil).max(64),
    }
}

/// Encode ciphertext into `K+M` erasure-coded shards.
///
/// * Empty input yields `K+M` empty shards (no RS math).
/// * `M == 0` (Enterprise `1+0`) is a passthrough: one shard equal to the input.
/// * Otherwise the ciphertext is split into `K` zero-padded data shards and `M`
///   parity shards are computed with the selected codec.
pub fn encode(codec: RsCodec, cipher: &[u8], k: usize, m: usize) -> Result<EncodedChunk, ErasureError> {
    validate_profile(codec, k, m)?;
    let total = k + m;

    if cipher.is_empty() {
        return Ok(EncodedChunk {
            shards: vec![Vec::new(); total],
            shard_len: 0,
            cipher_size: 0,
            codec,
        });
    }

    if m == 0 {
        // Enterprise 1+0 passthrough.
        return Ok(EncodedChunk {
            shards: vec![cipher.to_vec()],
            shard_len: cipher.len(),
            cipher_size: cipher.len(),
            codec,
        });
    }

    let shard_len = shard_len_for(codec, cipher.len(), k);

    // Build K zero-padded data shards.
    let mut data: Vec<Vec<u8>> = Vec::with_capacity(k);
    for i in 0..k {
        let start = i * shard_len;
        let mut shard = vec![0u8; shard_len];
        if start < cipher.len() {
            let end = (start + shard_len).min(cipher.len());
            shard[..end - start].copy_from_slice(&cipher[start..end]);
        }
        data.push(shard);
    }

    let shards = match codec {
        RsCodec::VandermondeLegacy => {
            let rs = LegacyRs::new(k, m).map_err(|e| ErasureError::LegacyCodec(e.to_string()))?;
            let mut all = data;
            all.extend(vec![vec![0u8; shard_len]; m]);
            rs.encode(&mut all).map_err(|e| ErasureError::LegacyCodec(e.to_string()))?;
            all
        }
        RsCodec::LeopardSimd => {
            let recovery = reed_solomon_simd::encode(k, m, data.iter())
                .map_err(|e| ErasureError::SimdCodec(e.to_string()))?;
            let mut all = data;
            all.extend(recovery);
            all
        }
    };

    Ok(EncodedChunk { shards, shard_len, cipher_size: cipher.len(), codec })
}

/// Reconstruct the original ciphertext from at least `K` available shards.
///
/// `available` is a list of `(shard_index, bytes)`. Data shards use indexes
/// `0..K-1`; parity shards use `K..K+M-1`. The result is truncated to
/// `cipher_size` (the persisted pre-padding length).
pub fn reconstruct(
    codec: RsCodec,
    available: &[(usize, Vec<u8>)],
    k: usize,
    m: usize,
    cipher_size: usize,
) -> Result<Vec<u8>, ErasureError> {
    validate_profile(codec, k, m)?;

    if cipher_size == 0 {
        return Ok(Vec::new());
    }

    if m == 0 {
        let (_, shard) = available
            .iter()
            .find(|(i, _)| *i == 0)
            .ok_or(ErasureError::InsufficientShards { needed: 1, have: 0 })?;
        if shard.len() < cipher_size {
            return Err(ErasureError::InconsistentShardLength {
                expected: cipher_size,
                got: shard.len(),
                index: 0,
            });
        }
        return Ok(shard[..cipher_size].to_vec());
    }

    if available.len() < k {
        return Err(ErasureError::InsufficientShards { needed: k, have: available.len() });
    }

    // Validate indexes and lengths; deduplicate by index (first wins).
    let total = k + m;
    let mut by_index: Vec<Option<&[u8]>> = vec![None; total];
    let mut shard_len = 0usize;
    for (idx, bytes) in available {
        if *idx >= total {
            return Err(ErasureError::InvalidShardIndex { index: *idx, k, m });
        }
        if shard_len == 0 {
            shard_len = bytes.len();
        } else if bytes.len() != shard_len {
            return Err(ErasureError::InconsistentShardLength {
                expected: shard_len,
                got: bytes.len(),
                index: *idx,
            });
        }
        if by_index[*idx].is_none() {
            by_index[*idx] = Some(bytes.as_slice());
        }
    }

    let present = by_index.iter().filter(|s| s.is_some()).count();
    if present < k {
        return Err(ErasureError::InsufficientShards { needed: k, have: present });
    }

    let mut data: Vec<Vec<u8>> = vec![Vec::new(); k];

    match codec {
        RsCodec::VandermondeLegacy => {
            let rs = LegacyRs::new(k, m).map_err(|e| ErasureError::LegacyCodec(e.to_string()))?;
            let mut slices: Vec<Option<Vec<u8>>> = by_index
                .iter()
                .map(|opt| opt.map(|b| b.to_vec()))
                .collect();
            rs.reconstruct_data(&mut slices)
                .map_err(|e| ErasureError::LegacyCodec(e.to_string()))?;
            for (i, slot) in slices.into_iter().take(k).enumerate() {
                data[i] = slot.ok_or(ErasureError::InsufficientShards { needed: k, have: present })?;
            }
        }
        RsCodec::LeopardSimd => {
            // Original shards: indexes 0..K. Recovery shards: indexes 0..M
            // (absolute shard index minus K).
            let original: Vec<(usize, &[u8])> = by_index[..k]
                .iter()
                .enumerate()
                .filter_map(|(i, opt)| opt.map(|b| (i, b)))
                .collect();
            let recovery: Vec<(usize, &[u8])> = by_index[k..]
                .iter()
                .enumerate()
                .filter_map(|(i, opt)| opt.map(|b| (i, b)))
                .collect();
            let restored = reed_solomon_simd::decode(k, m, original, recovery)
                .map_err(|e| ErasureError::SimdCodec(e.to_string()))?;
            for (i, opt) in by_index[..k].iter().enumerate() {
                if let Some(b) = opt {
                    data[i] = b.to_vec();
                }
            }
            for (i, shard) in restored {
                data[i] = shard;
            }
        }
    }

    // Concatenate the K data shards and truncate to the exact cipher length.
    let mut out = Vec::with_capacity(cipher_size);
    for shard in &data {
        if out.len() >= cipher_size {
            break;
        }
        let need = cipher_size - out.len();
        out.extend_from_slice(&shard[..need.min(shard.len())]);
    }
    if out.len() != cipher_size {
        return Err(ErasureError::InconsistentShardLength {
            expected: cipher_size,
            got: out.len(),
            index: 0,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn leopard_roundtrip_all_present() {
        let data = sample(10_000);
        let enc = encode(RsCodec::LeopardSimd, &data, 10, 4).unwrap();
        assert_eq!(enc.shards.len(), 14);
        assert_eq!(enc.shard_len % 64, 0);
        let avail: Vec<(usize, Vec<u8>)> = enc.shards.iter().cloned().enumerate().collect();
        let out = reconstruct(RsCodec::LeopardSimd, &avail, 10, 4, data.len()).unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn leopard_recovers_from_parity_only() {
        let data = sample(50_000);
        let enc = encode(RsCodec::LeopardSimd, &data, 10, 4).unwrap();
        // Drop all 10 data shards, keep only 4 parity -> NOT enough (need 10).
        let parity_only: Vec<(usize, Vec<u8>)> =
            enc.shards[10..].iter().cloned().enumerate().map(|(i, s)| (i + 10, s)).collect();
        assert!(reconstruct(RsCodec::LeopardSimd, &parity_only, 10, 4, data.len()).is_err());
        // Keep 6 data + 4 parity = 10 -> recover.
        let mut avail: Vec<(usize, Vec<u8>)> =
            enc.shards[..6].iter().cloned().enumerate().collect();
        avail.extend(enc.shards[10..].iter().cloned().enumerate().map(|(i, s)| (i + 10, s)));
        let out = reconstruct(RsCodec::LeopardSimd, &avail, 10, 4, data.len()).unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn legacy_roundtrip_and_recover() {
        let data = sample(7_777);
        let enc = encode(RsCodec::VandermondeLegacy, &data, 10, 4).unwrap();
        assert_eq!(enc.shards.len(), 14);
        // Drop 4 shards (indices 1, 3, 5, 12).
        let avail: Vec<(usize, Vec<u8>)> = enc
            .shards
            .iter()
            .cloned()
            .enumerate()
            .filter(|(i, _)| ![1, 3, 5, 12].contains(i))
            .collect();
        let out = reconstruct(RsCodec::VandermondeLegacy, &avail, 10, 4, data.len()).unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn enterprise_passthrough() {
        let data = sample(123_456);
        let enc = encode(RsCodec::LeopardSimd, &data, 1, 0).unwrap();
        assert_eq!(enc.shards.len(), 1);
        assert_eq!(enc.shards[0], data);
        let out = reconstruct(RsCodec::LeopardSimd, &[(0, enc.shards[0].clone())], 1, 0, data.len())
            .unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn empty_input() {
        for codec in [RsCodec::LeopardSimd, RsCodec::VandermondeLegacy] {
            let enc = encode(codec, &[], 10, 4).unwrap();
            assert_eq!(enc.shards.len(), 14);
            assert!(enc.shards.iter().all(|s| s.is_empty()));
            let out = reconstruct(codec, &[], 10, 4, 0).unwrap();
            assert!(out.is_empty());
        }
    }

    #[test]
    fn codecs_are_wire_incompatible() {
        // Same input, same K+M, different codecs -> different parity bytes.
        let data = sample(4096);
        let legacy = encode(RsCodec::VandermondeLegacy, &data, 4, 2).unwrap();
        let leopard = encode(RsCodec::LeopardSimd, &data, 4, 2).unwrap();
        // Data shards may match (both systematic) but parity must differ.
        assert_ne!(legacy.shards[4], leopard.shards[4]);
    }

    #[test]
    fn insufficient_shards_errors() {
        let data = sample(4096);
        let enc = encode(RsCodec::LeopardSimd, &data, 4, 2).unwrap();
        let avail: Vec<(usize, Vec<u8>)> =
            enc.shards[..3].iter().cloned().enumerate().collect();
        assert!(matches!(
            reconstruct(RsCodec::LeopardSimd, &avail, 4, 2, data.len()),
            Err(ErasureError::InsufficientShards { .. })
        ));
    }

    #[test]
    fn invalid_profile() {
        assert!(validate_profile(RsCodec::LeopardSimd, 0, 4).is_err());
        assert!(validate_profile(RsCodec::LeopardSimd, 10, 0).is_err());
        assert!(validate_profile(RsCodec::VandermondeLegacy, 200, 100).is_err());
    }
}
