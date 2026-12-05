//! Pure-Rust OS audio output device wrapper backed by `rodio` (`cpal`/WASAPI/CoreAudio/ALSA).
//!
//! Prioritizes the OS default output device (including headphones/headsets) with explicit
//! fallback across supported stream configurations on that device before trying other endpoints,
//! and automatically hot-switches when the user plugs in or selects a different default device.

#[cfg(not(target_os = "android"))]
mod desktop {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{mpsc, Arc, RwLock};
    use std::time::Duration;

    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    use rodio::cpal::{
        Device, SampleFormat, SampleRate, SupportedStreamConfig, SupportedStreamConfigRange,
    };

    /// Non-blocking OS audio output sink running `rodio::OutputStream` on a dedicated thread.
    pub(crate) struct AudioOutput {
        sink: Arc<RwLock<Arc<rodio::Sink>>>,
        is_paused: Arc<AtomicBool>,
        active_device: Arc<RwLock<String>>,
        _shutdown_tx: mpsc::SyncSender<()>,
    }

    fn device_label(device: &Device) -> String {
        device
            .name()
            .unwrap_or_else(|_| "Unknown audio device".to_owned())
    }

    fn is_headset_name(name: &str) -> bool {
        let lower = name.to_ascii_lowercase();
        lower.contains("headphone") || lower.contains("headset") || lower.contains("earphone")
    }

    fn pick_preferred_configs(device: &Device) -> Vec<SupportedStreamConfig> {
        let Ok(ranges) = device.supported_output_configs() else {
            return Vec::new();
        };
        let mut ranked: Vec<(i32, SupportedStreamConfig)> = Vec::new();
        for range in ranges {
            let rate = choose_sample_rate(&range);
            let fmt_score = match range.sample_format() {
                SampleFormat::F32 => 20,
                SampleFormat::I16 => 10,
                _ => 0,
            };
            let ch_score = match range.channels() {
                2 => 100,
                1 => 40,
                _ => 60,
            };
            let rate_score = if rate == 48_000 {
                30
            } else if rate == 44_100 {
                20
            } else {
                10
            };
            ranked.push((
                ch_score + rate_score + fmt_score,
                range.with_sample_rate(SampleRate(rate)),
            ));
        }
        ranked.sort_by_key(|item| std::cmp::Reverse(item.0));
        ranked.into_iter().map(|(_, cfg)| cfg).collect()
    }

    fn choose_sample_rate(range: &SupportedStreamConfigRange) -> u32 {
        let min = range.min_sample_rate().0;
        let max = range.max_sample_rate().0;
        if (min..=max).contains(&48_000) {
            48_000
        } else if (min..=max).contains(&44_100) {
            44_100
        } else {
            max
        }
    }

    fn open_on_device(
        device: &Device,
    ) -> Option<(rodio::OutputStream, rodio::OutputStreamHandle, String)> {
        let name = device_label(device);
        if let Ok((stream, handle)) = rodio::OutputStream::try_from_device(device) {
            return Some((stream, handle, name));
        }
        for cfg in pick_preferred_configs(device) {
            if let Ok((stream, handle)) = rodio::OutputStream::try_from_device_config(device, cfg) {
                return Some((stream, handle, name));
            }
        }
        None
    }

    fn open_preferred_default_stream(
    ) -> Option<(rodio::OutputStream, rodio::OutputStreamHandle, String)> {
        let host = rodio::cpal::default_host();
        if let Some(default_dev) = host.default_output_device() {
            let default_name = device_label(&default_dev);
            if let Some(opened) = open_on_device(&default_dev) {
                tracing::info!(device = %opened.2, "Opened OS audio output device");
                return Some(opened);
            }
            tracing::warn!(
                device = %default_name,
                "Failed to open OS default audio output device across all configs; scanning alternatives"
            );
        }

        let Ok(devices) = host.output_devices() else {
            return None;
        };
        let mut headsets = Vec::new();
        let mut others = Vec::new();
        for dev in devices {
            if is_headset_name(&device_label(&dev)) {
                headsets.push(dev);
            } else {
                others.push(dev);
            }
        }

        for dev in headsets.into_iter().chain(others) {
            if let Some(opened) = open_on_device(&dev) {
                tracing::info!(device = %opened.2, "Opened fallback OS audio output device");
                return Some(opened);
            }
        }
        None
    }

    impl AudioOutput {
        /// Attempt to open the OS default audio output device (preferring headsets/headphones)
        /// and monitor for default-device switches while active.
        ///
        /// Returns `None` without panicking if no audio device is available (e.g. headless CI).
        pub(crate) fn try_open() -> Option<Self> {
            let (init_tx, init_rx) =
                mpsc::sync_channel::<Option<(Arc<RwLock<Arc<rodio::Sink>>>, Arc<RwLock<String>>)>>(
                    1,
                );
            let (shutdown_tx, shutdown_rx) = mpsc::sync_channel::<()>(1);
            let is_paused = Arc::new(AtomicBool::new(false));
            let is_paused_bg = Arc::clone(&is_paused);

            let spawn_res = std::thread::Builder::new()
                .name("aether-audio-out".into())
                .spawn(move || {
                    let Some((mut stream, handle, mut current_name)) =
                        open_preferred_default_stream()
                    else {
                        tracing::warn!("No usable OS audio output device found");
                        let _ = init_tx.send(None);
                        return;
                    };
                    let initial_sink = match rodio::Sink::try_new(&handle) {
                        Ok(s) => Arc::new(s),
                        Err(e) => {
                            tracing::warn!(error = %e, "Failed to create audio playback sink");
                            let _ = init_tx.send(None);
                            return;
                        }
                    };
                    let sink_cell = Arc::new(RwLock::new(Arc::clone(&initial_sink)));
                    let dev_cell = Arc::new(RwLock::new(current_name.clone()));

                    if init_tx
                        .send(Some((Arc::clone(&sink_cell), Arc::clone(&dev_cell))))
                        .is_err()
                    {
                        return;
                    }

                    // Keep `_stream` alive and hot-switch if the OS default audio device changes.
                    loop {
                        match shutdown_rx.recv_timeout(Duration::from_millis(500)) {
                            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            Err(mpsc::RecvTimeoutError::Timeout) => {
                                let host = rodio::cpal::default_host();
                                let Some(default_dev) = host.default_output_device() else {
                                    continue;
                                };
                                let next_name = device_label(&default_dev);
                                if next_name == current_name {
                                    continue;
                                }
                                if let Some((new_stream, new_handle, opened_name)) =
                                    open_on_device(&default_dev)
                                {
                                    if let Ok(new_sink) = rodio::Sink::try_new(&new_handle) {
                                        if is_paused_bg.load(Ordering::Relaxed) {
                                            new_sink.pause();
                                        }
                                        let new_sink_arc = Arc::new(new_sink);
                                        let old_sink = {
                                            if let Ok(mut guard) = sink_cell.write() {
                                                Some(std::mem::replace(
                                                    &mut *guard,
                                                    Arc::clone(&new_sink_arc),
                                                ))
                                            } else {
                                                None
                                            }
                                        };
                                        if let Some(old) = old_sink {
                                            old.stop();
                                        }
                                        stream = new_stream;
                                        let prev_name = std::mem::replace(
                                            &mut current_name,
                                            opened_name.clone(),
                                        );
                                        if let Ok(mut dev_guard) = dev_cell.write() {
                                            *dev_guard = opened_name.clone();
                                        }
                                        tracing::info!(
                                            from = %prev_name,
                                            to = %opened_name,
                                            "Switched OS audio output device"
                                        );
                                    }
                                }
                            }
                        }
                    }
                    drop(stream);
                });

            if let Err(e) = spawn_res {
                tracing::warn!(error = %e, "Failed to spawn audio output thread");
                return None;
            }

            let (sink, active_device) = init_rx.recv().ok().flatten()?;
            Some(Self {
                sink,
                is_paused,
                active_device,
                _shutdown_tx: shutdown_tx,
            })
        }

        fn current_sink(&self) -> Option<Arc<rodio::Sink>> {
            self.sink.read().ok().map(|g| Arc::clone(&*g))
        }

        /// Name of the active OS audio output device currently receiving playback.
        #[allow(dead_code)]
        pub(crate) fn active_device_name(&self) -> String {
            self.active_device
                .read()
                .map(|g| g.clone())
                .unwrap_or_default()
        }

        /// Resume or start audio playback.
        pub(crate) fn play(&self) {
            self.is_paused.store(false, Ordering::Relaxed);
            if let Some(sink) = self.current_sink() {
                sink.play();
            }
        }

        /// Pause audio playback without clearing queued buffers.
        pub(crate) fn pause(&self) {
            self.is_paused.store(true, Ordering::Relaxed);
            if let Some(sink) = self.current_sink() {
                sink.pause();
            }
        }

        /// Discard all queued and currently playing audio samples.
        pub(crate) fn clear(&self) {
            if let Some(sink) = self.current_sink() {
                sink.clear();
            }
        }

        /// Stop playback immediately.
        pub(crate) fn stop(&self) {
            if let Some(sink) = self.current_sink() {
                sink.stop();
            }
        }

        /// Number of sample buffers currently queued in the sink.
        pub(crate) fn queued_chunks(&self) -> usize {
            self.current_sink().map(|s| s.len()).unwrap_or(0)
        }

        /// Queue interleaved `f32` PCM samples for playback.
        pub(crate) fn append_f32(&self, channels: u16, sample_rate: u32, samples: Vec<f32>) {
            if samples.is_empty() || channels == 0 || sample_rate == 0 {
                return;
            }
            if let Some(sink) = self.current_sink() {
                let source = rodio::buffer::SamplesBuffer::new(channels, sample_rate, samples);
                sink.append(source);
            }
        }
    }

    impl Drop for AudioOutput {
        fn drop(&mut self) {
            self.stop();
        }
    }
}

#[cfg(not(target_os = "android"))]
pub(crate) use desktop::AudioOutput;

/// Android audio playback runs natively in ExoPlayer over `LocalRangeBridge`.
#[cfg(target_os = "android")]
pub(crate) struct AudioOutput;

#[cfg(target_os = "android")]
impl AudioOutput {
    pub(crate) fn try_open() -> Option<Self> {
        None
    }

    #[allow(dead_code)]
    pub(crate) fn active_device_name(&self) -> String {
        String::new()
    }

    pub(crate) fn play(&self) {}

    pub(crate) fn pause(&self) {}

    pub(crate) fn clear(&self) {}

    pub(crate) fn stop(&self) {}

    pub(crate) fn queued_chunks(&self) -> usize {
        0
    }

    pub(crate) fn append_f32(&self, _channels: u16, _sample_rate: u32, _samples: Vec<f32>) {}
}

/// Convert tightly packed little-endian 32-bit IEEE float PCM bytes into `f32` samples.
///
/// Any trailing incomplete bytes (< 4) are ignored.
pub(crate) fn f32le_bytes_to_samples(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|chunk| f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f32le_bytes_decodes_aligned_samples_and_ignores_trailing_bytes() {
        let mut raw = Vec::new();
        raw.extend_from_slice(&0.25f32.to_le_bytes());
        raw.extend_from_slice(&(-0.75f32).to_le_bytes());
        raw.extend_from_slice(&1.0f32.to_le_bytes());
        // Trailing partial bytes
        raw.extend_from_slice(&[0xAA, 0xBB, 0xCC]);

        let decoded = f32le_bytes_to_samples(&raw);
        assert_eq!(decoded.len(), 3);
        assert!((decoded[0] - 0.25).abs() < f32::EPSILON);
        assert!((decoded[1] + 0.75).abs() < f32::EPSILON);
        assert!((decoded[2] - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn try_open_degrades_gracefully_without_panicking() {
        let out = AudioOutput::try_open();
        if let Some(ao) = out {
            let name = ao.active_device_name();
            assert!(!name.is_empty());
            eprintln!("Audio test opened device: {name}");
            ao.pause();
            ao.append_f32(2, 48_000, vec![0.0; 128]);
            ao.clear();
            ao.stop();
        }
    }
}
