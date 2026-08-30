use crate::audio::types::AudioFrame;
use crate::audio_capture::types::AudioSource;

#[derive(Debug, Clone, Copy)]
pub struct VadResult {
    pub source: AudioSource,
    pub speech: bool,
    #[allow(dead_code)]
    pub score: f32,
    pub timestamp_ms: u64,
    pub frame_ms: f32,
}

pub trait VoiceActivityDetector: Send {
    fn process(&mut self, frame: &AudioFrame) -> VadResult;
    #[allow(dead_code)]
    fn reset(&mut self);
}

pub struct EnergyVad {
    source: AudioSource,
    noise_floor: f32,
    speech: bool,
    silence_ms: f32,
    speech_ms: f32,
    enter_snr: f32,
    exit_snr: f32,
    min_level: f32,
    hangover_ms: f32,
    min_speech_ms: f32,
}

impl EnergyVad {
    pub fn new(source: AudioSource) -> Self {
        tracing::debug!(?source, "EnergyVad::new");
        Self {
            source,
            noise_floor: 0.003,
            speech: false,
            silence_ms: 0.0,
            speech_ms: 0.0,
            enter_snr: 3.0,
            exit_snr: 1.8,
            min_level: 0.002,
            hangover_ms: 400.0,
            min_speech_ms: 100.0,
        }
    }

    fn rms_of(frame: &AudioFrame) -> f32 {
        if frame.samples.is_empty() {
            return 0.0;
        }
        let sum: f32 = frame.samples.iter().map(|s| s * s).sum();
        (sum / frame.samples.len() as f32).sqrt()
    }
}

impl VoiceActivityDetector for EnergyVad {
    fn process(&mut self, frame: &AudioFrame) -> VadResult {
        let rms = Self::rms_of(frame);
        let frame_ms = frame.samples.len() as f32 / frame.sample_rate.max(1) as f32 * 1000.0;

        if self.speech {
            self.noise_floor = self.noise_floor * 0.999 + rms * 0.001;
        } else if rms < self.noise_floor {
            self.noise_floor = self.noise_floor * 0.7 + rms * 0.3;
        } else {
            self.noise_floor = self.noise_floor * 0.995 + rms * 0.005;
        }

        let floor = self.noise_floor.max(1e-5);
        let snr = rms / floor;

        if self.speech {
            if rms < self.min_level || snr < self.exit_snr {
                self.silence_ms += frame_ms;
                if self.silence_ms >= self.hangover_ms {
                    tracing::debug!(?self.source, "VAD speech ended");
                    self.speech = false;
                    self.silence_ms = 0.0;
                }
            } else {
                self.silence_ms = 0.0;
            }
        } else if rms >= self.min_level && snr >= self.enter_snr {
            self.speech_ms += frame_ms;
            if self.speech_ms >= self.min_speech_ms {
                tracing::debug!(?self.source, "VAD speech started");
                self.speech = true;
                self.speech_ms = 0.0;
            }
        } else {
            self.speech_ms = 0.0;
        }

        let score = ((snr - 1.0) / (self.enter_snr * 2.0 - 1.0)).clamp(0.0, 1.0);

        VadResult {
            source: self.source,
            speech: self.speech,
            score,
            timestamp_ms: frame.timestamp_ms,
            frame_ms,
        }
    }

    fn reset(&mut self) {
        tracing::debug!(?self.source, "EnergyVad reset");
        self.speech = false;
        self.silence_ms = 0.0;
        self.speech_ms = 0.0;
        self.noise_floor = 0.003;
    }
}

pub fn default_vad(source: AudioSource) -> Box<dyn VoiceActivityDetector> {
    Box::new(EnergyVad::new(source))
}
