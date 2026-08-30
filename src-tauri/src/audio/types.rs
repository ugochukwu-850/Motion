use crate::audio_capture::types::AudioSource;

/// A chunk of interleaved audio samples from a single capture source.
#[derive(Debug, Clone)]
pub struct AudioFrame {
    pub source: AudioSource,
    /// Interleaved f32 samples in [-1.0, 1.0].
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u32,
    /// Unix epoch milliseconds.
    pub timestamp_ms: u64,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
