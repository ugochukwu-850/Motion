use crate::audio_capture::types::AudioSource;

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub struct AudioActivity {
    pub source: AudioSource,
    pub active: bool,
    pub level: f32,
    pub timestamp_ms: u64,
}

pub struct ActivityDetector {
    source: AudioSource,
    active: bool,
    silence_ms: f32,
    hold_ms: f32,
    open_threshold: f32,
    close_threshold: f32,
}

impl ActivityDetector {
    pub fn new(source: AudioSource) -> Self {
        tracing::debug!(?source, "ActivityDetector::new");
        Self {
            source,
            active: false,
            silence_ms: 0.0,
            hold_ms: 300.0,
            // Voice captured through PipeWire is commonly below 0.015 RMS,
            // especially with an input gain managed by the desktop session.
            open_threshold: 0.003,
            close_threshold: 0.0015,
        }
    }

    pub fn process(&mut self, rms: f32, frame_ms: f32, timestamp_ms: u64) -> AudioActivity {
        if self.active {
            if rms < self.close_threshold {
                self.silence_ms += frame_ms;
                if self.silence_ms >= self.hold_ms {
                    tracing::debug!(?self.source, "activity inactive");
                    self.active = false;
                }
            } else {
                self.silence_ms = 0.0;
            }
        } else if rms >= self.open_threshold {
            tracing::debug!(?self.source, rms, "activity active");
            self.active = true;
            self.silence_ms = 0.0;
        }

        AudioActivity {
            source: self.source,
            active: self.active,
            level: rms,
            timestamp_ms,
        }
    }
}
