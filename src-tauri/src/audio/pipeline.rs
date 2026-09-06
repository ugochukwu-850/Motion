use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use crate::audio::buffer::RollingBuffer;
use crate::audio::router::{AudioRouter, FrameHandler};
use crate::audio::session::create_session_recorder;
use crate::audio::transcription::{create_transcription_handler, load_whisper_model};
use crate::audio::types::AudioFrame;
use crate::audio_capture::types::AudioSource;
use crate::detection::activity::ActivityDetector;
use crate::detection::meeting::{MeetingConfig, MeetingDetector, MeetingSnapshot};
use crate::detection::vad;
use dirs;
use whisper_rs::{WhisperContext, WhisperContextParameters};

#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
pub struct SourceStatus {
    pub level: f32,
    pub active: bool,
    pub speech: bool,
    pub buffer_ms: u32,
    pub frames_received: u64,
}

#[derive(Debug, Clone, Copy, serde::Serialize)]
pub struct PipelineStatus {
    pub microphone: SourceStatus,
    pub system_output: SourceStatus,
    pub meeting: MeetingSnapshot,
}

impl Default for PipelineStatus {
    fn default() -> Self {
        Self {
            microphone: SourceStatus::default(),
            system_output: SourceStatus::default(),
            meeting: MeetingSnapshot::default(),
        }
    }
}

fn to_mono(frame: &AudioFrame) -> Vec<f32> {
    let channels = frame.channels.max(1) as usize;
    if channels == 1 {
        return frame.samples.clone();
    }
    frame
        .samples
        .chunks_exact(channels)
        .map(|chunk| chunk.iter().sum::<f32>() / channels as f32)
        .collect()
}

fn rms_of(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f32 = samples.iter().map(|s| s * s).sum();
    (sum / samples.len() as f32).sqrt()
}

struct SourcePipeline {
    activity: ActivityDetector,
    vad: Box<dyn vad::VoiceActivityDetector>,
    buffer: Arc<Mutex<RollingBuffer>>,
    level: f32,
    meeting: Arc<Mutex<MeetingDetector>>,
    status: Arc<Mutex<PipelineStatus>>,
}

impl SourcePipeline {
    fn new(
        source: AudioSource,
        buffer: Arc<Mutex<RollingBuffer>>,
        meeting: Arc<Mutex<MeetingDetector>>,
        status: Arc<Mutex<PipelineStatus>>,
    ) -> Self {
        Self {
            activity: ActivityDetector::new(source),
            vad: vad::default_vad(source),
            buffer,
            level: 0.0,
            meeting,
            status,
        }
    }
}

impl FrameHandler for SourcePipeline {
    fn handle(&mut self, frame: &AudioFrame) {
        let source = frame.source;
        let rms = rms_of(&to_mono(frame));
        tracing::trace!(?source, rms, "frame");

        let mono = to_mono(frame);
        let frame_ms = mono.len() as f32 / frame.sample_rate.max(1) as f32 * 1000.0;

        let activity = self.activity.process(rms, frame_ms, frame.timestamp_ms);
        if activity.active {
            tracing::debug!(?source, level = activity.level, "activity active");
        }

        let mono_frame = AudioFrame {
            source: frame.source,
            samples: mono,
            sample_rate: frame.sample_rate,
            channels: 1,
            timestamp_ms: frame.timestamp_ms,
        };

        let vad_result = self.vad.process(&mono_frame);
        if vad_result.speech {
            tracing::debug!(?source, score = vad_result.score, "VAD speech");
        }

        self.buffer.lock().unwrap().push(&mono_frame.samples);
        self.level = self.level * 0.7 + activity.level * 0.3;

        let mut meeting = self.meeting.lock().unwrap();
        meeting.observe(&vad_result);
        let meeting_status = meeting.snapshot();
        drop(meeting);

        tracing::debug!(?meeting_status.phase, confidence = meeting_status.confidence, "meeting phase");

        if let Ok(mut status) = self.status.lock() {
            let source_status = match frame.source {
                AudioSource::Microphone => &mut status.microphone,
                AudioSource::SystemOutput => &mut status.system_output,
            };
            source_status.level = self.level;
            source_status.active = activity.active;
            source_status.speech = vad_result.speech;
            source_status.buffer_ms = self.buffer.lock().unwrap().len_ms();
            source_status.frames_received = source_status.frames_received.saturating_add(1);
            status.meeting = meeting_status;
        }
    }
}

pub fn run_pipeline(rx: Receiver<AudioFrame>, status: Arc<Mutex<PipelineStatus>>) {
    tracing::info!("run_pipeline starting");
    let meeting = Arc::new(Mutex::new(MeetingDetector::new(MeetingConfig::default())));
    let meeting_snapshot = Arc::new(Mutex::new(MeetingSnapshot::default()));

    let mic_buffer = Arc::new(Mutex::new(RollingBuffer::new(48_000, 30_000)));
    let speaker_buffer = Arc::new(Mutex::new(RollingBuffer::new(48_000, 30_000)));

    let whisper = match load_whisper_model(&get_model_path()) {
        Ok(w) => {
            tracing::info!("Whisper model loaded");
            w
        }
        Err(e) => {
            tracing::warn!(error = %e, "Failed to load Whisper model, transcription disabled");
            Arc::new(Mutex::new(
                WhisperContext::new_with_params("", WhisperContextParameters::default()).unwrap()
            ))
        }
    };

    let mut router = AudioRouter::new();
    router.add_handler(
        AudioSource::Microphone,
        Box::new(SourcePipeline::new(
            AudioSource::Microphone,
            mic_buffer.clone(),
            meeting.clone(),
            status.clone(),
        )),
    );
    router.add_handler(
        AudioSource::SystemOutput,
        Box::new(SourcePipeline::new(
            AudioSource::SystemOutput,
            speaker_buffer.clone(),
            meeting.clone(),
            status.clone(),
        )),
    );

    router.add_handler(
        AudioSource::Microphone,
        create_session_recorder(
            mic_buffer.clone(),
            speaker_buffer.clone(),
            meeting_snapshot.clone(),
            status.clone(),
        ),
    );
    router.add_handler(
        AudioSource::SystemOutput,
        create_session_recorder(
            mic_buffer.clone(),
            speaker_buffer.clone(),
            meeting_snapshot.clone(),
            status.clone(),
        ),
    );

    router.add_handler(
        AudioSource::Microphone,
        create_transcription_handler(whisper.clone(), meeting_snapshot.clone()),
    );
    router.add_handler(
        AudioSource::SystemOutput,
        create_transcription_handler(whisper, meeting_snapshot),
    );

    let mut count = 0u64;
    while let Ok(frame) = rx.recv() {
        count += 1;
        if count % 1000 == 0 {
            tracing::debug!(count, "frames processed");
        }
        router.route(&frame);
    }
    tracing::info!(count, "run_pipeline ended");
}

fn get_model_path() -> String {
    std::env::var("WHISPER_MODEL_PATH")
        .unwrap_or_else(|_| {
            dirs::data_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("motion")
                .join("models")
                .join("ggml-base.bin")
                .to_string_lossy()
                .to_string()
        })
}
