//! Checks the LFM voice flow against a running Core without touching any audio device:
//! event stream -> `POST /api/manager/start` (audio, lfm mode) -> poll `GET /api/manager/lfm` until ready ->
//! open Core's voice socket with the URLs and auth the TUI gives the `nexus-voice` crate -> stop the call.
//!
//! `NEXUS10_HOME=<scratch home> cargo run --example lfm_probe`

use nexus_tui::lfm::{readiness, voice_urls, Readiness};
use nexus_tui::transport::Http;
use serde_json::json;
use std::time::{Duration, Instant};

#[tokio::main]
async fn main() -> Result<(), String> {
    let home = nexus_tui::discovery::home()?;
    let info = nexus_tui::discovery::read_info(&home).ok_or("no daemon.json: start Core first")?;
    let http = Http::new(&info.url, &info.token).map_err(|e| e.to_string())?;
    let mut events = http.events(None, None).await.map_err(|e| e.to_string())?;
    let stream_id = loop {
        let frame = events
            .next()
            .await
            .map_err(|e| e.to_string())?
            .ok_or("event stream ended")?;
        if let Ok(nexus_tui::api::Frame::Connected(c)) = nexus_tui::api::Frame::from_sse(&frame) {
            break c.stream_id.ok_or("no stream_id")?;
        }
    };
    println!("event stream open");
    // The wake word's route: enables the Manager if needed, then starts the call in its configured mode.
    let body = json!({"stream_id": stream_id, "client_id": "lfm-probe", "audio": true});
    let mut started = http
        .call(
            reqwest::Method::POST,
            "/api/manager/wake",
            &[],
            Some(&body),
            None,
            None,
        )
        .await;
    if let Err(e) = &started {
        if let Some(a) = e
            .api()
            .filter(|a| a.code.as_deref() == Some("consent_required"))
        {
            // A scratch home only: accept the privacy notice so the probe can go on.
            let version = a.body["version"].as_u64().unwrap_or(1);
            println!("accepting the privacy notice (scratch home)");
            http.call(
                reqwest::Method::POST,
                "/api/manager/consent",
                &[],
                Some(&json!({"accept": true, "version": version})),
                None,
                None,
            )
            .await
            .map_err(|e| e.to_string())?;
            started = http
                .call(
                    reqwest::Method::POST,
                    "/api/manager/wake",
                    &[],
                    Some(&body),
                    None,
                    None,
                )
                .await;
        }
    }
    let started = started.map_err(|e| e.to_string())?;
    println!("enabled_now={}", started.body["enabled_now"]);
    println!("start: mode={}", started.body["mode"]);
    let began = Instant::now();
    let mut shown = String::new();
    loop {
        let body = http
            .get("/api/manager/lfm", &[])
            .await
            .map_err(|e| e.to_string())?;
        let state = body["state"].as_str().unwrap_or("?").to_owned();
        if state != shown {
            println!(
                "[{:>5.1}s] lfm state: {state}",
                began.elapsed().as_secs_f32()
            );
            shown = state;
        }
        match readiness(&body) {
            Readiness::Ready { pid } => {
                println!("ready (server pid {pid:?})");
                break;
            }
            Readiness::Failed(m) => return Err(m),
            Readiness::Loading => {}
        }
        if began.elapsed() > Duration::from_secs(300) {
            return Err("timed out waiting for ready".into());
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let (ws, turn_check, headers) = voice_urls(&http, &stream_id);
    println!(
        "voice url: {}",
        ws.split("token=").next().unwrap_or("").to_owned() + "token=<redacted>"
    );
    println!(
        "turn-check url: {turn_check} (auth headers: {})",
        headers.len()
    );
    let (mut socket, response) = tokio_tungstenite::connect_async(&ws)
        .await
        .map_err(|e| e.to_string())?;
    println!("voice socket open (HTTP {})", response.status());
    use futures_util::StreamExt;
    match tokio::time::timeout(Duration::from_secs(3), socket.next()).await {
        Ok(Some(Ok(message))) => println!(
            "first message: {}",
            message.to_string().chars().take(120).collect::<String>()
        ),
        Ok(other) => println!("socket: {other:?}"),
        Err(_) => println!("no message within 3s (the server waits for audio)"),
    }
    drop(socket);
    http.call(
        reqwest::Method::POST,
        "/api/manager/stop",
        &[],
        Some(&json!({"stream_id": stream_id})),
        None,
        None,
    )
    .await
    .map_err(|e| e.to_string())?;
    println!("call stopped");
    Ok(())
}
