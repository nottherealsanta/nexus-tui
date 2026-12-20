//! GPT-Live call audio (docs/manager.md section 5): the TUI only captures the microphone and plays speech.
//!
//! Core owns the call (its WebRTC peer to OpenAI, the sideband, the credentials and the Manager). This module moves
//! raw PCM16 mono 24 kHz over one WebSocket (`/api/manager/live/audio`): microphone frames up, speech frames down.
//! No WebRTC and no Opus here, so there is no helper binary. There is no echo cancellation: use headphones, or the
//! microphone is muted while speech plays (`half_duplex`). Not verified against the real service or real devices.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{mpsc as std_mpsc, Arc};
use std::time::{Duration, Instant};

use cpal::traits::StreamTrait;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::audio_capture::{
    acquire_mic_after_dictation, MicOwner, DICTATION_RELEASE_STEP, DICTATION_RELEASE_TIMEOUT,
};
use crate::dictation::{open_input, AudioMessage, Resampler};

pub const RATE: u32 = 24_000;
/// What the user sees while a call has been lost: the reason, once.
pub type Lost = mpsc::UnboundedReceiver<String>;

/// Levels shared with the Manager's indicator, 0 to 1. Cheap to clone and read from any thread.
#[derive(Clone, Default)]
pub struct Levels {
    pub speaking_until: Arc<std::sync::Mutex<Option<Instant>>>,
    mic: Arc<AtomicU32>,
    speech: Arc<AtomicU32>,
}

impl Levels {
    pub fn mic(&self) -> f32 {
        (f32::from_bits(self.mic.load(Ordering::Relaxed)) * 5.0).clamp(0.0, 1.0)
    }
    pub fn speaking(&self, now: Instant) -> bool {
        self.speaking_until
            .lock()
            .is_ok_and(|at| at.is_some_and(|at| now < at))
    }

    pub fn speech(&self) -> f32 {
        (f32::from_bits(self.speech.load(Ordering::Relaxed)) * 5.0).clamp(0.0, 1.0)
    }
}

impl std::fmt::Debug for Levels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Levels")
    }
}

impl PartialEq for Levels {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.mic, &other.mic)
    }
}

fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

/// Half duplex follows audible samples consumed by the output device. A live
/// WebRTC track sends silence continuously, so a nonempty player is not speech.
#[derive(Clone)]
struct EchoGuard {
    start: Instant,
    until_ms: Arc<AtomicU64>,
}

impl EchoGuard {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            until_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    fn observe_at(&self, level: f32, now_ms: u64) {
        if level > 0.003 {
            self.until_ms
                .store(now_ms.saturating_add(200), Ordering::Relaxed);
        }
    }

    // Deliberately matches nexus01 rust/live/src/dsp.rs: speech above the
    // barge-in threshold must reach the service even while playback is active.
    fn allow_mic_at(&self, now_ms: u64, headphones: bool, mic_rms: f32) -> bool {
        !self.holds_at(now_ms, headphones) || mic_rms > 0.12
    }

    fn holds_at(&self, now_ms: u64, headphones: bool) -> bool {
        !headphones && now_ms < self.until_ms.load(Ordering::Relaxed)
    }
}

/// Meter the samples actually pulled by rodio, including silent frames.
struct SpeechMeter<S> {
    inner: S,
    gate: EchoGuard,
    levels: Levels,
    sum: f32,
    count: usize,
}

impl<S: rodio::Source> Iterator for SpeechMeter<S> {
    type Item = rodio::Sample;

    fn next(&mut self) -> Option<Self::Item> {
        let sample = self.inner.next();
        if let Some(value) = sample {
            self.sum += value * value;
            self.count += 1;
            if self.count >= 240 {
                let level = (self.sum / self.count as f32).sqrt();
                self.levels.speech.store(level.to_bits(), Ordering::Relaxed);
                if level > 0.01 {
                    *self.levels.speaking_until.lock().unwrap() =
                        Some(Instant::now() + Duration::from_millis(350));
                }
                self.gate
                    .observe_at(level, self.gate.start.elapsed().as_millis() as u64);
                self.sum = 0.0;
                self.count = 0;
            }
        }
        sample
    }
}

impl<S: rodio::Source> rodio::Source for SpeechMeter<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.inner.channels()
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.inner.sample_rate()
    }
    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }
}

/// Start cushion, growth step and ceiling for the jitter buffer, in milliseconds.
const CUSHION_START_MS: usize = 120;
const CUSHION_STEP_MS: usize = 60;
const CUSHION_MAX_MS: usize = 300;
/// A dry-out followed by more audio within this long is a mid-speech underrun (jitter), not the end of an utterance.
const UNDERRUN_WINDOW: Duration = Duration::from_millis(1500);
/// Fade length (5 ms at 24 kHz) applied when playback (re)starts and when it runs dry, to avoid clicks.
const FADE_SAMPLES: usize = RATE as usize * 5 / 1000;

/// One continuous source keeps the output resampler alive across network packets.
/// Adaptive jitter buffer: collects `cushion` (120 ms at the start of a call) before starting or recovering.
/// Rule: when the buffer runs dry and more audio arrives within 1.5 s, that was jitter, so the cushion grows by
/// 60 ms up to 300 ms for the rest of the call. A longer silence is a normal end of utterance and does not grow it.
/// `clear` (barge-in) drops the audio but keeps the learned cushion; a new call builds a new buffer.
struct AudioBuffer {
    samples: std::collections::VecDeque<f32>,
    started: bool,
    cushion: usize,
    dry_at: Option<Instant>,
    fade_in: usize,
    fade_out: usize,
    last: f32,
}
impl Default for AudioBuffer {
    fn default() -> Self {
        Self {
            samples: Default::default(),
            started: false,
            cushion: RATE as usize * CUSHION_START_MS / 1000,
            dry_at: None,
            fade_in: 0,
            fade_out: 0,
            last: 0.0,
        }
    }
}
impl AudioBuffer {
    fn push(&mut self, samples: Vec<f32>) {
        self.push_at(samples, Instant::now());
    }
    fn push_at(&mut self, samples: Vec<f32>, now: Instant) {
        if let Some(dry) = self.dry_at.take() {
            if now.saturating_duration_since(dry) <= UNDERRUN_WINDOW {
                let max = RATE as usize * CUSHION_MAX_MS / 1000;
                self.cushion = (self.cushion + RATE as usize * CUSHION_STEP_MS / 1000).min(max);
            }
        }
        self.samples.extend(samples);
    }
    fn next_sample(&mut self) -> f32 {
        self.next_sample_at(Instant::now())
    }
    fn next_sample_at(&mut self, now: Instant) -> f32 {
        if !self.started {
            if self.samples.len() < self.cushion {
                return self.tail();
            }
            self.started = true;
            self.fade_out = 0;
            self.fade_in = 0;
        }
        match self.samples.pop_front() {
            Some(sample) => {
                self.last = sample;
                if self.fade_in < FADE_SAMPLES {
                    self.fade_in += 1;
                    return sample * self.fade_in as f32 / FADE_SAMPLES as f32;
                }
                sample
            }
            None => {
                self.started = false;
                self.dry_at = Some(now);
                self.fade_out = FADE_SAMPLES;
                self.tail()
            }
        }
    }
    /// The last played sample ramped to zero, so an underrun does not cut with a click.
    fn tail(&mut self) -> f32 {
        if self.fade_out == 0 {
            return 0.0;
        }
        self.fade_out -= 1;
        self.last * self.fade_out as f32 / FADE_SAMPLES as f32
    }
    fn clear(&mut self) {
        self.samples.clear();
        self.started = false;
        self.dry_at = None;
        self.fade_out = 0;
    }
}

/// Messages on the speech path. A `Clear` marker sits in the same ordered queue as
/// binary speech, so model interruption flushes audio that arrived before it without
/// dropping the next speech frame.
enum Speech {
    Samples(Vec<f32>),
    Clear,
}

fn speech_frame(message: Message) -> Option<Speech> {
    match message {
        Message::Binary(data) => Some(Speech::Samples(from_pcm16(&data))),
        Message::Text(text) if text.trim() == "clear" => Some(Speech::Clear),
        _ => None,
    }
}

fn apply_speech(
    message: Speech,
    output: &Arc<std::sync::Mutex<AudioBuffer>>,
    levels: &Levels,
    gate: &EchoGuard,
) {
    match message {
        Speech::Samples(samples) => output.lock().unwrap().push(samples),
        Speech::Clear => {
            output.lock().unwrap().clear();
            levels.speech.store(0f32.to_bits(), Ordering::Relaxed);
            gate.until_ms.store(0, Ordering::Relaxed);
            *levels.speaking_until.lock().unwrap() = None;
        }
    }
}

struct LiveSource(Arc<std::sync::Mutex<AudioBuffer>>);
impl Iterator for LiveSource {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        Some(self.0.lock().map_or(0.0, |mut buffer| buffer.next_sample()))
    }
}
impl rodio::Source for LiveSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> rodio::ChannelCount {
        std::num::NonZero::new(1).unwrap()
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        std::num::NonZero::new(RATE).unwrap()
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

pub fn to_pcm16(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

pub fn from_pcm16(bytes: &[u8]) -> Vec<f32> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| i16::from_le_bytes(*b) as f32 / 32768.0)
        .collect()
}

static CALL: std::sync::Mutex<Option<LiveAudio>> = std::sync::Mutex::new(None);
static LOST: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
/// Set while the wake acknowledgement is playing so the live call keeps
/// sending keepalive frames instead of the microphone hearing the reply.
static ACK_HOLD: AtomicBool = AtomicBool::new(false);

/// Open the running call's audio for this stream: Core opens its own call first, then the socket and devices here.
/// Errors are fit for a toast. Half-duplex unless `NEXUS_LIVE_HEADPHONES=1`.
pub async fn open(http: &crate::transport::Http, stream_id: &str) -> Result<(), String> {
    close();
    http.call(
        reqwest::Method::POST,
        "/api/manager/live/start",
        &[],
        Some(&serde_json::json!({ "stream_id": stream_id })),
        None,
        None,
    )
    .await
    .map_err(|e| match e.api() {
        Some(a) => a.message.clone(),
        None => e.to_string(),
    })?;
    let url = http.socket_url("/api/manager/live/audio", &[("stream_id", stream_id)]);
    let headphones = std::env::var("NEXUS_LIVE_HEADPHONES").is_ok_and(|v| v == "1");
    let (audio, mut lost) = LiveAudio::start(url, headphones).await?;
    if let Ok(mut slot) = LOST.lock() {
        *slot = None;
    }
    tokio::spawn(async move {
        if let Some(why) = lost.recv().await {
            if let Ok(mut slot) = LOST.lock() {
                *slot = Some(why);
            }
        }
    });
    if let Ok(mut call) = CALL.lock() {
        *call = Some(audio);
    }
    Ok(())
}

/// Hang up this client's side. Idempotent.
pub fn close() {
    if let Some(audio) = CALL.lock().ok().and_then(|mut c| c.take()) {
        audio.stop();
    }
}

pub fn is_open() -> bool {
    CALL.lock().is_ok_and(|c| c.is_some())
}

pub fn levels() -> Option<Levels> {
    CALL.lock()
        .ok()
        .and_then(|c| c.as_ref().map(|a| a.levels.clone()))
}

/// Hold the live microphone while the wake acknowledgement plays.
pub fn set_ack_hold(hold: bool) {
    ACK_HOLD.store(hold, Ordering::SeqCst);
}

pub fn ack_hold() -> bool {
    ACK_HOLD.load(Ordering::SeqCst)
}

struct CallTiming {
    started: Instant,
    first_mic: AtomicBool,
    first_sent: AtomicBool,
    first_packet: AtomicBool,
}

impl CallTiming {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            first_mic: AtomicBool::new(false),
            first_sent: AtomicBool::new(false),
            first_packet: AtomicBool::new(false),
        }
    }

    fn note_mic(&self, samples: usize) {
        if !self.first_mic.swap(true, Ordering::SeqCst) {
            crate::wake::audio_log(format!(
                "[manager-audio] first mic 24k t={:.3}s samples={samples}",
                self.started.elapsed().as_secs_f32()
            ));
        }
    }

    fn note_sent(&self, bytes: usize) {
        if bytes > 0 && !self.first_sent.swap(true, Ordering::SeqCst) {
            crate::wake::audio_log(format!(
                "[manager-audio] first audio packet sent t={:.3}s bytes={bytes}",
                self.started.elapsed().as_secs_f32()
            ));
        }
    }

    fn note_packet(&self, bytes: usize) {
        if !self.first_packet.swap(true, Ordering::SeqCst) {
            crate::wake::audio_log(format!(
                "[manager-audio] first server packet t={:.3}s bytes={bytes}",
                self.started.elapsed().as_secs_f32()
            ));
        }
    }
}

/// Mute or unmute the microphone for the running call (the socket stays open).
pub fn set_muted(muted: bool) {
    if let Some(audio) = CALL
        .lock()
        .ok()
        .and_then(|c| c.as_ref().map(|a| a.muted.clone()))
    {
        audio.store(muted, Ordering::SeqCst);
    }
}

pub fn interrupt() {
    if let Some(audio) = CALL
        .lock()
        .ok()
        .and_then(|c| c.as_ref().map(|a| a.speech.clone()))
    {
        let _ = audio.send(Speech::Clear);
    }
}

/// The reason the call's audio ended on its own, once.
pub fn take_lost() -> Option<String> {
    LOST.lock().ok().and_then(|mut l| l.take())
}

/// A running call's audio. Dropping it (or `stop`) closes the socket and releases both devices.
pub struct LiveAudio {
    stop: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    speech: std_mpsc::Sender<Speech>,
    pub levels: Levels,
    task: tokio::task::JoinHandle<()>,
    devices: Option<std::thread::JoinHandle<()>>,
}

/// Signal the device thread and join it on a reaper thread. Never blocks the
/// caller/UI, and is also the failure path when readiness never arrives.
fn stop_and_reap(stop: &Arc<AtomicBool>, thread: Option<std::thread::JoinHandle<()>>) {
    stop.store(true, Ordering::SeqCst);
    if let Some(thread) = thread {
        let _ = std::thread::Builder::new()
            .name("nexus-live-reaper".into())
            .spawn(move || {
                let _ = thread.join();
            });
    }
}

impl LiveAudio {
    /// Open the socket and both devices. `url` is the full `ws(s)://.../api/manager/live/audio?...` address.
    /// Errors are fit for a toast. `lost` gets one message if the call's audio ends on its own.
    pub async fn start(url: String, headphones: bool) -> Result<(Self, Lost), String> {
        let timing = Arc::new(CallTiming::new());
        crate::wake::audio_log("[manager-audio] call start url-host-redacted");
        let (ws, _) = tokio::time::timeout(
            Duration::from_secs(10),
            tokio_tungstenite::connect_async(url),
        )
        .await
        .map_err(|_| "Core did not open the call's audio connection in time".to_owned())?
        .map_err(|e| format!("Could not open the call's audio connection to Core: {e}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let muted = Arc::new(AtomicBool::new(false));
        let levels = Levels::default();
        let (mic_tx, mic_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let (speech_tx, speech_rx) = std_mpsc::channel::<Speech>();
        let (ready_tx, ready_rx) = std_mpsc::channel::<Result<(), String>>();
        let devices_thread = {
            let (stop, muted, levels) = (stop.clone(), muted.clone(), levels.clone());
            let timing = timing.clone();
            std::thread::Builder::new()
                .name("nexus-live-devices".into())
                .spawn(move || {
                    devices(
                        stop, muted, levels, timing, headphones, mic_tx, speech_rx, ready_tx,
                    )
                })
                .map_err(|error| format!("Could not start the live audio thread: {error}"))?
        };
        let ready =
            tokio::task::spawn_blocking(move || ready_rx.recv_timeout(Duration::from_secs(5)))
                .await;
        let failure = match ready {
            Ok(Ok(Ok(()))) => None,
            Ok(Ok(Err(error))) => Some(error),
            _ => Some("The audio devices did not open in time".to_owned()),
        };
        if let Some(error) = failure {
            // The thread may still be opening a device. Stop it and reap it;
            // dropping the handle here would orphan the MicGuard it holds.
            stop_and_reap(&stop, Some(devices_thread));
            return Err(error);
        }
        let (lost_tx, lost) = mpsc::unbounded_channel();
        let socket_speech = speech_tx.clone();
        let task = tokio::spawn(socket(
            ws,
            stop.clone(),
            muted.clone(),
            mic_rx,
            socket_speech,
            lost_tx,
            timing,
        ));
        Ok((
            Self {
                stop,
                muted,
                speech: speech_tx,
                levels,
                task,
                devices: Some(devices_thread),
            },
            lost,
        ))
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::SeqCst);
    }

    /// Drop speech that is queued on the speaker (barge-in).
    pub fn interrupt(&self) {
        let _ = self.speech.send(Speech::Clear);
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.task.abort();
        stop_and_reap(&self.stop, self.devices.take());
    }
}

impl Drop for LiveAudio {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn socket(
    ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    stop: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    mut mic: mpsc::UnboundedReceiver<Vec<u8>>,
    speech: std_mpsc::Sender<Speech>,
    lost: mpsc::UnboundedSender<String>,
    timing: Arc<CallTiming>,
) {
    let (mut tx, mut rx) = ws.split();
    let mut was_muted = false;
    let why = loop {
        tokio::select! {
            frame = mic.recv() => {
                let Some(frame) = frame else { break "The microphone stopped.".to_owned() };
                let now = muted.load(Ordering::SeqCst);
                if now != was_muted {
                    was_muted = now;
                    if tx.send(Message::text(if now { "mute" } else { "unmute" })).await.is_err() {
                        break "The voice connection to Core closed.".to_owned();
                    }
                }
                if !now {
                    let bytes = frame.len();
                    if tx.send(Message::binary(frame)).await.is_err() {
                        break "The voice connection to Core closed.".to_owned();
                    }
                    timing.note_sent(bytes);
                }
            }
            message = rx.next() => match message {
                Some(Ok(frame)) => {
                    if matches!(frame, Message::Close(_)) {
                        break "The voice connection to Core closed.".to_owned();
                    }
                    if let Message::Binary(data) = &frame {
                        timing.note_packet(data.len());
                    }
                    if let Some(speech_msg) = speech_frame(frame) {
                        let _ = speech.send(speech_msg);
                    }
                }
                None => break "The voice connection to Core closed.".to_owned(),
                Some(Err(e)) => break format!("The voice connection to Core failed: {e}"),
            },
            _ = tokio::time::sleep(Duration::from_millis(200)) => {
                if stop.load(Ordering::SeqCst) { return; }
            }
        }
    };
    if !stop.load(Ordering::SeqCst) {
        let _ = lost.send(why);
    }
    let _ = tx.close().await;
}

/// The audio device thread: cpal input to 24 kHz frames, rodio output of Core's speech. The handles are not `Send`,
/// so they live and die here.
#[allow(clippy::too_many_arguments)]
fn devices(
    stop: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    levels: Levels,
    timing: Arc<CallTiming>,
    headphones: bool,
    mic_tx: mpsc::UnboundedSender<Vec<u8>>,
    speech_rx: std_mpsc::Receiver<Speech>,
    ready: std_mpsc::Sender<Result<(), String>>,
) {
    let _guard = match acquire_mic_after_dictation(
        MicOwner::Manager,
        DICTATION_RELEASE_TIMEOUT,
        DICTATION_RELEASE_STEP,
    ) {
        Ok(guard) => guard,
        Err(message) => {
            let _ = ready.send(Err(message));
            return;
        }
    };
    let (audio_tx, audio_rx) = std_mpsc::channel::<AudioMessage>();
    let input = open_input(audio_tx);
    let (input_stream, rate, channels) = match input {
        Ok(v) => v,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let sink = match crate::audio_output::open() {
        Ok(s) => s,
        Err(e) => {
            let _ = ready.send(Err(format!("No audio output: {e}")));
            return;
        }
    };
    let player = rodio::Player::connect_new(sink.mixer());
    let Some(mut resampler) = Resampler::to_rate(rate, channels, RATE) else {
        let _ = ready.send(Err("The microphone reported no usable format".into()));
        return;
    };
    if let Err(error) = input_stream.play() {
        let _ = ready.send(Err(format!("Could not start microphone input: {error}")));
        return;
    }
    let _ = ready.send(Ok(()));
    let mut pending: Vec<f32> = Vec::new();
    let gate = EchoGuard::new();
    let output = Arc::new(std::sync::Mutex::new(AudioBuffer::default()));
    player.append(SpeechMeter {
        inner: LiveSource(output.clone()),
        gate: gate.clone(),
        levels: levels.clone(),
        sum: 0.0,
        count: 0,
    });
    while !stop.load(Ordering::SeqCst) {
        while let Ok(message) = speech_rx.try_recv() {
            apply_speech(message, &output, &levels, &gate);
        }
        match audio_rx.recv_timeout(Duration::from_millis(10)) {
            Ok(AudioMessage::Samples(raw)) => {
                let mono = resampler.push(&raw);
                if !mono.is_empty() {
                    timing.note_mic(mono.len());
                }
                levels.mic.store(rms(&mono).to_bits(), Ordering::Relaxed);
                // Without echo cancellation the microphone hears the speaker: with no headphones, hold it
                // while speech is playing so the voice does not answer itself.
                let hold = !gate.allow_mic_at(
                    gate.start.elapsed().as_millis() as u64,
                    headphones,
                    rms(&mono),
                );
                if hold {
                    pending.clear();
                } else {
                    pending.extend(mono);
                }
                while pending.len() >= 480 {
                    let frame: Vec<f32> = pending.drain(..480).collect();
                    if !muted.load(Ordering::SeqCst) && !ack_hold() {
                        let _ = mic_tx.send(to_pcm16(&frame));
                    } else {
                        let _ = mic_tx.send(Vec::new());
                    }
                }
            }
            Ok(AudioMessage::Failed(_)) | Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    drop(input_stream);
    player.stop();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_capture::acquire_mic;

    #[test]
    fn readiness_failure_signals_stop_and_reaps_the_device_thread() {
        let stop = Arc::new(AtomicBool::new(false));
        let exited = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = stop.clone();
            let exited = exited.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                exited.store(true, Ordering::SeqCst);
            })
        };
        stop_and_reap(&stop, Some(thread));
        for _ in 0..200 {
            if exited.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(stop.load(Ordering::SeqCst));
        assert!(
            exited.load(Ordering::SeqCst),
            "device thread was not reaped"
        );
    }

    #[test]
    fn manager_live_refuses_while_the_recorder_owns_the_microphone() {
        let _test = crate::audio_capture::mic_test_guard();
        let held = acquire_mic(MicOwner::Recorder).unwrap();
        let (mic_tx, _mic_rx) = mpsc::unbounded_channel();
        let (_speech_tx, speech_rx) = std_mpsc::channel();
        let (ready_tx, ready_rx) = std_mpsc::channel();
        devices(
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            Levels::default(),
            Arc::new(CallTiming::new()),
            false,
            mic_tx,
            speech_rx,
            ready_tx,
        );
        let error = ready_rx.recv().unwrap().unwrap_err();
        assert!(error.contains("recorder"), "{error}");
        drop(held);
    }

    #[test]
    fn voice_barge_in_crosses_the_echo_guard_as_in_nexus01() {
        let data: serde_json::Value =
            serde_json::from_str(nexus_interface::scenarios::MANAGER_BARGE_IN).unwrap();
        let gate = EchoGuard::new();
        gate.observe_at(data["speaker_rms"].as_f64().unwrap() as f32, 100);
        assert!(gate.allow_mic_at(150, false, data["microphone_rms"].as_f64().unwrap() as f32));
        assert!(!gate.allow_mic_at(150, false, data["echo_rms"].as_f64().unwrap() as f32));
        assert!(gate.allow_mic_at(150, true, 0.02));
    }

    fn drain(buffer: &mut AudioBuffer, n: usize, now: Instant) -> Vec<f32> {
        (0..n).map(|_| buffer.next_sample_at(now)).collect()
    }

    #[test]
    fn playback_waits_for_120_ms_then_spans_packets() {
        let now = Instant::now();
        let mut buffer = AudioBuffer::default();
        buffer.push_at(vec![0.5; 2880 - 480], now);
        assert_eq!(buffer.next_sample_at(now), 0.0); // 100 ms is not enough
        assert_eq!(buffer.samples.len(), 2400); // no audio discarded
        buffer.push_at(vec![0.5; 480 + 960], now);
        let out = drain(&mut buffer, 3840, now);
        assert!(out[0] > 0.0 && out[0] < 0.01); // fades in
        assert_eq!(out[FADE_SAMPLES], 0.5);
        assert_eq!(out[3839], 0.5);
    }

    #[test]
    fn fade_in_ramps_over_5_ms_on_every_start() {
        let now = Instant::now();
        let mut buffer = AudioBuffer::default();
        buffer.push_at(vec![1.0; 2880], now);
        let out = drain(&mut buffer, FADE_SAMPLES + 1, now);
        assert_eq!(FADE_SAMPLES, 120);
        assert!((out[0] - 1.0 / 120.0).abs() < 1e-6);
        assert!(out.windows(2).take(119).all(|w| w[1] > w[0]));
        assert_eq!(out[119], 1.0);
        assert_eq!(out[120], 1.0);
    }

    #[test]
    fn underrun_fades_out_instead_of_cutting() {
        let now = Instant::now();
        let mut buffer = AudioBuffer::default();
        buffer.push_at(vec![0.5; 2880], now);
        let out = drain(&mut buffer, 2880 + FADE_SAMPLES + 5, now);
        assert_eq!(out[2879], 0.5);
        assert!(out[2880] < 0.5 && out[2880] > 0.45); // ramps down from the last sample
        assert!(out[2880..]
            .windows(2)
            .take(FADE_SAMPLES - 1)
            .all(|w| w[1] < w[0]));
        assert_eq!(out[2880 + FADE_SAMPLES], 0.0);
    }

    #[test]
    fn cushion_caps_at_300_ms() {
        let now = Instant::now();
        let mut buffer = AudioBuffer::default();
        for _ in 0..10 {
            buffer.push_at(vec![0.5; buffer.cushion], now);
            let n = buffer.samples.len() + 1;
            drain(&mut buffer, n, now); // run dry
            buffer.push_at(vec![], now); // more audio soon after: jitter
        }
        assert_eq!(buffer.cushion, 7200);
    }

    #[test]
    fn cushion_grows_by_60_ms_per_underrun_and_not_after_a_long_silence() {
        let t0 = Instant::now();
        let mut buffer = AudioBuffer::default();
        assert_eq!(buffer.cushion, 2880);
        buffer.push_at(vec![0.5; 2880], t0);
        drain(&mut buffer, 2881, t0); // runs dry
        buffer.push_at(vec![0.5; 1], t0 + Duration::from_millis(100));
        assert_eq!(buffer.cushion, 2880 + 1440);
        // run dry again, but the next utterance starts 3 s later: end of speech, no growth
        buffer.push_at(vec![0.5; buffer.cushion], t0 + Duration::from_millis(100));
        let n = buffer.samples.len() + 1;
        drain(&mut buffer, n, t0 + Duration::from_millis(100));
        buffer.push_at(vec![0.5; 1], t0 + Duration::from_secs(4));
        assert_eq!(buffer.cushion, 2880 + 1440);
    }

    #[test]
    fn text_clear_and_following_binary_keep_their_order() {
        let now = Instant::now();
        let output = Arc::new(std::sync::Mutex::new(AudioBuffer::default()));
        output.lock().unwrap().push_at(vec![0.7; 2880], now);
        assert!(!output.lock().unwrap().samples.is_empty());
        let levels = Levels::default();
        let gate = EchoGuard::new();
        let messages: Vec<Speech> = [
            speech_frame(Message::text("clear")).unwrap(),
            speech_frame(Message::binary(to_pcm16(&[0.5; 480]))).unwrap(),
        ]
        .into_iter()
        .collect();
        for message in messages {
            apply_speech(message, &output, &levels, &gate);
        }
        let buffer = output.lock().unwrap();
        assert_eq!(
            buffer.samples.len(),
            480,
            "only the next binary speech stays"
        );
        assert!(buffer.samples.iter().all(|s| (*s - 0.5).abs() < 0.001));
        assert!(speech_frame(Message::text("other")).is_none());
    }

    #[test]
    fn clear_keeps_the_learned_cushion() {
        let now = Instant::now();
        let mut buffer = AudioBuffer::default();
        buffer.push_at(vec![0.5; 2880], now);
        drain(&mut buffer, 2881, now);
        buffer.push_at(vec![0.5; 4320], now);
        assert_eq!(buffer.cushion, 4320);
        buffer.clear();
        assert_eq!(buffer.cushion, 4320);
        assert!(buffer.samples.is_empty());
        assert_eq!(buffer.next_sample_at(now), 0.0);
        assert_eq!(AudioBuffer::default().cushion, 2880); // a new call starts at 120 ms
    }

    #[test]
    fn the_speaking_colour_survives_short_pauses() {
        let levels = Levels::default();
        let now = Instant::now();
        *levels.speaking_until.lock().unwrap() = Some(now + Duration::from_millis(350));
        assert!(levels.speaking(now + Duration::from_millis(300)));
        assert!(!levels.speaking(now + Duration::from_millis(351)));
    }

    #[test]
    fn continuous_silent_playback_does_not_block_the_microphone() {
        let scenario: serde_json::Value =
            serde_json::from_str(nexus_interface::scenarios::MANAGER_LIVE_SILENCE).unwrap();
        let gate = EchoGuard::new();
        let levels = Levels::default();
        for _ in 0..scenario["silent_packets"].as_u64().unwrap() {
            let source = rodio::buffer::SamplesBuffer::new(
                std::num::NonZero::new(1).unwrap(),
                std::num::NonZero::new(RATE).unwrap(),
                vec![0.0; scenario["samples_per_packet"].as_u64().unwrap() as usize],
            );
            let meter = SpeechMeter {
                inner: source,
                gate: gate.clone(),
                levels: levels.clone(),
                sum: 0.0,
                count: 0,
            };
            assert_eq!(meter.count(), 480);
            assert!(!gate.holds_at(0, false));
        }
        assert_eq!(levels.speech(), 0.0);
        // Audible playback holds the mic, including a short echo tail; silence
        // cannot keep extending the hold. Headphones bypass the echo guard.
        gate.observe_at(0.1, 100);
        gate.observe_at(0.0, 250);
        assert!(gate.holds_at(299, false));
        assert!(!gate.holds_at(300, false));
        assert!(!gate.holds_at(150, true));
    }

    #[test]
    fn pcm_round_trips_within_one_step() {
        let samples = [0.0, 0.5, -0.5, 1.0, -1.0];
        let back = from_pcm16(&to_pcm16(&samples));
        for (a, b) in samples.iter().zip(back) {
            assert!((a - b).abs() < 0.001, "{a} vs {b}");
        }
    }

    #[test]
    fn an_odd_trailing_byte_is_ignored() {
        assert_eq!(from_pcm16(&[0, 0, 1]).len(), 1);
    }

    #[test]
    fn the_resampler_makes_24k_frames_from_48k_stereo() {
        let mut r = Resampler::to_rate(48_000, 2, RATE).unwrap();
        let out = r.push(&vec![0.25; 48_000 * 2]);
        assert_eq!(out.len(), 24_000);
    }

    #[test]
    fn levels_start_silent_and_scale_speech_to_the_range() {
        let levels = Levels::default();
        assert_eq!(levels.mic(), 0.0);
        levels.speech.store(0.1f32.to_bits(), Ordering::Relaxed);
        assert!((levels.speech() - 0.5).abs() < 0.001);
    }
}
