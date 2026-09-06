use super::types::{AudioCapture, AudioDevice, AudioLevels, AudioSource};
use crate::audio::types::{now_ms, AudioFrame};
use pipewire as pw;
use pw::properties::properties;
use pw::spa::param::format::{MediaSubtype, MediaType};
use pw::spa::param::format_utils;
use pw::spa::pod::Pod;
use std::mem;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

type LevelCell = Arc<AtomicU32>;

struct SharedState {
    mic: LevelCell,
    speaker: LevelCell,
    stop: Arc<AtomicBool>,
    mic_frames_seen: Arc<AtomicU64>,
    speaker_frames_seen: Arc<AtomicU64>,
    frame_tx: Option<mpsc::SyncSender<AudioFrame>>,
}

impl Clone for SharedState {
    fn clone(&self) -> Self {
        Self {
            mic: self.mic.clone(),
            speaker: self.speaker.clone(),
            stop: self.stop.clone(),
            mic_frames_seen: self.mic_frames_seen.clone(),
            speaker_frames_seen: self.speaker_frames_seen.clone(),
            frame_tx: self.frame_tx.clone(),
        }
    }
}

impl SharedState {
    fn new(frame_tx: Option<mpsc::SyncSender<AudioFrame>>) -> Self {
        Self {
            mic: Arc::new(AtomicU32::new(0.0_f32.to_bits())),
            speaker: Arc::new(AtomicU32::new(0.0_f32.to_bits())),
            stop: Arc::new(AtomicBool::new(false)),
            mic_frames_seen: Arc::new(AtomicU64::new(0)),
            speaker_frames_seen: Arc::new(AtomicU64::new(0)),
            frame_tx,
        }
    }

    fn load(cell: &LevelCell) -> f32 {
        f32::from_bits(cell.load(Ordering::Relaxed))
    }

    fn reset(cell: &LevelCell) {
        cell.store(0.0_f32.to_bits(), Ordering::Relaxed);
    }
}

struct StreamContext {
    level: LevelCell,
    source: AudioSource,
    frames_seen: Arc<AtomicU64>,
    frame_tx: Option<mpsc::SyncSender<AudioFrame>>,
    sample_rate: AtomicU32,
    channels: AtomicU32,
}

fn samples_from_bytes(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(mem::size_of::<f32>())
        .filter_map(|chunk| {
            let sample = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
            sample.is_finite().then_some(sample)
        })
        .collect()
}
fn rms_into(cell: &LevelCell, samples: &[f32]) {
    if samples.is_empty() {
        cell.store(0.0_f32.to_bits(), Ordering::Relaxed);
        return;
    }
    let sum = samples.iter().map(|sample| sample * sample).sum::<f32>();
    let rms = (sum / samples.len() as f32).sqrt();
    cell.store(rms.to_bits(), Ordering::Relaxed);
}

fn build_format_params() -> Vec<u8> {
    let mut audio_info = pw::spa::param::audio::AudioInfoRaw::new();
    audio_info.set_format(pw::spa::param::audio::AudioFormat::F32LE);

    let obj = pw::spa::pod::Object {
        type_: pw::spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: pw::spa::param::ParamType::EnumFormat.as_raw(),
        properties: audio_info.into(),
    };

    let (values, _) = pw::spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &pw::spa::pod::Value::Object(obj),
    )
    .expect("failed to serialize audio format pod");

    values.into_inner()
}

fn create_capture_stream(
    core: &pw::core::Core,
    name: &str,
    capture_sink: bool,
    ctx: StreamContext,
) -> Result<
    (
        pw::stream::Stream,
        pw::stream::StreamListener<StreamContext>,
    ),
    pw::Error,
> {
    tracing::info!(name, capture_sink, "creating capture stream");
    let mut props = properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Music",
        *pw::keys::NODE_NAME => format!("motion.{name}"),
        // WirePlumber remembers target and volume state for a stable node
        // name. A disconnected or muted remembered target leaves a capture
        // stream open without ever receiving buffers, so always use the
        // current default devices for this monitor session.
        "state.restore-target" => "false",
        "state.restore-props" => "false",
    };

    if capture_sink {
        props.insert(*pw::keys::STREAM_CAPTURE_SINK, "true");
    }

    let stream = pw::stream::Stream::new(core, name, props).map_err(|e| {
        tracing::error!(name, error = %e, "Stream::new FAILED");
        e
    })?;
    tracing::info!(name, "stream.new OK");

    let listener = stream
        .add_local_listener_with_user_data(ctx)
        .state_changed(|stream, ctx, old, new| {
            tracing::info!(
                ?ctx.source,
                ?old,
                ?new,
                node_id = stream.node_id(),
                "PipeWire stream state changed"
            );
        })
        .param_changed(|_, ctx, id, param| {
            let Some(param) = param else {
                return;
            };
            if id != pw::spa::param::ParamType::Format.as_raw() {
                return;
            }

            let Ok((media_type, media_subtype)) = format_utils::parse_format(param) else {
                return;
            };
            if media_type != MediaType::Audio || media_subtype != MediaSubtype::Raw {
                return;
            }

            let mut info = pw::spa::param::audio::AudioInfoRaw::new();
            if info.parse(param).is_ok() {
                ctx.sample_rate.store(info.rate(), Ordering::Relaxed);
                ctx.channels.store(info.channels() as u32, Ordering::Relaxed);
                tracing::info!(
                    ?ctx.source,
                    rate = info.rate(),
                    channels = info.channels(),
                    "PipeWire capture format negotiated"
                );
            }
        })
        .process(|stream, ctx| match stream.dequeue_buffer() {
            None => {}
            Some(mut buffer) => {
                let datas = buffer.datas_mut();
                if datas.is_empty() {
                    return;
                }
                let data = &mut datas[0];
                let size = data.chunk().size() as usize;
                if size == 0 {
                    return;
                }
                if let Some(samples) = data.data() {
                    let bytes = &samples[..size.min(samples.len())];
                    let parsed = samples_from_bytes(bytes);

                    // Keep the callback intentionally small and RT-safe:
                    // compute the current RMS value and return the PipeWire
                    // buffer immediately.
                    rms_into(&ctx.level, &parsed);
                    if let Some(tx) = &ctx.frame_tx {
                        if !parsed.is_empty() {
                            let frame = AudioFrame {
                                source: ctx.source,
                                samples: parsed,
                                sample_rate: ctx.sample_rate.load(Ordering::Relaxed).max(1),
                                channels: ctx.channels.load(Ordering::Relaxed).max(1),
                                timestamp_ms: now_ms(),
                            };
                            let _ = tx.try_send(frame);
                        }
                    }

                    let frame_number = ctx.frames_seen.fetch_add(1, Ordering::Relaxed) + 1;
                    if frame_number == 1 {
                        tracing::info!(?ctx.source, rms = SharedState::load(&ctx.level), "first audio frame received");
                    }
                }
            }
        })
        .register()?;

    Ok((stream, listener))
}

fn run_capture(state: SharedState, ready: mpsc::Sender<Result<(), String>>) {
    tracing::info!("run_capture: creating mainloop");
    let result = (|| -> Result<(), pw::Error> {
        tracing::info!("creating MainLoop");
        let mainloop = match pw::main_loop::MainLoop::new(None) {
            Ok(ml) => {
                tracing::info!("MainLoop created");
                ml
            }
            Err(e) => {
                tracing::error!(error = %e, "MainLoop::new FAILED");
                return Err(e);
            }
        };

        tracing::info!("creating Context");
        let context = match pw::context::Context::new(&mainloop) {
            Ok(ctx) => {
                tracing::info!("Context created");
                ctx
            }
            Err(e) => {
                tracing::error!(error = %e, "Context::new FAILED");
                return Err(e);
            }
        };

        tracing::info!("connecting Context");
        let core = match context.connect(None) {
            Ok(c) => {
                tracing::info!("Context connected");
                c
            }
            Err(e) => {
                tracing::error!(error = %e, "context.connect FAILED");
                return Err(e);
            }
        };

        let mic_ctx = StreamContext {
            level: state.mic.clone(),
            source: AudioSource::Microphone,
            frames_seen: state.mic_frames_seen.clone(),
            frame_tx: state.frame_tx.clone(),
            sample_rate: AtomicU32::new(48_000),
            channels: AtomicU32::new(2),
        };
        let speaker_ctx = StreamContext {
            level: state.speaker.clone(),
            source: AudioSource::SystemOutput,
            frames_seen: state.speaker_frames_seen.clone(),
            frame_tx: state.frame_tx.clone(),
            sample_rate: AtomicU32::new(48_000),
            channels: AtomicU32::new(2),
        };

        tracing::info!("creating mic stream");
        let (mic_stream, _mic_listener) =
            match create_capture_stream(&core, "mic-capture", false, mic_ctx) {
                Ok(s) => s,
                Err(e) => {
                    tracing::error!(error = %e, "mic stream creation FAILED");
                    return Err(e);
                }
            };
        tracing::info!("mic stream created OK");

        tracing::info!("creating speaker stream");
        let (speaker_stream, _speaker_listener) =
            match create_capture_stream(&core, "system-capture", true, speaker_ctx) {
                Ok(s) => s,
                Err(e) => {
                    tracing::error!(error = %e, "speaker stream creation FAILED");
                    return Err(e);
                }
            };
        tracing::info!("speaker stream created OK");

        let mic_values = build_format_params();
        let mic_pod = Pod::from_bytes(&mic_values).ok_or(pw::Error::CreationFailed)?;
        let mut mic_params = [mic_pod];
        tracing::info!("connecting mic stream");
        if let Err(e) = mic_stream.connect(
            pw::spa::utils::Direction::Input,
            None,
            pw::stream::StreamFlags::AUTOCONNECT
                | pw::stream::StreamFlags::MAP_BUFFERS
                | pw::stream::StreamFlags::RT_PROCESS,
            &mut mic_params,
        ) {
            tracing::error!(error = %e, "mic stream.connect FAILED");
            return Err(e);
        }
        tracing::info!("mic stream connected");

        let speaker_values = build_format_params();
        let speaker_pod = Pod::from_bytes(&speaker_values).ok_or(pw::Error::CreationFailed)?;
        let mut speaker_params = [speaker_pod];
        tracing::info!("connecting speaker stream");
        if let Err(e) = speaker_stream.connect(
            pw::spa::utils::Direction::Input,
            None,
            pw::stream::StreamFlags::AUTOCONNECT
                | pw::stream::StreamFlags::MAP_BUFFERS
                | pw::stream::StreamFlags::RT_PROCESS,
            &mut speaker_params,
        ) {
            tracing::error!(error = %e, "speaker stream.connect FAILED");
            return Err(e);
        }
        tracing::info!("speaker stream connected");

        let _ = ready.send(Ok(()));
        tracing::info!("capture ready, entering mainloop");

        let stop_flag = state.stop.clone();
        let ml = mainloop.clone();
        let timer = mainloop.loop_().add_timer(move |_| {
            if stop_flag.load(Ordering::Relaxed) {
                ml.quit();
            }
        });
        timer.update_timer(
            Some(Duration::from_millis(50)),
            Some(Duration::from_millis(50)),
        );

        mainloop.run();
        tracing::info!("mainloop exited");
        Ok(())
    })();

    if let Err(e) = result {
        tracing::error!(error = %e, "run_capture FAILED");
        let _ = ready.send(Err(e.to_string()));
    } else {
        tracing::info!("run_capture finished OK");
    }
}

fn enumerate_devices() -> Vec<AudioDevice> {
    tracing::info!("enumerate_devices: creating mainloop");

    let (tx, rx) = mpsc::channel();

    let handle = std::thread::spawn(move || {
        tracing::info!("enumerate_devices thread: creating mainloop");
        let _ = (|| -> Result<(), pw::Error> {
            let mainloop = pw::main_loop::MainLoop::new(None)?;
            let context = pw::context::Context::new(&mainloop)?;
            let core = context.connect(None)?;
            let registry = core.get_registry()?;

            let global_tx = tx.clone();
            let _listener = registry
                .add_listener_local()
                .global(move |global| {
                    if global.type_ == pw::types::ObjectType::Node {
                        if let Some(props) = &global.props {
                            let media_class = props.get("media.class").unwrap_or("");
                            let node_name = props.get("node.name").unwrap_or("");
                            let node_desc = props
                                .get("node.description")
                                .unwrap_or(props.get("node.name").unwrap_or("Unknown"))
                                .to_string();

                            if node_name.ends_with(".monitor") {
                                return;
                            }

                            let source = match media_class {
                                "Audio/Source" => Some(AudioSource::Microphone),
                                "Audio/Sink" => Some(AudioSource::SystemOutput),
                                _ => None,
                            };

                            if let Some(source) = source {
                                let _ = global_tx.send(AudioDevice {
                                    name: node_desc,
                                    id: global.id.to_string(),
                                    source,
                                });
                            }
                        }
                    }
                })
                .register();

            let ml = mainloop.clone();
            let timer = mainloop.loop_().add_timer(move |_| {
                ml.quit();
            });
            timer.update_timer(Some(Duration::from_millis(1500)), None);

            mainloop.run();
            tracing::info!("enumerate_devices thread mainloop exited");
            Ok(())
        })();

        drop(tx);
    });

    let mut devices = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(device) => {
                if seen.insert(device.name.clone()) {
                    devices.push(device);
                }
            }
            Err(_) => break,
        }
    }

    let _ = handle.join();
    tracing::info!(count = devices.len(), "enumerate_devices done");
    devices
}

pub struct LinuxAudioCapture {
    devices: Vec<AudioDevice>,
    running: bool,
    levels: Option<SharedState>,
    thread: Option<JoinHandle<()>>,
}

impl LinuxAudioCapture {
    pub fn new() -> Self {
        Self {
            devices: vec![],
            running: false,
            levels: None,
            thread: None,
        }
    }
}

impl AudioCapture for LinuxAudioCapture {
    fn init(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        tracing::info!("LinuxAudioCapture::init");
        self.devices = enumerate_devices();
        tracing::info!(count = self.devices.len(), "devices enumerated");
        Ok(())
    }

    fn devices(&self) -> Vec<AudioDevice> {
        self.devices.clone()
    }

    fn is_running(&self) -> bool {
        self.running
    }

    fn start(
        &mut self,
        frames: Option<mpsc::SyncSender<AudioFrame>>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        tracing::info!("LinuxAudioCapture::start");
        if self.running {
            tracing::info!("already running");
            return Ok(());
        }

        let levels = SharedState::new(frames);
        let (tx, rx) = mpsc::channel::<Result<(), String>>();

        let thread_levels = levels.clone();
        tracing::info!("spawning capture thread");
        let handle = std::thread::Builder::new()
            .name("motion-audio-capture".to_string())
            .spawn(move || run_capture(thread_levels, tx))?;

        tracing::info!("waiting for capture ready");
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => {
                tracing::info!("capture ready");
                self.levels = Some(levels);
                self.thread = Some(handle);
                self.running = true;
                Ok(())
            }
            Ok(Err(e)) => {
                tracing::error!(error = %e, "capture thread reported error");
                let _ = handle.join();
                Err(e.into())
            }
            Err(_) => {
                tracing::error!("timed out while starting audio capture");
                let _ = handle.join();
                Err("timed out while starting audio capture".into())
            }
        }
    }

    fn stop(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        tracing::info!("LinuxAudioCapture::stop");
        if !self.running {
            return Ok(());
        }

        if let Some(levels) = &self.levels {
            levels.stop.store(true, Ordering::Relaxed);
            SharedState::reset(&levels.mic);
            SharedState::reset(&levels.speaker);
        }

        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }

        self.levels = None;
        self.running = false;
        tracing::info!("stopped");
        Ok(())
    }

    fn get_levels(&self) -> AudioLevels {
        match &self.levels {
            Some(levels) => AudioLevels {
                microphone: SharedState::load(&levels.mic),
                system_output: SharedState::load(&levels.speaker),
                microphone_frames: levels.mic_frames_seen.load(Ordering::Relaxed),
                system_output_frames: levels.speaker_frames_seen.load(Ordering::Relaxed),
            },
            None => AudioLevels {
                microphone: 0.0,
                system_output: 0.0,
                microphone_frames: 0,
                system_output_frames: 0,
            },
        }
    }
}
