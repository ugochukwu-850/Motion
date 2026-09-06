use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::audio::router::FrameHandler;
use crate::audio::types::AudioFrame;
use crate::audio_capture::types::AudioSource;
use crate::detection::meeting::MeetingSnapshot;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

const CHUNK_DURATION_MS: u32 = 15_000;
const SAMPLE_RATE: u32 = 16_000;

struct TranscriptionWriter {
    file: BufWriter<File>,
}

impl TranscriptionWriter {
    fn new(session_dir: &Path) -> Result<Self, String> {
        let path = session_dir.join("transcript.jsonl");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            file: BufWriter::new(file),
        })
    }

    fn write_segment(&mut self, ts_ms: u64, source: &str, text: &str) -> Result<(), String> {
        let entry = serde_json::json!({
            "ts": ts_ms,
            "source": source,
            "text": text,
        });
        let line = serde_json::to_string(&entry).map_err(|e| e.to_string())?;
        writeln!(self.file, "{}", line).map_err(|e| e.to_string())?;
        self.file.flush().map_err(|e| e.to_string())
    }
}

struct SourceTranscriber {
    source: AudioSource,
    buffer: VecDeque<f32>,
    accumulated_ms: u32,
    session_dir: Option<PathBuf>,
    writer: Option<TranscriptionWriter>,
    whisper: Arc<Mutex<WhisperContext>>,
    last_transcribe_ms: u64,
}

impl SourceTranscriber {
    fn new(source: AudioSource, whisper: Arc<Mutex<WhisperContext>>) -> Self {
        Self {
            source,
            buffer: VecDeque::new(),
            accumulated_ms: 0,
            session_dir: None,
            writer: None,
            whisper,
            last_transcribe_ms: 0,
        }
    }

    fn set_session_dir(&mut self, session_dir: PathBuf) -> Result<(), String> {
        self.session_dir = Some(session_dir.clone());
        self.writer = Some(TranscriptionWriter::new(&session_dir)?);
        self.buffer.clear();
        self.accumulated_ms = 0;
        Ok(())
    }

    fn clear_session(&mut self) {
        self.session_dir = None;
        self.writer = None;
        self.buffer.clear();
        self.accumulated_ms = 0;
    }

    fn push_samples(&mut self, samples: &[f32], sample_rate: u32) {
        let resampled = if sample_rate != SAMPLE_RATE {
            resample(samples, sample_rate, SAMPLE_RATE)
        } else {
            samples.to_vec()
        };
        self.buffer.extend(resampled);
        self.accumulated_ms += (samples.len() as f32 / sample_rate as f32 * 1000.0) as u32;
    }

    fn try_transcribe(&mut self, timestamp_ms: u64) -> Result<(), String> {
        if self.accumulated_ms < CHUNK_DURATION_MS {
            return Ok(());
        }

        let samples: Vec<f32> = self.buffer.drain(..).collect();
        if samples.is_empty() {
            return Ok(());
        }

        self.accumulated_ms = 0;

        let text = transcribe_audio(&self.whisper, &samples)?;
        let source_str = self.source_str();

        if let Some(writer) = &mut self.writer {
            writer.write_segment(timestamp_ms, source_str, &text)?;
        }

        self.last_transcribe_ms = timestamp_ms;
        Ok(())
    }

    fn flush_remaining(&mut self, timestamp_ms: u64) -> Result<(), String> {
        if !self.buffer.is_empty() {
            let samples: Vec<f32> = self.buffer.drain(..).collect();
            if !samples.is_empty() {
                let text = transcribe_audio(&self.whisper, &samples)?;
                let source_str = self.source_str();
                if let Some(writer) = &mut self.writer {
                    writer.write_segment(timestamp_ms, source_str, &text)?;
                }
            }
        }
        Ok(())
    }

    fn source_str(&self) -> &'static str {
        match self.source {
            AudioSource::Microphone => "microphone",
            AudioSource::SystemOutput => "system",
        }
    }
}

fn resample(input: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if from_rate == to_rate {
        return input.to_vec();
    }
    let ratio = from_rate as f32 / to_rate as f32;
    let out_len = (input.len() as f32 / ratio).ceil() as usize;
    let mut output = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let src_idx = i as f32 * ratio;
        let idx = src_idx as usize;
        let frac = src_idx - idx as f32;
        if idx + 1 < input.len() {
            let v = input[idx] * (1.0 - frac) + input[idx + 1] * frac;
            output.push(v);
        } else if idx < input.len() {
            output.push(input[idx]);
        }
    }
    output
}

fn transcribe_audio(whisper: &Arc<Mutex<WhisperContext>>, samples: &[f32]) -> Result<String, String> {
    let ctx = whisper.lock().map_err(|e| e.to_string())?;
    let mut state = ctx.create_state().map_err(|e| e.to_string())?;

    let params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });

    state.full(params, samples).map_err(|e| e.to_string())?;

    let num_segments = state.full_n_segments();
    let mut text = String::new();
    for i in 0..num_segments {
        if let Some(segment) = state.get_segment(i) {
            text.push_str(&segment.to_string());
        }
    }
    Ok(text.trim().to_string())
}

pub struct TranscriptionHandler {
    mic_transcriber: SourceTranscriber,
    speaker_transcriber: SourceTranscriber,
    meeting_snapshot: Arc<Mutex<MeetingSnapshot>>,
    #[allow(dead_code)]
    whisper: Arc<Mutex<WhisperContext>>,
}

impl TranscriptionHandler {
    pub fn new(whisper: Arc<Mutex<WhisperContext>>, meeting_snapshot: Arc<Mutex<MeetingSnapshot>>) -> Self {
        let whisper_clone = whisper.clone();
        let whisper_clone2 = whisper.clone();
        Self {
            mic_transcriber: SourceTranscriber::new(AudioSource::Microphone, whisper_clone),
            speaker_transcriber: SourceTranscriber::new(AudioSource::SystemOutput, whisper_clone2),
            meeting_snapshot,
            whisper,
        }
    }

    fn check_session(&mut self) {
        let (phase, started_at) = {
            let snapshot = self.meeting_snapshot.lock().unwrap();
            (snapshot.phase, snapshot.started_at_ms)
        };

        match phase {
            crate::detection::meeting::MeetingPhase::Active => {
                if self.mic_transcriber.session_dir.is_none() {
                    if let Some(started_at_ms) = started_at {
                        let base_dir = dirs::data_dir()
                            .unwrap_or_else(|| PathBuf::from("."))
                            .join("motion")
                            .join("sessions");
                        let session_dir = base_dir.join(format!("session_{}", started_at_ms));
                        if session_dir.exists() {
                            let _ = self.mic_transcriber.set_session_dir(session_dir.clone());
                            let _ = self.speaker_transcriber.set_session_dir(session_dir);
                        }
                    }
                }
            }
            crate::detection::meeting::MeetingPhase::Idle => {
                if self.mic_transcriber.session_dir.is_some() {
                    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
                    let _ = self.mic_transcriber.flush_remaining(now_ms);
                    let _ = self.speaker_transcriber.flush_remaining(now_ms);
                    self.mic_transcriber.clear_session();
                    self.speaker_transcriber.clear_session();
                }
            }
            _ => {}
        }
    }
}

impl FrameHandler for TranscriptionHandler {
    fn handle(&mut self, frame: &AudioFrame) {
        self.check_session();

        match frame.source {
            AudioSource::Microphone => {
                self.mic_transcriber.push_samples(&frame.samples, frame.sample_rate);
                let _ = self.mic_transcriber.try_transcribe(frame.timestamp_ms);
            }
            AudioSource::SystemOutput => {
                self.speaker_transcriber.push_samples(&frame.samples, frame.sample_rate);
                let _ = self.speaker_transcriber.try_transcribe(frame.timestamp_ms);
            }
        }
    }
}

pub fn create_transcription_handler(
    whisper: Arc<Mutex<WhisperContext>>,
    meeting_snapshot: Arc<Mutex<MeetingSnapshot>>,
) -> Box<dyn FrameHandler> {
    Box::new(TranscriptionHandler::new(whisper, meeting_snapshot))
}

pub fn load_whisper_model(model_path: &str) -> Result<Arc<Mutex<WhisperContext>>, String> {
    let params = WhisperContextParameters::default();
    let ctx = WhisperContext::new_with_params(model_path, params).map_err(|e| e.to_string())?;
    Ok(Arc::new(Mutex::new(ctx)))
}