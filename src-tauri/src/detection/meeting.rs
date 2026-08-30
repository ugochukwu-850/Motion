use crate::audio_capture::types::AudioSource;
use crate::detection::vad::VadResult;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MeetingPhase {
    Idle,
    Candidate,
    Active,
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct MeetingSnapshot {
    pub phase: MeetingPhase,
    pub confidence: f32,
    pub started_at_ms: Option<u64>,
}

impl Default for MeetingSnapshot {
    fn default() -> Self {
        Self {
            phase: MeetingPhase::Idle,
            confidence: 0.0,
            started_at_ms: None,
        }
    }
}

pub struct MeetingConfig {
    pub candidate_speech_ms: u32,
    pub candidate_evidence_ms: u32,
    pub candidate_reset_ms: u64,
    pub active_timeout_ms: u64,
}

impl Default for MeetingConfig {
    fn default() -> Self {
        Self {
            candidate_speech_ms: 800,
            candidate_evidence_ms: 2500,
            candidate_reset_ms: 3000,
            active_timeout_ms: 30_000,
        }
    }
}

pub struct MeetingDetector {
    config: MeetingConfig,
    phase: MeetingPhase,
    speech_ms: u32,
    last_speech_ms: u64,
    last_mic_speech_ms: u64,
    last_speaker_speech_ms: u64,
    last_ts: u64,
    started_at_ms: Option<u64>,
}

impl MeetingDetector {
    pub fn new(config: MeetingConfig) -> Self {
        tracing::debug!("MeetingDetector::new");
        Self {
            config,
            phase: MeetingPhase::Idle,
            speech_ms: 0,
            last_speech_ms: 0,
            last_mic_speech_ms: 0,
            last_speaker_speech_ms: 0,
            last_ts: 0,
            started_at_ms: None,
        }
    }

    pub fn observe(&mut self, ev: &VadResult) {
        let ts = ev.timestamp_ms.max(self.last_ts);
        self.last_ts = ts;

        if ev.speech {
            self.last_speech_ms = ts;
            match ev.source {
                AudioSource::Microphone => self.last_mic_speech_ms = ts,
                AudioSource::SystemOutput => self.last_speaker_speech_ms = ts,
            }
            let add = ev.frame_ms.round().min(500.0) as u32;
            match self.phase {
                MeetingPhase::Idle | MeetingPhase::Candidate => {
                    self.speech_ms = self.speech_ms.saturating_add(add);
                }
                MeetingPhase::Active => {}
            }
        }

        let prev = self.phase;
        match self.phase {
            MeetingPhase::Idle => {
                if self.speech_ms >= self.config.candidate_speech_ms {
                    self.phase = MeetingPhase::Candidate;
                    tracing::debug!("meeting: IDLE -> CANDIDATE");
                } else if self.silenced_for(ts) > self.config.candidate_reset_ms {
                    self.speech_ms = 0;
                }
            }
            MeetingPhase::Candidate => {
                if self.speech_ms >= self.config.candidate_evidence_ms {
                    self.phase = MeetingPhase::Active;
                    self.started_at_ms = Some(ts);
                    self.speech_ms = 0;
                    tracing::debug!("meeting: CANDIDATE -> ACTIVE");
                } else if self.silenced_for(ts) > self.config.candidate_reset_ms {
                    self.phase = MeetingPhase::Idle;
                    self.speech_ms = 0;
                    tracing::debug!("meeting: CANDIDATE -> IDLE");
                }
            }
            MeetingPhase::Active => {
                if self.silenced_for(ts) > self.config.active_timeout_ms {
                    self.phase = MeetingPhase::Idle;
                    self.started_at_ms = None;
                    self.speech_ms = 0;
                    tracing::debug!("meeting: ACTIVE -> IDLE");
                }
            }
        }
        if self.phase != prev {
            tracing::debug!(?self.phase, "meeting phase changed");
        }
    }

    pub fn snapshot(&self) -> MeetingSnapshot {
        let ts = self.last_ts;
        let confidence = match self.phase {
            MeetingPhase::Idle => {
                let ratio = self.speech_ms as f32 / self.config.candidate_speech_ms.max(1) as f32;
                (ratio * 0.45).min(0.45)
            }
            MeetingPhase::Candidate => {
                let ratio = self.speech_ms as f32 / self.config.candidate_evidence_ms.max(1) as f32;
                let mut c = 0.5 + ratio * 0.3;
                if self.both_sources_recent(ts) {
                    c += 0.05;
                }
                c.min(0.84)
            }
            MeetingPhase::Active => {
                let started = self.started_at_ms.unwrap_or(ts);
                let dur = ts.saturating_sub(started) as f32;
                let mut c = 0.85 + (dur / 120_000.0).min(1.0) * 0.15;
                if self.both_sources_recent(ts) {
                    c += 0.03;
                }
                c.min(1.0)
            }
        };

        MeetingSnapshot {
            phase: self.phase,
            confidence,
            started_at_ms: self.started_at_ms,
        }
    }

    fn silenced_for(&self, ts: u64) -> u64 {
        if self.last_speech_ms == 0 {
            return u64::MAX;
        }
        ts.saturating_sub(self.last_speech_ms)
    }

    fn both_sources_recent(&self, ts: u64) -> bool {
        let recent = 15_000;
        self.last_mic_speech_ms > 0
            && self.last_speaker_speech_ms > 0
            && ts.saturating_sub(self.last_mic_speech_ms) <= recent
            && ts.saturating_sub(self.last_speaker_speech_ms) <= recent
    }
}
