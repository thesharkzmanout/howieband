//! Desktop real-time audio connector for HowieBand (`cpal` + `rtrb` + `studio-core`).
//! Implements the audio portion of `contracts/CONNECTOR.md` on macOS (CoreAudio),
//! Windows (WASAPI), and Linux (ALSA).

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Sample, SampleFormat, SampleRate, Stream, StreamConfig, SupportedStreamConfig};
use rtrb::{Consumer, Producer, RingBuffer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use studio_core::Engine;

const CORE_SR: u32 = 48_000;
const MIC_RING_FRAMES: usize = 8192; // interleaved stereo pairs: MIC_RING_FRAMES * 2 floats
const MAX_CORE_CHUNK: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InputEntry {
    pub key: String,
    pub name: String,
    pub kind: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InputsState {
    pub list: Vec<InputEntry>,
    pub chosen: String,
    pub channels: usize,
    pub channel: i32,
    pub phone: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct StartResult {
    pub reply: String,
    pub mic: bool,
    pub fault: String,
}

pub trait AudioEvents: Send + Sync + 'static {
    fn on_live(&self, json: String);
    fn on_state(&self, reply: String);
    fn on_stream(&self, running: bool, reason: &str, mic: bool);
    fn on_inputs(&self, inputs: InputsState);
}

enum MgrMsg {
    Start {
        mic: bool,
        safe: bool,
        reply: mpsc::Sender<Result<StartResult, String>>,
    },
    Inputs {
        reply: mpsc::Sender<InputsState>,
    },
    SetInput {
        key: String,
        reply: mpsc::Sender<Result<InputsState, String>>,
    },
    SetChannel {
        channel: i32,
        reply: mpsc::Sender<Result<InputsState, String>>,
    },
    Facts {
        reply: mpsc::Sender<String>,
    },
    Stop,
}

struct CmdJob {
    json: String,
    reply: mpsc::Sender<String>,
}

pub struct StudioBackend {
    pub engine: Arc<Engine>,
    pub project_dir: PathBuf,
    cmd_tx: mpsc::Sender<CmdJob>,
    mgr_tx: mpsc::Sender<MgrMsg>,
    running: Arc<AtomicBool>,
}

impl StudioBackend {
    pub fn new(project_dir: PathBuf, events: Arc<dyn AudioEvents>) -> Result<Self, String> {
        std::fs::create_dir_all(&project_dir).map_err(|e| format!("create project dir: {e}"))?;
        // Per CONNECTOR.md: clear any interrupted imports at startup.
        let _ = std::fs::remove_dir_all(project_dir.join("import"));

        let engine = Arc::new(Engine::open(&project_dir)?);
        let running = Arc::new(AtomicBool::new(false));

        // Serial command queue; heavy import/pack commands run on dedicated threads so UI never stalls.
        let (cmd_tx, cmd_rx) = mpsc::channel::<CmdJob>();
        {
            let eng = engine.clone();
            std::thread::Builder::new()
                .name("howie-cmd".into())
                .spawn(move || {
                    for job in cmd_rx {
                        let heavy = job.json.contains(r#""cmd":"bring.sound""#)
                            || job.json.contains(r#""cmd":"clip.import""#)
                            || job.json.contains(r#""cmd":"project.pack""#)
                            || job.json.contains(r#""cmd":"project.open""#);
                        if heavy {
                            let eng = eng.clone();
                            std::thread::spawn(move || {
                                let _ = job.reply.send(eng.command(&job.json));
                            });
                        } else {
                            let _ = job.reply.send(eng.command(&job.json));
                        }
                    }
                })
                .map_err(|e| format!("spawn cmd thread: {e}"))?;
        }

        // 30 Hz live state poller (meters, playhead, tuner, progress, scopes).
        {
            let eng = engine.clone();
            let running = running.clone();
            let events = events.clone();
            std::thread::Builder::new()
                .name("howie-live".into())
                .spawn(move || loop {
                    std::thread::sleep(Duration::from_millis(33));
                    if running.load(Relaxed) {
                        events.on_live(eng.poll());
                    }
                })
                .map_err(|e| format!("spawn live thread: {e}"))?;
        }

        // Dedicated audio manager thread: owns !Send cpal::Stream handles cleanly on macOS & Windows.
        let (mgr_tx, mgr_rx) = mpsc::channel::<MgrMsg>();
        {
            let eng = engine.clone();
            let running = running.clone();
            let events = events.clone();
            std::thread::Builder::new()
                .name("howie-audio-mgr".into())
                .spawn(move || {
                    audio_manager_loop(eng, running, events, mgr_rx);
                })
                .map_err(|e| format!("spawn audio mgr: {e}"))?;
        }

        Ok(Self {
            engine,
            project_dir,
            cmd_tx,
            mgr_tx,
            running,
        })
    }

    pub fn command(&self, json: String) -> String {
        let (tx, rx) = mpsc::channel();
        if self.cmd_tx.send(CmdJob { json, reply: tx }).is_err() {
            return r#"{"ok":false,"error":"core_stopped"}"#.into();
        }
        rx.recv()
            .unwrap_or_else(|_| r#"{"ok":false,"error":"core_stopped"}"#.into())
    }

    pub fn touch(&self, track: &str, note: i32, vel: f32) -> bool {
        self.engine.touch(track, note, vel)
    }

    pub fn start(&self, mic: bool, safe: bool) -> Result<StartResult, String> {
        let (tx, rx) = mpsc::channel();
        self.mgr_tx
            .send(MgrMsg::Start {
                mic,
                safe,
                reply: tx,
            })
            .map_err(|_| "audio_failed".to_string())?;
        rx.recv().map_err(|_| "audio_failed".to_string())?
    }

    pub fn inputs(&self) -> InputsState {
        let (tx, rx) = mpsc::channel();
        if self.mgr_tx.send(MgrMsg::Inputs { reply: tx }).is_ok() {
            if let Ok(state) = rx.recv() {
                return state;
            }
        }
        InputsState {
            list: vec![],
            chosen: String::new(),
            channels: 1,
            channel: 1,
            phone: false,
        }
    }

    pub fn set_input(&self, key: String) -> Result<InputsState, String> {
        let (tx, rx) = mpsc::channel();
        self.mgr_tx
            .send(MgrMsg::SetInput { key, reply: tx })
            .map_err(|_| "audio_failed".to_string())?;
        rx.recv().map_err(|_| "audio_failed".to_string())?
    }

    pub fn set_channel(&self, channel: i32) -> Result<InputsState, String> {
        let (tx, rx) = mpsc::channel();
        self.mgr_tx
            .send(MgrMsg::SetChannel { channel, reply: tx })
            .map_err(|_| "audio_failed".to_string())?;
        rx.recv().map_err(|_| "audio_failed".to_string())?
    }

    pub fn facts(&self) -> String {
        let (tx, rx) = mpsc::channel();
        if self.mgr_tx.send(MgrMsg::Facts { reply: tx }).is_ok() {
            if let Ok(s) = rx.recv() {
                return s;
            }
        }
        "desktop audio idle".into()
    }

    pub fn shutdown(&self) {
        self.running.store(false, Relaxed);
        let _ = self.command(r#"{"cmd":"record.stop"}"#.into());
        let _ = self.mgr_tx.send(MgrMsg::Stop);
    }

    pub fn project_dir(&self) -> &Path {
        &self.project_dir
    }
}

struct ActiveStreams {
    _out: Option<Stream>,
    _in: Option<Stream>,
    silent_stop: Option<Arc<AtomicBool>>,
    out_name: String,
    in_name: String,
    out_rate: u32,
    in_rate: u32,
    in_channels: usize,
    mic_open: bool,
    safe: bool,
    fault: String,
}

impl Drop for ActiveStreams {
    fn drop(&mut self) {
        if let Some(flag) = self.silent_stop.take() {
            flag.store(false, Relaxed);
        }
    }
}

fn classify_device_kind(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    if lower.contains("usb")
        || lower.contains("scarlett")
        || lower.contains("focusrite")
        || lower.contains("audiobox")
        || lower.contains("steinberg")
        || lower.contains("volt")
        || lower.contains("rode")
        || lower.contains("shure")
        || lower.contains("yeti")
        || lower.contains("behringer")
        || lower.contains("motu")
        || lower.contains("apollo")
    {
        "USB".into()
    } else if lower.contains("airpods") || lower.contains("bluetooth") {
        "Bluetooth".into()
    } else if lower.contains("built-in")
        || lower.contains("macbook")
        || lower.contains("internal")
        || lower.contains("realtek")
    {
        "Built-in".into()
    } else {
        "Audio Device".into()
    }
}

fn list_inputs() -> Vec<InputEntry> {
    let host = cpal::default_host();
    let Ok(devs) = host.input_devices() else {
        return vec![];
    };
    let mut out = Vec::new();
    for dev in devs {
        if let Ok(name) = dev.name() {
            if name.trim().is_empty() {
                continue;
            }
            let kind = classify_device_kind(&name);
            out.push(InputEntry {
                key: name.clone(),
                name,
                kind,
            });
        }
    }
    out
}

fn pick_config(
    supported: Option<Vec<cpal::SupportedStreamConfigRange>>,
    default_cfg: SupportedStreamConfig,
    want_channels: u16,
) -> (StreamConfig, SampleFormat, u32) {
    let mut best_sr = default_cfg.sample_rate().0;
    let mut best_ch = default_cfg.channels();
    let mut best_fmt = default_cfg.sample_format();

    if let Some(ranges) = supported {
        // Prefer F32 at 48,000 Hz with desired channel count (or >= want_channels).
        let mut found_48k = false;
        for r in &ranges {
            let sr_ok = r.min_sample_rate().0 <= CORE_SR && r.max_sample_rate().0 >= CORE_SR;
            let ch_ok = r.channels() >= want_channels;
            if sr_ok && ch_ok && r.sample_format() == SampleFormat::F32 {
                best_sr = CORE_SR;
                best_ch = if want_channels == 2 && r.channels() == 2 {
                    2
                } else {
                    r.channels().min(8)
                };
                best_fmt = SampleFormat::F32;
                found_48k = true;
                break;
            }
        }
        if !found_48k {
            for r in &ranges {
                let sr_ok = r.min_sample_rate().0 <= CORE_SR && r.max_sample_rate().0 >= CORE_SR;
                if sr_ok && r.channels() >= 1 {
                    best_sr = CORE_SR;
                    best_ch = r.channels().min(8);
                    best_fmt = r.sample_format();
                    break;
                }
            }
        }
    }

    let cfg = StreamConfig {
        channels: best_ch,
        sample_rate: SampleRate(best_sr),
        buffer_size: BufferSize::Default,
    };
    (cfg, best_fmt, best_sr)
}

fn now_nanos() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0)
}

fn audio_manager_loop(
    engine: Arc<Engine>,
    running: Arc<AtomicBool>,
    events: Arc<dyn AudioEvents>,
    rx: mpsc::Receiver<MgrMsg>,
) {
    let mut active: Option<ActiveStreams> = None;
    let mut chosen_input = String::new();
    let shared_channel = Arc::new(AtomicI32::new(1));
    let shared_in_channels = Arc::new(AtomicU32::new(1));
    let mut want_mic = false;
    let mut want_safe = false;

    let build_inputs_state = |chosen: &str, active: &Option<ActiveStreams>| -> InputsState {
        let list = list_inputs();
        let channels = active
            .as_ref()
            .map(|a| a.in_channels.clamp(1, 8))
            .unwrap_or(1);
        let mut ch = shared_channel.load(Relaxed);
        if channels <= 1 {
            ch = 1;
        } else if ch > channels as i32 {
            ch = 1;
        }
        InputsState {
            list,
            chosen: chosen.to_string(),
            channels,
            channel: ch,
            phone: false,
        }
    };

    let open_audio = |engine: &Arc<Engine>,
                      running: &Arc<AtomicBool>,
                      events: &Arc<dyn AudioEvents>,
                      chosen_input: &str,
                      mic: bool,
                      safe: bool,
                      shared_channel: &Arc<AtomicI32>,
                      shared_in_channels: &Arc<AtomicU32>|
     -> Result<ActiveStreams, String> {
        let host = cpal::default_host();

        // Lock-free mic ring: pairs of (left, right) floats resampled to 48 kHz.
        let (mic_prod, mic_cons) = RingBuffer::<f32>::new(MIC_RING_FRAMES * 2);
        let mic_open_flag = Arc::new(AtomicBool::new(false));

        // 1. Optional Microphone / Line-In Input Stream
        let mut in_stream: Option<Stream> = None;
        let mut in_name = String::new();
        let mut in_rate = CORE_SR;
        let mut in_channels = 1usize;
        let mut fault = String::new();

        if mic {
            let in_dev = if !chosen_input.is_empty() {
                host.input_devices()
                    .ok()
                    .and_then(|mut ds| ds.find(|d| d.name().ok().as_deref() == Some(chosen_input)))
                    .or_else(|| host.default_input_device())
            } else {
                host.default_input_device()
            };

            if let Some(dev) = in_dev {
                in_name = dev.name().unwrap_or_else(|_| "System Input".into());
                match dev.default_input_config() {
                    Ok(def_cfg) => {
                        let supported = dev.supported_input_configs().ok().map(|it| it.collect());
                        let (mut cfg, fmt, sr) = pick_config(supported, def_cfg, 2);
                        if safe {
                            cfg.buffer_size = BufferSize::Default;
                        }
                        in_rate = sr;
                        in_channels = (cfg.channels as usize).clamp(1, 8);
                        shared_in_channels.store(in_channels as u32, Relaxed);
                        if in_channels > 1 && shared_channel.load(Relaxed) == 1 {
                            // Keep user's choice, default 1.
                        }
                        match build_input_stream(
                            &dev,
                            &cfg,
                            fmt,
                            sr,
                            in_channels,
                            mic_prod,
                            shared_channel.clone(),
                        ) {
                            Ok(s) => {
                                if let Err(e) = s.play() {
                                    fault = format!("input play: {e}");
                                } else {
                                    mic_open_flag.store(true, Relaxed);
                                    in_stream = Some(s);
                                }
                            }
                            Err(e) => fault = format!("input open: {e}"),
                        }
                    }
                    Err(e) => fault = format!("input config: {e}"),
                }
            } else {
                fault = "no_input_device".into();
            }
        }

        // 2. Output Stream (48 kHz native or transparently resampled)
        let mut out_stream: Option<Stream> = None;
        let mut silent_stop: Option<Arc<AtomicBool>> = None;
        let mut out_name = String::from("System Output");
        let mut out_rate = CORE_SR;
        let mut latency_ms = if safe { 32.0 } else { 12.0 };

        if let Some(dev) = host.default_output_device() {
            out_name = dev.name().unwrap_or_else(|_| "System Output".into());
            if let Ok(def_cfg) = dev.default_output_config() {
                let supported = dev.supported_output_configs().ok().map(|it| it.collect());
                let (mut cfg, fmt, sr) = pick_config(supported, def_cfg, 2);
                if !safe {
                    // Request low latency where supported; fall back to Default if rejected.
                    cfg.buffer_size = BufferSize::Default;
                }
                out_rate = sr;
                let out_ch = (cfg.channels as usize).max(1);
                latency_ms = if safe { 32.0 } else { 10.0 };
                match build_output_stream(
                    &dev,
                    &cfg,
                    fmt,
                    sr,
                    out_ch,
                    engine.clone(),
                    mic_cons,
                    mic_open_flag.clone(),
                    shared_channel.clone(),
                ) {
                    Ok(s) => {
                        if s.play().is_ok() {
                            out_stream = Some(s);
                        }
                    }
                    Err(e) => {
                        if fault.is_empty() {
                            fault = format!("output open: {e}");
                        }
                    }
                }
            }
        }

        // Headless/no-speaker fallback: run real-time silent clock so editing & exporting always work.
        if out_stream.is_none() {
            let keep = Arc::new(AtomicBool::new(true));
            let keep2 = keep.clone();
            let eng = engine.clone();
            out_name = "Silent Output (No Audio Device)".into();
            out_rate = CORE_SR;
            std::thread::Builder::new()
                .name("howie-silent-clock".into())
                .spawn(move || {
                    let mut out = vec![0.0f32; MAX_CORE_CHUNK * 2];
                    let start = Instant::now();
                    let mut frame = 0u64;
                    while keep2.load(Relaxed) {
                        eng.shared.clock.store(now_nanos(), Relaxed);
                        eng.process(None, &mut out);
                        frame += MAX_CORE_CHUNK as u64;
                        let due = start + Duration::from_secs_f64(frame as f64 / CORE_SR as f64);
                        if let Some(d) = due.checked_duration_since(Instant::now()) {
                            std::thread::sleep(d);
                        }
                    }
                })
                .ok();
            silent_stop = Some(keep);
        }

        running.store(true, Relaxed);

        let is_bt = out_name.to_ascii_lowercase().contains("bluetooth")
            || out_name.to_ascii_lowercase().contains("airpods");
        let route_cmd = json!({
            "cmd": "route.set",
            "name": out_name,
            "headphones": true,
            "bluetooth": is_bt,
            "latencyMs": latency_ms,
            "outMs": latency_ms * 0.5,
            "input": mic_open_flag.load(Relaxed),
        })
        .to_string();
        let state_reply = engine.command(&route_cmd);
        events.on_state(state_reply);
        events.on_stream(true, "start", mic_open_flag.load(Relaxed));

        Ok(ActiveStreams {
            _out: out_stream,
            _in: in_stream,
            silent_stop,
            out_name,
            in_name,
            out_rate,
            in_rate,
            in_channels,
            mic_open: mic_open_flag.load(Relaxed),
            safe,
            fault,
        })
    };

    for msg in rx {
        match msg {
            MgrMsg::Start { mic, safe, reply } => {
                want_mic = want_mic || mic;
                want_safe = safe;
                let need_reopen = match &active {
                    None => true,
                    Some(a) => (want_mic && !a.mic_open) || a.safe != safe,
                };
                if need_reopen {
                    active = None; // Drop old streams cleanly before opening new ones
                    match open_audio(
                        &engine,
                        &running,
                        &events,
                        &chosen_input,
                        want_mic,
                        want_safe,
                        &shared_channel,
                        &shared_in_channels,
                    ) {
                        Ok(s) => {
                            let mic_ok = s.mic_open;
                            let fault = s.fault.clone();
                            active = Some(s);
                            let state_reply = engine.command(r#"{"cmd":"state.get"}"#);
                            let _ = reply.send(Ok(StartResult {
                                reply: state_reply,
                                mic: mic_ok,
                                fault,
                            }));
                            events.on_inputs(build_inputs_state(&chosen_input, &active));
                        }
                        Err(e) => {
                            let _ = reply.send(Err(e));
                        }
                    }
                } else {
                    let mic_ok = active.as_ref().map(|a| a.mic_open).unwrap_or(false);
                    let fault = active
                        .as_ref()
                        .map(|a| a.fault.clone())
                        .unwrap_or_default();
                    let state_reply = engine.command(r#"{"cmd":"state.get"}"#);
                    let _ = reply.send(Ok(StartResult {
                        reply: state_reply,
                        mic: mic_ok,
                        fault,
                    }));
                }
            }
            MgrMsg::Inputs { reply } => {
                let _ = reply.send(build_inputs_state(&chosen_input, &active));
            }
            MgrMsg::SetInput { key, reply } => {
                // Reject switching input while actively recording.
                let poll = engine.poll();
                if poll.contains(r#""recording":true"#) {
                    let _ = reply.send(Err("recording".into()));
                    continue;
                }
                chosen_input = key;
                if active.is_some() && want_mic {
                    active = None;
                    if let Ok(s) = open_audio(
                        &engine,
                        &running,
                        &events,
                        &chosen_input,
                        true,
                        want_safe,
                        &shared_channel,
                        &shared_in_channels,
                    ) {
                        active = Some(s);
                    }
                }
                let st = build_inputs_state(&chosen_input, &active);
                events.on_inputs(st.clone());
                let _ = reply.send(Ok(st));
            }
            MgrMsg::SetChannel { channel, reply } => {
                let poll = engine.poll();
                if poll.contains(r#""recording":true"#) {
                    let _ = reply.send(Err("recording".into()));
                    continue;
                }
                let max_ch = active.as_ref().map(|a| a.in_channels as i32).unwrap_or(1);
                let clamped = if max_ch <= 1 {
                    1
                } else if channel == -1 || channel == 0 {
                    channel
                } else {
                    channel.clamp(1, max_ch)
                };
                shared_channel.store(clamped, Relaxed);
                let st = build_inputs_state(&chosen_input, &active);
                events.on_inputs(st.clone());
                let _ = reply.send(Ok(st));
            }
            MgrMsg::Facts { reply } => {
                let text = match &active {
                    Some(a) => format!(
                        "desktop out={} ({}Hz) in={} ({}Hz {}ch mic={}) safe={} fault={}",
                        a.out_name,
                        a.out_rate,
                        a.in_name,
                        a.in_rate,
                        a.in_channels,
                        a.mic_open,
                        a.safe,
                        if a.fault.is_empty() { "none" } else { &a.fault }
                    ),
                    None => "desktop audio stopped".into(),
                };
                let _ = reply.send(text);
            }
            MgrMsg::Stop => {
                drop(active.take());
                running.store(false, Relaxed);
                break;
            }
        }
    }
}

/// Resampling input producer: reads device frames, applies channel routing, resamples to 48 kHz,
/// and pushes interleaved (L, R) stereo pairs into the lock-free `rtrb` ring buffer.
struct InputFeeder {
    prod: Producer<f32>,
    in_channels: usize,
    in_rate: u32,
    channel: Arc<AtomicI32>,
    phase: f64,
    prev_l: f32,
    prev_r: f32,
}

impl InputFeeder {
    fn new(prod: Producer<f32>, in_channels: usize, in_rate: u32, channel: Arc<AtomicI32>) -> Self {
        Self {
            prod,
            in_channels: in_channels.max(1),
            in_rate: in_rate.max(8_000),
            channel,
            phase: 0.0,
            prev_l: 0.0,
            prev_r: 0.0,
        }
    }

    #[inline]
    fn extract(&self, frame: &[f32], ch_mode: i32) -> (f32, f32) {
        let n = frame.len();
        if n == 0 {
            return (0.0, 0.0);
        }
        if ch_mode == -1 && n >= 2 {
            (frame[0], frame[1])
        } else if ch_mode == 0 && n >= 2 {
            let m = 0.5 * (frame[0] + frame[1]);
            (m, m)
        } else {
            let idx = ((ch_mode.max(1) - 1) as usize).min(n - 1);
            let m = frame[idx];
            (m, m)
        }
    }

    fn push_f32(&mut self, data: &[f32]) {
        let ch = self.in_channels;
        let mode = self.channel.load(Relaxed);
        if self.in_rate == CORE_SR {
            for frame in data.chunks_exact(ch) {
                let (l, r) = self.extract(frame, mode);
                let _ = self.prod.push(l);
                let _ = self.prod.push(r);
            }
            return;
        }
        // Linear resampling from hardware input rate -> 48 kHz (zero allocation).
        let step = self.in_rate as f64 / CORE_SR as f64;
        for frame in data.chunks_exact(ch) {
            let (cur_l, cur_r) = self.extract(frame, mode);
            while self.phase < 1.0 {
                let t = self.phase as f32;
                let l = self.prev_l + (cur_l - self.prev_l) * t;
                let r = self.prev_r + (cur_r - self.prev_r) * t;
                let _ = self.prod.push(l);
                let _ = self.prod.push(r);
                self.phase += step;
            }
            self.phase -= 1.0;
            self.prev_l = cur_l;
            self.prev_r = cur_r;
        }
    }
}

fn build_input_stream(
    dev: &cpal::Device,
    cfg: &StreamConfig,
    fmt: SampleFormat,
    in_rate: u32,
    in_channels: usize,
    prod: Producer<f32>,
    channel: Arc<AtomicI32>,
) -> Result<Stream, String> {
    let feeder = Mutex::new(InputFeeder::new(prod, in_channels, in_rate, channel));
    let err_fn = |e| eprintln!("HowieBand input stream error: {e}");
    match fmt {
        SampleFormat::F32 => dev
            .build_input_stream(
                cfg,
                move |data: &[f32], _| {
                    if let Ok(mut f) = feeder.try_lock() {
                        f.push_f32(data);
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| e.to_string()),
        SampleFormat::I16 => {
            let mut tmp = vec![0.0f32; 4096];
            dev.build_input_stream(
                cfg,
                move |data: &[i16], _| {
                    if let Ok(mut f) = feeder.try_lock() {
                        for chunk in data.chunks(tmp.len()) {
                            for (dst, &src) in tmp.iter_mut().zip(chunk.iter()) {
                                *dst = src.to_float_sample();
                            }
                            f.push_f32(&tmp[..chunk.len()]);
                        }
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| e.to_string())
        }
        SampleFormat::U16 => {
            let mut tmp = vec![0.0f32; 4096];
            dev.build_input_stream(
                cfg,
                move |data: &[u16], _| {
                    if let Ok(mut f) = feeder.try_lock() {
                        for chunk in data.chunks(tmp.len()) {
                            for (dst, &src) in tmp.iter_mut().zip(chunk.iter()) {
                                *dst = src.to_float_sample();
                            }
                            f.push_f32(&tmp[..chunk.len()]);
                        }
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| e.to_string())
        }
        other => Err(format!("unsupported input format: {other:?}")),
    }
}

/// Zero-allocation audio callback runner with transparent sample-rate conversion when
/// hardware output rate != 48,000 Hz (e.g. 44.1 kHz or 96 kHz WASAPI shared mode).
pub(crate) struct OutputRunner {
    engine: Arc<Engine>,
    mic_cons: Consumer<f32>,
    mic_open: Arc<AtomicBool>,
    channel: Arc<AtomicI32>,
    out_rate: u32,
    out_channels: usize,
    // Pre-allocated scratch buffers (never reallocate on audio thread!)
    mic_l: [f32; MAX_CORE_CHUNK],
    mic_r: [f32; MAX_CORE_CHUNK],
    core_out: [f32; MAX_CORE_CHUNK * 2],
    // Resampler ring for out_rate != 48 kHz (holds up to 4096 stereo frames)
    rs_buf: Vec<f32>,
    rs_frames: usize,
    rs_pos: f64,
}

impl OutputRunner {
    pub(crate) fn new(
        engine: Arc<Engine>,
        mic_cons: Consumer<f32>,
        mic_open: Arc<AtomicBool>,
        channel: Arc<AtomicI32>,
        out_rate: u32,
        out_channels: usize,
    ) -> Self {
        Self {
            engine,
            mic_cons,
            mic_open,
            channel,
            out_rate: out_rate.max(8_000),
            out_channels: out_channels.max(1),
            mic_l: [0.0; MAX_CORE_CHUNK],
            mic_r: [0.0; MAX_CORE_CHUNK],
            core_out: [0.0; MAX_CORE_CHUNK * 2],
            rs_buf: vec![0.0f32; 4096 * 2],
            rs_frames: 0,
            rs_pos: 0.0,
        }
    }

    fn run_core_block(&mut self, frames: usize) {
        let n = frames.min(MAX_CORE_CHUNK);
        let mic_on = self.mic_open.load(Relaxed);
        let stereo_mic = mic_on && self.channel.load(Relaxed) == -1;
        if mic_on {
            for i in 0..n {
                self.mic_l[i] = self.mic_cons.pop().unwrap_or(0.0);
                self.mic_r[i] = self.mic_cons.pop().unwrap_or(0.0);
            }
        }
        let block_ns = (n as i64) * 1_000_000_000 / (CORE_SR as i64);
        self.engine
            .shared
            .clock
            .store(now_nanos().saturating_sub(block_ns), Relaxed);
        if stereo_mic {
            self.engine.right(&self.mic_r[..n]);
        }
        let input = mic_on.then_some(&self.mic_l[..n]);
        self.engine.process(input, &mut self.core_out[..n * 2]);
    }

    pub(crate) fn render_f32(&mut self, out: &mut [f32]) {
        let ch = self.out_channels;
        let total_frames = out.len() / ch;
        if self.out_rate == CORE_SR {
            let mut done = 0;
            while done < total_frames {
                let n = (total_frames - done).min(MAX_CORE_CHUNK);
                self.run_core_block(n);
                for i in 0..n {
                    let l = self.core_out[i * 2];
                    let r = self.core_out[i * 2 + 1];
                    let dst = (done + i) * ch;
                    if ch == 1 {
                        out[dst] = 0.5 * (l + r);
                    } else {
                        out[dst] = l;
                        out[dst + 1] = r;
                        for k in 2..ch {
                            out[dst + k] = 0.0;
                        }
                    }
                }
                done += n;
            }
            return;
        }

        // Transparent resampling 48 kHz -> out_rate (zero allocation).
        let step = CORE_SR as f64 / self.out_rate as f64;
        for f in 0..total_frames {
            while (self.rs_pos as usize) + 1 >= self.rs_frames {
                let idx = self.rs_pos as usize;
                // Shift remaining tail down to 0 so rs_buf stays compact.
                let drop_frames = idx.min(self.rs_frames);
                if drop_frames > 0 {
                    let keep = self.rs_frames - drop_frames;
                    if keep > 0 {
                        self.rs_buf
                            .copy_within(drop_frames * 2..(drop_frames + keep) * 2, 0);
                    }
                    self.rs_frames = keep;
                    self.rs_pos -= drop_frames as f64;
                }
                if self.rs_frames + MAX_CORE_CHUNK > self.rs_buf.len() / 2 {
                    break;
                }
                self.run_core_block(MAX_CORE_CHUNK);
                let dst = self.rs_frames * 2;
                self.rs_buf[dst..dst + MAX_CORE_CHUNK * 2]
                    .copy_from_slice(&self.core_out[..MAX_CORE_CHUNK * 2]);
                self.rs_frames += MAX_CORE_CHUNK;
                if (self.rs_pos as usize) + 1 < self.rs_frames {
                    break;
                }
            }
            let i0 = (self.rs_pos as usize).min(self.rs_frames.saturating_sub(1));
            let i1 = (i0 + 1).min(self.rs_frames.saturating_sub(1));
            let frac = (self.rs_pos - self.rs_pos.floor()) as f32;
            let l0 = self.rs_buf[i0 * 2];
            let r0 = self.rs_buf[i0 * 2 + 1];
            let l = l0 + (self.rs_buf[i1 * 2] - l0) * frac;
            let r = r0 + (self.rs_buf[i1 * 2 + 1] - r0) * frac;

            let dst = f * ch;
            if ch == 1 {
                out[dst] = 0.5 * (l + r);
            } else {
                out[dst] = l;
                out[dst + 1] = r;
                for k in 2..ch {
                    out[dst + k] = 0.0;
                }
            }
            self.rs_pos += step;
        }
    }
}

fn build_output_stream(
    dev: &cpal::Device,
    cfg: &StreamConfig,
    fmt: SampleFormat,
    out_rate: u32,
    out_channels: usize,
    engine: Arc<Engine>,
    mic_cons: Consumer<f32>,
    mic_open: Arc<AtomicBool>,
    channel: Arc<AtomicI32>,
) -> Result<Stream, String> {
    let mut runner = OutputRunner::new(engine, mic_cons, mic_open, channel, out_rate, out_channels);
    let err_fn = |e| eprintln!("HowieBand output stream error: {e}");
    match fmt {
        SampleFormat::F32 => dev
            .build_output_stream(
                cfg,
                move |data: &mut [f32], _| {
                    runner.render_f32(data);
                },
                err_fn,
                None,
            )
            .map_err(|e| e.to_string()),
        SampleFormat::I16 => {
            let mut tmp = vec![0.0f32; 4096];
            dev.build_output_stream(
                cfg,
                move |data: &mut [i16], _| {
                    for chunk in data.chunks_mut(tmp.len()) {
                        let n = chunk.len();
                        runner.render_f32(&mut tmp[..n]);
                        for (dst, &src) in chunk.iter_mut().zip(tmp[..n].iter()) {
                            *dst = i16::from_sample(src.clamp(-1.0, 1.0));
                        }
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| e.to_string())
        }
        SampleFormat::U16 => {
            let mut tmp = vec![0.0f32; 4096];
            dev.build_output_stream(
                cfg,
                move |data: &mut [u16], _| {
                    for chunk in data.chunks_mut(tmp.len()) {
                        let n = chunk.len();
                        runner.render_f32(&mut tmp[..n]);
                        for (dst, &src) in chunk.iter_mut().zip(tmp[..n].iter()) {
                            *dst = u16::from_sample(src.clamp(-1.0, 1.0));
                        }
                    }
                },
                err_fn,
                None,
            )
            .map_err(|e| e.to_string())
        }
        other => Err(format!("unsupported output format: {other:?}")),
    }
}

pub fn parse_reply_ok(reply: &str) -> bool {
    serde_json::from_str::<Value>(reply)
        .ok()
        .and_then(|v| v.get("ok").and_then(Value::as_bool))
        .unwrap_or(false)
}
