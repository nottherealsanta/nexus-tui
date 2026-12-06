//! TUI speech capture and transcription preparation.
//!
//! Adapted from old Nexus `nexus/ui_support/voice_capture.py` and
//! `rust/tui/src/live_wave.rs`; capture stays local, while Core transcribes the
//! WAV. Device handles are created and dropped on the dedicated capture thread.

use std::collections::VecDeque;
use std::f32::consts::PI;
use std::num::NonZero;
use std::sync::mpsc as std_mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::StreamTrait;
use tokio::sync::mpsc;

use crate::audio_capture::{
    acquire_mic_after_dictation, FramePump, FrameSink, MicOwner, DICTATION_RELEASE_STEP,
    DICTATION_RELEASE_TIMEOUT,
};

pub(crate) use crate::audio_capture::{open_input, AudioMessage};
pub use crate::audio_capture::{Resampler, TARGET_RATE};

pub const MAX_SECONDS: usize = 120;
pub const MIN_SECONDS: f64 = 0.2;
pub const PREVIEW_STEP_SECONDS: f64 = 0.4;
/// Minimum ticks (125 ms) a changed preview word takes to resolve.
pub const SETTLE_FRAMES: u8 = 4;
const MAX_SAMPLES: usize = MAX_SECONDS * TARGET_RATE as usize;
const LEVEL_WINDOW: usize = TARGET_RATE as usize / 20;
const CUE_RATE: u32 = 44_100;
const CUE_NOTES: [(&str, &[f32]); 7] = [
    ("start", &[660.0, 880.0]),
    ("stop", &[880.0, 587.0]),
    ("loading", &[440.0, 440.0]),
    ("complete", &[660.0]),
    ("input", &[880.0, 1174.7]),
    // The Manager call starting, and GPT-Live connecting (a rising third that ends higher than the start cue).
    ("manager_start", &[523.3, 784.0]),
    ("live_connected", &[659.3, 784.0, 1046.5]),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    Consent,
    Downloading,
    Starting,
    Recording,
    Stopping,
    Transcribing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    Dictate,
    StatusReady,
    StatusAbsent,
    StatusDownloading,
    ConsentGranted,
    DownloadStarted,
    DownloadReady,
    CaptureStarted,
    Stop,
    AudioStopped,
    Finished,
    Cancel,
    Failed,
}

impl Phase {
    /// Valid state-machine transition. Invalid or stale events are ignored.
    pub fn transition(self, event: Transition) -> Option<Self> {
        use Phase::*;
        use Transition::*;
        match (self, event) {
            (Idle, Dictate) => Some(Checking),
            (Checking, StatusReady | DownloadReady) => Some(Starting),
            (Checking, StatusAbsent) => Some(Consent),
            (Checking, StatusDownloading) => Some(Downloading),
            (Consent, ConsentGranted) => Some(Downloading),
            (Downloading, DownloadStarted) => Some(Downloading),
            (Downloading, DownloadReady) => Some(Starting),
            (Starting, CaptureStarted) => Some(Recording),
            (Recording, Stop) => Some(Stopping),
            (Stopping, AudioStopped) => Some(Transcribing),
            (Transcribing, Finished) => Some(Idle),
            (phase, Cancel | Failed) if phase != Idle => Some(Idle),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PreviewPacer {
    last_request_seconds: f64,
    in_flight: bool,
}

impl PreviewPacer {
    pub fn can_request(&self, captured_seconds: f64) -> bool {
        !self.in_flight && captured_seconds - self.last_request_seconds >= PREVIEW_STEP_SECONDS
    }

    pub fn begin(&mut self, captured_seconds: f64) -> bool {
        if !self.can_request(captured_seconds) {
            return false;
        }
        self.last_request_seconds = captured_seconds;
        self.in_flight = true;
        true
    }

    pub fn finish(&mut self) {
        self.in_flight = false;
    }

    pub fn in_flight(&self) -> bool {
        self.in_flight
    }
}

/// Holding Ctrl+Space dictates until it is let go. Terminals
/// report no key release, so a hold is the auto-repeat: the first repeat comes
/// after the keyboard's delay, the rest in quick succession, and silence ends it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SpaceHold {
    count: u8,
    last: Option<Instant>,
    pub active: bool,
}

pub const HOLD_FIRST_REPEAT: Duration = Duration::from_millis(1200);
pub const HOLD_REPEAT: Duration = Duration::from_millis(250);
pub const HOLD_RELEASE: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldStep {
    /// Not yet a hold; the space is swallowed.
    Pending,
    /// The hold just began: start dictating.
    Start,
    /// Dictation already runs from this hold.
    Held,
}

impl SpaceHold {
    pub fn press(&mut self, now: Instant) -> HoldStep {
        if self.active {
            self.last = Some(now);
            return HoldStep::Held;
        }
        let within = |gap: Duration| {
            self.last
                .is_some_and(|l| now.saturating_duration_since(l) <= gap)
        };
        self.count = if (self.count == 1 && within(HOLD_FIRST_REPEAT))
            || (self.count >= 2 && within(HOLD_REPEAT))
        {
            self.count + 1
        } else {
            1
        };
        self.last = Some(now);
        if self.count >= 3 {
            self.active = true;
            HoldStep::Start
        } else {
            HoldStep::Pending
        }
    }

    /// The repeats stopped: the key is up.
    pub fn released(&self, now: Instant) -> bool {
        self.active
            && self
                .last
                .is_some_and(|l| now.saturating_duration_since(l) >= HOLD_RELEASE)
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DownloadProgress {
    pub state: String,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DictationUi {
    pub phase: Phase,
    pub generation: u64,
    /// Key into the per-session draft map, captured before recording starts.
    pub draft_key: String,
    pub preview: String,
    /// Byte offset in the draft where the words land (the cursor when recording began).
    pub anchor: usize,
    /// Enter was pressed: send the draft once the transcript is in.
    pub send_after: bool,
    /// Chars of `preview` (up to the last whole word) unchanged by the latest update.
    pub stable: usize,
    /// Frames left for the changed words to resolve; counts down on the 125 ms tick.
    pub settle: u8,
    pub settle_total: u8,
    /// Remaining 125 ms ticks of the listening field's fade after capture closes.
    pub fade_left: u8,
    pub seconds: f64,
    pub level: f32,
    pub levels: VecDeque<f32>,
    pub pacer: PreviewPacer,
    /// The stopped recording waits here if a partial request is still in flight.
    pub final_wav: Option<Vec<u8>>,
    pub download: Option<DownloadProgress>,
    pub hold: SpaceHold,
    /// A quick edit (Ctrl+Space held): the words go in without the voice-transcript note.
    pub plain: bool,
    /// An edit during Recording before any preview arrived triggered Stop;
    /// further edits while finalizing keep mapping `anchor` instead of cancelling.
    pub keep_final_on_edit: bool,
}

impl Default for DictationUi {
    fn default() -> Self {
        Self {
            phase: Phase::Idle,
            generation: 0,
            draft_key: String::new(),
            preview: String::new(),
            anchor: 0,
            send_after: false,
            stable: 0,
            settle: 0,
            settle_total: 0,
            fade_left: 0,
            seconds: 0.0,
            level: 0.0,
            levels: VecDeque::with_capacity(32),
            pacer: PreviewPacer::default(),
            final_wav: None,
            download: None,
            hold: SpaceHold::default(),
            plain: false,
            keep_final_on_edit: false,
        }
    }
}

impl DictationUi {
    pub fn begin(&mut self, draft_key: String) -> u64 {
        self.anchor = 0;
        self.send_after = false;
        self.plain = false;
        self.keep_final_on_edit = false;
        self.generation = self.generation.wrapping_add(1);
        self.draft_key = draft_key;
        self.preview.clear();
        self.settle = 0;
        self.fade_left = 0;
        self.seconds = 0.0;
        self.level = 0.0;
        self.levels.clear();
        self.pacer = PreviewPacer::default();
        self.final_wav = None;
        self.download = None;
        self.phase = Phase::Checking;
        self.generation
    }

    pub fn cancel(&mut self) -> u64 {
        if self.phase == Phase::Recording {
            self.fade_left = 4;
        }
        self.send_after = false;
        self.keep_final_on_edit = false;
        self.generation = self.generation.wrapping_add(1);
        self.phase = Phase::Idle;
        self.preview.clear();
        self.settle = 0;
        self.final_wav = None;
        self.download = None;
        self.pacer.finish();
        self.generation
    }

    /// Replace the preview; words that changed resolve over `SETTLE_FRAMES` ticks.
    pub fn set_preview(&mut self, text: String) {
        if self.preview == text {
            return;
        }
        let common = self
            .preview
            .chars()
            .zip(text.chars())
            .take_while(|(a, b)| a == b)
            .count();
        self.stable = text
            .chars()
            .take(common)
            .enumerate()
            .filter(|(_, c)| c.is_whitespace())
            .map(|(i, _)| i + 1)
            .last()
            .unwrap_or(0);
        self.preview = text;
        let words = self
            .preview
            .chars()
            .skip(self.stable)
            .collect::<String>()
            .split_whitespace()
            .count();
        let extra = ((words.saturating_sub(1) as f64 * crate::dictation_fx::WORD_DELAY) / 0.125)
            .ceil() as usize;
        self.settle_total = (usize::from(SETTLE_FRAMES) + extra).min(u8::MAX as usize) as u8;
        self.settle = self.settle_total;
    }

    /// The preview as drawn; the underlying transcription stays unchanged.
    pub fn shown_preview(&self, animate: bool) -> String {
        if !animate || self.settle == 0 {
            return self.preview.clone();
        }
        let elapsed = f64::from(self.settle_total.saturating_sub(self.settle)) * 0.125;
        crate::dictation_fx::decode(&self.preview, self.stable, elapsed, self.generation, false)
    }

    /// One 125 ms tick; true while the words are still resolving.
    pub fn settle_tick(&mut self) -> bool {
        if self.settle == 0 {
            return false;
        }
        self.settle -= 1;
        true
    }

    pub fn add_level(&mut self, seconds: f64, level: f32) {
        self.seconds = seconds;
        self.level = level.clamp(0.0, 1.0);
        if self.levels.len() == 32 {
            self.levels.pop_front();
        }
        self.levels.push_back(self.level);
    }
}

/// One cell of an ordered-dithered 2×8-dot ribbon. Two cell rows make the full band.
pub fn ribbon_cell(
    column: usize,
    row: usize,
    columns: usize,
    time: f64,
    level: f32,
    opacity: f32,
) -> char {
    ribbon_parts(column, row, columns, time, level, opacity).0
}

pub fn ribbon_parts(
    column: usize,
    row: usize,
    columns: usize,
    time: f64,
    level: f32,
    opacity: f32,
) -> (char, bool) {
    const BITS: [[u8; 2]; 4] = [[1, 8], [2, 16], [4, 32], [64, 128]];
    let mut base = 0u8;
    let mut wave = 0u8;
    for (dy, bits) in BITS.iter().enumerate() {
        for (dx, bit) in bits.iter().enumerate() {
            let x = (column * 2 + dx) as f32 / (columns.max(1) * 2 - 1).max(1) as f32;
            let y = (row * 4 + dy) as f32 / 7.0;
            let vignette = crate::dictation_fx::vignette(x, y) * opacity.clamp(0.0, 1.0);
            if (column * 2 + dx + (row * 4 + dy) * 2).is_multiple_of(4) && vignette > 0.2 {
                base |= bit;
            }
            if crate::dictation_fx::wave(x, y, time, level) * vignette > 0.20 {
                wave |= bit;
            }
        }
    }
    let bright = wave != 0;
    let dots = if bright { wave } else { base };
    (
        char::from_u32(0x2800 + u32::from(dots)).unwrap_or(' '),
        bright,
    )
}

#[derive(Debug, Clone, PartialEq)]
pub enum CaptureEvent {
    Started {
        generation: u64,
    },
    Level {
        generation: u64,
        seconds: f64,
        level: f32,
    },
    Preview {
        generation: u64,
        seconds: f64,
        wav: Vec<u8>,
    },
    Stopped {
        generation: u64,
        seconds: f64,
        wav: Vec<u8>,
    },
    Cancelled {
        generation: u64,
    },
    Failed {
        generation: u64,
        message: String,
    },
    CueWarning {
        generation: u64,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureCommand {
    Start { generation: u64 },
    Preview { generation: u64 },
    Stop { generation: u64 },
    Cancel { generation: u64 },
}

enum Control {
    Preview,
    Stop,
    Cancel,
}

/// A control handle only. The CPAL stream is intentionally not returned from its thread.
pub struct CaptureHandle {
    generation: u64,
    control: std_mpsc::Sender<Control>,
    thread: Option<JoinHandle<()>>,
}

impl CaptureHandle {
    pub fn start(generation: u64, events: mpsc::UnboundedSender<CaptureEvent>) -> Self {
        let (control, controls) = std_mpsc::channel();
        let worker_events = events.clone();
        let thread = thread::Builder::new()
            .name("nexus-dictation".into())
            .spawn(move || capture(generation, controls, events))
            .ok();
        if thread.is_none() {
            let _ = worker_events.send(CaptureEvent::Failed {
                generation,
                message: "Could not start the microphone capture thread".into(),
            });
        }
        Self {
            generation,
            control,
            thread,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn send(&self, command: CaptureCommand) {
        let control = match command {
            CaptureCommand::Preview { generation } if generation == self.generation => {
                Some(Control::Preview)
            }
            CaptureCommand::Stop { generation } if generation == self.generation => {
                Some(Control::Stop)
            }
            CaptureCommand::Cancel { generation } if generation == self.generation => {
                Some(Control::Cancel)
            }
            _ => None,
        };
        if let Some(control) = control {
            let _ = self.control.send(control);
        }
    }

    pub fn join(mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }

    /// Stop the capture without waiting for its thread. The UI thread must never
    /// join it: the thread can be stuck opening the microphone or playing the
    /// start cue, and joining would freeze every key and every frame. A reaper
    /// thread joins it off the UI path so the handle and the device are released.
    pub fn retire(mut self) {
        let _ = self.control.send(Control::Cancel);
        if let Some(thread) = self.thread.take() {
            let _ = thread::Builder::new()
                .name("nexus-dictation-reaper".into())
                .spawn(move || {
                    let _ = thread.join();
                });
        }
    }
}

impl Drop for CaptureHandle {
    fn drop(&mut self) {
        if self.thread.is_some() {
            let _ = self.control.send(Control::Cancel);
        }
    }
}

/// Dictation's own frame sink: mono 16 kHz PCM16 capped at `MAX_SAMPLES`.
#[derive(Debug)]
struct CappedFrames {
    samples: Vec<i16>,
    level_sum: f64,
    level_count: usize,
    last_level: f32,
    levels: VecDeque<f32>,
}

impl Default for CappedFrames {
    fn default() -> Self {
        Self {
            samples: Vec::new(),
            level_sum: 0.0,
            level_count: 0,
            last_level: 0.0,
            levels: VecDeque::with_capacity(32),
        }
    }
}

impl FrameSink for CappedFrames {
    fn push_frame(&mut self, frames: &[f32]) {
        for sample in frames {
            if self.samples.len() >= MAX_SAMPLES {
                break;
            }
            let sample = sample.clamp(-1.0, 1.0);
            self.samples.push(if sample <= -1.0 {
                i16::MIN
            } else {
                (sample * f32::from(i16::MAX)).round() as i16
            });
            self.level_sum += f64::from(sample * sample);
            self.level_count += 1;
            if self.level_count == LEVEL_WINDOW {
                self.last_level = (self.level_sum / self.level_count as f64).sqrt() as f32;
                if self.levels.len() == 32 {
                    self.levels.pop_front();
                }
                self.levels.push_back(self.last_level);
                self.level_sum = 0.0;
                self.level_count = 0;
            }
        }
    }
}

#[derive(Debug)]
pub struct PcmRecorder {
    pump: FramePump<CappedFrames>,
}

impl PcmRecorder {
    pub fn new(source_rate: u32, channels: usize) -> Option<Self> {
        Some(Self {
            pump: FramePump::new(source_rate, channels, CappedFrames::default())?,
        })
    }

    pub fn push(&mut self, interleaved: &[f32]) {
        self.pump.push_block(interleaved);
    }

    pub fn seconds(&self) -> f64 {
        self.pump.sink().samples.len() as f64 / f64::from(TARGET_RATE)
    }

    pub fn is_full(&self) -> bool {
        self.pump.sink().samples.len() >= MAX_SAMPLES
    }

    pub fn level(&self) -> f32 {
        self.pump.sink().last_level
    }

    pub fn levels(&self) -> &VecDeque<f32> {
        &self.pump.sink().levels
    }

    pub fn wav(&self) -> Vec<u8> {
        encode_wav(&self.pump.sink().samples)
    }
}

/// Encode mono 16 kHz signed PCM16 samples in a standard little-endian WAV.
pub fn encode_wav(samples: &[i16]) -> Vec<u8> {
    let data_len = samples.len().saturating_mul(2).min(u32::MAX as usize) as u32;
    let riff_len = 36u32.saturating_add(data_len);
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_len.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&TARGET_RATE.to_le_bytes());
    wav.extend_from_slice(&(TARGET_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples.iter().take(data_len as usize / 2) {
        wav.extend_from_slice(&sample.to_le_bytes());
    }
    wav
}

fn cue_pcm(kind: &str) -> Vec<f32> {
    let Some((_, notes)) = CUE_NOTES.iter().find(|(name, _)| *name == kind) else {
        return Vec::new();
    };
    notes
        .iter()
        .flat_map(|frequency| {
            let count = (CUE_RATE as f32 * 0.07) as usize;
            (0..count).map(move |i| {
                let envelope = (PI * i as f32 / count as f32).sin().powi(2);
                (9000.0 / 32768.0)
                    * envelope
                    * (2.0 * PI * frequency * i as f32 / CUE_RATE as f32).sin()
            })
        })
        .collect()
}

fn sounds_off(variable: &str) -> bool {
    std::env::var(variable)
        .ok()
        .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "off" | "0" | "false"))
}

fn play_cue_now(kind: &str, wait: bool) -> Result<(), String> {
    if !CUE_NOTES.iter().any(|(name, _)| *name == kind) {
        return Ok(());
    }
    let mut samples = vec![0.0; CUE_RATE as usize / 4];
    samples.extend(cue_pcm(kind));
    let task = thread::spawn(move || {
        let sink = crate::audio_output::open()
            .map_err(|error| format!("Could not open the audio output device: {error:?}"))?;
        let player = rodio::Player::connect_new(sink.mixer());
        player.append(rodio::buffer::SamplesBuffer::new(
            NonZero::new(1u16).expect("one channel"),
            NonZero::new(CUE_RATE).expect("cue sample rate"),
            samples,
        ));
        while !player.empty() {
            thread::sleep(Duration::from_millis(10));
        }
        // The mixer can consume the queue before the device has played its buffer.
        thread::sleep(Duration::from_millis(250));
        Ok(())
    });
    if wait {
        task.join()
            .unwrap_or_else(|_| Err("Audio output thread failed".into()))
    } else {
        Ok(())
    }
}

fn play_cue(kind: &str, wait: bool) -> Result<(), String> {
    if sounds_off("NEXUS_VOICE_SOUNDS") {
        return Ok(());
    }
    play_cue_now(kind, wait)
}

/// The notification cue for a session finishing or waiting for the user.
/// `NEXUS_COMPLETION_SOUNDS=off` disables both, as in old Nexus.
pub fn play_notification_cue(kind: &str) {
    if sounds_off("NEXUS_COMPLETION_SOUNDS") {
        return;
    }
    let _ = play_cue_now(kind, false);
}

pub fn play_loading_cue() {
    let _ = play_cue("loading", false);
}

fn capture(
    generation: u64,
    controls: std_mpsc::Receiver<Control>,
    events: mpsc::UnboundedSender<CaptureEvent>,
) {
    // Dictation, the Manager call and the recorder share one microphone owner.
    // Acquire before the cue/open so a competing feature fails without a device.
    let _guard = match acquire_mic_after_dictation(
        MicOwner::Dictation,
        DICTATION_RELEASE_TIMEOUT,
        DICTATION_RELEASE_STEP,
    ) {
        Ok(guard) => guard,
        Err(message) => {
            let _ = events.send(CaptureEvent::Failed {
                generation,
                message,
            });
            return;
        }
    };
    // Play the start cue before opening the microphone so the tone is never recorded.
    if let Err(message) = play_cue("start", true) {
        let _ = events.send(CaptureEvent::CueWarning {
            generation,
            message,
        });
    }
    let (audio_tx, audio_rx) = std_mpsc::channel();
    let opened = open_input(audio_tx);
    let (stream, sample_rate, channels) = match opened {
        Ok(opened) => opened,
        Err(message) => {
            let _ = events.send(CaptureEvent::Failed {
                generation,
                message,
            });
            return;
        }
    };
    if let Err(error) = stream.play() {
        let _ = events.send(CaptureEvent::Failed {
            generation,
            message: format!("Could not start the microphone input stream: {error}"),
        });
        return;
    }
    let Some(mut recorder) = PcmRecorder::new(sample_rate, channels) else {
        let _ = events.send(CaptureEvent::Failed {
            generation,
            message: "The microphone reported an invalid audio format".into(),
        });
        return;
    };
    let _ = events.send(CaptureEvent::Started { generation });
    let mut last_update = Instant::now();
    loop {
        match audio_rx.recv_timeout(Duration::from_millis(30)) {
            Ok(AudioMessage::Samples(samples)) => recorder.push(&samples),
            Ok(AudioMessage::Failed(message)) => {
                drop(stream);
                let _ = events.send(CaptureEvent::Failed {
                    generation,
                    message,
                });
                return;
            }
            Err(std_mpsc::RecvTimeoutError::Disconnected) => {
                drop(stream);
                let _ = events.send(CaptureEvent::Failed {
                    generation,
                    message: "Microphone input stopped unexpectedly".into(),
                });
                return;
            }
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
        }
        while let Ok(message) = audio_rx.try_recv() {
            match message {
                AudioMessage::Samples(samples) => recorder.push(&samples),
                AudioMessage::Failed(message) => {
                    drop(stream);
                    let _ = events.send(CaptureEvent::Failed {
                        generation,
                        message,
                    });
                    return;
                }
            }
        }
        if last_update.elapsed() >= Duration::from_millis(100) {
            last_update = Instant::now();
            let _ = events.send(CaptureEvent::Level {
                generation,
                seconds: recorder.seconds(),
                level: recorder.level(),
            });
        }
        if recorder.is_full() {
            finish_capture(generation, recorder, stream, events);
            return;
        }
        match controls.try_recv() {
            Ok(Control::Preview) => {
                let _ = events.send(CaptureEvent::Preview {
                    generation,
                    seconds: recorder.seconds(),
                    wav: recorder.wav(),
                });
            }
            Ok(Control::Stop) => {
                finish_capture(generation, recorder, stream, events);
                return;
            }
            Ok(Control::Cancel) => {
                drop(stream);
                let _ = play_cue("stop", false);
                let _ = events.send(CaptureEvent::Cancelled { generation });
                return;
            }
            Err(std_mpsc::TryRecvError::Disconnected) => {
                drop(stream);
                let _ = events.send(CaptureEvent::Cancelled { generation });
                return;
            }
            Err(std_mpsc::TryRecvError::Empty) => {}
        }
    }
}

fn finish_capture(
    generation: u64,
    recorder: PcmRecorder,
    stream: cpal::Stream,
    events: mpsc::UnboundedSender<CaptureEvent>,
) {
    let seconds = recorder.seconds();
    let wav = recorder.wav();
    drop(stream);
    let _ = play_cue("stop", false);
    let _ = events.send(CaptureEvent::Stopped {
        generation,
        seconds,
        wav,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_capture::acquire_mic;
    use crate::audio_capture::stream_error_is_fatal;

    #[test]
    fn space_hold_starts_on_repeats_and_ends_on_silence() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut hold = SpaceHold::default();
        assert_eq!(hold.press(t0), HoldStep::Pending);
        assert_eq!(hold.press(t0 + ms(500)), HoldStep::Pending);
        assert_eq!(hold.press(t0 + ms(530)), HoldStep::Start);
        assert_eq!(hold.press(t0 + ms(560)), HoldStep::Held);
        assert!(!hold.released(t0 + ms(700)));
        assert!(hold.released(t0 + ms(960)));
    }

    #[test]
    fn slow_taps_are_not_a_hold() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut hold = SpaceHold::default();
        assert_eq!(hold.press(t0), HoldStep::Pending);
        assert_eq!(hold.press(t0 + ms(2000)), HoldStep::Pending);
        assert_eq!(hold.press(t0 + ms(2900)), HoldStep::Pending);
        assert!(!hold.active);
    }

    #[test]
    fn stream_glitches_do_not_abort_capture() {
        assert!(!stream_error_is_fatal(cpal::ErrorKind::Xrun));
        assert!(!stream_error_is_fatal(cpal::ErrorKind::DeviceChanged));
        assert!(!stream_error_is_fatal(cpal::ErrorKind::RealtimeDenied));
        assert!(stream_error_is_fatal(cpal::ErrorKind::DeviceNotAvailable));
        assert!(stream_error_is_fatal(cpal::ErrorKind::StreamInvalidated));
    }

    #[test]
    fn resampler_downmixes_stereo_and_resamples_to_16khz() {
        let mut resampler = Resampler::new(48_000, 2).unwrap();
        let mut output = Vec::new();
        // Two seconds split at a non-even callback boundary.
        let frames: Vec<f32> = (0..96_000)
            .flat_map(|i| {
                let sample = (i as f32 / 96_000.0 * 2.0 - 1.0).clamp(-1.0, 1.0);
                [sample, sample]
            })
            .collect();
        for chunk in frames.chunks(514) {
            output.extend(resampler.push(chunk));
        }
        assert_eq!(output.len(), 32_000);
        assert!((*output.first().unwrap() + 1.0).abs() < 0.001);
        assert!((*output.last().unwrap() - 1.0).abs() < 0.001);
    }

    #[test]
    fn dictation_refuses_while_the_recorder_owns_the_microphone() {
        let _test = crate::audio_capture::mic_test_guard();
        let held = acquire_mic(MicOwner::Recorder).unwrap();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let handle = CaptureHandle::start(7, tx);
        handle.join();
        match rx.try_recv() {
            Ok(CaptureEvent::Failed {
                generation,
                message,
            }) => {
                assert_eq!(generation, 7);
                assert!(message.contains("recorder"), "{message}");
            }
            other => panic!("expected a busy failure, got {other:?}"),
        }
        drop(held);
    }

    #[test]
    fn recorder_keeps_pcm16_mono_and_caps_at_two_minutes() {
        let mut recorder = PcmRecorder::new(TARGET_RATE, 2).unwrap();
        recorder.push(&[1.0, 1.0, -1.0, -1.0]);
        assert_eq!(recorder.seconds(), 2.0 / TARGET_RATE as f64);
        let wav = recorder.wav();
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(
            u32::from_le_bytes(wav[24..28].try_into().unwrap()),
            TARGET_RATE
        );
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
        assert_eq!(
            i16::from_le_bytes(wav[44..46].try_into().unwrap()),
            i16::MAX
        );
        assert_eq!(
            i16::from_le_bytes(wav[46..48].try_into().unwrap()),
            i16::MIN
        );

        let mut bounded = PcmRecorder::new(TARGET_RATE, 1).unwrap();
        bounded.push(&vec![0.25; MAX_SAMPLES + 100]);
        assert!(bounded.is_full());
        assert_eq!(bounded.seconds(), MAX_SECONDS as f64);
    }

    #[test]
    fn changed_preview_words_resolve_and_keep_stable_text() {
        let mut ui = DictationUi::default();
        ui.set_preview("hello word".into());
        ui.settle = 0;
        ui.set_preview("hello world".into());
        let first = ui.shown_preview(true);
        assert!(first.starts_with("hello "));
        assert_ne!(first, "hello world");
        assert_eq!(ui.shown_preview(false), "hello world");
        while ui.settle_tick() {}
        assert_eq!(ui.shown_preview(true), "hello world");
        ui.set_preview("你好 🌍".into());
        assert_eq!(ui.shown_preview(true), "你好 🌍");
    }

    #[test]
    fn ribbon_dither_is_deterministic_and_fades_to_empty() {
        let row = |t, level, opacity| {
            (0..80)
                .map(|x| ribbon_cell(x, 0, 80, t, level, opacity))
                .collect::<String>()
        };
        assert_eq!(row(1.0, 0.6, 1.0), row(1.0, 0.6, 1.0));
        assert_ne!(row(1.0, 0.6, 1.0), row(2.0, 0.6, 1.0));
        assert_ne!(row(1.0, 0.0, 1.0), row(1.0, 0.9, 1.0));
        assert!(row(1.0, 0.6, 0.0).chars().all(|c| c == '\u{2800}'));
    }

    #[test]
    fn preview_requests_are_single_flight_and_need_four_tenths_new_audio() {
        let mut pacer = PreviewPacer::default();
        assert!(!pacer.can_request(0.399));
        assert!(pacer.begin(0.4));
        assert!(!pacer.begin(10.0), "never overlap a preview");
        pacer.finish();
        assert!(!pacer.can_request(0.799));
        assert!(pacer.can_request(0.8));
    }

    #[test]
    fn dictation_state_machine_keeps_cancel_and_completion_separate() {
        let phase = Phase::Idle.transition(Transition::Dictate).unwrap();
        assert_eq!(phase, Phase::Checking);
        let phase = phase.transition(Transition::StatusAbsent).unwrap();
        assert_eq!(phase, Phase::Consent);
        let phase = phase.transition(Transition::ConsentGranted).unwrap();
        assert_eq!(phase, Phase::Downloading);
        let phase = phase.transition(Transition::DownloadReady).unwrap();
        assert_eq!(phase, Phase::Starting);
        let phase = phase.transition(Transition::CaptureStarted).unwrap();
        assert_eq!(phase, Phase::Recording);
        let phase = phase.transition(Transition::Cancel).unwrap();
        assert_eq!(phase, Phase::Idle);
        assert_eq!(Phase::Idle.transition(Transition::Cancel), None);

        let phase = Phase::Recording.transition(Transition::Stop).unwrap();
        let phase = phase.transition(Transition::AudioStopped).unwrap();
        assert_eq!(phase.transition(Transition::Finished), Some(Phase::Idle));
    }

    #[test]
    fn recorder_encodes_nonempty_voice_capture_at_the_core_minimum() {
        let samples = vec![0i16; (MIN_SECONDS * TARGET_RATE as f64) as usize];
        let wav = encode_wav(&samples);
        assert_eq!(wav.len(), 44 + samples.len() * 2);
        assert_eq!(
            u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize,
            samples.len() * 2
        );
    }

    #[test]
    fn start_and_stop_cues_are_two_soft_notes() {
        for cue in ["start", "stop"] {
            let samples = cue_pcm(cue);
            assert_eq!(samples.len(), 2 * (CUE_RATE as f32 * 0.07) as usize);
            assert!(samples.first().is_some_and(|sample| sample.abs() < 1e-5));
            assert!(samples.last().is_some_and(|sample| sample.abs() < 1e-5));
            assert!(samples.iter().any(|sample| sample.abs() > 0.1));
        }
    }

    #[test]
    fn completion_cue_is_one_note() {
        assert_eq!(cue_pcm("complete").len(), (CUE_RATE as f32 * 0.07) as usize);
        assert_eq!(
            cue_pcm("input").len(),
            2 * (CUE_RATE as f32 * 0.07) as usize
        );
    }

    #[test]
    fn retiring_a_stuck_capture_never_blocks_the_ui_thread() {
        // A capture thread stuck opening the device (or waiting out a permission
        // prompt) must not freeze the caller: retire hands the join to a reaper.
        let (control, _controls) = std_mpsc::channel();
        let thread = thread::spawn(|| thread::sleep(Duration::from_millis(500)));
        let handle = CaptureHandle {
            generation: 1,
            control,
            thread: Some(thread),
        };
        let started = std::time::Instant::now();
        handle.retire();
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "retire waited {:?}",
            started.elapsed()
        );
    }

    #[test]
    #[ignore = "plays through the default audio output"]
    fn plays_dictation_cues_on_real_output() {
        for cue in ["loading", "start", "stop"] {
            play_cue(cue, true).expect("audio output should be available");
            thread::sleep(Duration::from_millis(500));
        }
    }

    /// Requires an available microphone and OS permission. `cpal::Stream` is
    /// created and destroyed only on its dedicated thread.
    #[test]
    #[ignore]
    fn captures_from_a_real_audio_device() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let handle = CaptureHandle::start(1, tx);
        let started = tokio::runtime::Runtime::new().unwrap().block_on(async {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    match rx.recv().await {
                        Some(CaptureEvent::Started { .. }) => return true,
                        Some(CaptureEvent::Failed { message, .. }) => panic!("{message}"),
                        None => return false,
                        _ => {}
                    }
                }
            })
            .await
            .unwrap_or(false)
        });
        assert!(started);
        handle.send(CaptureCommand::Stop { generation: 1 });
        handle.join();
    }
}
