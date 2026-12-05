#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]
//! Criterion benchmarks for erasure coding (architecture §11.2 budgets).
//!
//! Run: `cargo bench -p aether-erasure`
//! Target: RS encode/reconstruct (10+4, 10 MiB) < 15 ms on AVX2/NEON.

use aether_domain::RsCodec;
use aether_erasure::{encode, reconstruct, shard_digest};
use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};

fn sample(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

fn bench_encode(c: &mut Criterion) {
    let mut g = c.benchmark_group("rs_encode_10_4");
    g.sample_size(20);
    let size = 10 * 1024 * 1024;
    let data = sample(size);
    g.throughput(Throughput::Bytes(size as u64));
    for codec in [RsCodec::LeopardSimd, RsCodec::VandermondeLegacy] {
        let name = match codec {
            RsCodec::LeopardSimd => "leopard_simd",
            RsCodec::VandermondeLegacy => "vandermonde_legacy",
        };
        g.bench_with_input(BenchmarkId::new(name, size), &data, |b, data| {
            b.iter(|| encode(codec, data, 10, 4).unwrap())
        });
    }
    g.finish();
}

fn bench_reconstruct(c: &mut Criterion) {
    let mut g = c.benchmark_group("rs_reconstruct_10_4");
    g.sample_size(20);
    let size = 10 * 1024 * 1024;
    let data = sample(size);
    g.throughput(Throughput::Bytes(size as u64));
    for codec in [RsCodec::LeopardSimd, RsCodec::VandermondeLegacy] {
        let enc = encode(codec, &data, 10, 4).unwrap();
        // Drop 4 data shards (worst case: reconstruct from 6 data + 4 parity).
        let avail: Vec<(usize, Vec<u8>)> = enc
            .shards
            .iter()
            .cloned()
            .enumerate()
            .filter(|(i, _)| ![0, 1, 2, 3].contains(i))
            .collect();
        let name = match codec {
            RsCodec::LeopardSimd => "leopard_simd",
            RsCodec::VandermondeLegacy => "vandermonde_legacy",
        };
        g.bench_with_input(BenchmarkId::new(name, size), &avail, |b, avail| {
            b.iter(|| reconstruct(codec, avail, 10, 4, data.len()).unwrap())
        });
    }
    g.finish();
}

fn bench_blake3(c: &mut Criterion) {
    let mut g = c.benchmark_group("blake3_shard_digest");
    g.sample_size(50);
    let size = 1024 * 1024;
    let data = sample(size);
    g.throughput(Throughput::Bytes(size as u64));
    g.bench_function("1mib", |b| b.iter(|| shard_digest(&data)));
    g.finish();
}

criterion_group!(benches, bench_encode, bench_reconstruct, bench_blake3);
criterion_main!(benches);