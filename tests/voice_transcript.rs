mod common;
use common::*;
use nexus_tui::actions::{ActionDone, ApiCall, Done};
use nexus_tui::api::Event;
use nexus_tui::app::Effect;
use nexus_tui::dictation::Phase;
use nexus_tui::sync::SyncMsg;
use nexus_tui::theme::{Mode, Tier};

fn transcribe(a: &mut nexus_tui::app::App, text: &str, seconds: f64) {
    let generation = a.ui.dictation.begin(SESSION.to_owned());
    a.ui.dictation.anchor = a.composer_ref().text().len();
    a.ui.dictation.phase = Phase::Transcribing;
    a.ui.dictation.seconds = seconds;
    a.apply_done(ActionDone {
        call: ApiCall::VoiceTranscribe {
            generation,
            partial: false,
            wav: vec![],
        },
        result: Ok(Done {
            transcript: Some(text.into()),
            ..Done::default()
        }),
    });
}

#[test]
fn voice_notice_is_visible_in_composer_and_sent_context() {
    let scenario: serde_json::Value =
        serde_json::from_str(nexus_interface::scenarios::get("voice-transcript").unwrap()).unwrap();
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (160, 48));
    a.open_session(SESSION);
    a.effects.clear();
    a.composer()
        .set_text(&format!("{}\n", scenario["typed"].as_str().unwrap()));
    transcribe(
        &mut a,
        scenario["transcript"].as_str().unwrap(),
        scenario["minSeconds"].as_f64().unwrap(),
    );
    assert_eq!(
        a.composer_ref().text(),
        scenario["message"].as_str().unwrap()
    );
    a.state
        .model
        .selected
        .as_mut()
        .unwrap()
        .messages
        .push(nexus_tui::api::Message {
            id: "voice_message".into(),
            session_id: SESSION.into(),
            seq: 1,
            created: 1.0,
            role: "user".into(),
            parts: vec![serde_json::json!({"type": "text", "text": scenario["message"]})],
            delivery: None,
            origin: None,
            notices: Vec::new(),
        });
    let (buffer, rows) = draw(&mut a, 160, 48);
    assert_eq!(
        rows.join("\n")
            .matches(scenario["notice"].as_str().unwrap())
            .count(),
        2
    );
    if let Ok(path) = std::env::var("NEXUS_VOICE_SCREENSHOT") {
        let (fg, bg) = nexus_tui::svg::page_colors(false);
        std::fs::write(path, nexus_tui::svg::to_svg(&buffer, fg, bg)).unwrap();
    }
    press(&mut a, &["enter"]);
    assert!(a.effects.iter().any(|e| matches!(e, Effect::Api(ApiCall::Prompt { text, .. }) if text == scenario["message"].as_str().unwrap())));
    assert!(a.composer_ref().is_empty());
}

#[test]
fn repeated_dictation_marks_once_and_empty_results_do_not_mark_typed_text() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.open_session(SESSION);
    a.composer().set_text("typed");
    transcribe(&mut a, "  ", 12.0);
    assert_eq!(a.composer_ref().text(), "typed");
    transcribe(&mut a, "first", 12.0);
    transcribe(&mut a, "second", 12.0);
    let notice = nexus_tui::composer::VOICE_TRANSCRIPT_NOTICE;
    assert_eq!(
        a.composer_ref().text(),
        format!("{notice}\ntyped first second")
    );
    a.composer().clear();
    a.composer().insert_str("fresh typed draft");
    assert_eq!(a.composer_ref().text(), "fresh typed draft");
}

#[test]
fn dictation_for_a_question_is_inserted_into_its_details_not_the_composer_draft() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.open_session(SESSION);
    a.composer().set_text("unsent composer draft");
    let event_id = 1000 + a.state.events_applied as i64;
    a.apply_sync(SyncMsg::Event(Event {
        id: event_id,
        cursor: Some(format!("log_c915bfc9b6d826c4:{event_id}")),
        seq: Some(event_id),
        time: event_id as f64,
        kind: "question.asked".into(),
        session_id: Some(SESSION.into()),
        data: serde_json::json!({
            "id": "qst_dictation",
            "session_id": SESSION,
            "call_id": "call_dictation",
            "created": 1.0,
            "questions": [{"id": "details", "question": "Anything else?"}]
        }),
    }));
    assert!(a.ask_current().is_some(), "question is active");
    a.run_command("voice.dictate");
    assert_eq!(a.ui.focus, nexus_tui::ui::Focus::Waiting);
    let generation = a.ui.dictation.generation;
    a.ui.dictation.phase = Phase::Transcribing;
    a.ui.dictation.seconds = 0.1;
    a.ask_confirm();
    assert!(
        a.ui.dictation.send_after,
        "Enter defers until transcription completes"
    );
    assert!(!a
        .effects
        .iter()
        .any(|effect| matches!(effect, Effect::Api(ApiCall::Answer { .. }))));
    a.apply_done(ActionDone {
        call: ApiCall::VoiceTranscribe {
            generation,
            partial: false,
            wav: vec![],
        },
        result: Ok(Done {
            transcript: Some("spoken details".into()),
            ..Done::default()
        }),
    });
    assert_eq!(
        a.ask_current()
            .unwrap()
            .pick()
            .unwrap()
            .input
            .expanded_text(),
        "spoken details"
    );
    assert_eq!(a.composer_ref().expanded_text(), "unsent composer draft");
    assert!(a.effects.iter().any(|effect| matches!(
        effect,
        Effect::Api(ApiCall::Answer { answers, .. })
            if answers.first().is_some_and(|answer| answer["text"] == "spoken details")
    )));
}

#[test]
fn submit_answers_shortcut_waits_for_dictation_then_submits_instead_of_advancing() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.open_session(SESSION);
    let event_id = 1000 + a.state.events_applied as i64;
    a.apply_sync(SyncMsg::Event(Event {
        id: event_id,
        cursor: Some(format!("log_c915bfc9b6d826c4:{event_id}")),
        seq: Some(event_id),
        time: event_id as f64,
        kind: "question.asked".into(),
        session_id: Some(SESSION.into()),
        data: serde_json::json!({
            "id": "qst_submit_dictation",
            "session_id": SESSION,
            "call_id": "call_submit_dictation",
            "created": 1.0,
            "questions": [
                {"id": "first", "question": "First?"},
                {"id": "second", "question": "Second?"}
            ]
        }),
    }));
    typing(&mut a, "first answer");
    press(&mut a, &["enter"]);
    assert_eq!(a.ask_current().unwrap().page, 1);
    a.run_command("voice.dictate");
    let generation = a.ui.dictation.generation;
    a.ui.dictation.phase = Phase::Recording;
    press(&mut a, &["ctrl+enter"]);
    assert_eq!(a.ui.dictation.phase, Phase::Stopping);
    assert!(a.ui.dictation.submit_answers_after);
    assert!(!a
        .effects
        .iter()
        .any(|effect| matches!(effect, Effect::Api(ApiCall::Answer { .. }))));
    a.ui.dictation.phase = Phase::Transcribing;

    a.apply_done(ActionDone {
        call: ApiCall::VoiceTranscribe {
            generation,
            partial: false,
            wav: vec![],
        },
        result: Ok(Done {
            transcript: Some("second spoken answer".into()),
            ..Done::default()
        }),
    });
    assert!(a.ask_current().unwrap().sent);
    assert!(a.effects.iter().any(|effect| matches!(
        effect,
        Effect::Api(ApiCall::Answer { answers, .. })
            if answers.len() == 2
                && answers[0]["text"] == "first answer"
                && answers[1]["text"] == "second spoken answer"
    )));
}

#[test]
fn submit_answers_does_not_submit_when_dictation_recognizes_no_speech() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.open_session(SESSION);
    let event_id = 1000 + a.state.events_applied as i64;
    a.apply_sync(SyncMsg::Event(Event {
        id: event_id,
        cursor: Some(format!("log_c915bfc9b6d826c4:{event_id}")),
        seq: Some(event_id),
        time: event_id as f64,
        kind: "question.asked".into(),
        session_id: Some(SESSION.into()),
        data: serde_json::json!({
            "id": "qst_empty_dictation",
            "session_id": SESSION,
            "call_id": "call_empty_dictation",
            "created": 1.0,
            "questions": [{
                "id": "choice",
                "question": "Choose?",
                "options": [{"id": "yes", "label": "Yes"}]
            }]
        }),
    }));
    a.ask_pick(0);
    a.run_command("voice.dictate");
    let generation = a.ui.dictation.generation;
    a.ui.dictation.phase = Phase::Recording;
    press(&mut a, &["ctrl+enter"]);
    a.ui.dictation.phase = Phase::Transcribing;
    a.apply_done(ActionDone {
        call: ApiCall::VoiceTranscribe {
            generation,
            partial: false,
            wav: vec![],
        },
        result: Ok(Done {
            transcript: Some("  ".into()),
            ..Done::default()
        }),
    });
    assert!(!a.ask_current().unwrap().sent);
    assert!(!a
        .effects
        .iter()
        .any(|effect| matches!(effect, Effect::Api(ApiCall::Answer { .. }))));
}

#[test]
fn short_recording_inserts_plain_text_and_a_later_long_one_adds_the_notice() {
    let scenario: serde_json::Value =
        serde_json::from_str(nexus_interface::scenarios::get("voice-transcript").unwrap()).unwrap();
    let short = &scenario["shortRecording"];
    let seconds = scenario["minSeconds"].as_f64().unwrap();
    let notice = nexus_tui::composer::VOICE_TRANSCRIPT_NOTICE;

    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.open_session(SESSION);
    a.composer()
        .set_text(&format!("{}\n", short["typed"].as_str().unwrap()));
    transcribe(&mut a, short["transcript"].as_str().unwrap(), seconds - 1.0);
    assert_eq!(a.composer_ref().text(), short["message"].as_str().unwrap());
    // A later recording at the threshold prepends the note to the same draft.
    transcribe(&mut a, "later long words", seconds);
    assert_eq!(
        a.composer_ref().text(),
        format!(
            "{notice}\n{} later long words",
            short["message"].as_str().unwrap()
        )
    );
}
