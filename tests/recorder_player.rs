//! The recording player: WAV parsing, the playback clock and sink transitions.
//! No test opens an audio device: a fake sink stands in for rodio.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nexus_tui::recorder_player::{parse_wav, AudioSink, RecorderPlayer};

/// A sink that records how many samples each start carried.
#[derive(Clone, Default)]
struct FakeSink {
    starts: Arc<Mutex<Vec<usize>>>,
    stops: Arc<Mutex<usize>>,
}

impl AudioSink for FakeSink {
    fn start(&mut self, samples: Vec<f32>, _sample_rate: u32) -> Result<(), String> {
        self.starts.lock().unwrap().push(samples.len());
        Ok(())
    }

    fn stop(&mut self) {
        *self.stops.lock().unwrap() += 1;
    }
}

fn player(sink: &FakeSink) -> RecorderPlayer {
    RecorderPlayer::with_sink(Box::new(sink.clone()))
}

fn wav(frames: &[i16], rate: u32, channels: u16, extra: Option<(&[u8], &[u8])>) -> Vec<u8> {
    let data_len = frames.len() * 2;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    let extra_len = extra.map_or(0, |(_, body)| 8 + body.len() + (body.len() & 1));
    bytes.extend_from_slice(&((36 + data_len + extra_len) as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
    bytes.extend_from_slice(&(channels * 2).to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    if let Some((id, body)) = extra {
        bytes.extend_from_slice(id);
        bytes.extend_from_slice(&(body.len() as u32).to_le_bytes());
        bytes.extend_from_slice(body);
        if body.len() & 1 == 1 {
            bytes.push(0);
        }
    }
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data_len as u32).to_le_bytes());
    for sample in frames {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

#[test]
fn mono_pcm16_decodes_to_samples() {
    let bytes = wav(&[0, 16_384, -32_768, 32_767], 16_000, 1, None);
    let decoded = parse_wav(&bytes).expect("mono wav");
    assert_eq!(decoded.sample_rate, 16_000);
    assert_eq!(decoded.samples.len(), 4);
    assert!((decoded.samples[0] - 0.0).abs() < 1e-6);
    assert!((decoded.samples[1] - 0.5).abs() < 1e-4);
    assert!((decoded.samples[2] + 1.0).abs() < 1e-6);
    assert!((decoded.samples[3] - 0.99997).abs() < 1e-3);
}

#[test]
fn stereo_is_downmixed_to_mono() {
    // Frames: (32767, -32768), (1000, 3000).
    let bytes = wav(&[32_767, -32_768, 1_000, 3_000], 48_000, 2, None);
    let decoded = parse_wav(&bytes).expect("stereo wav");
    assert_eq!(decoded.sample_rate, 48_000);
    assert_eq!(decoded.samples.len(), 2);
    assert!(decoded.samples[0].abs() < 1e-4);
    assert!((decoded.samples[1] - (2_000.0 / 32_768.0)).abs() < 1e-5);
}

#[test]
fn extra_chunks_are_skipped() {
    let bytes = wav(
        &[16_384, 16_384],
        16_000,
        1,
        Some((b"LIST", b"ignored metadata")),
    );
    let decoded = parse_wav(&bytes).expect("wav with a LIST chunk");
    assert_eq!(decoded.samples.len(), 2);
    assert!((decoded.samples[0] - 0.5).abs() < 1e-4);
}

#[test]
fn a_data_size_past_eof_is_clamped() {
    let mut bytes = wav(&[16_384, 16_384], 16_000, 1, None);
    let len = bytes.len();
    // Claim ten more frames than the file holds.
    let data_len = (2 + 10) * 2u32;
    bytes[len - 8..len - 4].copy_from_slice(&data_len.to_le_bytes());
    let decoded = parse_wav(&bytes).expect("truncated data");
    assert_eq!(decoded.samples.len(), 2);
}

#[test]
fn a_missing_data_chunk_is_an_error() {
    let mut bytes = wav(&[0, 0], 16_000, 1, None);
    bytes.truncate(36);
    assert!(parse_wav(&bytes).is_err());
    assert!(parse_wav(b"not a wav").is_err());
}

#[test]
fn the_position_is_base_plus_elapsed_playing_time() {
    let sink = FakeSink::default();
    let player = player(&sink);
    player.load(vec![0.0; 160_000], 16_000).expect("load");
    assert_eq!(player.duration(), 160_000);
    assert_eq!(player.position(Instant::now()), 0);

    let t0 = Instant::now();
    assert!(player.play(t0));
    assert_eq!(player.position(t0 + Duration::from_millis(2_500)), 40_000);

    player.pause(t0 + Duration::from_secs(3));
    assert_eq!(player.position(t0 + Duration::from_secs(30)), 48_000);
    assert!(!player.is_playing());

    let t1 = Instant::now();
    assert!(player.play(t1));
    assert_eq!(player.position(t1 + Duration::from_secs(1)), 64_000);
}

#[test]
fn seeking_keeps_playing_and_stops_at_the_end() {
    let sink = FakeSink::default();
    let player = player(&sink);
    player.load(vec![0.0; 16_000], 16_000).expect("load");
    let t0 = Instant::now();
    player.play(t0);

    let t1 = t0 + Duration::from_secs(2);
    player.seek(t1, 8_000);
    assert!(player.is_playing());
    assert_eq!(player.position(t1 + Duration::from_millis(500)), 16_000);
    // The restart after the seek carries the remaining samples.
    assert_eq!(sink.starts.lock().unwrap().last().copied(), Some(8_000));

    player.seek(t0 + Duration::from_secs(2), 16_000);
    assert!(!player.is_playing());
    assert_eq!(player.position(t0 + Duration::from_secs(3)), 16_000);
}

#[test]
fn reaching_the_end_stops_at_the_duration() {
    let sink = FakeSink::default();
    let player = player(&sink);
    player.load(vec![0.0; 16_000], 16_000).expect("load");
    let t0 = Instant::now();
    player.play(t0);
    assert!(!player.tick(t0 + Duration::from_millis(500)));
    assert!(player.tick(t0 + Duration::from_secs(2)));
    assert!(!player.is_playing());
    assert_eq!(player.position(t0 + Duration::from_secs(3)), 16_000);
    assert_eq!(player.toggle(t0 + Duration::from_secs(3)), true, "replay");
    assert_eq!(player.position(t0 + Duration::from_secs(3)), 0);
}

#[test]
fn loading_rewinds_and_pause_and_toggle_track_the_state() {
    let sink = FakeSink::default();
    let player = player(&sink);
    let t0 = Instant::now();
    player.load(vec![0.0; 32_000], 16_000).expect("load");
    assert!(!player.is_playing());
    assert_eq!(player.toggle(t0), true);
    assert!(player.is_playing());
    player.seek(t0, 4_000);
    assert_eq!(player.toggle(t0 + Duration::from_secs(1)), false);
    assert!(!player.is_playing());
    assert_eq!(player.position(t0 + Duration::from_secs(2)), 20_000);

    player.load(vec![0.0; 8_000], 16_000).expect("reload");
    assert_eq!(player.duration(), 8_000);
    assert_eq!(player.position(t0), 0);
}
