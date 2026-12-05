//! Async self-tuning hedged shard fetcher (architecture §6.3).
//!
//! Uses [`aether_erasure::HedgeState`] + `FuturesUnordered` + `CancellationToken`
//! + BLAKE3 shard verification so stragglers are raced automatically and redundant
//!   TCP/HTTP streams are aborted immediately on the `K`-th verified shard.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use aether_domain::Shard;
use aether_erasure::{verify_shard, HedgeDecision, HedgeState};
use aether_providers::{collect_stream, StorageProvider};
use futures::stream::FuturesUnordered;
use futures::StreamExt;
use tokio_util::sync::CancellationToken;

use crate::{metrics as m, EngineError};

/// Result of fetching `K` verified shards for one chunk.
#[derive(Debug)]
pub struct HedgedFetchResult {
    /// `(shard_index, shard_bytes)` pairs (`len >= data_shards`, or `1` for `1+0`).
    pub shards: Vec<(usize, Vec<u8>)>,
    /// Shard DB ids that failed BLAKE3 integrity verification (for self-healing).
    pub corrupted_shard_ids: Vec<i64>,
    /// Whether the self-tuning hedge timer fired and launched parity shards.
    pub hedge_triggered: bool,
    /// Whether parity shards contributed to winning the race.
    pub hedge_won: bool,
}

struct FetchOutcome {
    shard_db_id: i64,
    shard_index: usize,
    provider_id: i64,
    result: Result<Vec<u8>, String>,
}

/// Fetch at least `data_shards` verified shards using self-tuning dynamic hedging.
pub async fn fetch_minimum_shards<F>(
    shards: &[Shard],
    data_shards: usize,
    resolve_provider: F,
    parent_cancel: &CancellationToken,
) -> Result<HedgedFetchResult, EngineError>
where
    F: Fn(i64) -> Option<Arc<dyn StorageProvider>>,
{
    if data_shards == 0 {
        return Err(EngineError::InvalidInput("data_shards must be >= 1".into()));
    }
    if shards.len() < data_shards {
        return Err(EngineError::Erasure(
            aether_erasure::ErasureError::InsufficientShards {
                needed: data_shards,
                have: shards.len(),
            },
        ));
    }

    // Prioritize primary data shards (0..K-1) before parity (K..K+M-1).
    let mut ordered = shards.to_vec();
    ordered.sort_by_key(|s| s.shard_index);

    let batch_cancel = parent_cancel.child_token();
    let mut hedge = HedgeState::new(data_shards, ordered.len());
    let mut in_flight = FuturesUnordered::new();

    let spawn_shard = |slot: usize,
                       in_flight: &mut FuturesUnordered<_>,
                       ordered: &[Shard],
                       cancel: &CancellationToken| {
        let shard = ordered[slot].clone();
        let prov = resolve_provider(shard.provider_id);
        let tok = cancel.clone();
        in_flight.push(async move {
            let shard_db_id = shard.id;
            let shard_index = usize::from(shard.shard_index);
            let provider_id = shard.provider_id;
            let Some(provider) = prov else {
                return FetchOutcome {
                    shard_db_id,
                    shard_index,
                    provider_id,
                    result: Err(format!("provider {provider_id} not registered")),
                };
            };
            let stream = match provider
                .download_shard(&shard.provider_file_id, None, tok.clone())
                .await
            {
                Ok(s) => s,
                Err(e) => {
                    return FetchOutcome {
                        shard_db_id,
                        shard_index,
                        provider_id,
                        result: Err(e.to_string()),
                    };
                }
            };
            let bytes = match collect_stream(stream, &tok).await {
                Ok(b) => b,
                Err(e) => {
                    return FetchOutcome {
                        shard_db_id,
                        shard_index,
                        provider_id,
                        result: Err(e.to_string()),
                    };
                }
            };
            if let Some(expected) = shard.blake3_hash {
                if let Err(e) = verify_shard(&bytes, &expected) {
                    return FetchOutcome {
                        shard_db_id,
                        shard_index,
                        provider_id,
                        result: Err(format!("CORRUPT:{e}")),
                    };
                }
            }
            FetchOutcome {
                shard_db_id,
                shard_index,
                provider_id,
                result: Ok(bytes.to_vec()),
            }
        });
    };

    let initial = data_shards.min(ordered.len());
    let mut next_slot = initial;
    for slot in 0..initial {
        spawn_shard(slot, &mut in_flight, &ordered, &batch_cancel);
    }

    let t0 = Instant::now();
    let mut first_completed = false;
    let mut hedge_triggered = false;
    let mut collected: HashMap<usize, Vec<u8>> = HashMap::with_capacity(data_shards);
    let mut corrupted_shard_ids = Vec::new();
    let mut shard_errors: Vec<String> = Vec::new();
    let hedge_sleep = tokio::time::sleep(std::time::Duration::from_secs(86_400));
    tokio::pin!(hedge_sleep);
    let mut timer_active = false;

    loop {
        if batch_cancel.is_cancelled() && parent_cancel.is_cancelled() {
            return Err(EngineError::Cancelled);
        }

        tokio::select! {
            biased;
            _ = parent_cancel.cancelled() => {
                batch_cancel.cancel();
                return Err(EngineError::Cancelled);
            }
            _ = &mut hedge_sleep, if timer_active => {
                timer_active = false;
                if matches!(hedge.decide(), HedgeDecision::LaunchRemaining) {
                    hedge_triggered = true;
                    m::record_hedge_triggered();
                    while next_slot < ordered.len() {
                        spawn_shard(next_slot, &mut in_flight, &ordered, &batch_cancel);
                        next_slot += 1;
                    }
                    hedge.mark_hedge_fired();
                }
            }
            maybe_out = in_flight.next() => {
                let Some(out) = maybe_out else {
                    break;
                };
                match out.result {
                    Ok(bytes) => {
                        collected.insert(out.shard_index, bytes);
                        if !first_completed {
                            first_completed = true;
                            let margin = hedge.on_first_success(t0.elapsed());
                            if next_slot < ordered.len() {
                                hedge_sleep.as_mut().reset(tokio::time::Instant::now() + margin);
                                timer_active = true;
                            }
                        } else {
                            hedge.on_success();
                        }
                    }
                    Err(err_msg) => {
                        tracing::warn!(
                            shard_db_id = out.shard_db_id,
                            shard_index = out.shard_index,
                            provider_id = out.provider_id,
                            error = %err_msg,
                            "Shard fetch failed"
                        );
                        shard_errors.push(format!(
                            "shard {} (provider {}): {}",
                            out.shard_index, out.provider_id, err_msg
                        ));
                        if err_msg.starts_with("CORRUPT:") {
                            corrupted_shard_ids.push(out.shard_db_id);
                        }
                        if let Some(_next_from_state) = hedge.on_failure() {
                            if next_slot < ordered.len() {
                                spawn_shard(next_slot, &mut in_flight, &ordered, &batch_cancel);
                                next_slot += 1;
                            }
                        }
                    }
                }

                match hedge.decide() {
                    HedgeDecision::CancelAndReturn => {
                        batch_cancel.cancel();
                        let hedge_won = hedge_triggered
                            && collected.keys().any(|&idx| idx >= data_shards);
                        if hedge_won {
                            m::record_hedge_won();
                        }
                        let shards: Vec<(usize, Vec<u8>)> = collected.into_iter().collect();
                        return Ok(HedgedFetchResult {
                            shards,
                            corrupted_shard_ids,
                            hedge_triggered,
                            hedge_won,
                        });
                    }
                    HedgeDecision::Abort => {
                        batch_cancel.cancel();
                        return Err(insufficient_shards_error(
                            data_shards,
                            collected.len(),
                            &shard_errors,
                        ));
                    }
                    HedgeDecision::Wait | HedgeDecision::LaunchRemaining => {}
                }
            }
        }
    }

    Err(insufficient_shards_error(
        data_shards,
        collected.len(),
        &shard_errors,
    ))
}

fn insufficient_shards_error(
    needed: usize,
    have: usize,
    shard_errors: &[String],
) -> EngineError {
    if shard_errors.is_empty() {
        EngineError::Erasure(aether_erasure::ErasureError::InsufficientShards { needed, have })
    } else {
        EngineError::ShardFetchFailed {
            needed,
            have,
            details: shard_errors.join("; "),
        }
    }
}
