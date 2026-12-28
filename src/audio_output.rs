use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use rodio::{DeviceSinkBuilder, DeviceSinkError, MixerDeviceSink};

const CALLBACK_TIMEOUT: Duration = Duration::from_millis(750);
const CANCEL_POLL: Duration = Duration::from_millis(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimedPlayback {
    Played,
    Cancelled,
}

enum Signal {
    Deadline(Instant),
    Error(String),
}

pub(crate) fn open() -> Result<MixerDeviceSink, DeviceSinkError> {
    // Rodio forces a fixed buffer even for the device's default format. CoreAudio
    // devices can reject that size; let the OS choose it, and keep any format
    // fallback on the selected device rather than routing speech elsewhere.
    let mut sink = DeviceSinkBuilder::from_default_device()?
        .with_buffer_size(cpal::BufferSize::Default)
        .open_sink_or_fallback()?;
    sink.log_on_drop(false);
    Ok(sink)
}

/// Play a cue generated for the device's default output rate and wait until the
/// last cue frame's predicted device playback instant, while polling cancellation.
/// No leading or trailing silence is added.
pub(crate) fn play_timed_oneshot(
    cue_at: impl FnOnce(u32) -> Vec<f32>,
    cancelled: &dyn Fn() -> bool,
) -> Result<TimedPlayback, String> {
    if cancelled() {
        return Ok(TimedPlayback::Cancelled);
    }
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "No audio output device is available".to_owned())?;
    let supported = device.default_output_config().map_err(|error| {
        format!("Could not read the default audio output configuration: {error}")
    })?;
    let format = supported.sample_format();
    let config = supported.config();
    let rate = config.sample_rate;
    let channels = config.channels as usize;
    if rate == 0 || channels == 0 {
        return Err("The audio output reported an invalid format".into());
    }
    let cue = cue_at(rate);
    if cue.is_empty() {
        return Ok(TimedPlayback::Played);
    }
    let (signal_tx, signal_rx) = std_mpsc::channel();
    let stream = match format {
        SampleFormat::F32 => build_stream::<f32>(&device, config, cue, channels, signal_tx),
        SampleFormat::F64 => build_stream::<f64>(&device, config, cue, channels, signal_tx),
        SampleFormat::I8 => build_stream::<i8>(&device, config, cue, channels, signal_tx),
        SampleFormat::I16 => build_stream::<i16>(&device, config, cue, channels, signal_tx),
        SampleFormat::I24 => build_stream::<cpal::I24>(&device, config, cue, channels, signal_tx),
        SampleFormat::I32 => build_stream::<i32>(&device, config, cue, channels, signal_tx),
        SampleFormat::I64 => build_stream::<i64>(&device, config, cue, channels, signal_tx),
        SampleFormat::U8 => build_stream::<u8>(&device, config, cue, channels, signal_tx),
        SampleFormat::U16 => build_stream::<u16>(&device, config, cue, channels, signal_tx),
        SampleFormat::U24 => build_stream::<cpal::U24>(&device, config, cue, channels, signal_tx),
        SampleFormat::U32 => build_stream::<u32>(&device, config, cue, channels, signal_tx),
        SampleFormat::U64 => build_stream::<u64>(&device, config, cue, channels, signal_tx),
        other => return Err(format!("Unsupported audio output sample format: {other}")),
    }
    .map_err(|error| format!("Could not open the audio output stream: {error}"))?;
    stream
        .play()
        .map_err(|error| format!("Could not start the audio output stream: {error}"))?;
    let started = Instant::now();
    let mut deadline = None;
    loop {
        if cancelled() {
            return Ok(TimedPlayback::Cancelled);
        }
        let now = Instant::now();
        if let Some(deadline) = deadline {
            if now >= deadline {
                return Ok(TimedPlayback::Played);
            }
        } else if now >= started + CALLBACK_TIMEOUT {
            return Err("The audio output did not request any samples".into());
        }
        let until = deadline.unwrap_or(started + CALLBACK_TIMEOUT);
        let timeout = until.saturating_duration_since(now).min(CANCEL_POLL);
        match signal_rx.recv_timeout(timeout) {
            Ok(Signal::Deadline(at)) => deadline = Some(at),
            Ok(Signal::Error(message)) => {
                return Err(format!("The audio output failed: {message}"));
            }
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
            Err(std_mpsc::RecvTimeoutError::Disconnected) => {
                return Err("The audio output stopped before playback finished".into());
            }
        }
    }
}

fn build_stream<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    cue: Vec<f32>,
    channels: usize,
    signal_tx: std_mpsc::Sender<Signal>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let rate = config.sample_rate;
    let error_tx = signal_tx.clone();
    let mut cursor = 0usize;
    device.build_output_stream::<T, _, _>(
        config,
        move |output, info| {
            let callback_at = Instant::now();
            let timestamp = info.timestamp();
            let latency = timestamp
                .playback
                .saturating_duration_since(timestamp.callback);
            if let Some(remaining) = fill_cue(output, &cue, &mut cursor, channels) {
                let deadline = callback_at + latency + frames_duration(remaining, rate);
                let _ = signal_tx.send(Signal::Deadline(deadline));
            }
        },
        move |error| {
            let _ = error_tx.send(Signal::Error(error.to_string()));
        },
        None,
    )
}

fn fill_cue<T>(output: &mut [T], cue: &[f32], cursor: &mut usize, channels: usize) -> Option<usize>
where
    T: SizedSample + FromSample<f32>,
{
    let frames = output.len() / channels;
    let available = cue.len().saturating_sub(*cursor);
    let final_frames = (available > 0 && frames >= available).then_some(available);
    for frame in 0..frames {
        let value = cue.get(*cursor + frame).copied().unwrap_or(0.0);
        let sample = T::from_sample(value);
        let base = frame * channels;
        for channel in 0..channels {
            output[base + channel] = sample;
        }
    }
    for sample in output.iter_mut().skip(frames * channels) {
        *sample = T::from_sample(0.0);
    }
    *cursor += frames.min(available);
    final_frames
}

fn frames_duration(frames: usize, sample_rate: u32) -> Duration {
    if sample_rate == 0 {
        return Duration::ZERO;
    }
    let nanos = frames as u128 * 1_000_000_000 / sample_rate as u128;
    Duration::from_nanos(nanos.min(u128::from(u64::MAX)) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::Sample;

    #[test]
    fn timed_cue_starts_without_silence_and_uses_final_buffer_frames() {
        let cue = vec![0.5f32; 6_720];
        assert_eq!(
            frames_duration(cue.len(), 48_000),
            Duration::from_millis(140)
        );

        let mut cursor = 0;
        let mut first = vec![0i16; 1_024 * 2];
        assert_eq!(fill_cue(&mut first, &cue, &mut cursor, 2), None);
        assert_eq!(cursor, 1_024);
        let expected = 0.5f32.to_sample::<i16>();
        assert_eq!(first[0], expected);
        assert_eq!(first[1], expected);

        let remaining = cue.len() - cursor;
        let mut last = vec![0i16; (remaining + 64) * 2];
        assert_eq!(fill_cue(&mut last, &cue, &mut cursor, 2), Some(remaining));
        assert_eq!(cursor, cue.len());
        let mut silence = vec![0i16; 128 * 2];
        assert_eq!(fill_cue(&mut silence, &cue, &mut cursor, 2), None);

        let callback_at = Instant::now();
        let latency = Duration::from_millis(30);
        let deadline = callback_at + latency + frames_duration(remaining, 48_000);
        assert_eq!(
            deadline.duration_since(callback_at),
            Duration::from_millis(30) + frames_duration(remaining, 48_000)
        );
    }

    #[test]
    fn timed_cue_covers_u16_channel_fill_and_conversion() {
        let cue = vec![0.25f32, -0.25f32];
        let mut cursor = 0;
        let mut output = vec![0u16; 2 * 3];
        assert_eq!(fill_cue(&mut output, &cue, &mut cursor, 3), Some(2));
        let positive = 0.25f32.to_sample::<u16>();
        let negative = (-0.25f32).to_sample::<u16>();
        assert_eq!(&output[0..3], &[positive; 3]);
        assert_eq!(&output[3..6], &[negative; 3]);
    }

    #[test]
    #[ignore = "opens the real default audio output device"]
    fn system_buffer_opens_on_the_default_device() {
        match DeviceSinkBuilder::open_default_sink() {
            Ok(mut sink) => {
                sink.log_on_drop(false);
                eprintln!("Rodio default: {:?}", sink.config());
            }
            Err(error) => eprintln!("Rodio default failed: {error:?}"),
        }
        let sink = open().expect("system-buffer output should open");
        assert_eq!(*sink.config().buffer_size(), cpal::BufferSize::Default);
        eprintln!("System buffer: {:?}", sink.config());
    }

    #[test]
    #[ignore = "plays through the default audio output"]
    fn timed_mono_oneshot_reaches_device_playback() {
        assert_eq!(
            play_timed_oneshot(|rate| vec![0.25; rate as usize / 10], &|| false),
            Ok(TimedPlayback::Played)
        );
    }
}
