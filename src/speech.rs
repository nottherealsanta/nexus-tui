//! Spoken answers: `POST /api/voice/speak` streams a mono PCM16 WAV and this
//! plays it as it arrives. Core never plays audio itself, so this works for a
//! remote Core as well.

use std::num::NonZero;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::json;

use crate::transport::Http;

/// The answer being spoken, so `speak.stop` can reach it from anywhere.
static CURRENT: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

const WAV_HEADER: usize = 44;
const CHIME_RATE: u32 = 24_000;
static CHIME: LazyLock<Vec<f32>> = LazyLock::new(|| nexus_interface::wake_fx::chime(CHIME_RATE));

/// Stop the answer being spoken here. Returns whether there was one.
pub fn stop_local() -> bool {
    match CURRENT.lock().ok().and_then(|c| c.clone()) {
        Some(flag) => {
            flag.store(true, Ordering::SeqCst);
            true
        }
        None => false,
    }
}

/// Reassembles PCM16 samples from arbitrary byte chunks.
#[derive(Default)]
struct Pcm {
    carry: Option<u8>,
}

impl Pcm {
    fn samples(&mut self, bytes: &[u8]) -> Vec<f32> {
        let mut data = Vec::with_capacity(bytes.len() + 1);
        data.extend(self.carry.take());
        data.extend_from_slice(bytes);
        if data.len() % 2 == 1 {
            self.carry = data.pop();
        }
        data.as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b) as f32 / 32768.0)
            .collect()
    }
}

type Player = (
    mpsc::Sender<Vec<f32>>,
    std::thread::JoinHandle<Result<(), String>>,
);

/// Parse the sample rate out of the streaming WAV header.
fn header_rate(header: &[u8]) -> Option<u32> {
    (header.len() >= WAV_HEADER && &header[..4] == b"RIFF" && &header[8..12] == b"WAVE")
        .then(|| u32::from_le_bytes([header[24], header[25], header[26], header[27]]))
        .filter(|r| *r > 0)
}

/// Speak the latest answer of `session`, returning when it has been played or stopped.
pub async fn speak(http: &Http, session: &str) -> Result<(), String> {
    speak_request(http, json!({ "session_id": session })).await
}

/// Speak a made-up sentence in the chosen voice (Settings, "Test the assistant voice").
pub async fn preview(http: &Http) -> Result<(), String> {
    speak_request(http, json!({ "preview": true })).await
}

async fn speak_request(http: &Http, request: serde_json::Value) -> Result<(), String> {
    let stop = Arc::new(AtomicBool::new(false));
    if let Ok(mut current) = CURRENT.lock() {
        if current.is_some() {
            return Err("Already speaking".into());
        }
        *current = Some(stop.clone());
    }
    let result = run(http, &request, &stop).await;
    if let Ok(mut current) = CURRENT.lock() {
        *current = None;
    }
    result
}

async fn run(
    http: &Http,
    request: &serde_json::Value,
    stop: &Arc<AtomicBool>,
) -> Result<(), String> {
    let resp = http
        .post_stream("/api/voice/speak", request)
        .await
        .map_err(|e| e.to_string())?;
    let mut body = resp.bytes_stream();
    let mut header: Vec<u8> = Vec::new();
    let mut pcm = Pcm::default();
    let mut player: Option<Player> = None;
    let mut failure = None;
    let mut playback_reported = false;
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let next = tokio::select! {
            n = body.next() => n,
            _ = tokio::time::sleep(Duration::from_millis(100)) => continue,
        };
        let Some(chunk) = next else { break };
        let chunk = match chunk {
            Ok(c) => c,
            Err(e) => {
                failure = Some(e.to_string());
                break;
            }
        };
        let mut rest: &[u8] = &chunk;
        if player.is_none() {
            let take = (WAV_HEADER - header.len()).min(rest.len());
            header.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if header.len() < WAV_HEADER {
                continue;
            }
            let Some(rate) = header_rate(&header) else {
                failure = Some("Core sent audio that is not a WAV".into());
                break;
            };
            crate::wake::report_playback(http, true).await;
            playback_reported = true;
            player = Some(start_player(rate, stop.clone()));
        }
        if let Some((tx, _)) = &player {
            let samples = pcm.samples(rest);
            if !samples.is_empty() && tx.send(samples).is_err() {
                break;
            }
        }
    }
    if stop.load(Ordering::SeqCst) {
        let _ = http
            .call(
                reqwest::Method::POST,
                "/api/voice/speak/stop",
                &[],
                Some(&json!({})),
                None,
                None,
            )
            .await;
    }
    let played = match player {
        Some((tx, handle)) => {
            drop(tx);
            match tokio::task::spawn_blocking(move || {
                handle.join().unwrap_or(Err("audio thread failed".into()))
            })
            .await
            {
                Ok(result) => result,
                Err(error) => Err(error.to_string()),
            }
        }
        None => Ok(()),
    };
    if playback_reported {
        crate::wake::report_playback(http, false).await;
    }
    match failure {
        Some(f) => Err(f),
        None => played,
    }
}

/// Play Core's spoken wake acknowledgement. 204 (disabled or no TTS) is a silent no-op.
/// Microphone frames stay held from the request until 150 ms after playback ends.
pub async fn acknowledge(http: &Http, token: Option<&str>, detected_at: f64) -> Result<(), String> {
    crate::live::set_ack_hold(true);
    let result = acknowledge_inner(http, token, detected_at).await;
    crate::live::set_ack_hold(false);
    result
}

async fn acknowledge_inner(
    http: &Http,
    token: Option<&str>,
    detected_at: f64,
) -> Result<(), String> {
    acknowledge_with(http, token, detected_at, start_player).await
}

async fn finish_player((tx, handle): Player) -> Result<(), String> {
    drop(tx);
    match tokio::task::spawn_blocking(move || {
        handle.join().unwrap_or(Err("audio thread failed".into()))
    })
    .await
    {
        Ok(result) => result,
        Err(error) => Err(error.to_string()),
    }
}

fn start_chime<F>(detected_at: f64, start: &F) -> Player
where
    F: Fn(u32, Arc<AtomicBool>) -> Player,
{
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    let first_audio_ms = ((now - detected_at) * 1000.0).max(0.0);
    crate::wake::wake_log(format!(
        "chime first_audio_ms={first_audio_ms:.1} rate={CHIME_RATE} seconds={}",
        nexus_interface::wake_fx::CHIME_SECONDS
    ));
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, handle) = start(CHIME_RATE, stop);
    let _ = tx.send(CHIME.clone());
    (tx, handle)
}

async fn acknowledge_with<F>(
    http: &Http,
    token: Option<&str>,
    detected_at: f64,
    start: F,
) -> Result<(), String>
where
    F: Fn(u32, Arc<AtomicBool>) -> Player,
{
    let request = match token {
        Some(token) => json!({ "token": token }),
        None => json!({}),
    };
    let chime = start_chime(detected_at, &start);
    let (resp_result, chime_played) = tokio::join!(
        http.post_stream("/api/wake/acknowledge", &request),
        finish_player(chime)
    );
    if let Err(error) = chime_played {
        crate::wake::wake_log(format!("chime playback failed: {error}"));
    }
    let resp = resp_result.map_err(|e| {
        crate::wake::wake_log(format!("acknowledge failed: {e}"));
        e.to_string()
    })?;
    let status = resp.status().as_u16();
    let text = resp
        .headers()
        .get("x-nexus-ack-text")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    crate::wake::wake_log(format!(
        "acknowledge response status={status} text={text:?}"
    ));
    if status == 204 {
        return Ok(());
    }
    if status != 200 {
        return Err(format!(
            "Core answered {status} for the wake acknowledgement"
        ));
    }
    let mut body = resp.bytes_stream();
    let mut header: Vec<u8> = Vec::new();
    let mut pcm = Pcm::default();
    let stop = Arc::new(AtomicBool::new(false));
    let mut player: Option<Player> = None;
    let mut failure = None;
    let mut ack_samples: u64 = 0;
    let mut rate_pcm: u32 = 0;
    let mut wall_start: Option<Instant> = None;
    loop {
        let next = tokio::select! {
            n = body.next() => n,
            _ = tokio::time::sleep(Duration::from_millis(100)) => continue,
        };
        let Some(chunk) = next else { break };
        let chunk = match chunk {
            Ok(c) => c,
            Err(e) => {
                failure = Some(e.to_string());
                break;
            }
        };
        let mut rest: &[u8] = &chunk;
        if player.is_none() {
            let take = (WAV_HEADER - header.len()).min(rest.len());
            header.extend_from_slice(&rest[..take]);
            rest = &rest[take..];
            if header.len() < WAV_HEADER {
                continue;
            }
            let Some(rate) = header_rate(&header) else {
                failure = Some("Core sent audio that is not a WAV".into());
                break;
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let first_audio_ms = ((now - detected_at) * 1000.0).max(0.0);
            crate::wake::wake_log(format!(
                "ack text={text:?} first_audio_ms={first_audio_ms:.1} rate={rate} channels=1"
            ));
            rate_pcm = rate;
            player = Some(start(rate, stop.clone()));
        }
        if let Some((tx, _)) = &player {
            let samples = pcm.samples(rest);
            if !samples.is_empty() {
                if wall_start.is_none() {
                    wall_start = Some(Instant::now());
                }
                ack_samples += samples.len() as u64;
                if tx.send(samples).is_err() {
                    break;
                }
            }
        }
    }
    let played = match player {
        Some(player) => finish_player(player).await,
        None => Ok(()),
    };
    if ack_samples > 0 || played.is_err() || failure.is_some() {
        let audio_ms = if rate_pcm > 0 {
            ack_samples as f64 / rate_pcm as f64 * 1000.0
        } else {
            0.0
        };
        let wall_ms = wall_start
            .map(|started| started.elapsed().as_secs_f64() * 1000.0)
            .unwrap_or(0.0);
        crate::wake::wake_log(format!(
            "ack playback end samples={ack_samples} audio_ms={audio_ms:.0} wall_ms={wall_ms:.0} failed={}",
            failure.is_some() || played.is_err()
        ));
    }
    if played.is_ok() {
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    match failure {
        Some(f) => Err(f),
        None => played,
    }
}

/// Audio output lives on its own thread: the device handle is not `Send`.
fn start_player(
    rate: u32,
    stop: Arc<AtomicBool>,
) -> (
    mpsc::Sender<Vec<f32>>,
    std::thread::JoinHandle<Result<(), String>>,
) {
    let (tx, rx) = mpsc::channel::<Vec<f32>>();
    let handle = std::thread::spawn(move || {
        let sink = crate::audio_output::open().map_err(|e| format!("No audio output: {e}"))?;
        let player = rodio::Player::connect_new(sink.mixer());
        let (Some(channels), Some(rate)) = (NonZero::new(1u16), NonZero::new(rate)) else {
            return Err("bad audio format".to_owned());
        };
        loop {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(samples) => {
                    let buffer = rodio::buffer::SamplesBuffer::new(channels, rate, samples);
                    player.append(buffer);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if stop.load(Ordering::SeqCst) {
                player.stop();
                return Ok(());
            }
        }
        while !player.empty() {
            if stop.load(Ordering::SeqCst) {
                player.stop();
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    });
    (tx, handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_survives_odd_chunk_boundaries() {
        let mut pcm = Pcm::default();
        let bytes = [0x00, 0x40, 0x00, 0xc0];
        let mut out = pcm.samples(&bytes[..1]);
        out.extend(pcm.samples(&bytes[1..3]));
        out.extend(pcm.samples(&bytes[3..]));
        assert_eq!(out, vec![0.5, -0.5]);
    }

    fn fake_player(events: Arc<Mutex<Vec<String>>>) -> impl Fn(u32, Arc<AtomicBool>) -> Player {
        move |rate, _stop| {
            let label = if rate == CHIME_RATE { "chime" } else { "ack" };
            events.lock().unwrap().push(format!("{label}-start"));
            let (tx, rx) = mpsc::channel::<Vec<f32>>();
            let events = events.clone();
            let handle = std::thread::spawn(move || {
                while rx.recv().is_ok() {}
                if label == "chime" {
                    std::thread::sleep(Duration::from_millis(25));
                }
                events.lock().unwrap().push(format!("{label}-end"));
                Ok(())
            });
            (tx, handle)
        }
    }

    fn wav_header(rate: u32, data_len: u32) -> Vec<u8> {
        let mut header = vec![0u8; WAV_HEADER];
        header[..4].copy_from_slice(b"RIFF");
        header[4..8].copy_from_slice(&(36 + data_len).to_le_bytes());
        header[8..12].copy_from_slice(b"WAVE");
        header[12..16].copy_from_slice(b"fmt ");
        header[16..20].copy_from_slice(&16u32.to_le_bytes());
        header[20..22].copy_from_slice(&1u16.to_le_bytes());
        header[22..24].copy_from_slice(&1u16.to_le_bytes());
        header[24..28].copy_from_slice(&rate.to_le_bytes());
        header[28..32].copy_from_slice(&(rate * 2).to_le_bytes());
        header[32..34].copy_from_slice(&2u16.to_le_bytes());
        header[34..36].copy_from_slice(&16u16.to_le_bytes());
        header[36..40].copy_from_slice(b"data");
        header[40..44].copy_from_slice(&data_len.to_le_bytes());
        header
    }

    #[tokio::test]
    async fn acknowledgement_sends_the_lease_token_and_treats_204_as_silence() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = vec![0; 8192];
            let len = socket.read(&mut bytes).await.unwrap();
            let request = String::from_utf8_lossy(&bytes[..len]).into_owned();
            socket
                .write_all(
                    b"HTTP/1.1 204 No Content\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            request
        });
        let http = Http::new(&url, "tok").unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        acknowledge_with(&http, Some("tok-wake"), 0.0, fake_player(events.clone()))
            .await
            .unwrap();
        let request = server.await.unwrap();
        assert!(
            request.starts_with("POST /api/wake/acknowledge HTTP/1.1"),
            "{request}"
        );
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer tok"),
            "{request}"
        );
        assert!(request.contains(r#"{"token":"tok-wake"}"#), "{request}");
        assert_eq!(&*events.lock().unwrap(), &["chime-start", "chime-end"]);
    }

    #[tokio::test]
    async fn chime_plays_before_the_ack_and_never_overlaps_it() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = vec![0; 8192];
            let _ = socket.read(&mut bytes).await.unwrap();
            let pcm = [0u8, 0, 0, 64, 0, 192, 0, 0];
            let mut response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: audio/wav\r\nx-nexus-ack-text: Yes?\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                44 + pcm.len()
            )
            .into_bytes();
            response.extend_from_slice(&wav_header(16_000, pcm.len() as u32));
            response.extend_from_slice(&pcm);
            let mid = response.len() / 2;
            socket.write_all(&response[..mid]).await.unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
            socket.write_all(&response[mid..]).await.unwrap();
        });
        let http = Http::new(&url, "tok").unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        acknowledge_with(&http, Some("tok-wake"), 0.0, fake_player(events.clone()))
            .await
            .unwrap();
        server.await.unwrap();
        let events = events.lock().unwrap();
        assert_eq!(
            &*events,
            &["chime-start", "chime-end", "ack-start", "ack-end"],
            "the chime must finish before ack audio starts: {events:?}"
        );
    }

    #[test]
    fn header_rate_reads_a_wav_and_refuses_others() {
        let mut h = vec![0u8; 44];
        h[..4].copy_from_slice(b"RIFF");
        h[8..12].copy_from_slice(b"WAVE");
        h[24..28].copy_from_slice(&24000u32.to_le_bytes());
        assert_eq!(header_rate(&h), Some(24000));
        h[0] = b'X';
        assert_eq!(header_rate(&h), None);
    }
}

#[cfg(test)]
mod live {
    /// Plays through the real audio device: `NEXUS_SPEAK_URL`, `_TOKEN` and `_SESSION`
    /// name a Core whose session has a completed answer.
    /// Plays a real wake acknowledgement: `NEXUS_ACK_URL` and `NEXUS_ACK_TOKEN`
    /// name a scratch Core with `wake.acknowledgements` set.
    #[tokio::test]
    #[ignore]
    async fn plays_a_real_wake_acknowledgement() {
        let (url, token) = (
            std::env::var("NEXUS_ACK_URL").unwrap(),
            std::env::var("NEXUS_ACK_TOKEN").unwrap(),
        );
        let http = crate::transport::Http::new(&url, &token).unwrap();
        super::acknowledge(&http, None, 0.0).await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn speaks_a_real_answer() {
        let (url, token, session) = (
            std::env::var("NEXUS_SPEAK_URL").unwrap(),
            std::env::var("NEXUS_SPEAK_TOKEN").unwrap(),
            std::env::var("NEXUS_SPEAK_SESSION").unwrap(),
        );
        let http = crate::transport::Http::new(&url, &token).unwrap();
        super::speak(&http, &session).await.unwrap();
    }
}
