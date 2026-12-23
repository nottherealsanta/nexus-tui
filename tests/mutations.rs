//! Keyed mutations and revision conflicts against a scripted loopback server.

use std::sync::{Arc, Mutex};

use nexus_tui::actions::{self, ApiCall};
use nexus_tui::api::{CoreApi, Outcome, RequestId};
use nexus_tui::transport::{Error, Http};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const REVISION_CONFLICT: &str = include_str!("../fixtures/real/revision_conflict.json");

/// `None` closes the connection without answering (a lost response).
type Canned = Option<(u16, Vec<(&'static str, &'static str)>, String)>;

#[derive(Debug, Clone)]
struct Seen {
    request_line: String,
    head: String,
    body: String,
}

impl Seen {
    fn header(&self, name: &str) -> Option<String> {
        self.head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
        })
    }
}

async fn server(script: Vec<Canned>) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let script = Arc::new(Mutex::new(
        script
            .into_iter()
            .collect::<std::collections::VecDeque<_>>(),
    ));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let (script, log) = (script.clone(), log.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let (head, body) = loop {
                    let n = sock.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..i]).to_string();
                        let want: usize = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap())
                            })
                            .unwrap_or(0);
                        if buf.len() >= i + 4 + want {
                            break (
                                head,
                                String::from_utf8_lossy(&buf[i + 4..i + 4 + want]).to_string(),
                            );
                        }
                    }
                };
                log.lock().unwrap().push(Seen {
                    request_line: head.lines().next().unwrap().into(),
                    head,
                    body,
                });
                let next = script.lock().unwrap().pop_front().flatten();
                if let Some((status, headers, body)) = next {
                    let extra: String = headers
                        .iter()
                        .map(|(k, v)| format!("{k}: {v}\r\n"))
                        .collect();
                    let resp = format!(
                        "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n{extra}\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
                // dropping the socket closes it
            });
        }
    });
    (url, seen)
}

fn api(url: &str) -> CoreApi {
    CoreApi::new(Http::new(url, "tok").unwrap())
}

const SESSION: &str = r#"{"id":"ses_1","project_id":"prj_1","title":"T","revision":2,"status":"idle","archived":false}"#;

#[tokio::test]
async fn presence_action_posts_authenticated_activity() {
    let (url, seen) = server(vec![Some((204, vec![], String::new()))]).await;
    let done = actions::run(Some(api(&url)), ApiCall::Presence).await;
    assert!(done.result.is_ok());
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].request_line.starts_with("POST /api/presence "));
    assert_eq!(
        seen[0].header("authorization").as_deref(),
        Some("Bearer tok")
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&seen[0].body).unwrap(),
        json!({"client": "tui", "active": true})
    );
}

#[tokio::test]
async fn a_lost_response_is_retried_with_the_same_key_and_replay_is_reported() {
    let (url, seen) = server(vec![
        None, // response lost
        Some((
            202,
            vec![("Idempotent-Replayed", "true")],
            r#"{"status":"busy","turn_id":"trn_1","origin":"prompt"}"#.into(),
        )),
    ])
    .await;
    let key = RequestId::new();
    let out = api(&url).prompt("ses_1", "hi", &key).await.unwrap();
    let Outcome::Done { value, replayed } = out else {
        panic!("{out:?}")
    };
    assert!(replayed);
    assert_eq!(value["turn_id"], "trn_1");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(seen
        .iter()
        .all(|s| s.header("idempotency-key").as_deref() == Some(key.as_str())));
    assert!(seen
        .iter()
        .all(|s| s.header("authorization").as_deref() == Some("Bearer tok")));
    assert!(seen[0]
        .request_line
        .starts_with("POST /api/session/ses_1/prompt"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&seen[1].body).unwrap(),
        json!({"text": "hi"})
    );
}

#[tokio::test]
async fn model_and_agent_changes_carry_the_expected_revision() {
    let (url, seen) = server(vec![
        Some((200, vec![], SESSION.into())),
        Some((200, vec![], SESSION.into())),
    ])
    .await;
    let api = api(&url);
    api.set_model_rev("ses_1", "codex/gpt-6", Some(2), &RequestId::new())
        .await
        .unwrap();
    api.set_agent_rev("ses_1", "scout", Some(2), &RequestId::new())
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    assert!(seen[0]
        .request_line
        .starts_with("POST /api/session/ses_1/model"));
    assert!(seen[1]
        .request_line
        .starts_with("POST /api/session/ses_1/agent"));
    assert!(seen
        .iter()
        .all(|s| s.header("if-match").as_deref() == Some("2")));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&seen[0].body).unwrap(),
        json!({"model": "codex/gpt-6"})
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&seen[1].body).unwrap(),
        json!({"agent": "scout"})
    );
}

#[tokio::test]
async fn an_export_keeps_the_markdown_body_and_suggested_name() {
    let (url, seen) = server(vec![Some((
        200,
        vec![(
            "content-disposition",
            "attachment; filename=\"nexus-ses_1-session.md\"",
        )],
        "# Transcript\n".into(),
    ))])
    .await;
    let (text, name) = api(&url).export("ses_1", "markdown", "tree").await.unwrap();
    assert_eq!(text, "# Transcript\n");
    assert_eq!(name.as_deref(), Some("nexus-ses_1-session.md"));
    let seen = seen.lock().unwrap();
    assert!(seen[0]
        .request_line
        .starts_with("GET /api/session/ses_1/export"));
    assert!(seen[0].request_line.contains("format=markdown"));
    assert!(seen[0].request_line.contains("scope=tree"));
}

#[tokio::test]
async fn an_http_error_is_never_retried() {
    let (url, seen) = server(vec![Some((
        409,
        vec![],
        r#"{"error":"a turn is already running"}"#.into(),
    ))])
    .await;
    let err = api(&url)
        .prompt("ses_1", "hi", &RequestId::new())
        .await
        .unwrap_err();
    assert_eq!(err.api().unwrap().status, 409);
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_stale_revision_is_a_conflict_with_the_current_revision() {
    let (url, seen) = server(vec![Some((409, vec![], REVISION_CONFLICT.into()))]).await;
    let out = api(&url)
        .rename_project("prj_1", "x", Some(99), &RequestId::new())
        .await
        .unwrap();
    match out {
        Outcome::Conflict {
            current_revision,
            message,
        } => {
            assert_eq!(current_revision, Some(2));
            assert!(message.contains("revision 2"));
        }
        other => panic!("{other:?}"),
    }
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].header("if-match").as_deref(), Some("99"));
    assert!(seen[0].request_line.starts_with("PATCH /api/project/prj_1"));
}

#[tokio::test]
async fn a_successful_keyed_update_decodes_the_session() {
    let (url, _) = server(vec![Some((200, vec![], SESSION.into()))]).await;
    let out = api(&url)
        .patch_session("ses_1", json!({"title": "T"}), Some(1), &RequestId::new())
        .await
        .unwrap();
    let Outcome::Done { value, replayed } = out else {
        panic!()
    };
    assert!(!replayed);
    assert_eq!((value.title.as_str(), value.revision), ("T", 2));
}

#[tokio::test]
async fn a_reused_key_is_a_distinct_error_not_a_conflict() {
    let body = r#"{"error":"key reused","code":"idempotency_key_reused"}"#;
    let (url, _) = server(vec![Some((409, vec![], body.into()))]).await;
    let err = api(&url)
        .interrupt("ses_1", &RequestId::new())
        .await
        .unwrap_err();
    assert!(matches!(&err, Error::Api(e) if e.key_reused()));
}

#[tokio::test]
async fn an_empty_204_is_success() {
    let (url, _) = server(vec![Some((204, vec![], String::new()))]).await;
    let out = api(&url)
        .delete_session("ses_1", &RequestId::new())
        .await
        .unwrap();
    assert!(matches!(
        out,
        Outcome::Done {
            replayed: false,
            ..
        }
    ));
}

#[tokio::test]
async fn manager_memory_reads_saves_and_returns_the_409_body() {
    let (url, seen) = server(vec![
        Some((
            200,
            vec![],
            r#"{"text":"hello","revision":"r1","limit":8000,"applies":"next_episode"}"#.into(),
        )),
        Some((
            409,
            vec![],
            r#"{"error":"conflict","text":"other","revision":"r2"}"#.into(),
        )),
        Some((
            200,
            vec![],
            r#"{"text":"mine","revision":"r3","limit":8000,"applies":"next_episode"}"#.into(),
        )),
    ])
    .await;
    let done = actions::run(
        Some(api(&url)),
        ApiCall::ManagerText {
            kind: "memory".into(),
        },
    )
    .await;
    let text = done.result.unwrap().manager_text.unwrap();
    assert_eq!(
        (text.text.as_str(), text.revision.as_str(), text.limit),
        ("hello", "r1", 8000)
    );

    let done = actions::run(
        Some(api(&url)),
        ApiCall::SaveManagerText {
            kind: "memory".into(),
            text: "mine".into(),
            revision: "r1".into(),
        },
    )
    .await;
    let conflict = done.result.unwrap().manager_conflict.unwrap();
    assert_eq!(
        (conflict.text.as_str(), conflict.revision.as_str()),
        ("other", "r2")
    );

    let done = actions::run(
        Some(api(&url)),
        ApiCall::SaveManagerText {
            kind: "memory".into(),
            text: "mine".into(),
            revision: "r2".into(),
        },
    )
    .await;
    let saved = done.result.unwrap().manager_text.unwrap();
    assert_eq!(
        (saved.text.as_str(), saved.revision.as_str()),
        ("mine", "r3")
    );

    let seen = seen.lock().unwrap();
    assert!(seen[0].request_line.starts_with("GET /api/manager/memory "));
    assert!(seen[1].request_line.starts_with("PUT /api/manager/memory "));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&seen[1].body).unwrap(),
        json!({"text": "mine", "revision": "r1"})
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&seen[2].body).unwrap(),
        json!({"text": "mine", "revision": "r2"})
    );
}

#[tokio::test]
async fn handoff_stop_posts_the_drawn_handoff_id_and_returns_core_truth() {
    let (url, seen) = server(vec![
        Some((200, vec![], r#"{"id":"hnd_1","status":"stopped"}"#.into())),
        Some((
            404,
            vec![],
            r#"{"error":"no handoff hnd_gone on session ses_1"}"#.into(),
        )),
        Some((
            409,
            vec![],
            r#"{"error":"automatic handoffs cannot be stopped","code":"handoff_auto"}"#.into(),
        )),
    ])
    .await;
    let done = actions::run(
        Some(api(&url)),
        ApiCall::HandoffStop {
            session: "ses_1".into(),
            handoff_id: "hnd_1".into(),
        },
    )
    .await;
    assert_eq!(done.call.done_label(), "");
    assert_eq!(
        done.result.unwrap().handoff_reply,
        Some(json!({"id":"hnd_1","status":"stopped"}))
    );

    let done = actions::run(
        Some(api(&url)),
        ApiCall::HandoffStop {
            session: "ses_1".into(),
            handoff_id: "hnd_gone".into(),
        },
    )
    .await;
    assert_eq!(
        done.result.unwrap().handoff_reply,
        Some(json!({"status":"gone"}))
    );

    let done = actions::run(
        Some(api(&url)),
        ApiCall::HandoffStop {
            session: "ses_1".into(),
            handoff_id: "hnd_auto".into(),
        },
    )
    .await;
    assert!(
        done.result.is_err(),
        "stopping an automatic handoff is reported, not hidden"
    );

    let seen = seen.lock().unwrap();
    assert!(seen[0]
        .request_line
        .starts_with("POST /api/session/ses_1/handoff/hnd_1/stop "));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&seen[0].body).unwrap(),
        json!({})
    );
    assert!(seen[1]
        .request_line
        .starts_with("POST /api/session/ses_1/handoff/hnd_gone/stop "));
    assert!(seen[2]
        .request_line
        .starts_with("POST /api/session/ses_1/handoff/hnd_auto/stop "));
}

#[tokio::test]
async fn handoff_remove_forgets_only_the_stopped_entry_and_stays_idempotent() {
    let (url, seen) = server(vec![
        Some((200, vec![], r#"{"id":"hnd_1","status":"removed"}"#.into())),
        Some((
            404,
            vec![],
            r#"{"error":"no handoff hnd_2 on session ses_1"}"#.into(),
        )),
        Some((
            409,
            vec![],
            r#"{"error":"only a stopped handoff can be removed","code":"handoff_not_stopped"}"#
                .into(),
        )),
    ])
    .await;
    for (hid, want) in [
        ("hnd_1", json!({"id":"hnd_1","status":"removed"})),
        ("hnd_2", json!({"status":"removed"})),
        ("hnd_3", json!({"status":"removed"})),
    ] {
        let done = actions::run(
            Some(api(&url)),
            ApiCall::HandoffRemove {
                session: "ses_1".into(),
                handoff_id: hid.into(),
            },
        )
        .await;
        assert_eq!(done.call.done_label(), "");
        assert_eq!(done.result.unwrap().handoff_reply, Some(want));
    }
    let seen = seen.lock().unwrap();
    assert!(seen[0]
        .request_line
        .starts_with("POST /api/session/ses_1/handoff/hnd_1/remove "));
    assert!(seen[1]
        .request_line
        .starts_with("POST /api/session/ses_1/handoff/hnd_2/remove "));
    assert!(seen[2]
        .request_line
        .starts_with("POST /api/session/ses_1/handoff/hnd_3/remove "));
}

#[tokio::test]
async fn lost_handoff_race_409_handoff_stopped_is_not_an_error_toast() {
    let (url, seen) = server(vec![Some((
        409,
        vec![],
        r#"{"error":"handoff was stopped","code":"handoff_stopped"}"#.into(),
    ))])
    .await;
    let done = actions::run(
        Some(api(&url)),
        ApiCall::Handoff {
            session: "ses_1".into(),
        },
    )
    .await;
    let ok = done
        .result
        .expect("the stopped handoff is not reported as a failure");
    assert!(ok.suppress_error, "no error toast for handoff_stopped");
    assert!(ok.open.is_none());
    let seen = seen.lock().unwrap();
    assert!(seen[0]
        .request_line
        .starts_with("POST /api/session/ses_1/handoff "));
}
