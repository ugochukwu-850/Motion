use super::types::AudioCapture;

#[cfg(target_os = "linux")]
use super::linux::LinuxAudioCapture;

pub fn create_audio_capture() -> Box<dyn AudioCapture> {
    tracing::info!("create_audio_capture");
    #[cfg(target_os = "linux")]
    {
        tracing::info!("using LinuxAudioCapture");
        return Box::new(LinuxAudioCapture::new());
    }
    #[cfg(not(target_os = "linux"))]
    {
        panic!("unsupported platform")
    }
}
