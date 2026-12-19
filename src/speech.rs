//! Spoken answers: `POST /api/voice/speak` streams a mono PCM16 WAV and this
//! plays it as it arrives. Core never plays audio itself, so this works for a
//! remote Core as well.

use std::num::NonZero;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use serde_json::json;

use crate::transport::Http;

/// The answer being spoken, so `speak.stop` can reach it from anywhere.
static CURRENT: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

const WAV_HEADER: usize = 44;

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
    let stop = Arc::new(AtomicBool::new(false));
    if let Ok(mut current) = CURRENT.lock() {
        if current.is_some() {
            return Err("Already speaking".into());
        }
        *current = Some(stop.clone());
    }
    let result = run(http, &json!({ "session_id": session }), &stop).await;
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
pub async fn acknowledge(
    http: &Http,
    token: Option<&str>,
    detected_at: f64,
) -> Result<(), String> {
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
    let request = match token {
        Some(token) => json!({ "token": token }),
        None => json!({}),
    };
    let resp = http
        .post_stream("/api/wake/acknowledge", &request)
        .await
        .map_err(|e| {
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
        return Err(format!("Core answered {status} for the wake acknowledgement"));
    }
    let mut body = resp.bytes_stream();
    let mut header: Vec<u8> = Vec::new();
    let mut pcm = Pcm::default();
    let stop = Arc::new(AtomicBool::new(false));
    let mut player: Option<Player> = None;
    let mut failure = None;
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
            player = Some(start_player(rate, stop.clone()));
        }
        if let Some((tx, _)) = &player {
            let samples = pcm.samples(rest);
            if !samples.is_empty() && tx.send(samples).is_err() {
                break;
            }
        }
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
                .write_all(b"HTTP/1.1 204 No Content\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                .await
                .unwrap();
            request
        });
        let http = Http::new(&url, "tok").unwrap();
        acknowledge(&http, Some("tok-wake"), 0.0).await.unwrap();
        let request = server.await.unwrap();
        assert!(request.starts_with("POST /api/wake/acknowledge HTTP/1.1"), "{request}");
        assert!(request.to_ascii_lowercase().contains("authorization: bearer tok"), "{request}");
        assert!(request.contains(r#"{"token":"tok-wake"}"#), "{request}");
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
