use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::audio::buffer::RollingBuffer;
use crate::audio::router::FrameHandler;
use crate::audio::types::AudioFrame;
use crate::audio_capture::types::AudioSource;
use crate::detection::meeting::{MeetingPhase, MeetingSnapshot};
use hound;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RecorderState {
    Idle,
    Recording,
}

struct WavWriter {
    writer: hound::WavWriter<BufWriter<File>>,
    #[allow(dead_code)]
    sample_rate: u32,
    #[allow(dead_code)]
    channels: u16,
    #[allow(dead_code)]
    start_time_ms: u64,
    samples_written: u64,
}

impl WavWriter {
    fn new(path: &Path, sample_rate: u32, channels: u16, start_time_ms: u64) -> Result<Self, String> {
        let spec = hound::WavSpec {
            channels,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let writer = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
        Ok(Self {
            writer,
            sample_rate,
            channels,
            start_time_ms,
            samples_written: 0,
        })
    }

    fn write_samples(&mut self, samples: &[f32]) -> Result<(), String> {
        for sample in samples {
            let s = (sample.clamp(-1.0, 1.0) * 32767.0) as i16;
            self.writer.write_sample(s).map_err(|e| e.to_string())?;
            self.samples_written += 1;
        }
        Ok(())
    }

    #[allow(dead_code)]
    fn duration_ms(&self) -> u64 {
        (self.samples_written as f64 / self.sample_rate as f64 * 1000.0) as u64
    }

    fn finalize(self) -> Result<(), String> {
        self.writer.finalize().map_err(|e| e.to_string())
    }
}

struct SourceRecorder {
    source: AudioSource,
    buffer: Arc<Mutex<RollingBuffer>>,
    writer: Option<WavWriter>,
    state: RecorderState,
    session_start_ms: Option<u64>,
    sample_rate: u32,
    channels: u16,
}

impl SourceRecorder {
    fn new(source: AudioSource, buffer: Arc<Mutex<RollingBuffer>>) -> Self {
        Self {
            source,
            buffer,
            writer: None,
            state: RecorderState::Idle,
            session_start_ms: None,
            sample_rate: 48_000,
            channels: 1,
        }
    }

    fn start_recording(&mut self, session_dir: &Path, session_start_ms: u64) -> Result<(), String> {
        let filename = match self.source {
            AudioSource::Microphone => "mic.wav",
            AudioSource::SystemOutput => "system.wav",
        };
        let path = session_dir.join(filename);

        let mut writer = WavWriter::new(&path, self.sample_rate, self.channels, session_start_ms)?;

        let pre_roll = {
            let buf = self.buffer.lock().unwrap();
            buf.snapshot()
        };

        if !pre_roll.is_empty() {
            writer.write_samples(&pre_roll)?;
        }

        self.writer = Some(writer);
        self.state = RecorderState::Recording;
        self.session_start_ms = Some(session_start_ms);
        Ok(())
    }

    fn handle_frame(&mut self, frame: &AudioFrame) -> Result<(), String> {
        if let Some(writer) = &mut self.writer {
            writer.write_samples(&frame.samples)?;
        }
        Ok(())
    }

    fn stop_recording(&mut self) -> Result<(), String> {
        if let Some(writer) = self.writer.take() {
            writer.finalize()?;
        }
        self.state = RecorderState::Idle;
        self.session_start_ms = None;
        Ok(())
    }

    fn is_recording(&self) -> bool {
        matches!(self.state, RecorderState::Recording)
    }
}

pub struct SessionRecorder {
    mic_recorder: SourceRecorder,
    speaker_recorder: SourceRecorder,
    session_dir: Option<PathBuf>,
    meeting_snapshot: Arc<Mutex<MeetingSnapshot>>,
    status: Arc<Mutex<crate::audio::pipeline::PipelineStatus>>,
}

impl SessionRecorder {
    pub fn new(
        mic_buffer: Arc<Mutex<RollingBuffer>>,
        speaker_buffer: Arc<Mutex<RollingBuffer>>,
        meeting_snapshot: Arc<Mutex<MeetingSnapshot>>,
        status: Arc<Mutex<crate::audio::pipeline::PipelineStatus>>,
    ) -> Self {
        Self {
            mic_recorder: SourceRecorder::new(AudioSource::Microphone, mic_buffer),
            speaker_recorder: SourceRecorder::new(AudioSource::SystemOutput, speaker_buffer),
            session_dir: None,
            meeting_snapshot,
            status,
        }
    }

    fn ensure_session_dir(&mut self) -> Result<PathBuf, String> {
        let base_dir = dirs::data_dir()
            .ok_or("Could not determine data directory")?
            .join("motion")
            .join("sessions");
        std::fs::create_dir_all(&base_dir).map_err(|e| e.to_string())?;

        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_millis();
        let session_dir = base_dir.join(format!("session_{}", timestamp));
        std::fs::create_dir_all(&session_dir).map_err(|e| e.to_string())?;

        Ok(session_dir)
    }

    fn write_metadata(&self, session_dir: &Path, started_at_ms: u64, ended_at_ms: u64) -> Result<(), String> {
        let metadata = serde_json::json!({
            "started_at": started_at_ms,
            "ended_at": ended_at_ms,
            "sources": ["microphone", "system"],
            "sample_rate": 48000,
            "channels": 1,
        });
        let path = session_dir.join("metadata.json");
        std::fs::write(path, serde_json::to_string_pretty(&metadata).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())
    }

    fn check_meeting_phase(&mut self) {
        let snapshot = self.meeting_snapshot.lock().unwrap();
        let phase = snapshot.phase;
        drop(snapshot);

        match phase {
            MeetingPhase::Active => {
                if !self.mic_recorder.is_recording() {
                    let session_dir = match self.ensure_session_dir() {
                        Ok(dir) => dir,
                        Err(e) => {
                            tracing::error!(error = %e, "Failed to create session directory");
                            return;
                        }
                    };

                    let started_at_ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0);

                    if let Err(e) = self.mic_recorder.start_recording(&session_dir, started_at_ms) {
                        tracing::error!(error = %e, "Failed to start mic recording");
                        return;
                    }
                    if let Err(e) = self.speaker_recorder.start_recording(&session_dir, started_at_ms) {
                        tracing::error!(error = %e, "Failed to start speaker recording");
                        let _ = self.mic_recorder.stop_recording();
                        return;
                    }

                    self.session_dir = Some(session_dir.clone());

                    if let Ok(mut status) = self.status.lock() {
                        status.meeting.started_at_ms = Some(started_at_ms);
                    }

                    tracing::info!(path = ?session_dir, "Session recording started");
                }
            }
            MeetingPhase::Idle => {
                if self.mic_recorder.is_recording() {
                    let ended_at_ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis() as u64)
                        .unwrap_or(0);

                    if let Err(e) = self.mic_recorder.stop_recording() {
                        tracing::error!(error = %e, "Failed to stop mic recording");
                    }
                    if let Err(e) = self.speaker_recorder.stop_recording() {
                        tracing::error!(error = %e, "Failed to stop speaker recording");
                    }

                    if let Some(session_dir) = self.session_dir.take() {
                        if let Err(e) = self.write_metadata(&session_dir, 
                            self.mic_recorder.session_start_ms.unwrap_or(0), 
                            ended_at_ms) {
                            tracing::error!(error = %e, "Failed to write metadata");
                        }
                        tracing::info!(path = ?session_dir, "Session recording finalized");
                    }

                    if let Ok(mut status) = self.status.lock() {
                        status.meeting.started_at_ms = None;
                    }
                }
            }
            MeetingPhase::Candidate => {}
        }
    }
}

impl FrameHandler for SessionRecorder {
    fn handle(&mut self, frame: &AudioFrame) {
        self.check_meeting_phase();

        match frame.source {
            AudioSource::Microphone => {
                if let Err(e) = self.mic_recorder.handle_frame(frame) {
                    tracing::error!(error = %e, "Error writing mic frame");
                }
            }
            AudioSource::SystemOutput => {
                if let Err(e) = self.speaker_recorder.handle_frame(frame) {
                    tracing::error!(error = %e, "Error writing speaker frame");
                }
            }
        }
    }
}

pub fn create_session_recorder(
    mic_buffer: Arc<Mutex<RollingBuffer>>,
    speaker_buffer: Arc<Mutex<RollingBuffer>>,
    meeting_snapshot: Arc<Mutex<MeetingSnapshot>>,
    status: Arc<Mutex<crate::audio::pipeline::PipelineStatus>>,
) -> Box<dyn FrameHandler> {
    Box::new(SessionRecorder::new(
        mic_buffer,
        speaker_buffer,
        meeting_snapshot,
        status,
    ))
}