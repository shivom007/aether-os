#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]
//! Criterion benchmarks for the crypto engine (architecture §11.2 budgets).
//!
//! Run: `cargo bench -p aether-crypto`
//! Sample size is reduced for CI / small-core machines.

use aether_crypto::{
    decrypt_chunk_v3, derive_master_key, encrypt_chunk_v3, generate_file_dek, master_key_fingerprint,
    unwrap_file_dek, wrap_file_dek, ChunkContext, KdfParams,
};
use aether_domain::{FileUuid, VolumeId};
use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};

fn ctx() -> ChunkContext {
    ChunkContext {
        volume_id: VolumeId::new(),
        file_uuid: FileUuid::new(),
        version: 1,
        chunk_index: 0,
        total_chunks: 1,
    }
}

fn bench_kdf(c: &mut Criterion) {
    let mut g = c.benchmark_group("argon2id_master_key");
    g.sample_size(10);
    let salt = b"0123456789abcdef";
    g.bench_function("default_m65536_t3_p4", |b| {
        b.iter(|| derive_master_key(b"correct horse battery staple", salt, KdfParams::default()).unwrap())
    });
    g.finish();
}

fn bench_chunk_crypto(c: &mut Criterion) {
    let dek = generate_file_dek();
    let salt = b"0123456789abcdef";
    let cctx = ctx();
    let mut g = c.benchmark_group("aes_gcm_v3_chunk");
    g.sample_size(20);
    for size in [1024 * 1024, 10 * 1024 * 1024] {
        let data = vec![0x5Au8; size];
        let blob = encrypt_chunk_v3(&dek, salt, &cctx, &data).unwrap();
        g.throughput(Throughput::Bytes(size as u64));
        g.bench_with_input(BenchmarkId::new("encrypt", size), &data, |b, data| {
            b.iter(|| encrypt_chunk_v3(&dek, salt, &cctx, data).unwrap())
        });
        g.bench_with_input(BenchmarkId::new("decrypt", size), &blob, |b, blob| {
            b.iter(|| decrypt_chunk_v3(&dek, salt, &cctx, size as u64, blob).unwrap())
        });
    }
    g.finish();
}

fn bench_dek_wrap(c: &mut Criterion) {
    let vmk = [7u8; 32];
    let dek = generate_file_dek();
    let vol = VolumeId::new();
    let file = FileUuid::new();
    let wrapped = wrap_file_dek(&vmk, &vol, file, 1, &dek).unwrap();
    let mut g = c.benchmark_group("dek_wrap");
    g.sample_size(50);
    g.bench_function("wrap", |b| b.iter(|| wrap_file_dek(&vmk, &vol, file, 1, &dek).unwrap()));
    g.bench_function("unwrap", |b| b.iter(|| unwrap_file_dek(&vmk, &vol, file, 1, &wrapped).unwrap()));
    g.bench_function("fingerprint", |b| b.iter(|| master_key_fingerprint(&vmk)));
    g.finish();
}

criterion_group!(benches, bench_kdf, bench_chunk_crypto, bench_dek_wrap);
criterion_main!(benches);