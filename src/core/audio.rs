//! Audio backends and the lock-free state they publish back to the UI.
//!
//! Three backends ship by default:
//!
//! * [`SubprocessBackend`] pipes raw `f32` PCM into `ffplay` — works anywhere
//!   ffmpeg is installed, no development headers required. It probes the device
//!   first, so a machine without a usable output falls back instead of hanging.
//! * [`NullBackend`] runs the engine on a paced thread and makes no sound.
//!   Useful on headless machines and in tests.
//! * `CpalBackend` (feature `cpal`) drives the device directly for the lowest
//!   latency. It is selected first when the feature is enabled.

use std::io::Write;
use std::net::{Shutdown, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};

use crate::core::{DEFAULT_SAMPLE_RATE, MAX_TRACKS};

/// Available audio output and input devices on the host.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceList {
    pub outputs: Vec<String>,
    pub inputs: Vec<String>,
    pub default_output: Option<String>,
    pub default_input: Option<String>,
}

/// Frames per render call for backends that pace themselves in software.
const CHUNK_FRAMES: usize = 512;
/// Frames of silence used to probe whether a player can open a device.
const PROBE_FRAMES: usize = 4096;

/// Chunks the writer thread may hold in flight before new audio is dropped.
const QUEUE_CHUNKS: usize = 8;

/// Wall-clock duration of one render chunk.
fn chunk_period(sample_rate: u32) -> Duration {
    Duration::from_secs_f64(CHUNK_FRAMES as f64 / sample_rate.max(1) as f64)
}

/// Sleep until the next chunk is due.
///
/// The writer queue is bounded and drops audio when full, so nothing else
/// holds the render thread back; this stops it running ahead of the transport.
fn pace(deadline: &mut Instant, period: Duration) {
    *deadline += period;
    let now = Instant::now();
    if *deadline > now {
        thread::sleep(*deadline - now);
    } else {
        *deadline = now;
    }
}

fn encode(samples: &[f32], bytes: &mut Vec<u8>) {
    bytes.clear();
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
}

/// Hands PCM chunks to a writer thread so a stalled pipe or socket never
/// blocks the render thread. Buffers are recycled, so pushing never allocates.
/// When the queue is full the new chunk is dropped and counted.
struct PcmSink {
    data: Option<SyncSender<Vec<u8>>>,
    free: Receiver<Vec<u8>>,
    free_tx: Sender<Vec<u8>>,
    dropped: Arc<AtomicU64>,
    broken: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl PcmSink {
    fn spawn<W: Write + Send + 'static>(
        out: W,
        stop: Arc<AtomicBool>,
        dropped: Arc<AtomicU64>,
    ) -> Result<Self> {
        let (data_tx, data_rx) = mpsc::sync_channel(QUEUE_CHUNKS);
        let (free_tx, free_rx) = mpsc::channel();
        for _ in 0..QUEUE_CHUNKS {
            let _ = free_tx.send(Vec::with_capacity(CHUNK_FRAMES * 2 * size_of::<f32>()));
        }
        let free_return = free_tx.clone();
        let broken = Arc::new(AtomicBool::new(false));
        let writer_broken = broken.clone();
        let handle = thread::Builder::new()
            .name("cassette-audio-writer".into())
            .spawn(move || run_writer(out, data_rx, free_tx, stop, writer_broken))
            .map_err(|e| anyhow!("failed to spawn writer thread: {e}"))?;
        Ok(Self {
            data: Some(data_tx),
            free: free_rx,
            free_tx: free_return,
            dropped,
            broken,
            handle: Some(handle),
        })
    }

    fn is_broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }

    fn push(&self, samples: &[f32]) -> bool {
        let Some(data) = self.data.as_ref() else {
            return false;
        };
        let Ok(mut bytes) = self.free.try_recv() else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        };
        encode(samples, &mut bytes);
        if let Err(mpsc::TrySendError::Full(bytes) | mpsc::TrySendError::Disconnected(bytes)) =
            data.try_send(bytes)
        {
            let _ = self.free_tx.send(bytes);
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        true
    }

    fn finish(mut self) {
        self.data.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_writer<W: Write>(
    mut out: W,
    data: Receiver<Vec<u8>>,
    free: Sender<Vec<u8>>,
    stop: Arc<AtomicBool>,
    broken: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::Relaxed) {
        match data.recv_timeout(Duration::from_millis(50)) {
            Ok(bytes) => {
                if out.write_all(&bytes).is_err() {
                    broken.store(true, Ordering::Relaxed);
                    break;
                }
                let _ = free.send(bytes);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

/// Callback the backend calls to fill interleaved stereo samples.
pub type RenderFn = Box<dyn FnMut(&mut [f32]) + Send + 'static>;

/// A sink for rendered audio.
pub trait AudioBackend {
    /// Short name shown in the UI, e.g. `"cpal"`.
    fn name(&self) -> &'static str;
    /// The sample rate the backend is running at.
    fn sample_rate(&self) -> u32;
    /// Begin rendering. The closure is owned by the backend from here on.
    fn start(&mut self, render: RenderFn) -> Result<()>;
    /// Stop rendering and release the device.
    fn stop(&mut self);
    /// The TCP port being streamed on, for backends that stream.
    fn stream_port(&self) -> Option<u16> {
        None
    }
}

/// Transport and meter state published by the audio thread, read by the UI.
///
/// Every field is an atomic, so there is no lock on either side.
pub struct SharedState {
    pub sample_rate: u32,
    pub position_frames: AtomicU64,
    pub playing: AtomicBool,
    pub looping: AtomicBool,
    /// Frames of count-in still to click before the transport starts.
    pub count_in_frames: AtomicU64,
    /// Per-track peak level, stored as raw `f32` bits.
    pub peaks: [AtomicU32; MAX_TRACKS],
    /// The latest frames of the scoped track, for the voice editor's scope.
    pub scope: Scope,
}

/// Frames the oscilloscope ring holds.
pub const SCOPE_FRAMES: usize = 1024;

/// A single-writer ring of the scoped track's latest mono frames.
///
/// The audio thread [`Scope::push`]es one frame at a time with relaxed atomic
/// stores and no allocation; the UI [`Scope::read`]s the ring oldest first. A
/// read that races a write may mix two callbacks' frames, which a display
/// tolerates.
pub struct Scope {
    frames: [AtomicU32; SCOPE_FRAMES],
    written: AtomicUsize,
}

impl Default for Scope {
    fn default() -> Self {
        Self {
            frames: std::array::from_fn(|_| AtomicU32::new(0)),
            written: AtomicUsize::new(0),
        }
    }
}

impl Scope {
    /// Append one frame, overwriting the oldest. Allocation- and lock-free.
    pub fn push(&self, frame: f32) {
        let at = self.written.load(Ordering::Relaxed);
        self.frames[at % SCOPE_FRAMES].store(frame.to_bits(), Ordering::Relaxed);
        self.written.store(at.wrapping_add(1), Ordering::Release);
    }

    /// The last [`SCOPE_FRAMES`] frames, oldest first.
    pub fn read(&self) -> Vec<f32> {
        let end = self.written.load(Ordering::Acquire);
        (0..SCOPE_FRAMES)
            .map(|i| {
                let slot = end.wrapping_add(i) % SCOPE_FRAMES;
                f32::from_bits(self.frames[slot].load(Ordering::Relaxed))
            })
            .collect()
    }
}

impl SharedState {
    /// Create a fresh shared state, transport stopped.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            position_frames: AtomicU64::new(0),
            playing: AtomicBool::new(false),
            looping: AtomicBool::new(true),
            count_in_frames: AtomicU64::new(0),
            peaks: std::array::from_fn(|_| AtomicU32::new(0)),
            scope: Scope::default(),
        }
    }

    /// Publish the audio thread's latest state, including the frames of
    /// count-in still to run.
    pub fn publish(
        &self,
        position_frames: u64,
        playing: bool,
        looping: bool,
        count_in_frames: u64,
        peaks: &[f32; MAX_TRACKS],
    ) {
        self.position_frames
            .store(position_frames, Ordering::Relaxed);
        self.playing.store(playing, Ordering::Relaxed);
        self.looping.store(looping, Ordering::Relaxed);
        self.count_in_frames
            .store(count_in_frames, Ordering::Relaxed);
        for (slot, peak) in self.peaks.iter().zip(peaks.iter()) {
            slot.store(peak.to_bits(), Ordering::Relaxed);
        }
    }

    /// Snapshot the per-track peaks.
    pub fn peaks(&self) -> [f32; MAX_TRACKS] {
        std::array::from_fn(|i| f32::from_bits(self.peaks[i].load(Ordering::Relaxed)))
    }
}

// ---------------------------------------------------------------------------
// Null backend
// ---------------------------------------------------------------------------

/// Renders on a paced thread and discards the output.
///
/// Keeps the transport and meters alive without any audio device.
pub struct NullBackend {
    sample_rate: u32,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl NullBackend {
    /// Create a null backend at the given sample rate.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            sample_rate,
            stop: Arc::new(AtomicBool::new(false)),
            handle: None,
        }
    }
}

impl AudioBackend for NullBackend {
    fn name(&self) -> &'static str {
        "silent"
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn start(&mut self, mut render: RenderFn) -> Result<()> {
        let stop = self.stop.clone();
        let sample_rate = self.sample_rate;
        self.handle = Some(
            thread::Builder::new()
                .name("cassette-audio-null".into())
                .spawn(move || {
                    let mut buffer = vec![0.0f32; CHUNK_FRAMES * 2];
                    let period = chunk_period(sample_rate);
                    let mut deadline = Instant::now();
                    while !stop.load(Ordering::Relaxed) {
                        render(&mut buffer);
                        pace(&mut deadline, period);
                    }
                })
                .map_err(|e| anyhow!("failed to spawn audio thread: {e}"))?,
        );
        Ok(())
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

// ---------------------------------------------------------------------------
// Subprocess backend (ffplay)
// ---------------------------------------------------------------------------

/// Arguments that make `ffplay` play raw stereo `f32` from stdin.
///
/// `-ch_layout` is the ffmpeg 6+ spelling; the older `-ac` is not accepted by
/// `ffplay` and causes it to exit before reading a single sample.
fn player_args(sample_rate: u32) -> Vec<String> {
    [
        "-hide_banner",
        "-loglevel",
        "error",
        "-nodisp",
        "-autoexit",
        "-probesize",
        "32",
        "-analyzeduration",
        "0",
        "-sync",
        "audio",
        "-fflags",
        "nobuffer",
        "-flags",
        "low_delay",
        "-f",
        "f32le",
        "-ar",
        &sample_rate.to_string(),
        "-ch_layout",
        "stereo",
        "-i",
        "pipe:0",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

/// Streams raw `f32` PCM into `ffplay` through a pipe.
pub struct SubprocessBackend {
    sample_rate: u32,
    program: &'static str,
    child: Option<Child>,
    stop: Arc<AtomicBool>,
    dropped: Arc<AtomicU64>,
    handle: Option<JoinHandle<()>>,
}

impl SubprocessBackend {
    /// Probe for a usable player *and* a usable audio device.
    pub fn new(sample_rate: u32) -> Result<Self> {
        let program: &'static str = "ffplay";
        if !program_available(program) {
            return Err(anyhow!("{program} is not installed"));
        }
        probe_device(program, sample_rate)?;
        Ok(Self {
            sample_rate,
            program,
            child: None,
            stop: Arc::new(AtomicBool::new(false)),
            dropped: Arc::new(AtomicU64::new(0)),
            handle: None,
        })
    }

    /// Chunks dropped because the player was not keeping up.
    pub fn dropped_chunks(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// Whether `program` can be executed.
fn program_available(program: &str) -> bool {
    Command::new(program)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .stdin(Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Feed a short burst of silence to `ffplay` and inspect what it says.
///
/// Returns `Ok(())` only if the player exited without complaining about audio
/// output. ALSA/SDL write their errors straight to stderr, so we can detect
/// "there is no sound card" and fall back instead of blocking on a dead pipe.
fn probe_device(program: &str, sample_rate: u32) -> Result<()> {
    let (sender, receiver) = mpsc::channel();
    let program_owned = program.to_string();
    thread::Builder::new()
        .name("cassette-audio-probe".into())
        .spawn(move || {
            let _ = sender.send(run_probe(&program_owned, sample_rate));
        })
        .map_err(|e| anyhow!("failed to spawn probe: {e}"))?;

    match receiver.recv_timeout(Duration::from_secs(5)) {
        Ok(result) => result,
        Err(_) => Err(anyhow!("{program} did not respond within 5s")),
    }
}

fn run_probe(program: &str, sample_rate: u32) -> Result<()> {
    let mut child = Command::new(program)
        .args(player_args(sample_rate))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow!("failed to start {program}: {e}"))?;

    let mut write_error = None;
    if let Some(mut stdin) = child.stdin.take() {
        let silence = vec![0u8; PROBE_FRAMES * 2 * size_of::<f32>()];
        write_error = stdin.write_all(&silence).err();
    }

    let output = child
        .wait_with_output()
        .map_err(|e| anyhow!("{program} probe failed: {e}"))?;
    let stderr = String::from_utf8_lossy(&output.stderr);

    if stderr.contains("Couldn't open audio device")
        || stderr.contains("Unknown PCM")
        || stderr.contains("cannot find card")
        || stderr.contains("No such file or directory")
    {
        return Err(anyhow!("no usable audio device: {}", first_line(&stderr)));
    }
    if !output.status.success() {
        let detail = if stderr.trim().is_empty() {
            format!("exited with {}", output.status)
        } else {
            first_line(&stderr)
        };
        return Err(anyhow!("{program}: {detail}"));
    }
    if let Some(e) = write_error {
        return Err(anyhow!("{program} closed its input early: {e}"));
    }
    Ok(())
}

/// First meaningful line of a diagnostic string.
fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("unknown error")
        .to_string()
}

impl AudioBackend for SubprocessBackend {
    fn name(&self) -> &'static str {
        self.program
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn start(&mut self, mut render: RenderFn) -> Result<()> {
        let mut child = Command::new(self.program)
            .args(player_args(self.sample_rate))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| anyhow!("failed to start {}: {e}", self.program))?;

        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(anyhow!("{} stdin unavailable", self.program));
        };

        self.stop.store(false, Ordering::Relaxed);
        let stop = self.stop.clone();
        let sample_rate = self.sample_rate;
        let sink = match PcmSink::spawn(stdin, stop.clone(), self.dropped.clone()) {
            Ok(sink) => sink,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        let spawned = thread::Builder::new()
            .name("cassette-audio-pipe".into())
            .spawn(move || {
                let mut buffer = vec![0.0f32; CHUNK_FRAMES * 2];
                let period = chunk_period(sample_rate);
                let mut deadline = Instant::now();
                while !stop.load(Ordering::Relaxed) && !sink.is_broken() {
                    render(&mut buffer);
                    sink.push(&buffer);
                    pace(&mut deadline, period);
                }
                sink.finish();
            });
        match spawned {
            Ok(handle) => {
                self.handle = Some(handle);
                self.child = Some(child);
                Ok(())
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(anyhow!("failed to spawn audio thread: {e}"))
            }
        }
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.wait();
        }
    }
}

// ---------------------------------------------------------------------------
// TCP stream backend (audio over SSH)
// ---------------------------------------------------------------------------

/// Streams raw `f32` PCM over a loopback TCP socket.
///
/// This is how you get audio out of a headless or SSH session: bind here, then
/// forward the port to your local machine and play the stream there.
///
/// ```text
/// # local machine
/// ssh -N -L 9999:127.0.0.1:9999 user@server
/// ffplay -f f32le -ar 44100 -ch_layout stereo tcp://127.0.0.1:9999
/// ```
///
/// Nothing is rendered until a client connects, so the transport never runs
/// ahead of something nobody can hear.
///
/// The desktop app starts this backend when `CASSETTE_STREAM_PORT` (the legacy
/// `ZBOUB_STREAM_PORT` is still accepted) is set to a nonzero port; it is never selected on its own. It is also reachable through
/// [`AudioEngine::start_streaming`](crate::core::engine::AudioEngine::start_streaming),
/// and `tests/test_engine.rs` covers it. See `docs/music-over-ssh.md`.
pub struct TcpStreamBackend {
    sample_rate: u32,
    port: u16,
    listener: Option<TcpListener>,
    stop: Arc<AtomicBool>,
    active: Arc<Mutex<Option<TcpStream>>>,
    dropped: Arc<AtomicU64>,
    handle: Option<JoinHandle<()>>,
}

impl TcpStreamBackend {
    /// Bind the loopback stream port. Pass `0` to let the OS choose one.
    pub fn new(sample_rate: u32, port: u16) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .map_err(|e| anyhow!("cannot bind 127.0.0.1:{port}: {e}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| anyhow!("cannot configure listener: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| anyhow!("cannot read stream address: {e}"))?
            .port();
        Ok(Self {
            sample_rate,
            port,
            listener: Some(listener),
            stop: Arc::new(AtomicBool::new(false)),
            active: Arc::new(Mutex::new(None)),
            dropped: Arc::new(AtomicU64::new(0)),
            handle: None,
        })
    }

    /// The port actually bound (useful when `0` was requested).
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Chunks dropped because the client was not keeping up.
    pub fn dropped_chunks(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

impl AudioBackend for TcpStreamBackend {
    fn name(&self) -> &'static str {
        "stream"
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn stream_port(&self) -> Option<u16> {
        Some(self.port)
    }

    fn start(&mut self, mut render: RenderFn) -> Result<()> {
        let listener = self
            .listener
            .take()
            .ok_or_else(|| anyhow!("stream listener already started"))?;
        let stop = self.stop.clone();
        let active = self.active.clone();
        let dropped = self.dropped.clone();
        let sample_rate = self.sample_rate;

        self.handle = Some(
            thread::Builder::new()
                .name("cassette-audio-stream".into())
                .spawn(move || {
                    let mut buffer = vec![0.0f32; CHUNK_FRAMES * 2];
                    let period = chunk_period(sample_rate);

                    while !stop.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_nodelay(true);
                                if let Ok(clone) = stream.try_clone()
                                    && let Ok(mut slot) = active.lock()
                                {
                                    *slot = Some(clone);
                                }

                                if let Ok(sink) =
                                    PcmSink::spawn(stream, stop.clone(), dropped.clone())
                                {
                                    let mut deadline = Instant::now();
                                    while !stop.load(Ordering::Relaxed) && !sink.is_broken() {
                                        render(&mut buffer);
                                        sink.push(&buffer);
                                        pace(&mut deadline, period);
                                    }
                                    sink.finish();
                                }

                                if let Ok(mut slot) = active.lock() {
                                    *slot = None;
                                }
                            }
                            Err(_) => thread::sleep(Duration::from_millis(5)),
                        }
                    }
                })
                .map_err(|e| anyhow!("failed to spawn stream thread: {e}"))?,
        );
        Ok(())
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Shutting the live socket down unblocks a writer parked in `write_all`.
        if let Ok(slot) = self.active.lock()
            && let Some(stream) = slot.as_ref()
        {
            let _ = stream.shutdown(Shutdown::Both);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

// ---------------------------------------------------------------------------
// cpal backend
// ---------------------------------------------------------------------------

#[cfg(feature = "cpal")]
mod cpal_backend {
    use super::{AudioBackend, RenderFn};
    use anyhow::{Result, anyhow};
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{SampleFormat, StreamConfig};

    /// Maximum frames rendered per chunk into the scratch buffer.
    const MAX_CALLBACK_FRAMES: usize = 4096;

    /// Direct device output through cpal.
    pub struct CpalBackend {
        device: cpal::Device,
        device_label: String,
        config: StreamConfig,
        format: SampleFormat,
        sample_rate: u32,
        channels: usize,
        stream: Option<cpal::Stream>,
    }

    impl CpalBackend {
        /// Open a named output device, or the default output device when `None`.
        pub fn with_device(name: Option<&str>) -> Result<Self> {
            let host = cpal::default_host();
            let device = match name.filter(|s| !s.is_empty() && *s != "default") {
                Some(wanted) => {
                    let mut found = None;
                    if let Ok(devices) = host.output_devices() {
                        for d in devices {
                            if d.name().ok().as_deref() == Some(wanted) {
                                found = Some(d);
                                break;
                            }
                        }
                    }
                    match found {
                        Some(d) => d,
                        None => host
                            .default_output_device()
                            .ok_or_else(|| anyhow!("output device {wanted:?} not found"))?,
                    }
                }
                None => host
                    .default_output_device()
                    .ok_or_else(|| anyhow!("no default output device"))?,
            };
            let device_label = device.name().unwrap_or_else(|_| "default".into());
            let supported = device
                .default_output_config()
                .map_err(|e| anyhow!("no output config: {e}"))?;
            let format = supported.sample_format();
            let mut config: StreamConfig = supported.config();
            if let cpal::SupportedBufferSize::Range { min, max } = supported.buffer_size() {
                config.buffer_size = cpal::BufferSize::Fixed(256.clamp(*min, *max));
            }
            Ok(Self {
                sample_rate: config.sample_rate.0,
                channels: config.channels as usize,
                device,
                device_label,
                config,
                format,
                stream: None,
            })
        }

        pub fn device_label(&self) -> &str {
            &self.device_label
        }

        fn build<T>(&self, mut render: RenderFn) -> Result<cpal::Stream>
        where
            T: cpal::SizedSample + cpal::FromSample<f32>,
        {
            let channels = self.channels.max(1);
            let mut scratch = vec![0.0f32; MAX_CALLBACK_FRAMES * 2];
            let stream = self
                .device
                .build_output_stream(
                    &self.config,
                    move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
                        let total_frames = out.len() / channels;
                        let mut done = 0;
                        while done < total_frames {
                            let frames = (total_frames - done).min(MAX_CALLBACK_FRAMES);
                            let stereo = &mut scratch[..frames * 2];
                            render(stereo);
                            for frame in 0..frames {
                                let left = stereo[frame * 2];
                                let right = stereo[frame * 2 + 1];
                                let base = (done + frame) * channels;
                                for channel in 0..channels {
                                    let value = match channel {
                                        0 => left,
                                        1 => right,
                                        _ => 0.0,
                                    };
                                    out[base + channel] = T::from_sample(value);
                                }
                            }
                            done += frames;
                        }
                        out[total_frames * channels..].fill(T::EQUILIBRIUM);
                    },
                    |_err| {},
                    None,
                )
                .map_err(|e| anyhow!("failed to build stream: {e}"))?;
            stream
                .play()
                .map_err(|e| anyhow!("failed to start stream: {e}"))?;
            Ok(stream)
        }
    }

    impl AudioBackend for CpalBackend {
        fn name(&self) -> &'static str {
            "cpal"
        }

        fn sample_rate(&self) -> u32 {
            self.sample_rate
        }

        fn start(&mut self, render: RenderFn) -> Result<()> {
            let stream = match self.format {
                SampleFormat::F32 => self.build::<f32>(render)?,
                SampleFormat::I16 => self.build::<i16>(render)?,
                SampleFormat::U16 => self.build::<u16>(render)?,
                other => return Err(anyhow!("unsupported sample format {other:?}")),
            };
            self.stream = Some(stream);
            Ok(())
        }

        fn stop(&mut self) {
            if let Some(stream) = self.stream.take() {
                let _ = stream.pause();
            }
        }
    }

    /// Whether a device is available.
    pub fn available() -> bool {
        cpal::default_host().default_output_device().is_some()
    }

    pub fn list_devices() -> super::AudioDeviceList {
        let host = cpal::default_host();
        let default_output = host.default_output_device().and_then(|d| d.name().ok());
        let default_input = host.default_input_device().and_then(|d| d.name().ok());
        let mut outputs = Vec::new();
        if let Ok(devs) = host.output_devices() {
            for d in devs {
                if let Ok(name) = d.name()
                    && !name.is_empty()
                    && !outputs.contains(&name)
                {
                    outputs.push(name);
                }
            }
        }
        let mut inputs = Vec::new();
        if let Ok(devs) = host.input_devices() {
            for d in devs {
                if let Ok(name) = d.name()
                    && !name.is_empty()
                    && !inputs.contains(&name)
                {
                    inputs.push(name);
                }
            }
        }
        super::AudioDeviceList {
            outputs,
            inputs,
            default_output,
            default_input,
        }
    }
}

/// Enumerate available audio output and input devices on the host.
pub fn list_audio_devices() -> AudioDeviceList {
    #[cfg(feature = "cpal")]
    {
        cpal_backend::list_devices()
    }
    #[cfg(not(feature = "cpal"))]
    {
        AudioDeviceList::default()
    }
}

/// Capacity of the lock-free mono ring buffer used for low-latency live input monitoring.
pub const LIVE_INPUT_RING_CAPACITY: usize = 8192;

#[cfg(feature = "cpal")]
fn find_input_device(device_name: Option<&str>) -> Result<cpal::Device> {
    use cpal::traits::{DeviceTrait, HostTrait};
    let host = cpal::default_host();
    if let Some(wanted) = device_name.filter(|s| !s.is_empty() && *s != "default") {
        let found = host
            .input_devices()
            .ok()
            .and_then(|mut devs| devs.find(|d| d.name().ok().as_deref() == Some(wanted)));
        return found
            .or_else(|| host.default_input_device())
            .ok_or_else(|| anyhow!("audio input device {wanted:?} not found"));
    }
    host.default_input_device()
        .ok_or_else(|| anyhow!("no audio input device available"))
}

#[cfg(feature = "cpal")]
fn build_live_input_stream<T, F>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    channels: usize,
    mut producer: rtrb::Producer<f32>,
    to_f32: F,
) -> Result<cpal::Stream>
where
    T: cpal::SizedSample,
    F: Fn(T) -> f32 + Send + 'static,
{
    use cpal::traits::DeviceTrait;
    let inv = 1.0 / channels as f32;
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                for frame in data.chunks(channels) {
                    let sum: f32 = frame.iter().map(|&s| to_f32(s)).sum();
                    let _ = producer.push(sum * inv);
                }
            },
            |_err| {},
            None,
        )
        .map_err(|e| anyhow!("failed to build live input stream: {e}"))
}

#[cfg(feature = "cpal")]
fn build_format_live_stream(
    device: &cpal::Device,
    supported: cpal::SupportedStreamConfig,
    producer: rtrb::Producer<f32>,
) -> Result<cpal::Stream> {
    let format = supported.sample_format();
    let mut config: cpal::StreamConfig = supported.config();
    if let cpal::SupportedBufferSize::Range { min, max } = supported.buffer_size() {
        config.buffer_size = cpal::BufferSize::Fixed(256.clamp(*min, *max));
    }
    let ch = (config.channels as usize).max(1);
    match format {
        cpal::SampleFormat::F32 => {
            build_live_input_stream::<f32, _>(device, &config, ch, producer, |s| s)
        }
        cpal::SampleFormat::I16 => {
            build_live_input_stream::<i16, _>(device, &config, ch, producer, |s| {
                f32::from(s) / 32_768.0
            })
        }
        cpal::SampleFormat::U16 => {
            build_live_input_stream::<u16, _>(device, &config, ch, producer, |s| {
                (f32::from(s) - 32_768.0) / 32_768.0
            })
        }
        other => Err(anyhow!("unsupported input format {other:?}")),
    }
}

/// Low-latency live audio input stream that feeds a lock-free `rtrb` ring buffer.
pub struct LiveInputStream {
    #[cfg(feature = "cpal")]
    stream: Option<cpal::Stream>,
}

impl LiveInputStream {
    /// Open a `cpal` input stream on the selected (or default) device, pushing mono `f32` samples
    /// into `producer` with zero allocations on the audio callback thread.
    pub fn open(device_name: Option<&str>, producer: rtrb::Producer<f32>) -> Result<Self> {
        #[cfg(feature = "cpal")]
        {
            use cpal::traits::{DeviceTrait, StreamTrait};
            let device = find_input_device(device_name)?;
            let supported = device
                .default_input_config()
                .map_err(|e| anyhow!("no input config: {e}"))?;
            let stream = build_format_live_stream(&device, supported, producer)?;
            stream
                .play()
                .map_err(|e| anyhow!("failed to start live input stream: {e}"))?;
            Ok(Self {
                stream: Some(stream),
            })
        }
        #[cfg(not(feature = "cpal"))]
        {
            let _ = (device_name, producer);
            Err(anyhow!("cpal feature is not enabled"))
        }
    }
}

impl Drop for LiveInputStream {
    fn drop(&mut self) {
        #[cfg(feature = "cpal")]
        {
            use cpal::traits::StreamTrait;
            if let Some(stream) = self.stream.take() {
                let _ = stream.pause();
            }
        }
    }
}

/// Active audio input recording session running on a dedicated thread.
pub struct AudioInputRecorder {
    stop_tx: Option<Sender<()>>,
    sample_rate: u32,
    handle: Option<JoinHandle<Vec<f32>>>,
}

impl AudioInputRecorder {
    /// Start recording from the named input device (or system default when `None`).
    pub fn start(device_name: Option<&str>) -> Result<Self> {
        #[cfg(feature = "cpal")]
        {
            use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
            let wanted = device_name
                .filter(|s| !s.is_empty() && *s != "default")
                .map(str::to_owned);
            let (ready_tx, ready_rx) = mpsc::channel::<Result<u32>>();
            let (stop_tx, stop_rx) = mpsc::channel::<()>();

            let handle = thread::Builder::new()
                .name("cassette-audio-input".into())
                .spawn(move || {
                    let host = cpal::default_host();
                    let device = match wanted.as_deref() {
                        Some(name) => {
                            let mut found = None;
                            if let Ok(devs) = host.input_devices() {
                                for d in devs {
                                    if d.name().ok().as_deref() == Some(name) {
                                        found = Some(d);
                                        break;
                                    }
                                }
                            }
                            found.or_else(|| host.default_input_device())
                        }
                        None => host.default_input_device(),
                    };
                    let Some(device) = device else {
                        let _ = ready_tx.send(Err(anyhow!("no audio input device available")));
                        return Vec::new();
                    };
                    let supported = match device.default_input_config() {
                        Ok(c) => c,
                        Err(e) => {
                            let _ = ready_tx.send(Err(anyhow!("no input config: {e}")));
                            return Vec::new();
                        }
                    };
                    let format = supported.sample_format();
                    let config: cpal::StreamConfig = supported.config();
                    let sr = config.sample_rate.0;
                    let channels = (config.channels as usize).max(1);
                    let ring_capacity = (sr as usize * 4).max(65_536);
                    let (mut prod, mut cons) = rtrb::RingBuffer::<f32>::new(ring_capacity);

                    let stream_res = match format {
                        cpal::SampleFormat::F32 => {
                            let inv = 1.0 / channels as f32;
                            device.build_input_stream(
                                &config,
                                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                                    for frame in data.chunks(channels) {
                                        let sum: f32 = frame.iter().copied().sum();
                                        let _ = prod.push(sum * inv);
                                    }
                                },
                                |_err| {},
                                None,
                            )
                        }
                        cpal::SampleFormat::I16 => {
                            let inv = 1.0 / (32_768.0 * channels as f32);
                            device.build_input_stream(
                                &config,
                                move |data: &[i16], _: &cpal::InputCallbackInfo| {
                                    for frame in data.chunks(channels) {
                                        let sum: f32 = frame.iter().map(|&s| f32::from(s)).sum();
                                        let _ = prod.push(sum * inv);
                                    }
                                },
                                |_err| {},
                                None,
                            )
                        }
                        cpal::SampleFormat::U16 => {
                            let inv = 1.0 / (32_768.0 * channels as f32);
                            device.build_input_stream(
                                &config,
                                move |data: &[u16], _: &cpal::InputCallbackInfo| {
                                    for frame in data.chunks(channels) {
                                        let sum: f32 =
                                            frame.iter().map(|&s| f32::from(s) - 32_768.0).sum();
                                        let _ = prod.push(sum * inv);
                                    }
                                },
                                |_err| {},
                                None,
                            )
                        }
                        other => {
                            let _ =
                                ready_tx.send(Err(anyhow!("unsupported input format {other:?}")));
                            return Vec::new();
                        }
                    };

                    let stream = match stream_res {
                        Ok(s) => s,
                        Err(e) => {
                            let _ = ready_tx.send(Err(anyhow!("failed to open input stream: {e}")));
                            return Vec::new();
                        }
                    };
                    if let Err(e) = stream.play() {
                        let _ = ready_tx.send(Err(anyhow!("failed to start input stream: {e}")));
                        return Vec::new();
                    }
                    let _ = ready_tx.send(Ok(sr));
                    let mut recorded = Vec::with_capacity(sr as usize * 10);
                    loop {
                        while let Ok(sample) = cons.pop() {
                            recorded.push(sample);
                        }
                        match stop_rx.recv_timeout(Duration::from_millis(5)) {
                            Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                            Err(RecvTimeoutError::Timeout) => {}
                        }
                    }
                    drop(stream);
                    while let Ok(sample) = cons.pop() {
                        recorded.push(sample);
                    }
                    recorded
                })
                .map_err(|e| anyhow!("failed to spawn input thread: {e}"))?;

            match ready_rx.recv_timeout(Duration::from_secs(3)) {
                Ok(Ok(sample_rate)) => Ok(Self {
                    stop_tx: Some(stop_tx),
                    sample_rate,
                    handle: Some(handle),
                }),
                Ok(Err(e)) => {
                    let _ = handle.join();
                    Err(e)
                }
                Err(_) => Err(anyhow!("timed out opening audio input device")),
            }
        }
        #[cfg(not(feature = "cpal"))]
        {
            let _ = device_name;
            Err(anyhow!("cpal feature is not enabled"))
        }
    }

    /// Stop recording and return `(mono_samples, sample_rate)`.
    pub fn stop(mut self) -> (Vec<f32>, u32) {
        if let Some(tx) = self.stop_tx.take() {
            let _ = tx.send(());
        }
        let data = self
            .handle
            .take()
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();
        (data, self.sample_rate)
    }
}

/// The chosen backend plus a human-readable note explaining the choice.
pub struct BackendChoice {
    pub backend: Box<dyn AudioBackend>,
    pub sample_rate: u32,
    pub note: String,
}

/// What the user asked for on the command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendPreference {
    /// Pick the best device available.
    Auto,
    /// Stream raw PCM over loopback TCP for `ssh -L` playback.
    Stream { port: u16 },
}

/// Pick the best backend available on this machine.
///
/// The note always explains the outcome so the UI can tell the user *why* it is
/// silent and what to install.
pub fn select_backend(preference: BackendPreference) -> BackendChoice {
    select_backend_for_device(preference, None)
}

/// Pick the best backend available on this machine, optionally targeting a specific output device.
pub fn select_backend_for_device(
    preference: BackendPreference,
    output_device: Option<&str>,
) -> BackendChoice {
    if let BackendPreference::Stream { port } = preference {
        return match TcpStreamBackend::new(DEFAULT_SAMPLE_RATE, port) {
            Ok(backend) => {
                let port = backend.port();
                BackendChoice {
                    backend: Box::new(backend),
                    sample_rate: DEFAULT_SAMPLE_RATE,
                    note: format!(
                        "streaming PCM on 127.0.0.1:{port} — connect a local player (see README: Audio over SSH)"
                    ),
                }
            }
            Err(error) => BackendChoice {
                backend: Box::new(NullBackend::new(DEFAULT_SAMPLE_RATE)),
                sample_rate: DEFAULT_SAMPLE_RATE,
                note: format!("silent: {error}"),
            },
        };
    }

    #[cfg(feature = "cpal")]
    {
        if cpal_backend::available()
            && let Ok(backend) = cpal_backend::CpalBackend::with_device(output_device)
        {
            let sample_rate = backend.sample_rate();
            let note = format!("direct device output ({})", backend.device_label());
            return BackendChoice {
                backend: Box::new(backend),
                sample_rate,
                note,
            };
        }
    }
    #[cfg(not(feature = "cpal"))]
    let _ = output_device;

    match SubprocessBackend::new(DEFAULT_SAMPLE_RATE) {
        Ok(backend) => BackendChoice {
            backend: Box::new(backend),
            sample_rate: DEFAULT_SAMPLE_RATE,
            note: "playback through ffplay (install libasound2-dev and build with --features cpal for low latency)".into(),
        },
        Err(error) => BackendChoice {
            backend: Box::new(NullBackend::new(DEFAULT_SAMPLE_RATE)),
            sample_rate: DEFAULT_SAMPLE_RATE,
            note: format!("silent: {error}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn shared_state_round_trips() {
        let shared = SharedState::new(48_000);
        let mut peaks = [0.0f32; MAX_TRACKS];
        peaks[2] = 0.75;
        shared.publish(1_234, true, false, 512, &peaks);
        assert_eq!(shared.position_frames.load(Ordering::Relaxed), 1_234);
        assert_eq!(shared.count_in_frames.load(Ordering::Relaxed), 512);
        assert!(shared.playing.load(Ordering::Relaxed));
        assert!((shared.peaks()[2] - 0.75).abs() < 1e-6);
    }

    #[test]
    fn the_scope_reads_oldest_first_across_the_wrap() {
        let scope = Scope::default();
        for frame in 0..SCOPE_FRAMES + 10 {
            scope.push(frame as f32);
        }
        let frames = scope.read();
        assert_eq!(frames.len(), SCOPE_FRAMES);
        assert_eq!(frames[0], 10.0);
        assert_eq!(frames[SCOPE_FRAMES - 1], (SCOPE_FRAMES + 9) as f32);
        assert!(frames.windows(2).all(|pair| pair[1] == pair[0] + 1.0));
    }

    #[test]
    fn a_fresh_scope_reads_silence_then_the_newest_frame_last() {
        let scope = Scope::default();
        assert!(scope.read().iter().all(|frame| *frame == 0.0));
        scope.push(0.5);
        let frames = scope.read();
        assert_eq!(frames[SCOPE_FRAMES - 1], 0.5);
        assert_eq!(frames[0], 0.0);
    }

    #[test]
    fn ffplay_never_receives_the_unknown_ac_flag() {
        let args = player_args(44_100);
        assert!(!args.iter().any(|a| a == "-ac"));
        assert!(
            args.windows(2)
                .any(|w| w[0] == "-ch_layout" && w[1] == "stereo")
        );
    }

    #[test]
    fn null_backend_renders_and_stops() {
        let frames = Arc::new(AtomicUsize::new(0));
        let counter = frames.clone();
        let mut backend = NullBackend::new(44_100);
        let render: RenderFn = Box::new(move |out: &mut [f32]| {
            counter.fetch_add(out.len() / 2, Ordering::Relaxed);
        });
        backend.start(render).expect("start");
        thread::sleep(Duration::from_millis(80));
        backend.stop();
        assert!(frames.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn select_backend_always_returns_something_with_a_reason() {
        let choice = select_backend(BackendPreference::Auto);
        assert!(choice.sample_rate > 0);
        assert!(!choice.backend.name().is_empty());
        assert!(!choice.note.is_empty());
    }

    #[test]
    fn stream_backend_sends_audio_to_a_connected_client() {
        // Port 0 lets the OS pick, so parallel tests can never clash.
        let mut backend = TcpStreamBackend::new(44_100, 0).expect("bind stream port");
        let port = backend.port();
        let render: RenderFn = Box::new(|out: &mut [f32]| {
            for sample in out.iter_mut() {
                *sample = 0.5;
            }
        });
        backend.start(render).expect("start streaming");

        let mut client = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        let mut chunk = [0u8; 64];
        let mut received = 0usize;
        while received < chunk.len() {
            match std::io::Read::read(&mut client, &mut chunk[received..]) {
                Ok(0) => break,
                Ok(n) => received += n,
                Err(_) => break,
            }
        }
        backend.stop();

        assert!(received > 0, "client should receive PCM bytes");
        // 0.5f32 little-endian is 00 00 00 3F.
        assert_eq!(&chunk[0..4], &0.5f32.to_le_bytes());
    }

    struct GatedWriter(Arc<AtomicBool>);

    impl Write for GatedWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            while !self.0.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(1));
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn sink_drops_instead_of_blocking_when_writer_stalls() {
        let gate = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicU64::new(0));
        let sink =
            PcmSink::spawn(GatedWriter(gate.clone()), stop, dropped.clone()).expect("spawn sink");
        let samples = vec![0.0f32; CHUNK_FRAMES * 2];

        let started = Instant::now();
        let accepted = (0..100).filter(|_| sink.push(&samples)).count();

        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(accepted <= QUEUE_CHUNKS + 1);
        assert_eq!(dropped.load(Ordering::Relaxed), (100 - accepted) as u64);
        gate.store(true, Ordering::Relaxed);
        sink.finish();
    }

    #[test]
    fn stream_backend_keeps_rendering_when_client_never_reads() {
        let mut backend = TcpStreamBackend::new(100_000_000, 0).expect("bind stream port");
        let port = backend.port();
        let calls = Arc::new(AtomicU64::new(0));
        let counter = calls.clone();
        let render: RenderFn = Box::new(move |out: &mut [f32]| {
            out.fill(0.25);
            counter.fetch_add(1, Ordering::Relaxed);
        });
        backend.start(render).expect("start streaming");
        let _client = TcpStream::connect(("127.0.0.1", port)).expect("connect");

        let deadline = Instant::now() + Duration::from_secs(10);
        while backend.dropped_chunks() == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            backend.dropped_chunks() > 0,
            "stalled client should cause drops"
        );

        let before = calls.load(Ordering::Relaxed);
        thread::sleep(Duration::from_millis(100));
        assert!(
            calls.load(Ordering::Relaxed) > before,
            "render must not stall"
        );

        let stopped = Instant::now();
        backend.stop();
        assert!(stopped.elapsed() < Duration::from_secs(3));
    }
}
