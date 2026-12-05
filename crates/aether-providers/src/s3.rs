//! S3-compatible streaming storage provider (AWS S3, Cloudflare R2, Backblaze B2, MinIO).

use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use aether_domain::ProviderKind;
use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use object_store::aws::AmazonS3Builder;
use object_store::path::Path as ObjPath;
use object_store::{GetOptions, GetRange, ObjectStore, PutPayload};
use tokio_util::sync::CancellationToken;

use crate::{ByteStream, HealthReport, ProviderError, StorageProvider, UploadReceipt};

const MULTIPART_PART_BYTES: usize = 8 * 1024 * 1024;

/// Streaming S3-compatible provider backed by `object_store`.
pub struct S3Provider {
    kind: ProviderKind,
    bucket: String,
    store: Arc<dyn ObjectStore>,
}

impl S3Provider {
    /// Build an S3-compatible provider instance.
    pub fn new(
        kind: ProviderKind,
        endpoint_url: Option<String>,
        region: String,
        bucket: String,
        access_key: String,
        secret_key: String,
        allow_http: bool,
    ) -> Result<Self, ProviderError> {
        if bucket.is_empty() || access_key.is_empty() || secret_key.is_empty() {
            return Err(ProviderError::InvalidConfig(
                "S3 bucket, access_key, and secret_key are required".into(),
            ));
        }

        let mut builder = AmazonS3Builder::new()
            .with_bucket_name(&bucket)
            .with_region(if region.is_empty() { "us-east-1" } else { &region })
            .with_access_key_id(&access_key)
            .with_secret_access_key(&secret_key)
            .with_allow_http(allow_http);

        if let Some(ep) = endpoint_url.filter(|s| !s.is_empty()) {
            builder = builder.with_endpoint(ep);
        }

        let store = builder
            .build()
            .map_err(|e| ProviderError::InvalidConfig(e.to_string()))?;

        Ok(Self {
            kind,
            bucket,
            store: Arc::new(store),
        })
    }
}

fn map_obj_err(err: object_store::Error) -> ProviderError {
    match err {
        object_store::Error::NotFound { path, .. } => ProviderError::NotFound(path),
        object_store::Error::Unauthenticated { .. }
        | object_store::Error::PermissionDenied { .. } => ProviderError::Auth(err.to_string()),
        other => ProviderError::Network(other.to_string()),
    }
}

#[async_trait]
impl StorageProvider for S3Provider {
    fn kind(&self) -> ProviderKind {
        self.kind
    }

    async fn upload_shard(
        &self,
        shard_name: &str,
        content_len: u64,
        mut stream: ByteStream,
        cancel: CancellationToken,
    ) -> Result<UploadReceipt, ProviderError> {
        let key = format!("aether_{shard_name}.shard");
        let location = ObjPath::from(key.as_str());

        if content_len <= MULTIPART_PART_BYTES as u64 {
            let mut buf = Vec::with_capacity(usize::try_from(content_len).unwrap_or(0));
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProviderError::Cancelled),
                    item = stream.next() => {
                        match item {
                            Some(Ok(chunk)) => buf.extend_from_slice(&chunk),
                            Some(Err(e)) => return Err(e),
                            None => break,
                        }
                    }
                }
            }
            let written = buf.len() as u64;
            self.store
                .put(&location, PutPayload::from(Bytes::from(buf)))
                .await
                .map_err(map_obj_err)?;
            return Ok(UploadReceipt {
                provider_file_id: key,
                bytes_written: written,
            });
        }

        // True bounded-memory multipart upload for large Enterprise shards.
        let mut upload = self
            .store
            .put_multipart(&location)
            .await
            .map_err(map_obj_err)?;
        let mut part_buf = Vec::with_capacity(MULTIPART_PART_BYTES);
        let mut bytes_written = 0u64;

        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    let _ = upload.abort().await;
                    return Err(ProviderError::Cancelled);
                }
                item = stream.next() => {
                    match item {
                        Some(Ok(chunk)) => {
                            part_buf.extend_from_slice(&chunk);
                            if part_buf.len() >= MULTIPART_PART_BYTES {
                                let payload = Bytes::from(std::mem::replace(
                                    &mut part_buf,
                                    Vec::with_capacity(MULTIPART_PART_BYTES),
                                ));
                                bytes_written += payload.len() as u64;
                                if let Err(e) = upload.put_part(PutPayload::from(payload)).await {
                                    let _ = upload.abort().await;
                                    return Err(map_obj_err(e));
                                }
                            }
                        }
                        Some(Err(e)) => {
                            let _ = upload.abort().await;
                            return Err(e);
                        }
                        None => break,
                    }
                }
            }
        }

        if !part_buf.is_empty() {
            let payload = Bytes::from(part_buf);
            bytes_written += payload.len() as u64;
            if let Err(e) = upload.put_part(PutPayload::from(payload)).await {
                let _ = upload.abort().await;
                return Err(map_obj_err(e));
            }
        }

        upload.complete().await.map_err(map_obj_err)?;
        Ok(UploadReceipt {
            provider_file_id: key,
            bytes_written,
        })
    }

    async fn download_shard(
        &self,
        provider_file_id: &str,
        range: Option<Range<u64>>,
        cancel: CancellationToken,
    ) -> Result<ByteStream, ProviderError> {
        let location = ObjPath::from(provider_file_id);
        let opts = GetOptions {
            range: range.map(|r| {
                GetRange::Bounded(
                    usize::try_from(r.start).unwrap_or(usize::MAX)
                        ..usize::try_from(r.end).unwrap_or(usize::MAX),
                )
            }),
            ..Default::default()
        };
        let res = self.store.get_opts(&location, opts).await.map_err(map_obj_err)?;
        let stream = res.into_stream().map(move |item| {
            if cancel.is_cancelled() {
                return Err(ProviderError::Cancelled);
            }
            item.map_err(map_obj_err)
        });
        Ok(Box::pin(stream))
    }

    async fn delete_shard(&self, provider_file_id: &str) -> Result<(), ProviderError> {
        let location = ObjPath::from(provider_file_id);
        match self.store.delete(&location).await {
            Ok(()) | Err(object_store::Error::NotFound { .. }) => Ok(()),
            Err(e) => Err(map_obj_err(e)),
        }
    }

    async fn check_health(&self) -> Result<HealthReport, ProviderError> {
        let start = Instant::now();
        self.store
            .list_with_delimiter(None)
            .await
            .map_err(map_obj_err)?;
        let latency_ms = u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX);
        Ok(HealthReport {
            healthy: true,
            latency_ms,
            detail: Some(format!("bucket {} reachable", self.bucket)),
        })
    }
}
