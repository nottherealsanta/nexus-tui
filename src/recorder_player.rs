//! Playback for one recording's detail page.
//!
//! The app side keeps the decoded mono samples and a clock; the audio device is
//! behind [`AudioSink`] because rodio's device handle is not `Send`. The real
//! sink runs rodio on its own thread and takes start/stop commands, so tests can
//! drive the same state machine with a fake sink and a fake clock.

use std::num::NonZero;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Decoded mono PCM at the recording's rate.
#[derive(Debug, Clone, PartialEq)]
pub struct WavSamples {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
}

/// The audio output the player drives. `start` replaces whatever is playing
/// with `samples`; `stop` silences it and keeps the sink usable.
pub trait AudioSink: Send {
    fn start(&mut self, samples: Vec<f32>, sample_rate: u32) -> Result<(), String>;
    fn stop(&mut self);
}

/// Walk a RIFF/WAVE buffer and decode PCM16 to mono f32. Chunks are read by
/// their declared sizes; a `data` chunk whose size runs past EOF is clamped to
/// what is actually there.
pub fn parse_wav(bytes: &[u8]) -> Result<WavSamples, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file".to_owned());
    }
    let mut offset = 12;
    let mut format: Option<(u16, u16, u32, u16)> = None; // format, channels, rate, bits
    let mut samples = Vec::new();
    let mut saw_data = false;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let body = offset + 8;
        let available = bytes.len().saturating_sub(body);
        let len = size.min(available);
        if id == b"fmt " {
            if len < 16 {
                return Err("WAV format chunk is too short".to_owned());
            }
            let chunk = &bytes[body..body + len];
            let mut tag = u16::from_le_bytes([chunk[0], chunk[1]]);
            let channels = u16::from_le_bytes([chunk[2], chunk[3]]);
            let rate = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
            let bits = u16::from_le_bytes([chunk[14], chunk[15]]);
            // WAVE_FORMAT_EXTENSIBLE with the PCM sub-format is still PCM16.
            if tag == 0xFFFE && len >= 40 && chunk[24..26] == [1, 0] {
                tag = 1;
            }
            format = Some((tag, channels, rate, bits));
        } else if id == b"data" {
            let Some((tag, channels, rate, bits)) = format else {
                return Err("WAV data before its format".to_owned());
            };
            if tag != 1 {
                return Err("WAV is not PCM".to_owned());
            }
            if channels == 0 {
                return Err("WAV has no channels".to_owned());
            }
            if bits != 16 {
                return Err(format!("WAV is {bits}-bit; only PCM16 plays"));
            }
            if rate == 0 {
                return Err("WAV has no sample rate".to_owned());
            }
            let frame = usize::from(channels) * 2;
            let frames = len / frame;
            let chunk = &bytes[body..body + frames * frame];
            for frame in chunk.chunks_exact(frame) {
                let mut sum = 0i32;
                for channel in frame.chunks_exact(2) {
                    sum += i32::from(i16::from_le_bytes([channel[0], channel[1]]));
                }
                samples.push(sum as f32 / (i32::from(channels) * 32_768) as f32);
            }
            saw_data = true;
        }
        if size > available {
            break;
        }
        offset = body + size + (size & 1);
    }
    if !saw_data {
        return Err("WAV has no audio".to_owned());
    }
    let (_, _, rate, _) = format.ok_or_else(|| "WAV has no format".to_owned())?;
    Ok(WavSamples {
        samples,
        sample_rate: rate,
    })
}

struct Inner {
    samples: Vec<f32>,
    sample_rate: u32,
    sink: Option<Box<dyn AudioSink>>,
    /// Sample offset at which the current source started.
    base: u64,
    /// When playback resumed, for the elapsed clock.
    started: Option<Instant>,
    playing: bool,
    error: Option<String>,
}

impl Inner {
    fn duration(&self) -> u64 {
        self.samples.len() as u64
    }

    fn position(&self, now: Instant) -> u64 {
        let duration = self.duration();
        if self.playing {
            let elapsed = self
                .started
                .map(|started| now.saturating_duration_since(started))
                .unwrap_or_default();
            let rate = u64::from(self.sample_rate.max(1));
            let elapsed_samples =
                elapsed.as_secs() * rate + u64::from(elapsed.subsec_nanos()) * rate / 1_000_000_000;
            self.base
                .saturating_add(elapsed_samples)
                .min(duration.max(self.base))
        } else {
            self.base.min(duration)
        }
    }

    fn silence(&mut self) {
        if let Some(sink) = self.sink.as_mut() {
            sink.stop();
        }
    }

    fn start_at(&mut self, offset: u64) -> Result<(), String> {
        let duration = self.duration();
        if duration == 0 {
            return Err("This recording has no audio".to_owned());
        }
        let offset = offset.min(duration);
        let Some(sink) = self.sink.as_mut() else {
            return Err("No audio output".to_owned());
        };
        let samples = self.samples[offset as usize..].to_vec();
        sink.start(samples, self.sample_rate)
    }
}

/// One recording's playback. Cheap to clone; every clone shares the clock and
/// the sink. Public methods take `now` so tests can use a fake clock.
#[derive(Clone)]
pub struct RecorderPlayer {
    inner: Arc<Mutex<Inner>>,
}

impl std::fmt::Debug for RecorderPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.inner.lock().ok();
        f.debug_struct("RecorderPlayer")
            .field("loaded", &inner.as_ref().is_some_and(|i| i.duration() > 0))
            .field("playing", &inner.as_ref().is_some_and(|i| i.playing))
            .finish()
    }
}

impl Default for RecorderPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl RecorderPlayer {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                samples: Vec::new(),
                sample_rate: 16_000,
                sink: None,
                base: 0,
                started: None,
                playing: false,
                error: None,
            })),
        }
    }

    /// Test seam: use an in-process sink instead of opening a device.
    pub fn with_sink(sink: Box<dyn AudioSink>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                samples: Vec::new(),
                sample_rate: 16_000,
                sink: Some(sink),
                base: 0,
                started: None,
                playing: false,
                error: None,
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Replace the loaded audio and rewind. Opens the output device on first
    /// use; a missing device is reported here so the detail page can disable
    /// the play control.
    pub fn load(&self, samples: Vec<f32>, sample_rate: u32) -> Result<(), String> {
        let mut inner = self.lock();
        inner.silence();
        inner.playing = false;
        inner.started = None;
        inner.base = 0;
        inner.samples = samples;
        inner.sample_rate = sample_rate.max(1);
        if inner.sink.is_none() {
            match RodioSink::open() {
                Ok(sink) => inner.sink = Some(Box::new(sink)),
                Err(error) => {
                    inner.error = Some(error.clone());
                    return Err(error);
                }
            }
        }
        inner.error = None;
        Ok(())
    }

    pub fn loaded(&self) -> bool {
        self.lock().duration() > 0
    }

    pub fn duration(&self) -> u64 {
        self.lock().duration()
    }

    pub fn position(&self, now: Instant) -> u64 {
        self.lock().position(now)
    }

    pub fn is_playing(&self) -> bool {
        self.lock().playing
    }

    pub fn error(&self) -> Option<String> {
        self.lock().error.clone()
    }

    pub fn play(&self, now: Instant) -> bool {
        let mut inner = self.lock();
        if inner.duration() == 0 || inner.error.is_some() {
            return false;
        }
        if inner.playing {
            return true;
        }
        if inner.base >= inner.duration() {
            inner.base = 0;
        }
        let offset = inner.base;
        if let Err(error) = inner.start_at(offset) {
            inner.error = Some(error);
            return false;
        }
        inner.playing = true;
        inner.started = Some(now);
        true
    }

    pub fn pause(&self, now: Instant) {
        let mut inner = self.lock();
        if !inner.playing {
            return;
        }
        inner.base = inner.position(now);
        inner.playing = false;
        inner.started = None;
        inner.silence();
    }

    pub fn toggle(&self, now: Instant) -> bool {
        if self.is_playing() {
            self.pause(now);
            false
        } else {
            self.play(now)
        }
    }

    /// Seek to `sample`, keeping playback running when it was running.
    pub fn seek(&self, now: Instant, sample: u64) {
        let mut inner = self.lock();
        let duration = inner.duration();
        let sample = sample.min(duration);
        let was_playing = inner.playing;
        inner.base = sample;
        inner.started = None;
        inner.playing = false;
        if was_playing && sample < duration {
            let offset = inner.base;
            match inner.start_at(offset) {
                Ok(()) => {
                    inner.playing = true;
                    inner.started = Some(now);
                }
                Err(error) => {
                    inner.error = Some(error);
                    inner.silence();
                }
            }
        } else {
            inner.silence();
        }
    }

    /// Advance the clock; returns true once the end is reached and playback
    /// stopped with the position at the duration.
    pub fn tick(&self, now: Instant) -> bool {
        let mut inner = self.lock();
        if !inner.playing {
            return false;
        }
        let duration = inner.duration();
        if inner.position(now) >= duration {
            inner.base = duration;
            inner.playing = false;
            inner.started = None;
            inner.silence();
            true
        } else {
            false
        }
    }

    pub fn stop(&self) {
        let mut inner = self.lock();
        inner.playing = false;
        inner.started = None;
        inner.silence();
    }
}

/// Commands for the thread that owns the rodio sink.
enum SinkCommand {
    Start { samples: Vec<f32>, sample_rate: u32 },
    Stop,
}

/// The real output: rodio runs on a thread because its device handle is not
/// `Send`. Dropping the sender ends the thread.
struct RodioSink {
    tx: mpsc::Sender<SinkCommand>,
}

impl RodioSink {
    fn open() -> Result<Self, String> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let sink = match crate::audio_output::open() {
                Ok(sink) => sink,
                Err(error) => {
                    let _ = ready_tx.send(Err(format!("No audio output: {error}")));
                    return;
                }
            };
            let player = rodio::Player::connect_new(sink.mixer());
            if ready_tx.send(Ok(())).is_err() {
                return;
            }
            for command in rx {
                match command {
                    SinkCommand::Start {
                        samples,
                        sample_rate,
                    } => {
                        let (Some(channels), Some(rate)) =
                            (NonZero::new(1u16), NonZero::new(sample_rate))
                        else {
                            continue;
                        };
                        player.stop();
                        let buffer = rodio::buffer::SamplesBuffer::new(channels, rate, samples);
                        player.append(buffer);
                        player.play();
                    }
                    SinkCommand::Stop => player.stop(),
                }
            }
            player.stop();
            // Keep the device alive until the player has been dropped.
            drop(sink);
        });
        match ready_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => Ok(Self { tx }),
            Ok(Err(error)) => Err(error),
            Err(_) => Err("Audio output did not start".to_owned()),
        }
    }
}

impl AudioSink for RodioSink {
    fn start(&mut self, samples: Vec<f32>, sample_rate: u32) -> Result<(), String> {
        self.tx
            .send(SinkCommand::Start {
                samples,
                sample_rate,
            })
            .map_err(|_| "Audio output closed".to_owned())
    }

    fn stop(&mut self) {
        let _ = self.tx.send(SinkCommand::Stop);
    }
}
