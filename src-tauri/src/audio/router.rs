use crate::audio::types::AudioFrame;
use crate::audio_capture::types::AudioSource;

pub trait FrameHandler: Send {
    fn handle(&mut self, frame: &AudioFrame);
}

pub struct AudioRouter {
    microphone: Vec<Box<dyn FrameHandler>>,
    system_output: Vec<Box<dyn FrameHandler>>,
}

impl Default for AudioRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioRouter {
    pub fn new() -> Self {
        tracing::debug!("AudioRouter::new");
        Self {
            microphone: Vec::new(),
            system_output: Vec::new(),
        }
    }

    pub fn add_handler(&mut self, source: AudioSource, handler: Box<dyn FrameHandler>) {
        tracing::debug!(?source, "add_handler");
        match source {
            AudioSource::Microphone => self.microphone.push(handler),
            AudioSource::SystemOutput => self.system_output.push(handler),
        }
    }

    pub fn route(&mut self, frame: &AudioFrame) {
        tracing::trace!(?frame.source, "route");
        match frame.source {
            AudioSource::Microphone => {
                for handler in &mut self.microphone {
                    handler.handle(frame);
                }
            }
            AudioSource::SystemOutput => {
                for handler in &mut self.system_output {
                    handler.handle(frame);
                }
            }
        }
    }
}
