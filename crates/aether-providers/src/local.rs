//! Local / NAS directory storage provider adapter with atomic writes & range reads.

use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use aether_domain::ProviderKind;
use async_trait::async_trait;
use bytes::Bytes;
use futures::StreamExt;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::{ByteStream, HealthReport, ProviderError, StorageProvider, UploadReceipt};

const READ_FRAME_BYTES: usize = 256 * 1024;

/// Local filesystem directory provider (useful for offline tests and NAS mounts).
#[derive(Debug, Clone)]
pub struct LocalFsProvider {
    root_dir: PathBuf,
}

impl LocalFsProvider {
    /// Create a local directory provider rooted at `root_dir`.
    pub fn new(root_dir: PathBuf) -> Self {
        Self { root_dir }
    }

    /// Root directory path.
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    fn safe_path(&self, name: &str) -> Result<PathBuf, ProviderError> {
        validate_shard_name(name)?;
        Ok(self.root_dir.join(name))
    }
}

/// Strictly validate a content-addressed shard filename for safe local and peer storage.
///
/// Rejects path separators, drive-relative or NTFS Alternate Data Stream colons (`:`),
/// leading/trailing dots or whitespace, NUL bytes, non-ASCII control characters,
/// reserved Windows DOS device stems (`CON`, `NUL`, `PRN`, `AUX`, `COM1..9`, `LPT1..9`),
/// and multi-component or non-`Component::Normal` paths.
pub fn validate_shard_name(name: &str) -> Result<(), ProviderError> {
    if name.is_empty()
        || name.len() > 128
        || name == "."
        || name == ".."
        || name.starts_with('.')
        || name.ends_with('.')
        || name.bytes().any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')))
    {
        return Err(ProviderError::InvalidConfig(format!(
            "invalid shard name {name:?}"
        )));
    }
    let stem = name.split('.').next().unwrap_or(name);
    if is_windows_reserved_stem(stem) {
        return Err(ProviderError::InvalidConfig(format!(
            "reserved Windows device name in shard {name:?}"
        )));
    }
    let mut comps = Path::new(name).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(ProviderError::InvalidConfig(format!(
            "invalid shard path component {name:?}"
        ))),
    }
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

#[async_trait]
impl StorageProvider for LocalFsProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Local
    }

    async fn upload_shard(
        &self,
        shard_name: &str,
        _content_len: u64,
        mut stream: ByteStream,
        cancel: CancellationToken,
    ) -> Result<UploadReceipt, ProviderError> {
        tokio::fs::create_dir_all(&self.root_dir).await?;
        let final_path = self.safe_path(shard_name)?;
        let part_path = self.safe_path(&format!("{shard_name}.aetherpart"))?;

        let mut file = tokio::fs::File::create(&part_path).await?;
        let mut bytes_written = 0u64;

        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    drop(file);
                    let _ = tokio::fs::remove_file(&part_path).await;
                    return Err(ProviderError::Cancelled);
                }
                item = stream.next() => {
                    match item {
                        Some(Ok(chunk)) => {
                            file.write_all(&chunk).await?;
                            bytes_written += chunk.len() as u64;
                        }
                        Some(Err(e)) => {
                            drop(file);
                            let _ = tokio::fs::remove_file(&part_path).await;
                            return Err(e);
                        }
                        None => break,
                    }
                }
            }
        }

        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        tokio::fs::rename(&part_path, &final_path).await?;

        Ok(UploadReceipt {
            provider_file_id: shard_name.to_owned(),
            bytes_written,
        })
    }

    async fn download_shard(
        &self,
        provider_file_id: &str,
        range: Option<Range<u64>>,
        cancel: CancellationToken,
    ) -> Result<ByteStream, ProviderError> {
        let path = self.safe_path(provider_file_id)?;
        let mut file = match tokio::fs::File::open(&path).await {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(ProviderError::NotFound(provider_file_id.to_owned()));
            }
            Err(e) => return Err(e.into()),
        };

        let remaining = match range {
            Some(r) => {
                file.seek(std::io::SeekFrom::Start(r.start)).await?;
                Some(r.end.saturating_sub(r.start))
            }
            None => None,
        };

        let s = futures::stream::try_unfold(
            (file, remaining, cancel),
            |(mut file, mut rem, cancel)| async move {
                if cancel.is_cancelled() {
                    return Err(ProviderError::Cancelled);
                }
                if rem == Some(0) {
                    return Ok(None);
                }
                let to_read = match rem {
                    Some(r) => usize::try_from(r.min(READ_FRAME_BYTES as u64)).unwrap_or(READ_FRAME_BYTES),
                    None => READ_FRAME_BYTES,
                };
                let mut buf = vec![0u8; to_read];
                let n = file.read(&mut buf).await?;
                if n == 0 {
                    return Ok(None);
                }
                buf.truncate(n);
                if let Some(ref mut r) = rem {
                    *r = r.saturating_sub(n as u64);
                }
                Ok(Some((Bytes::from(buf), (file, rem, cancel))))
            },
        );
        Ok(Box::pin(s))
    }

    async fn delete_shard(&self, provider_file_id: &str) -> Result<(), ProviderError> {
        let path = self.safe_path(provider_file_id)?;
        match tokio::fs::remove_file(&path).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    async fn check_health(&self) -> Result<HealthReport, ProviderError> {
        let start = Instant::now();
        tokio::fs::create_dir_all(&self.root_dir).await?;
        let probe = self.root_dir.join(".aether_health_probe");
        tokio::fs::write(&probe, b"ok").await?;
        let _ = tokio::fs::remove_file(&probe).await;
        let latency_ms = u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX);
        Ok(HealthReport {
            healthy: true,
            latency_ms,
            detail: Some(format!("writable: {}", self.root_dir.display())),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_shard_name_blocks_ntfs_ads_and_reserved_names() {
        assert!(validate_shard_name("shard_0-abc.bin").is_ok());
        assert!(validate_shard_name("a").is_ok());

        for bad in [
            "",
            ".",
            "..",
            ".hidden",
            "trailing.",
            "foo/bar",
            "foo\\bar",
            "C:secret",
            "shard.bin:Zone.Identifier",
            "shard\0.bin",
            "CON",
            "con.txt",
            "NUL.bin",
            "COM1",
            "LPT9.shard",
            "bad space.bin",
        ] {
            assert!(validate_shard_name(bad).is_err(), "{bad:?} should be rejected");
        }
    }
}
