use std::sync::mpsc;

use crate::audio::types::AudioFrame;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioSource {
    Microphone,
    SystemOutput,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDevice {
    pub name: String,
    pub id: String,
    pub source: AudioSource,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioLevels {
    pub microphone: f32,
    pub system_output: f32,
    pub microphone_frames: u64,
    pub system_output_frames: u64,
}

pub trait AudioCapture: Send + Sync {
    fn init(&mut self) -> Result<(), Box<dyn std::error::Error>>;
    fn devices(&self) -> Vec<AudioDevice>;
    fn is_running(&self) -> bool;
    /// Starts capture and updates the live RMS readings. When `frames` is
    /// provided, each captured block is also sent to the speech/meeting pipeline.
    fn start(
        &mut self,
        frames: Option<mpsc::SyncSender<AudioFrame>>,
    ) -> Result<(), Box<dyn std::error::Error>>;
    fn stop(&mut self) -> Result<(), Box<dyn std::error::Error>>;
    fn get_levels(&self) -> AudioLevels;
}
