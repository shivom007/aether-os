#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Property-based security and correctness tests for Crypto v1/v2/v3,
//! zero-knowledge recovery kits, and VMK-bound offline-pin sealing.

use aether_crypto::{
    decrypt_chunk_v1, decrypt_chunk_v2, decrypt_chunk_v3, derive_offline_pin_key, encrypt_chunk_v1,
    encrypt_chunk_v2, encrypt_chunk_v3, generate_file_dek, generate_recovery_kit, open_metadata,
    open_offline_pin_chunk, seal_metadata, seal_offline_pin_chunk, unwrap_file_dek,
    unwrap_recovery_kit, wrap_file_dek, ChunkContext,
};
use aether_domain::{FileUuid, VolumeId};
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn v1_v2_v3_and_metadata_encrypt_decrypt_roundtrip_and_tamper_fail(
        vmk in prop::array::uniform32(any::<u8>()),
        salt in prop::collection::vec(any::<u8>(), 16..=32),
        plaintext in prop::collection::vec(any::<u8>(), 0..=4096),
        chunk_index in 0u32..=128,
        extra_chunks in 1u32..=64,
        tamper_byte in 1u8..=255,
    ) {
        let vol_id = VolumeId::new();
        let file_uuid = FileUuid::new();
        let total_chunks = chunk_index + extra_chunks;

        // v1
        let c1 = encrypt_chunk_v1(&vmk, &vol_id, chunk_index, &plaintext).unwrap();
        let p1 = decrypt_chunk_v1(&vmk, &vol_id, chunk_index, &c1).unwrap();
        prop_assert_eq!(p1.as_slice(), plaintext.as_slice());

        // v2
        let c2 = encrypt_chunk_v2(&vmk, &salt, &vol_id, chunk_index, total_chunks, &plaintext).unwrap();
        let p2 = decrypt_chunk_v2(&vmk, &salt, &vol_id, chunk_index, total_chunks, &c2).unwrap();
        prop_assert_eq!(p2.as_slice(), plaintext.as_slice());

        // v3 DEK + chunk + tamper rejection
        let dek = generate_file_dek();
        let wrapped = wrap_file_dek(&vmk, &vol_id, file_uuid, 1, &dek).unwrap();
        let unwrapped = unwrap_file_dek(&vmk, &vol_id, file_uuid, 1, &wrapped).unwrap();
        prop_assert_eq!(unwrapped.as_slice(), dek.as_slice());

        let ctx = ChunkContext {
            volume_id: vol_id.clone(),
            file_uuid,
            version: 1,
            chunk_index,
            total_chunks,
        };
        let mut c3 = encrypt_chunk_v3(&dek, &salt, &ctx, &plaintext).unwrap();
        let p3 = decrypt_chunk_v3(&dek, &salt, &ctx, plaintext.len() as u64, &c3).unwrap();
        prop_assert_eq!(p3.as_slice(), plaintext.as_slice());

        if let Some(last) = c3.last_mut() {
            *last ^= tamper_byte;
            prop_assert!(decrypt_chunk_v3(&dek, &salt, &ctx, plaintext.len() as u64, &c3).is_err());
        }

        // Metadata sealing
        let sealed_meta = seal_metadata(&vmk, &salt, &vol_id, &plaintext).unwrap();
        let opened_meta = open_metadata(&vmk, &salt, &vol_id, &sealed_meta).unwrap();
        prop_assert_eq!(opened_meta.as_slice(), plaintext.as_slice());
    }

    #[test]
    fn recovery_kit_and_offline_pin_domain_isolation(
        vmk in prop::array::uniform32(any::<u8>()),
        wrong_vmk in prop::array::uniform32(any::<u8>()),
        payload in prop::collection::vec(any::<u8>(), 0..=4096),
        version in 1u32..=16,
        chunk_index in 0u32..=64,
    ) {
        prop_assume!(vmk != wrong_vmk);
        let vol_a = VolumeId::new();
        let vol_b = VolumeId::new();
        let file_uuid = FileUuid::new();

        // Recovery kit unwrap binds to volume_id & salt
        let kit = generate_recovery_kit(&vmk, &vol_a).unwrap();
        let recovered = unwrap_recovery_kit(&kit.recovery_key, &vol_a, &kit.salt, &kit.wrapped_vmk).unwrap();
        prop_assert_eq!(recovered.as_slice(), &vmk);
        prop_assert!(unwrap_recovery_kit(&kit.recovery_key, &vol_b, &kit.salt, &kit.wrapped_vmk).is_err());

        // Offline pin chunk binds to (VMK, volume_id, file_uuid, version, chunk_index)
        let pin_key = derive_offline_pin_key(&vmk, &vol_a).unwrap();
        let wrong_pin_key = derive_offline_pin_key(&wrong_vmk, &vol_a).unwrap();
        let sealed = seal_offline_pin_chunk(&pin_key, file_uuid, version, chunk_index, &payload).unwrap();
        let opened = open_offline_pin_chunk(&pin_key, file_uuid, version, chunk_index, &sealed).unwrap();
        prop_assert_eq!(opened.as_slice(), payload.as_slice());
        prop_assert!(open_offline_pin_chunk(&wrong_pin_key, file_uuid, version, chunk_index, &sealed).is_err());
        prop_assert!(open_offline_pin_chunk(&pin_key, file_uuid, version + 1, chunk_index, &sealed).is_err());
    }
}
