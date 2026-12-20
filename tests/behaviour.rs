//! Focus model, the Esc precedence chain, the palette and command availability.

mod common;
use common::*;
use nexus_tui::actions::{ActionDone, ApiCall, Done};
use nexus_tui::api::Frame;
use nexus_tui::app::{App, Effect, Notify, SettingsItem, WIRED};
use nexus_tui::dictation::{CaptureCommand, Phase};
use nexus_tui::sync::SyncMsg;
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::{Focus, OverlayKind, PaletteKind, Tab, Target, View};

fn app() -> App {
    with_turn(opts(Mode::Dark, Tier::TrueColor), (120, 36))
}

fn begin_learn(a: &mut App, source: &str, scope: &str) -> ApiCall {
    typing(a, &format!("/learn {source}"));
    press(a, &["enter"]);
    assert!(
        matches!(
            a.ui.overlay.as_ref().map(|overlay| &overlay.kind),
            Some(OverlayKind::Palette(_))
        ),
        "composer={:?}, project={:?}, overlay={:?}, effects={:?}, toasts={:?}",
        a.composer_ref().text(),
        a.current_project(),
        a.ui.overlay,
        a.effects,
        a.ui.alerts.toasts
    );
    if scope == "global" {
        press(a, &["down"]);
    }
    press(a, &["enter"]);
    a.effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Api(call @ ApiCall::LearnPreview { .. }) => Some(call.clone()),
            _ => None,
        })
        .expect("scope choice starts a preview")
}

fn apply_preview(a: &mut App, call: ApiCall, preview: serde_json::Value) {
    a.effects.clear();
    a.apply_done(ActionDone {
        call,
        result: Ok(Done {
            learn_preview: Some(preview),
            ..Done::default()
        }),
    });
}

fn global_event(a: &App, id: i64, kind: &str, data: serde_json::Value) -> nexus_tui::api::Event {
    let generation = a.state.model.generation.as_deref().unwrap();
    let value = serde_json::json!({
        "id": id,
        "type": kind,
        "session_id": null,
        "cursor": format!("{generation}:{id}"),
        "time": 1793113317.0,
        "data": data,
    });
    let Frame::Event(event) = Frame::from_value(kind, None, &value).unwrap() else {
        panic!("expected a global event")
    };
    event
}

fn rule(a: &nexus_tui::app::App) -> String {
    a.escape_rule().unwrap()
}

#[test]
fn model_agent_and_effort_pickers_use_core_catalog_data() {
    let mut a = app();
    a.execute("agent.change");
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Sync(nexus_tui::sync::Command::Catalog(_)))));
    a.apply_sync(nexus_tui::sync::SyncMsg::Catalog {
        models: vec![serde_json::json!({
            "ref": "codex/gpt-6.1-terra", "provider": "codex", "id": "gpt-6.1-terra",
            "name": "GPT", "context": 400000, "reasoning": true,
            "efforts": ["low", "medium", "high"]
        })],
        agents: vec![
            serde_json::json!({"name": "build", "source": "builtin", "mode": "all"}),
            serde_json::json!({"name": "scout", "source": "builtin", "mode": "subagent"}),
            serde_json::json!({"name": "custom", "source": "project", "mode": "primary"}),
        ],
        source: "models.dev".into(),
        last_model: "codex/gpt-6.1-terra".into(),
        providers: vec![],
        problems: vec![],
    });
    assert!(
        a.ui.overlay.is_none(),
        "the agent list is inline, not a palette"
    );
    let items = a.inline_list().expect("the inline agent list").rows;
    assert!(items.iter().any(|i| i.label == "build"));
    assert!(items.iter().any(|i| i.label == "custom"));
    assert!(!items.iter().any(|i| i.label == "scout"));
    a.state.model.sessions.get_mut(SESSION).unwrap().parent_id = Some("parent".into());
    let items = a.inline_list().unwrap().rows;
    assert!(items.iter().any(|i| i.label == "build"));
    assert!(items.iter().any(|i| i.label == "scout"));
    assert!(!items.iter().any(|i| i.label == "custom"));
    assert_eq!(a.state.agents.len(), 3, "the shared catalog remains intact");
    a.execute("model.change");
    assert!(a.ui.overlay.is_none());
    let items = a.inline_list().expect("the inline model list").rows;
    // the model's name on the left, its provider on the right, current marker, no detail lines
    let gpt = items
        .iter()
        .find(|i| matches!(&i.choice, PaletteKind::Model { reference, .. } if reference == "codex/gpt-6.1-terra"))
        .unwrap_or_else(|| panic!("models listed: {items:?}"));
    assert_eq!(gpt.label, "GPT");
    assert_eq!(gpt.hint, "codex");
    assert!(!gpt.current, "session model differs from last_model");
    assert!(
        gpt.detail.is_empty(),
        "model tray omits model info: {:?}",
        gpt.detail
    );
    a.state.model.sessions.get_mut(SESSION).unwrap().model = Some("codex/gpt-6.1-terra".into());
    let items = a.inline_list().expect("the inline model list").rows;
    let gpt = items
        .iter()
        .find(|i| matches!(&i.choice, PaletteKind::Model { reference, .. } if reference == "codex/gpt-6.1-terra"))
        .unwrap();
    assert!(gpt.current);
}

#[test]
fn ctrl_t_cycles_effort_instead_of_opening_the_picker() {
    let mut a = app();
    a.effects.clear();
    press(&mut a, &["ctrl+t"]);
    assert!(a.ui.overlay.is_none());
    assert!(
        a.inline_list().is_none(),
        "ctrl+t cycles; it does not open the effort selector"
    );
    assert!(
        a.effects
            .iter()
            .any(|e| matches!(e, Effect::Sync(nexus_tui::sync::Command::Catalog(_)))),
        "cycle_effort ran"
    );
}

#[test]
fn shift_tab_cycles_eligible_agents_from_the_catalog_and_wraps() {
    let mut a = app();
    a.state.agents = vec![
        serde_json::json!({"name": "build", "source": "builtin", "mode": "all"}),
        serde_json::json!({"name": "plan", "source": "builtin", "mode": "primary"}),
        serde_json::json!({"name": "scout", "source": "builtin", "mode": "subagent"}),
        serde_json::json!({"name": "custom", "source": "project", "mode": "primary"}),
    ];
    a.state.model.select(None);
    a.ui.draft.agent = None;
    a.effects.clear();
    let initial_toasts = a.ui.alerts.toasts.len();

    press(&mut a, &["shift+tab"]);
    assert_eq!(
        a.ui.draft.agent.as_deref(),
        Some("plan"),
        "a draft moves from build to plan and skips the subagent"
    );
    press(&mut a, &["shift+tab"]);
    assert_eq!(a.ui.draft.agent.as_deref(), Some("custom"));
    press(&mut a, &["shift+tab"]);
    assert_eq!(
        a.ui.draft.agent.as_deref(),
        Some("build"),
        "the cycle wraps to the first eligible agent"
    );
    assert_eq!(
        a.ui.alerts.toasts.len(),
        initial_toasts,
        "draft selection is shown in the composer without notifications"
    );
}

#[test]
fn shift_tab_with_only_the_current_agent_is_a_noop() {
    let mut a = app();
    a.state.agents = vec![serde_json::json!({"name": "build", "mode": "all"})];
    a.effects.clear();
    press(&mut a, &["shift+tab"]);
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::SwitchCost { .. }))));
}

#[test]
fn shift_tab_switches_a_session_through_the_pickers_cost_check() {
    let mut a = app();
    a.state.agents = vec![
        serde_json::json!({"name": "build", "source": "builtin", "mode": "all"}),
        serde_json::json!({"name": "plan", "source": "builtin", "mode": "primary"}),
        serde_json::json!({"name": "scout", "source": "builtin", "mode": "subagent"}),
    ];
    a.effects.clear();

    press(&mut a, &["shift+tab"]);
    assert!(
        a.effects.iter().any(|e| matches!(
            e,
            Effect::Api(ApiCall::SwitchCost {
                agent: Some(agent),
                model: None,
                ..
            }) if agent == "plan"
        )),
        "the session asks Core for the switch cost first, as the picker does: {:?}",
        a.effects
    );

    // A child chooses from subagents, so the same list walks build -> scout.
    a.state.model.sessions.get_mut(SESSION).unwrap().parent_id = Some("parent".into());
    a.effects.clear();
    press(&mut a, &["shift+tab"]);
    assert!(a.effects.iter().any(|e| matches!(
        e,
        Effect::Api(ApiCall::SwitchCost {
            agent: Some(agent),
            ..
        }) if agent == "scout"
    )));
}

#[test]
fn shift_tab_does_not_reach_behind_the_completion_popup_or_the_agent_picker() {
    let mut a = app();
    a.state.agents = vec![
        serde_json::json!({"name": "build", "source": "builtin", "mode": "all"}),
        serde_json::json!({"name": "plan", "source": "builtin", "mode": "primary"}),
    ];
    typing(&mut a, "/");
    assert!(a.completion_rows().is_some(), "the slash menu is open");
    a.effects.clear();
    press(&mut a, &["shift+tab"]);
    assert!(
        !a.effects
            .iter()
            .any(|e| matches!(e, Effect::Api(ApiCall::SwitchCost { .. }))),
        "the completion list owns Shift+Tab"
    );

    a.composer().clear();
    press(&mut a, &["ctrl+g"]);
    assert!(a.inline_list().is_some(), "the agent list is open");
    a.effects.clear();
    press(&mut a, &["shift+tab"]);
    assert!(
        !a.effects
            .iter()
            .any(|e| matches!(e, Effect::Api(ApiCall::SwitchCost { .. }))),
        "the picker owns the keys while it is open"
    );
    assert!(a.inline_list().is_some(), "Shift+Tab leaves the list open");
}

#[test]
fn learn_checklist_defaults_and_all_selection_keys_drive_install() {
    let mut a = app();
    let call = begin_learn(&mut a, "owner/repo", "project");
    let ApiCall::LearnPreview {
        project,
        source,
        scope,
        ..
    } = call.clone()
    else {
        panic!("expected preview")
    };
    apply_preview(
        &mut a,
        call,
        serde_json::json!({
            "fetch_id": "fetch-1",
            "requested": ["alpha", "beta"],
            "problems": [],
            "found": [
                {"name": "alpha", "description": "A new skill", "installed": false},
                {"name": "beta", "description": "An existing skill", "installed": true}
            ]
        }),
    );
    let Some(OverlayKind::LearnChecklist(checklist)) =
        a.ui.overlay.as_ref().map(|overlay| &overlay.kind)
    else {
        panic!("expected checklist")
    };
    assert_eq!(checklist.selected, [true, false], "new skills start ticked");
    assert_eq!(checklist.project, project);
    assert_eq!(checklist.source, source);
    assert_eq!(checklist.scope, scope);

    press(&mut a, &["down", "up"]);
    assert_eq!(
        match a.ui.overlay.as_ref().map(|overlay| &overlay.kind) {
            Some(OverlayKind::LearnChecklist(checklist)) => checklist.cursor,
            _ => usize::MAX,
        },
        0
    );
    press(&mut a, &["a"]);
    assert_eq!(checklist_selected(&a), [true, true]);
    press(&mut a, &["n"]);
    assert_eq!(checklist_selected(&a), [false, false]);
    press(&mut a, &["i"]);
    assert_eq!(checklist_selected(&a), [true, true]);
    press(&mut a, &["n", "enter"]);
    assert!(matches!(
        a.ui.alerts.toasts.last().map(|toast| toast.text.as_str()),
        Some("Choose at least one skill")
    ));
    assert!(
        a.effects.is_empty(),
        "nothing installs while none are ticked"
    );

    press(&mut a, &["down", "space", "enter"]);
    let call = a.effects.iter().find_map(|effect| match effect {
        Effect::Api(call @ ApiCall::LearnInstall { .. }) => Some(call),
        _ => None,
    });
    assert!(matches!(
        call,
        Some(ApiCall::LearnInstall {
            skills,
            overwrite: true,
            replacing,
            fetch_id,
            scope,
            ..
        }) if skills == &["beta"] && replacing == &["beta"] && fetch_id == "fetch-1" && scope == "project"
    ));
    assert!(a.ui.overlay.is_none());
}

fn checklist_selected(a: &App) -> Vec<bool> {
    match a.ui.overlay.as_ref().map(|overlay| &overlay.kind) {
        Some(OverlayKind::LearnChecklist(checklist)) => checklist.selected.clone(),
        other => panic!("expected checklist, got {other:?}"),
    }
}

#[test]
fn learn_installs_a_requested_unambiguous_set_without_opening_a_checklist() {
    let mut a = app();
    let call = begin_learn(&mut a, "owner/repo", "global");
    let preview = serde_json::json!({
        "fetch_id": "fetch-direct",
        "requested": ["one"],
        "problems": [],
        "found": [
            {"name": "one", "description": "Requested", "installed": false},
            {"name": "extra", "description": "Additional", "installed": true}
        ]
    });
    apply_preview(&mut a, call, preview);
    assert!(
        a.ui.overlay.is_none(),
        "unambiguous new skills install directly"
    );
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Api(ApiCall::LearnInstall {
            skills,
            overwrite: false,
            scope,
            fetch_id,
            ..
        })) if skills == &["one"] && scope == "global" && fetch_id == "fetch-direct"
    ));
}

#[test]
fn escape_cancels_the_learn_checklist_without_installing() {
    let mut a = app();
    let call = begin_learn(&mut a, "owner/repo", "project");
    apply_preview(
        &mut a,
        call,
        serde_json::json!({
            "fetch_id": "fetch-cancel",
            "requested": [],
            "found": [{"name": "one", "description": "One", "installed": false}]
        }),
    );
    assert!(matches!(
        a.ui.overlay.as_ref().map(|overlay| &overlay.kind),
        Some(OverlayKind::LearnChecklist(_))
    ));
    press(&mut a, &["esc"]);
    assert!(a.ui.overlay.is_none());
    assert!(a.effects.is_empty());
}

#[test]
fn started_header_is_fixed_and_slash_skills_switches_the_session() {
    let mut a = app();
    a.state.model.selected.as_mut().unwrap().starting = Some(serde_json::json!({
        "tools": ["read", "bash"],
        "tool_definitions": {},
        "instruction_file": {"status": "missing"}
    }));
    let session = a.state.model.sessions.get_mut(SESSION).unwrap();
    session.extra.insert(
        "disabled_tools".into(),
        serde_json::json!(["bash", "custom"]),
    );
    session.extra.insert(
        "skills".into(),
        serde_json::json!([
            {"name": "planner", "description": "Plan work", "scope": "project", "state": "on", "locked": false},
            {"name": "locked", "description": "Later", "scope": "global", "state": "off", "locked": true}
        ]),
    );
    session.extra.insert(
        "mcp".into(),
        serde_json::json!([
            {"server": "docs", "tools": 4, "state": "on", "locked": false, "error": null},
            {"server": "offline", "tools": 2, "state": "unavailable", "locked": true, "error": "timeout"}
        ]),
    );
    a.effects.clear();
    draw(&mut a, 120, 36);
    a.ui.focus = Focus::Timeline;
    a.ui.timeline_sel =
        a.ui.timeline_blocks
            .iter()
            .position(|block| block.kind == nexus_tui::timeline::BlockKind::Context);
    let items = a.context_items();
    let planner = items
        .iter()
        .position(|item| item.key == "skill:planner")
        .unwrap();
    a.ui.context_cursor = planner;
    // Plan 48: the header of a started session switches nothing, by key or by click.
    press(&mut a, &["enter"]);
    a.click(Target::ContextToggle(planner));
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::SetDisabledTools { .. }))));
    // `/skills` is the way: its dialog switches the session.
    a.execute("skills.configure");
    assert!(matches!(
        a.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::ContextEntries { title, .. }) if title == "Skills"
    ));
    a.click(Target::ContextToggle(planner));
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Api(ApiCall::SetDisabledTools {
            session,
            disabled_tools,
            ..
        })) if session == SESSION && disabled_tools == &["bash", "custom", "skill:planner"]
    ));

    a.effects.clear();
    let locked = a
        .context_items()
        .iter()
        .position(|item| item.key == "skill:locked")
        .unwrap();
    a.click(Target::ContextToggle(locked));
    assert!(a.effects.is_empty());
    assert!(a
        .ui
        .alerts
        .toasts
        .last()
        .unwrap()
        .text
        .contains("new session"));
    let items = a.context_items();
    assert!(items.iter().any(|item| item.key == "mcp:offline"
        && item.label.contains("2 tools")
        && item.label.contains("timeout")));
}

#[test]
fn tools_header_lists_tools_and_the_draft_modal_switches_each_tool() {
    let scenario: serde_json::Value =
        serde_json::from_str(nexus_interface::scenarios::get("tools-modal").unwrap()).unwrap();
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let request = a.draft_request().unwrap();
    a.state.apply(nexus_tui::sync::SyncMsg::DraftContext {
        request,
        data: Ok(scenario.clone()),
    });
    let screen = draw(&mut a, 120, 36).1.join("\n");
    assert!(screen.contains(scenario["heading"].as_str().unwrap()));
    for name in scenario["tools"].as_array().unwrap() {
        assert!(screen.contains(name.as_str().unwrap()));
    }
    a.click(Target::ContextSection("Tools".into()));
    let screen = draw(&mut a, 120, 36).1.join("\n");
    for name in scenario["tools"].as_array().unwrap() {
        assert!(screen.contains(name.as_str().unwrap()));
    }
    press(&mut a, &["down", "space"]);
    assert_eq!(
        a.ui.draft.fields()["disabled_tools"],
        serde_json::json!([scenario["toggle"]])
    );
    press(&mut a, &["space"]);
    assert!(a.ui.draft.disabled_tools.is_empty());
}

#[test]
fn draft_tools_keep_definition_order_when_one_is_switched_off() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.ui.draft.disabled_tools.push("bash".into());
    let request = a.draft_request().unwrap();
    a.state.apply(SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({
            "tools": ["read", "write"],
            "snapshot": {"tool_order": ["read", "bash", "write"]},
            "skills": [
                {"name": "alpha", "description": "A", "scope": "project", "state": "on", "locked": false},
                {"name": "beta", "description": "B", "scope": "project", "state": "on", "locked": false}
            ],
            "mcp": []
        })),
    });
    let tools: Vec<(String, bool)> = a
        .context_items_for("Tools")
        .iter()
        .map(|item| (item.key.clone(), item.on))
        .collect();
    assert_eq!(
        tools,
        [
            ("read".to_owned(), true),
            ("bash".to_owned(), false),
            ("write".to_owned(), true)
        ],
        "a switched-off tool keeps its definition place"
    );
    // Switching it back on replans from the old answer until Core replies, and
    // the row stays where it was. Tools switch in the Tools modal, not the
    // draft header itself.
    a.click(Target::ContextSection("Tools".into()));
    a.click(Target::ContextToggle(1));
    assert!(a.ui.draft.disabled_tools.is_empty());
    press(&mut a, &["esc"]);
    let items = a.context_items_for("Tools");
    let keys: Vec<&str> = items.iter().map(|item| item.key.as_str()).collect();
    assert_eq!(keys, ["read", "bash", "write"]);
    assert!(items.iter().all(|item| item.on), "bash is back on");

    let skills: Vec<String> = a
        .context_items_for("Skills")
        .iter()
        .map(|item| item.key.clone())
        .collect();
    assert_eq!(skills, ["skill:alpha", "skill:beta"]);
    a.click(Target::ContextToggle(3));
    let skills: Vec<(String, bool)> = a
        .context_items_for("Skills")
        .iter()
        .map(|item| (item.key.clone(), item.on))
        .collect();
    assert_eq!(
        skills,
        [
            ("skill:alpha".to_owned(), false),
            ("skill:beta".to_owned(), true)
        ],
        "skills keep their order when one is switched off"
    );
}

#[test]
fn draft_header_cells_switch_anywhere_and_headings_hover_and_open_their_list() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let request = a.draft_request().unwrap();
    a.state.apply(SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({
            "tools": ["read", "bash"],
            "snapshot": {"tool_order": ["read", "bash"]},
            "skills": [{"name": "alpha", "description": "A", "scope": "project", "state": "on", "locked": false}],
            "mcp": []
        })),
    });
    let (_, lines) = draw(&mut a, 120, 36);
    let heading = lines
        .iter()
        .position(|line| line.contains("Tools ["))
        .expect("tools heading");
    let heading_x =
        nexus_tui::text::width(&lines[heading][..lines[heading].find("Tools").unwrap()]) as u16;
    assert!(
        !lines[heading].contains('\u{203a}'),
        "the chevron is hover-only: {}",
        lines[heading]
    );
    mouse_to(&mut a, heading_x, heading as u16);
    let (_, lines) = draw(&mut a, 120, 36);
    assert!(
        lines[heading].contains('\u{203a}'),
        "hover shows the heading chevron: {}",
        lines[heading]
    );

    // A click anywhere on a draft cell (its name, not only the marker) switches it.
    let items = a.context_items_for("Tools");
    let read = items.iter().find(|item| item.key == "read").unwrap().index;
    let cell = a
        .hits
        .rect_of(&Target::ContextToggle(read))
        .expect("the whole draft cell is a switch");
    assert!(
        a.hits.rect_of(&Target::ContextInfo(read)).is_none(),
        "the name no longer opens an info modal"
    );
    click(&mut a, cell.x + cell.width - 2, cell.y);
    assert_eq!(a.ui.draft.disabled_tools, ["read"]);

    // The heading opens the Tools list, not a text document.
    click(&mut a, heading_x, heading as u16);
    assert!(matches!(
        a.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::ContextEntries { title, .. }) if title == "Tools"
    ));
    press(&mut a, &["esc"]);
    assert!(a.ui.overlay.is_none());
}

#[test]
fn context_list_rows_show_scope_state_and_tool_counts() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let request = a.draft_request().unwrap();
    a.state.apply(SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({
            "tools": [],
            "snapshot": {"tool_order": []},
            "skills": [{"name": "alpha", "description": "A", "scope": "project", "state": "on", "locked": false}],
            "mcp": [{"server": "docs", "description": "Docs server", "state": "on", "tools": 4, "locked": false, "scope": "global"}]
        })),
    });
    for (heading, needle) in [
        ("Skills [", "project \u{b7} on"),
        ("MCP [", "4 tools \u{b7} on"),
    ] {
        let (_, rows) = draw(&mut a, 120, 36);
        let y = rows
            .iter()
            .position(|row| row.contains(heading))
            .expect(heading);
        let x = rows[y].find(heading).expect("heading") as u16;
        click(&mut a, x, y as u16);
        assert!(matches!(
            a.ui.overlay.as_ref().map(|o| &o.kind),
            Some(OverlayKind::ContextEntries { .. })
        ));
        let text = draw(&mut a, 120, 36).1.join("\n");
        assert!(text.contains(needle), "missing {needle:?}:\n{text}");
        press(&mut a, &["esc"]);
    }
}

#[test]
fn context_list_modal_selects_rows_and_shows_their_details_beside_them() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let request = a.draft_request().unwrap();
    a.state.apply(SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({
            "tools": ["read", "bash"],
            "snapshot": {"tool_order": ["read", "bash"]},
            "tool_info": {
                "read": {"description": "Read a file.", "parameters": {"type": "object", "title": "read-schema"}},
                "bash": {"description": "Run a command.", "parameters": {"type": "object", "title": "bash-schema"}}
            },
            "skills": [],
            "mcp": []
        })),
    });
    let (_, rows) = draw(&mut a, 120, 36);
    let y = rows
        .iter()
        .position(|row| row.contains("Tools ["))
        .expect("tools heading");
    let x = rows[y].find("Tools [").unwrap() as u16;
    click(&mut a, x, y as u16);
    assert!(matches!(
        a.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::ContextEntries { cursor: 0, .. })
    ));

    let text = draw(&mut a, 120, 36).1.join("\n");
    assert!(text.contains("Tools [2]"), "{text}");
    assert!(
        text.contains("read-schema") && !text.contains("bash-schema"),
        "the selected tool's schema is in the detail pane: {text}"
    );
    assert!(text.contains("space toggle"), "{text}");
    assert!(text.contains("2 entries"), "{text}");

    // The arrows move the selection and the detail pane follows it.
    press(&mut a, &["down"]);
    assert!(matches!(
        a.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::ContextEntries { cursor: 1, .. })
    ));
    let text = draw(&mut a, 120, 36).1.join("\n");
    assert!(
        text.contains("bash-schema") && !text.contains("read-schema"),
        "{text}"
    );

    // A click on a row selects it; Space switches the selected tool.
    let row = a
        .hits
        .rect_of(&Target::ContextEntry(0))
        .expect("the read row");
    click(&mut a, row.x + 6, row.y);
    assert!(matches!(
        a.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::ContextEntries { cursor: 0, .. })
    ));
    press(&mut a, &["space"]);
    assert_eq!(a.ui.draft.disabled_tools, ["read"]);
}

#[test]
fn narrow_context_list_pages_to_the_detail_and_back() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (60, 40));
    let request = a.draft_request().unwrap();
    a.state.apply(SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({
            "tools": ["read"],
            "snapshot": {"tool_order": ["read"]},
            "tool_info": {"read": {"description": "Read a file.", "parameters": {"type": "object", "title": "read-schema"}}},
            "skills": [],
            "mcp": []
        })),
    });
    let (_, rows) = draw(&mut a, 60, 40);
    let y = rows
        .iter()
        .position(|row| row.contains("Tools ["))
        .expect("tools heading");
    let x = rows[y].find("Tools [").unwrap() as u16;
    click(&mut a, x, y as u16);
    assert!(matches!(
        a.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::ContextEntries {
            cursor: 0,
            open: None,
            ..
        })
    ));
    let text = draw(&mut a, 60, 40).1.join("\n");
    assert!(text.contains("enter details"), "{text}");
    assert!(
        !text.contains("read-schema"),
        "the list is one column: {text}"
    );
    press(&mut a, &["enter"]);
    assert!(matches!(
        a.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::ContextEntries { open: Some(0), .. })
    ));
    let text = draw(&mut a, 60, 40).1.join("\n");
    assert!(text.contains("read-schema"), "{text}");
    assert!(text.contains("esc back"), "{text}");
    press(&mut a, &["esc"]);
    assert!(matches!(
        a.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::ContextEntries { open: None, .. })
    ));
    press(&mut a, &["esc"]);
    assert!(a.ui.overlay.is_none());
}

#[test]
fn started_tools_keep_definition_order_when_one_is_switched_off() {
    let mut a = app();
    a.state.model.selected.as_mut().unwrap().starting = Some(serde_json::json!({
        "tool_order": ["read", "bash", "write"],
        "tools": ["read", "write"],
        "tool_definitions": {},
        "instruction_file": {"status": "missing"}
    }));
    let session = a.state.model.sessions.get_mut(SESSION).unwrap();
    session
        .extra
        .insert("disabled_tools".into(), serde_json::json!(["bash"]));
    a.effects.clear();
    let header: Vec<(String, bool)> = a
        .context_header_tools()
        .iter()
        .map(|item| (item.key.clone(), item.on))
        .collect();
    assert_eq!(
        header,
        [
            ("read".to_owned(), true),
            ("bash".to_owned(), false),
            ("write".to_owned(), true)
        ],
        "the started header keeps a switched-off tool in its definition place"
    );
    // `/tools` switches a started session; the middle row is still bash.
    a.execute("tools.configure");
    assert!(matches!(
        a.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::ContextEntries { title, .. }) if title == "Tools"
    ));
    let footer = draw(&mut a, 120, 36).1.join("\n");
    assert!(
        footer.contains("space toggle"),
        "the /tools route stays live in a started session: {footer}"
    );
    let items = a.context_items_for("Tools");
    let keys: Vec<&str> = items.iter().map(|item| item.key.as_str()).collect();
    assert_eq!(keys, ["read", "bash", "write"]);
    a.click(Target::ContextToggle(1));
    assert!(
        matches!(
            a.effects.last(),
            Some(Effect::Api(ApiCall::SetDisabledTools {
                disabled_tools,
                ..
            })) if disabled_tools.is_empty()
        ),
        "the middle row switches bash, not another tool"
    );
    let items = a.context_items_for("Tools");
    let keys: Vec<&str> = items.iter().map(|item| item.key.as_str()).collect();
    assert_eq!(keys, ["read", "bash", "write"], "the list does not reorder");
}

#[test]
fn draft_context_switches_are_sent_with_new_session_fields() {
    let mut a = nexus_tui::app::App::new(
        nexus_tui::state::AppState::new(),
        nexus_tui::theme::Theme::new(opts(Mode::Dark, Tier::TrueColor)),
        (120, 36),
    );
    a.state.apply(nexus_tui::sync::SyncMsg::Connection(
        nexus_tui::state::ConnectionState::Live,
    ));
    a.state.apply(nexus_tui::sync::SyncMsg::Snapshot {
        snapshot: Box::new(common::snapshot()),
        cause: nexus_tui::sync::ResyncCause::Initial,
    });
    // Core's plan for the draft is the only source of the lists.
    assert!(a.context_items().is_empty());
    let request = a.draft_request().unwrap();
    a.state.apply(nexus_tui::sync::SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({
            "tools": ["read", "skill"],
            "skills": [{"name": "writer", "description": "Write clearly", "scope": "project", "state": "on", "locked": false}],
            "mcp": [{"server": "enabled", "state": "on", "tools": 12, "locked": false, "error": null}]
        })),
    });
    let items = a.context_items();
    assert!(items.iter().any(|item| item.key == "skill"));
    assert!(items
        .iter()
        .any(|item| item.key == "mcp:enabled" && item.label.contains("12 tools")));
    let index = items
        .iter()
        .position(|item| item.key == "skill:writer")
        .unwrap();
    a.click(Target::ContextToggle(index));
    assert_eq!(
        a.ui.draft.fields()["disabled_tools"],
        serde_json::json!(["skill:writer"])
    );
}

#[test]
fn draft_worktree_switch_follows_the_inventory_and_goes_in_the_create_fields() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let request = a.draft_request().unwrap();
    a.state.apply(nexus_tui::sync::SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({
            "tools": ["read"], "skills": [], "mcp": [],
            "parts": {"worktree": 190, "skills": 900},
            "worktree": {"available": true, "on": false, "branch": "main", "head": "abc1234", "dirty": true, "changes": 2, "notice": "[Nexus notice: start in a worktree] ask first"}
        })),
    });
    assert!(a.draft_worktree_offer().is_some());
    let worktree = a.context_items().len();
    a.click(Target::ContextToggle(worktree));
    assert!(a.ui.draft.worktree);
    assert_eq!(a.ui.draft.fields()["worktree"], serde_json::json!(true));
    let (buffer, screen) = draw(&mut a, 120, 36);
    if let Ok(path) = std::env::var("CONTEXT_HEADER_SHOT") {
        let (fg, bg) = nexus_tui::svg::page_colors(false);
        std::fs::write(path, nexus_tui::svg::to_svg(&buffer, fg, bg)).unwrap();
    }
    let screen = screen.join("\n");
    assert!(
        screen.contains("Worktree \u{25cf} ~190  \u{203a}"),
        "{screen}"
    );
    assert!(screen.find("Worktree").unwrap() < screen.find("total  ").unwrap());
    let rows: Vec<_> = screen.lines().collect();
    let worktree_row = rows.iter().find(|row| row.contains("Worktree")).unwrap();
    let system_row = rows
        .iter()
        .find(|row| row.contains("System prompt"))
        .unwrap();
    assert_eq!(
        nexus_tui::text::width(&worktree_row[..worktree_row.find("Worktree").unwrap()]),
        nexus_tui::text::width(&system_row[..system_row.find("System prompt").unwrap()]),
    );
    assert!(!screen.contains("uncommitted changes stay"));
    a.click(Target::ContextToggle(worktree));
    assert!(a.ui.draft.fields().get("worktree").is_none());
}

#[test]
fn the_header_is_fixed_from_the_first_send() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let request = a.draft_request().unwrap();
    a.state.apply(nexus_tui::sync::SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({
            "tools": ["read"], "skills": [], "mcp": [],
            "worktree": {"available": true, "on": false, "branch": "main", "head": "abc1234", "dirty": false, "changes": 0}
        })),
    });
    let worktree = a.context_items().len();
    a.click(Target::ContextToggle(worktree));
    assert!(a.ui.draft.worktree);
    draw(&mut a, 120, 36);
    assert!(a.hits.rect_of(&Target::ContextToggle(worktree)).is_some());
    // `You · Sending…`: the draft's choices stay, but nothing in the header switches them.
    let project = a.current_project().unwrap();
    a.ui.first_prompts.insert(
        project,
        nexus_tui::app::PendingFirstPrompt {
            text: "go".into(),
            images: Vec::new(),
            visible: true,
            session: None,
            history_loaded: false,
            choices: a.ui.draft.clone(),
        },
    );
    assert!(a.context_fixed());
    let screen = draw(&mut a, 120, 36).1.join("\n");
    assert!(screen.contains("new worktree requested"), "{screen}");
    assert!(!screen.contains("ask the agent to start in a new worktree"));
    assert!(a.hits.rect_of(&Target::ContextToggle(worktree)).is_none());
    a.click(Target::ContextToggle(worktree));
    assert!(a.ui.draft.worktree, "a fixed header does not switch");
    // A failed create gives the draft back: the header switches again.
    a.ui.first_prompts.clear();
    assert!(!a.context_fixed());
    draw(&mut a, 120, 36);
    assert!(a.hits.rect_of(&Target::ContextToggle(worktree)).is_some());
}

#[test]
fn draft_worktree_row_is_hidden_outside_git() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let request = a.draft_request().unwrap();
    a.state.apply(nexus_tui::sync::SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({"tools": ["read"], "skills": [], "mcp": [], "worktree": {"available": false, "on": false}})),
    });
    assert!(a.draft_worktree_offer().is_none());
    let screen = draw(&mut a, 120, 36).1.join("\n");
    assert!(!screen.contains("Worktree"));
    let worktree = a.context_items().len();
    a.click(Target::ContextToggle(worktree));
    assert!(!a.ui.draft.worktree);
}

#[test]
fn fixed_header_shows_the_worktree_request_state() {
    let mut a = app();
    a.state.model.selected.as_mut().unwrap().starting = Some(serde_json::json!({
        "tools": ["read"], "tool_definitions": {}, "instruction_file": {"status": "missing"}
    }));
    let session = a.state.model.sessions.get_mut(SESSION).unwrap();
    session.extra.insert(
        "worktree_request".into(),
        serde_json::json!({"state": "not_entered", "branch": "main"}),
    );
    let screen = draw(&mut a, 120, 36).1.join("\n");
    assert!(screen.contains("new worktree requested · not entered"));
    let session = a.state.model.sessions.get_mut(SESSION).unwrap();
    session.extra.insert(
        "worktree_request".into(),
        serde_json::json!({"state": "entered", "entered_branch": "fix-cue"}),
    );
    a.timeline_revision.set(a.timeline_revision.get() + 1);
    let screen = draw(&mut a, 120, 36).1.join("\n");
    assert!(screen.contains("fix-cue · worktree entered"));
}

#[test]
fn new_session_mcp_inventory_prefers_the_project_row_over_a_disabled_global_default() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let project = a.current_project().unwrap();
    let request = a.draft_request().unwrap();
    a.state.apply(nexus_tui::sync::SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({
            "tools": [],
            "skills": [],
            "mcp": [{"server": "browser-use", "state": "on", "tools": 4, "locked": false, "scope": "project"}]
        })),
    });
    a.apply_sync(SyncMsg::SkillMcp {
        project: project.clone(),
        skills: Ok(serde_json::json!({"skills": []})),
        mcp: Ok(serde_json::json!({"servers": [
            {"server": "docs", "state": "connected", "tools": 2, "enabled": true},
            {"server": "browser-use", "state": "disabled", "tools": 0, "enabled": false}
        ]})),
        project_mcp: Ok(serde_json::json!({
            "project_id": project.clone(),
            "file": "/repo/.mcp.json",
            "exists": true,
            "revision": "rev",
            "error": null,
            "warnings": [],
            "servers": [
                {
                    "server": "browser-use", "state": "idle", "error": null,
                    "tools": 0, "enabled": true, "source": "project", "project_id": project.clone(),
                    "file": "/repo/.mcp.json", "transport": "stdio", "command": "npx",
                    "arg_count": 2, "cwd": "/repo", "env_names": ["TOKEN"]
                },
                {
                    "server": "switched-off", "state": "disabled", "error": null,
                    "tools": 0, "enabled": false, "source": "project", "project_id": project.clone(),
                    "file": "/repo/.mcp.json", "transport": "stdio", "command": "fake-server",
                    "arg_count": 1, "cwd": "/repo", "env_names": []
                },
                {
                    "server": "broken", "state": "invalid",
                    "error": "unknown key 'timeout'", "tools": 0, "enabled": false,
                    "source": "project", "project_id": project.clone(), "file": "/repo/.mcp.json"
                },
                {
                    "server": "other-project", "state": "idle", "error": null,
                    "tools": 0, "enabled": true, "source": "project", "project_id": "prj_other",
                    "file": "/other/.mcp.json"
                }
            ]
        })),
    });

    let inventory = a.ui.inventories.get(&project).unwrap();
    assert!(inventory.mcp.iter().any(|row| row["server"] == "docs"));
    let browser_rows: Vec<_> = inventory
        .mcp
        .iter()
        .filter(|row| row["server"] == "browser-use")
        .collect();
    assert_eq!(browser_rows.len(), 1, "one row per server name");
    assert_eq!(browser_rows[0]["state"], "idle", "the project row wins");
    assert_eq!(browser_rows[0]["source"], "project");

    // The exact screenshot case: Core's draft plan has the project entry on,
    // while the global list also has a disabled browser-use default.
    let items = a.context_items();
    let browser = items
        .iter()
        .find(|item| item.key == "mcp:browser-use")
        .unwrap();
    assert!(browser.on, "the project entry is in the model context");
    assert!(!browser.locked, "a draft switch must stay switchable");
    assert!(browser.label.contains("4 tools"), "{}", browser.label);
    assert!(!browser.label.contains("disabled"), "{}", browser.label);
    let disabled = items
        .iter()
        .find(|item| item.key == "mcp:switched-off")
        .unwrap();
    assert!(!disabled.on && disabled.locked);
    assert!(
        disabled.label.contains("disabled in project MCP"),
        "{}",
        disabled.label
    );
    let broken = items.iter().find(|item| item.key == "mcp:broken").unwrap();
    assert!(!broken.on && broken.locked);
    assert!(broken.label.contains("invalid"), "{}", broken.label);
    assert!(
        broken.label.contains("unknown key 'timeout'"),
        "{}",
        broken.label
    );
    assert!(
        !items.iter().any(|item| item.key == "mcp:other-project"),
        "a row for another project must not leak into this preview"
    );
}

#[test]
fn new_session_mcp_preview_keeps_the_model_plan_and_explains_project_rows() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let project = a.current_project().unwrap();
    let request = a.draft_request().unwrap();
    a.state.apply(nexus_tui::sync::SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({
            "tools": [],
            "skills": [],
            "mcp": [
                {"server": "ready", "state": "on", "tools": 3, "locked": false, "scope": "global"},
                {"server": "project-on", "state": "on", "tools": 2, "locked": false, "scope": "project"},
                {
                    "server": "waiting", "state": "unavailable", "tools": null,
                    "locked": true, "error": "connect failed", "scope": "project"
                },
                {"server": "toggled", "state": "off", "tools": null, "locked": false, "scope": "project"}
            ]
        })),
    });
    a.apply_sync(SyncMsg::SkillMcp {
        project: project.clone(),
        skills: Ok(serde_json::json!({"skills": []})),
        mcp: Ok(serde_json::json!({"servers": [
            {"server": "ready", "state": "idle", "tools": 0, "enabled": true}
        ]})),
        project_mcp: Ok(serde_json::json!({
            "project_id": project.clone(),
            "file": "/repo/.mcp.json",
            "exists": true,
            "revision": "rev",
            "error": null,
            "warnings": ["ignored unknown top-level keys: description"],
            "duplicates": [{"server": "project-on", "used": ".mcp.json", "ignored": ".agents/mcp.json"}],
            "servers": [
                {
                    "server": "project-on", "state": "idle", "error": null,
                    "tools": 0, "enabled": true, "source": "project", "project_id": project.clone(),
                    "file": "/repo/.mcp.json", "transport": "stdio", "command": "runner",
                    "arg_count": 2, "cwd": "/repo", "env_names": ["TOKEN"],
                    "include": ["read"], "exclude": ["delete"],
                    "connect_timeout": 20, "call_timeout": 60,
                    "warnings": [
                        "ignored unknown top-level keys: description",
                        "server 'project-on' is defined in both .mcp.json and .agents/mcp.json; .mcp.json is used"
                    ]
                },
                {
                    "server": "toggled", "state": "idle", "error": null,
                    "tools": 0, "enabled": true, "source": "project", "project_id": project.clone(),
                    "file": "/repo/.mcp.json"
                },
                {
                    "server": "broken", "state": "invalid",
                    "error": "unknown key 'timeout'", "tools": 0, "enabled": false,
                    "source": "project", "project_id": project.clone(),
                    "file": "/repo/.mcp.json"
                },
                {
                    "server": "switched-off", "state": "disabled", "error": null,
                    "tools": 0, "enabled": false, "source": "project", "project_id": project.clone(),
                    "file": "/repo/.mcp.json", "transport": "stdio", "command": "fake-server",
                    "arg_count": 1, "cwd": "/repo", "env_names": []
                },
                {
                    "server": "(file)", "state": "invalid",
                    "error": ".mcp.json is not valid JSON: trailing comma", "tools": 0,
                    "enabled": false, "source": "project", "project_id": project.clone(),
                    "file": "/repo/.mcp.json"
                }
            ]
        })),
    });

    let items = a.context_items();
    let ready = items.iter().find(|item| item.key == "mcp:ready").unwrap();
    assert!(ready.on && !ready.locked);
    assert!(ready.label.contains("3 tools"), "{}", ready.label);
    let project_on = items
        .iter()
        .find(|item| item.key == "mcp:project-on")
        .unwrap();
    assert!(project_on.on && !project_on.locked);
    assert!(project_on.label.contains("2 tools"), "{}", project_on.label);
    let waiting = items.iter().find(|item| item.key == "mcp:waiting").unwrap();
    assert!(!waiting.on && waiting.locked);
    assert!(waiting.label.contains("unavailable"), "{}", waiting.label);
    assert!(
        waiting.label.contains("connect failed"),
        "{}",
        waiting.label
    );
    let toggled = items.iter().find(|item| item.key == "mcp:toggled").unwrap();
    assert!(
        !toggled.on && !toggled.locked,
        "a draft switch stays switchable"
    );
    for (key, state) in [
        ("mcp:broken", "invalid"),
        ("mcp:switched-off", "disabled in project MCP"),
        ("mcp:(file)", "invalid"),
    ] {
        let item = items.iter().find(|item| item.key == key).unwrap();
        assert!(!item.on && item.locked, "{key} must be off and locked");
        assert!(item.label.contains(state), "{key}: {}", item.label);
        assert!(!item.label.contains("new session"), "{key}: {}", item.label);
    }
    assert_eq!(
        items
            .iter()
            .filter(|item| item.key.starts_with("mcp:") && item.on)
            .count(),
        2,
        "only the servers in Core's draft plan count as model context"
    );

    let info = items
        .iter()
        .position(|item| item.key == "mcp:broken")
        .and_then(|index| a.context_item_info(index))
        .unwrap();
    assert!(info.0.contains("broken"));
    assert!(info.1.contains("invalid"), "{}", info.1);
    assert!(info.1.contains("unknown key 'timeout'"), "{}", info.1);
    assert!(info.1.contains("/repo/.mcp.json"), "{}", info.1);
    assert!(info.1.contains("Action: fix or rename"), "{}", info.1);
    assert!(!info.1.contains("approval"), "{}", info.1);
    assert!(!info.1.contains("Fingerprint"), "{}", info.1);

    let info = items
        .iter()
        .position(|item| item.key == "mcp:switched-off")
        .and_then(|index| a.context_item_info(index))
        .unwrap();
    assert!(info.1.contains("State: disabled"), "{}", info.1);
    assert!(info.1.contains("never started"), "{}", info.1);
    assert!(info.1.contains("\"enabled\": true"), "{}", info.1);
    assert!(info.1.contains("/repo/.mcp.json"), "{}", info.1);
    assert!(info.1.contains("Command: fake-server"), "{}", info.1);
    assert!(info.1.contains("Arguments: 1"), "{}", info.1);
    assert!(!info.1.contains("approval"), "{}", info.1);
    assert!(!info.1.contains("new session to use it"), "{}", info.1);

    let info = items
        .iter()
        .position(|item| item.key == "mcp:project-on")
        .and_then(|index| a.context_item_info(index))
        .unwrap();
    assert!(
        info.1
            .contains("State: on (in the model context of the next session)"),
        "{}",
        info.1
    );
    assert!(info.1.contains("Command: runner"), "{}", info.1);
    assert!(info.1.contains("Arguments: 2"), "{}", info.1);
    assert!(info.1.contains("Working directory: /repo"), "{}", info.1);
    assert!(info.1.contains("Environment: TOKEN"), "{}", info.1);
    assert!(info.1.contains("Include tools: read"), "{}", info.1);
    assert!(info.1.contains("Exclude tools: delete"), "{}", info.1);
    assert!(
        info.1
            .contains("Warnings: ignored unknown top-level keys: description"),
        "{}",
        info.1
    );
    assert!(
        info.1
            .contains("server 'project-on' is defined in both .mcp.json and .agents/mcp.json"),
        "{}",
        info.1
    );
    assert!(
        info.1.contains("Timeouts: connect 20s, call 60s"),
        "{}",
        info.1
    );
    assert!(info.1.contains("Startup:"), "{}", info.1);
    assert!(!info.1.contains("approval"), "{}", info.1);
    assert!(!info.1.contains("Fingerprint"), "{}", info.1);

    let info = items
        .iter()
        .position(|item| item.key == "mcp:(file)")
        .and_then(|index| a.context_item_info(index))
        .unwrap();
    assert!(info.0.contains("(file)"));
    assert!(info.1.contains("invalid"), "{}", info.1);
    assert!(info.1.contains("not valid JSON"), "{}", info.1);
    assert!(info.1.contains("Action: fix /repo/.mcp.json"), "{}", info.1);
    assert!(!info.1.contains("approval"), "{}", info.1);
}

#[test]
fn an_explicit_project_state_is_never_shown_on_even_when_a_draft_row_says_on() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    let project = a.current_project().unwrap();
    let request = a.draft_request().unwrap();
    a.state.apply(nexus_tui::sync::SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({
            "tools": [],
            "skills": [],
            "mcp": [{"server": "shared-name", "state": "on", "tools": 1, "locked": false, "scope": "project"}]
        })),
    });
    a.apply_sync(SyncMsg::SkillMcp {
        project: project.clone(),
        skills: Ok(serde_json::json!({"skills": []})),
        mcp: Ok(serde_json::json!({"servers": [
            {"server": "shared-name", "state": "connected", "tools": 1, "enabled": true}
        ]})),
        project_mcp: Ok(serde_json::json!({
            "project_id": project.clone(),
            "file": "/repo/.mcp.json",
            "exists": true,
            "revision": "rev",
            "error": null,
            "warnings": [],
            "servers": [{
                "server": "shared-name", "state": "invalid",
                "error": "name 'shared-name' is already used by a global MCP server",
                "tools": 0, "enabled": false, "source": "project", "project_id": project,
                "file": "/repo/.mcp.json"
            }]
        })),
    });
    let item = a
        .context_items()
        .into_iter()
        .find(|item| item.key == "mcp:shared-name")
        .unwrap();
    assert!(!item.on, "an invalid project row must not look active");
    assert!(item.locked);
    assert!(item.label.contains("invalid"), "{}", item.label);
}

#[test]
fn skills_and_mcp_events_toast_and_debounce() {
    let mut a = app();
    let first = a.ui.alerts.toasts.len();
    a.apply_sync(nexus_tui::sync::SyncMsg::Event(global_event(
        &a,
        500,
        "skills.changed",
        serde_json::json!({}),
    )));
    assert_eq!(a.ui.alerts.toasts.len(), first + 1);
    assert_eq!(
        a.ui.alerts.toasts.last().unwrap().text,
        "Skills changed. New sessions will use them."
    );
    a.apply_sync(nexus_tui::sync::SyncMsg::Event(global_event(
        &a,
        501,
        "skills.changed",
        serde_json::json!({}),
    )));
    assert_eq!(a.ui.alerts.toasts.len(), first + 1, "repeat is debounced");
    a.apply_sync(nexus_tui::sync::SyncMsg::Event(global_event(
        &a,
        502,
        "mcp.changed",
        serde_json::json!({}),
    )));
    let mcp_toasts = a.ui.alerts.toasts.len();
    a.apply_sync(nexus_tui::sync::SyncMsg::Event(global_event(
        &a,
        503,
        "mcp.changed",
        serde_json::json!({}),
    )));
    assert_eq!(
        a.ui.alerts.toasts.len(),
        mcp_toasts,
        "MCP repeats are debounced"
    );
    assert_eq!(
        a.ui.alerts.toasts.last().unwrap().text,
        "MCP servers changed. New sessions will use them."
    );
    a.apply_sync(nexus_tui::sync::SyncMsg::Event(global_event(
        &a,
        504,
        "mcp.failed",
        serde_json::json!({"server": "docs", "error": "connection timed out"}),
    )));
    assert_eq!(
        a.ui.alerts.toasts.last().unwrap().text,
        "MCP server docs failed: connection timed out"
    );

    let count = a.ui.alerts.toasts.len();
    a.apply_done(ActionDone {
        call: ApiCall::LearnInstall {
            project: a.current_project().unwrap(),
            scope: "project".into(),
            fetch_id: "fetch".into(),
            skills: vec!["new-skill".into()],
            overwrite: false,
            replacing: Vec::new(),
            session: None,
        },
        result: Ok(Done::default()),
    });
    a.apply_sync(nexus_tui::sync::SyncMsg::Event(global_event(
        &a,
        505,
        "skills.changed",
        serde_json::json!({}),
    )));
    assert_eq!(
        a.ui.alerts.toasts.len(),
        count + 1,
        "only the install toast is added"
    );
}

#[test]
fn orchestrate_warns_while_its_delegates_have_no_model() {
    let mut a = app();
    let child = |name: &str, model: &str| {
        serde_json::json!({"name": name, "mode": "subagent", "source": "builtin",
            "subagent": {"effective": {"model": model, "source": if model.is_empty() { "parent" } else { "agent" }}}})
    };
    a.state.agents = vec![
        serde_json::json!({"name": "build", "mode": "all", "source": "builtin",
                           "subagent": {"effective": {"model": "", "source": "parent"}}}),
        serde_json::json!({"name": "orchestrate", "mode": "primary", "source": "builtin",
                           "delegates": ["scout", "quick", "build"]}),
        child("quick", "codex/small"),
        child("scout", ""),
    ];
    a.state.config = Some(serde_json::json!({"revision": "cfg-1",
        "values": {"agents": {"models": {"build": ["codex/big"]}, "fallbacks": {}}}}));
    a.execute("app.settings");
    a.ui.settings_section = "agents".into();
    a.ui.settings_nav_focus = false;
    a.ui.settings_page = None;
    let warnings: Vec<String> = a
        .settings_page_lines()
        .into_iter()
        .filter_map(|l| match l {
            nexus_tui::app::PageLine::Text(text, nexus_tui::app::Tone::Warning) => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(
        warnings,
        ["orchestrate hands work to subagents with no model set (scout), so they run on orchestrate's own model. Choose cheaper models for them below."]
    );
    a.ui.view = View::Session;
    a.execute("agent.change");
    let hints: Vec<(String, String)> = a
        .inline_list()
        .unwrap()
        .rows
        .into_iter()
        .map(|i| (i.label, i.hint))
        .collect();
    assert!(
        hints.contains(&(
            "orchestrate".into(),
            "builtin \u{b7} primary \u{b7} no model: scout would use its model".into()
        )),
        "{hints:?}"
    );
    assert!(
        hints.contains(&("build".into(), "builtin \u{b7} all".into())),
        "{hints:?}"
    );
    // Once every delegate has a model the warning goes.
    a.state.config = Some(serde_json::json!({"revision": "cfg-2",
        "values": {"agents": {"models": {"build": ["codex/big"], "scout": ["codex/small"]}, "fallbacks": {}}}}));
    assert!(a.unset_delegates(&a.state.agents[1]).is_empty());
}

#[test]
fn mcp_settings_patch_core_values_with_a_bounded_number() {
    let mut a = app();
    a.state.config = Some(serde_json::json!({
        "revision": "cfg-1",
        "values": {"mcp": {"full_definitions": false, "max_listed_tools": 1000}}
    }));
    a.execute("app.settings");
    a.ui.settings_section = "mcp".into();
    a.ui.settings_nav_focus = false;
    a.ui.settings_page = None;
    // MCP is a page (plan: remote servers): its two settings are items below the server list.
    let select = |a: &mut App, id: &str| {
        let lines = a.settings_page_lines();
        let at = lines
            .iter()
            .position(|l| matches!(l, nexus_tui::app::PageLine::Item { action: nexus_tui::app::PageAction::Setting(row), .. } if row.id == id))
            .unwrap();
        a.ui.settings_page_row = a
            .settings_page_items()
            .iter()
            .position(|i| *i == at)
            .unwrap();
    };
    select(&mut a, "mcp.full_definitions");
    press(&mut a, &["right"]);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Sync(nexus_tui::sync::Command::PatchConfig { revision, path, value }))
            if revision == "cfg-1" && path == "mcp.full_definitions" && value == &serde_json::json!(true)
    ));
    a.effects.clear();
    select(&mut a, "mcp.max_listed_tools");
    press(&mut a, &["right"]);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Sync(nexus_tui::sync::Command::PatchConfig { path, value, .. }))
            if path == "mcp.max_listed_tools" && value == &serde_json::json!(1000)
    ));
    a.state.config.as_mut().unwrap()["values"]["mcp"]["max_listed_tools"] = 1.into();
    a.effects.clear();
    press(&mut a, &["shift+right"]);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Sync(nexus_tui::sync::Command::PatchConfig { path, value, .. }))
            if path == "mcp.max_listed_tools" && value == &serde_json::json!(1)
    ));
}

#[test]
fn voice_settings_refresh_consent_remove_and_track_progress() {
    let mut a = app();
    a.execute("app.settings");
    let status_call = a
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Api(call @ ApiCall::VoiceSettingsStatus { .. }) => Some(call.clone()),
            _ => None,
        })
        .expect("opening Settings refreshes voice status");
    a.apply_done(ActionDone {
        call: status_call,
        result: Ok(Done {
            voice: Some(serde_json::json!({
                "stt": {
                    "state": "absent", "repo": "moondream/parakeet-redux",
                    "revision": "main", "size": 179_005_408, "cache_path": null, "error": null
                },
                "tts": {
                    "state": "absent", "repo": "gradium/phonon-31m-en",
                    "revision": "main", "size": 65_000_000, "cache_path": null, "error": null
                }
            })),
            ..Done::default()
        }),
    });
    a.effects.clear();

    a.ui.settings_section = "dictation".into();
    a.ui.settings_nav_focus = false;
    let position = |a: &App, id: &str| {
        let rows = a.settings_rows();
        let items = a.settings_items();
        rows.iter()
            .position(|at| matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == id))
            .unwrap_or_else(|| panic!("missing Settings row {id}"))
    };
    a.ui.settings_row = position(&a, "dictation.stt_model");
    let (_, rows) = draw(&mut a, 120, 36);
    let frame = rows.join("\n");
    assert!(
        frame.contains("moondream/parakeet-redux \u{b7} Absent \u{b7} 179.0MB"),
        "{frame}"
    );
    assert!(
        !frame.contains("State:") && !frame.contains("Cache path:"),
        "{frame}"
    );

    let remove_row = a
        .settings_items()
        .into_iter()
        .find_map(|item| match item {
            SettingsItem::Row { row, .. } if row.id == "dictation.stt_remove" => Some(*row),
            _ => None,
        })
        .unwrap();
    assert!(a.settings_reason(&remove_row, None).is_some());

    a.ui.settings_row = position(&a, "dictation.stt_download");
    press(&mut a, &["enter"]);
    let dialog = a.ui.dialog.as_ref().expect("download asks before consent");
    assert_eq!(dialog.button, 0, "Cancel is the default selection");
    let consent = dialog.body.join(" ");
    assert!(consent.contains("179 MB"));
    assert!(consent.contains("from Hugging Face into the standard cache"));
    press(&mut a, &["enter"]);
    assert!(a.ui.dialog.is_none());
    assert!(!a
        .effects
        .iter()
        .any(|effect| matches!(effect, Effect::Api(ApiCall::VoiceModel { .. }))));

    a.ui.settings_row = position(&a, "dictation.stt_download");
    press(&mut a, &["enter", "right", "enter"]);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Api(ApiCall::VoiceModel {
            target: nexus_tui::actions::VoiceTarget::Stt,
            operation: nexus_tui::actions::VoiceOperation::Download
        }))
    ));
    let action = a.effects.pop().unwrap();
    let Effect::Api(action) = action else {
        panic!("expected API call")
    };
    a.apply_done(ActionDone {
        call: action,
        result: Ok(Done {
            voice: Some(serde_json::json!({"state":"downloading"})),
            ..Done::default()
        }),
    });
    assert!(a
        .effects
        .iter()
        .any(|effect| matches!(effect, Effect::Api(ApiCall::VoiceSettingsStatus { .. }))));
    let refresh = a
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Api(call @ ApiCall::VoiceSettingsStatus { .. }) => Some(call.clone()),
            _ => None,
        })
        .unwrap();
    a.effects.clear();
    a.apply_done(ActionDone {
        call: refresh,
        result: Ok(Done {
            voice: Some(serde_json::json!({
                "stt": {"state":"downloading","repo":"moondream/parakeet-redux","size":179_005_408},
                "tts": {
                    "state":"runtime_missing", "repo":"gradium/phonon-31m-en",
                    "size":65_000_000, "cache_path":"/cache/models--gradium--phonon-31m-en",
                    "error":"Install the voice runtime with nexus voice init"
                }
            })),
            ..Done::default()
        }),
    });

    a.ui.settings_row = position(&a, "dictation.tts_model");
    let (_, rows) = draw(&mut a, 120, 36);
    let frame = rows.join("\n");
    assert!(
        frame.contains("gradium/phonon-31m-en \u{b7} Runtime_missing \u{b7} 65.0MB"),
        "{frame}"
    );
    assert!(
        !frame.contains("/cache/models--gradium--phonon-31m-en") && !frame.contains("State:"),
        "{frame}"
    );

    a.ui.voice_status.as_mut().unwrap()["tts"]["state"] = "ready".into();
    a.ui.voice_status.as_mut().unwrap()["tts"]["error"] = serde_json::Value::Null;
    a.ui.settings_row = position(&a, "dictation.tts_remove");
    press(&mut a, &["enter"]);
    let dialog = a.ui.dialog.as_ref().expect("remove requires confirmation");
    assert_eq!(dialog.button, 0, "Cancel is the default selection");
    let removal = dialog.body.join(" ");
    assert_eq!(
        removal,
        "Only gradium/phonon-31m-en is removed from the Hugging Face cache."
    );
    press(&mut a, &["right", "enter"]);
    assert!(matches!(
        a.effects.first(),
        Some(Effect::Api(ApiCall::VoiceModel {
            target: nexus_tui::actions::VoiceTarget::Tts,
            operation: nexus_tui::actions::VoiceOperation::Remove
        }))
    ));

    a.effects.clear();
    a.ui.voice_status.as_mut().unwrap()["tts"]["state"] = "downloading".into();
    a.apply_sync(SyncMsg::Event(global_event(
        &a,
        80_001,
        "voice.progress",
        serde_json::json!({
            "target": "tts", "state": "downloading", "bytes_done": 32_500_000,
            "bytes_total": 65_000_000, "error": null
        }),
    )));
    assert!(a
        .voice_info_value(nexus_tui::actions::VoiceTarget::Tts)
        .contains("50%"));
    a.effects.clear();
    a.apply_sync(SyncMsg::Event(global_event(
        &a,
        80_002,
        "voice.progress",
        serde_json::json!({
            "target": "tts", "state": "ready", "bytes_done": 65_000_000,
            "bytes_total": 65_000_000, "error": null
        }),
    )));
    assert!(a
        .effects
        .iter()
        .any(|effect| matches!(effect, Effect::Api(ApiCall::VoiceSettingsStatus { .. }))));
}

#[test]
fn escape_chain_follows_the_manifest_order() {
    let mut a = app();
    draw(&mut a, 120, 36);
    // nothing special: last resort refocuses the composer
    assert_eq!(rule(&a), "refocus");
    // settings view
    press(&mut a, &["ctrl+,"]);
    assert_eq!(a.ui.view, View::Settings);
    assert_eq!(rule(&a), "settings");
    // a running turn beats the settings view
    busy(&mut a);
    assert_eq!(rule(&a), "interrupt");
    // an alert with focus beats interrupt
    a.toast(nexus_tui::ui::Level::Info, "hello");
    a.ui.focus = Focus::Alert;
    assert_eq!(rule(&a), "alert");
    // a narrow drawer beats the alert
    a.set_size(80, 24);
    press(&mut a, &["ctrl+b"]);
    assert_eq!(rule(&a), "drawer");
    // an inline edit beats the drawer
    a.ui.drawer = None;
    a.ui.view = View::Session;
    a.execute("session.rename");
    assert_eq!(rule(&a), "text_edit");
    // a dialog beats the edit
    a.ui.edit = None;
    a.execute("session.delete");
    assert!(
        a.ui.dialog.is_some()
            || a.availability(a.manifest.command("session.delete").unwrap())
                .is_err()
    );
}

#[test]
fn overlay_and_dialog_outrank_everything() {
    let mut a = app();
    busy(&mut a);
    a.execute("session.rename");
    a.execute("palette.open");
    assert_eq!(rule(&a), "overlay");
    press(&mut a, &["esc"]);
    assert!(a.ui.overlay.is_none());
    // the rename edit is still open and now wins over interrupt
    assert_eq!(rule(&a), "text_edit");
    press(&mut a, &["esc"]);
    assert!(a.ui.edit.is_none());
    assert_eq!(rule(&a), "interrupt");
    // a dialog (idle session) is above the rest and cancels
    let mut a = app();
    a.execute("session.delete");
    assert_eq!(rule(&a), "dialog");
    press(&mut a, &["esc"]);
    assert!(
        a.ui.dialog.is_none() && a.effects.is_empty(),
        "cancel deletes nothing"
    );
}

#[test]
fn esc_interrupts_without_clearing_text_or_navigating_back() {
    let mut a = app();
    busy(&mut a);
    typing(&mut a, "half a thought");
    press(&mut a, &["esc"]);
    assert_eq!(
        a.composer_ref().text(),
        "half a thought",
        "Esc never clears the composer"
    );
    assert!(matches!(
        a.effects.as_slice(),
        [Effect::Api(nexus_tui::actions::ApiCall::Interrupt { .. })]
    ));
    assert_eq!(a.viewed_id(), Some(SESSION), "one press interrupts only");
}

#[test]
fn back_navigates_a_child_to_its_parent_after_interrupt_is_not_needed() {
    let mut a = app();
    // make the viewed session a child of a second one
    let mut parent = a.state.model.sessions[SESSION].clone();
    parent.id = "ses_parent".into();
    parent.title = "Parent".into();
    parent.parent_id = None;
    a.state.model.sessions.insert(parent.id.clone(), parent);
    a.state.model.sessions.get_mut(SESSION).unwrap().parent_id = Some("ses_parent".into());
    assert_eq!(rule(&a), "back");
    press(&mut a, &["esc"]);
    assert_eq!(a.viewed_id(), Some("ses_parent"));
    assert!(a.effects.iter().any(|e| matches!(e, Effect::Sync(_))));
}

#[test]
fn overlays_restore_the_trigger_focus_and_scroll() {
    let mut a = app();
    draw(&mut a, 120, 36);
    a.ui.focus = Focus::Timeline;
    a.ui.scroll = nexus_tui::ui::Scroll {
        follow: false,
        top: 3,
    };
    press(&mut a, &["ctrl+p"]);
    a.ui.scroll = nexus_tui::ui::Scroll::default();
    a.ui.focus = Focus::Composer;
    press(&mut a, &["esc"]);
    assert_eq!(a.ui.focus, Focus::Timeline);
    assert_eq!(a.ui.scroll.top, 3);
    // a palette opened from the notifications overlay still gives back the first trigger
    a.ui.focus = Focus::Sidebar;
    press(&mut a, &["ctrl+n"]);
    press(&mut a, &["ctrl+p"]);
    press(&mut a, &["esc"]);
    assert_eq!(a.ui.focus, Focus::Sidebar);
}

#[test]
fn f6_cycles_focus_and_toggles_are_focusable() {
    let mut a = app();
    a.ui.focus = Focus::ToggleLeft;
    let mut seen = vec![a.ui.focus];
    for _ in 0..a.focus_order().len() {
        press(&mut a, &["f6"]);
        seen.push(a.ui.focus);
    }
    assert_eq!(seen.first(), seen.last());
    assert!(
        seen.contains(&Focus::ToggleRight)
            && seen.contains(&Focus::Sidebar)
            && seen.contains(&Focus::Composer)
    );
    a.ui.focus = Focus::ToggleRight;
    let open = a.ui.right_open;
    press(&mut a, &["enter"]);
    assert_ne!(a.ui.right_open, open);
}

fn palette_labels(a: &nexus_tui::app::App) -> Vec<(String, Option<String>)> {
    a.palette_items()
        .into_iter()
        .map(|i| (i.label, i.reason))
        .collect()
}

#[test]
fn palette_filters_fuzzily_and_shows_keys() {
    let mut a = app();
    press(&mut a, &["ctrl+p"]);
    let all = a.palette_items();
    // 233 = 236 manifest commands this build can run, minus the 3 the TUI does
    // not implement: app.start_daemon, copy.tool_input, file.open_editor
    // (Rune has those). The TUI runs these that Rune does not:
    // session.change_directory, session.child.open, sidebar.row_menu.
    assert_eq!(all.len(), 233, "the manifest catalogue drives the list");
    let catalogue: Vec<_> = a
        .manifest
        .command
        .iter()
        .filter(|c| {
            c.in_palette()
                && c.key_context.as_deref() != Some("dialog")
                && c.id != "palette.open"
                && !a.not_available(c)
        })
        .collect();
    assert_eq!(all.len(), catalogue.len());
    for c in &catalogue {
        assert_eq!(
            all.iter()
                .filter(|i| i.kind == PaletteKind::Command(c.id.clone()))
                .count(),
            1,
            "{} once",
            c.id
        );
    }
    assert_eq!(
        all.first().map(|i| i.kind.clone()),
        a.manifest
            .command
            .iter()
            .find(|c| c.in_palette()
                && c.key_context.as_deref() != Some("dialog")
                && c.id != "palette.open"
                && !a.not_available(c)
                && c.category == "session"
                && a.availability(c).is_ok())
            .map(|c| PaletteKind::Command(c.id.clone()))
    );
    // grouped when nothing is typed (D13): each group's enabled commands come
    // before its disabled ones, and a group is contiguous
    let group = |i: &nexus_tui::ui::PaletteItem| nexus_tui::paint::palette_group(&i.category);
    let mut seen: Vec<String> = Vec::new();
    for g in all.chunk_by(|a, b| group(a) == group(b)) {
        let name = group(&g[0]);
        assert!(!seen.contains(&name), "{name} is split");
        seen.push(name);
        if let Some(d) = g.iter().position(|i| i.reason.is_some()) {
            assert!(g[d..].iter().all(|i| i.reason.is_some()));
        }
    }
    assert_eq!(seen[0], "Session");
    assert!(seen.contains(&"Model and agent".to_owned()));
    typing(&mut a, "tgl left");
    let items = a.palette_items();
    assert_eq!(
        items[0].kind,
        PaletteKind::Command("sidebar.left.toggle".into())
    );
    assert_eq!(items[0].hint, "ctrl+b", "the key is shown");
    // subsequence match on the title, case-insensitive
    for _ in 0..8 {
        press(&mut a, &["backspace"]);
    }
    typing(&mut a, "ARCH");
    let labels = palette_labels(&a);
    assert!(labels.iter().any(|(l, _)| l == "Archive session"));
    assert!(labels.iter().any(|(l, _)| l == "Unarchive session"));
    typing(&mut a, "zzzzq");
    assert!(a.palette_items().is_empty());
}

#[test]
fn disabled_commands_are_listed_with_their_reason_and_never_run() {
    let mut a = app();
    press(&mut a, &["ctrl+p"]);
    typing(&mut a, "steer");
    let items = a.palette_items();
    let steer = items
        .iter()
        .find(|i| i.kind == PaletteKind::Command("composer.steer".into()))
        .expect("steering command is shown");
    assert_eq!(
        steer.reason.as_deref(),
        Some("Steering needs a running turn.")
    );
    // Enter explains and keeps the palette open
    press(&mut a, &["enter"]);
    assert!(a.ui.overlay.is_some());
    assert!(a
        .ui
        .alerts
        .toasts
        .iter()
        .any(|t| t.text.contains("Steering needs")));
    assert!(a.effects.is_empty());
    // handoff needs an idle session; a running one is refused with the manifest's reason
    let handoff = a.manifest.command("session.handoff").unwrap().clone();
    assert!(a.availability(&handoff).is_ok());
    busy(&mut a);
    assert!(a.availability(&handoff).is_err());
    // commands that exist in the manifest but are not built yet say so
    let unbuilt = a.manifest.command("session.worktrees").unwrap().clone();
    assert!(a
        .availability(&unbuilt)
        .unwrap_err()
        .contains("Not available yet"));
}

#[test]
fn wired_commands_exist_and_blocked_ones_are_never_wired_open() {
    let mut a = app();
    for id in WIRED {
        let c = a
            .manifest
            .command(id)
            .unwrap_or_else(|| panic!("{id} not in manifest"));
        assert!(
            !matches!(c.status.as_deref(), Some("blocked_core" | "deferred")),
            "{id} is blocked in the manifest"
        );
    }
    // every blocked/deferred command is disabled no matter what
    let blocked: Vec<_> = a
        .manifest
        .command
        .iter()
        .filter(|c| matches!(c.status.as_deref(), Some("blocked_core" | "deferred")))
        .cloned()
        .collect();
    assert!(blocked.len() >= 4);
    for c in &blocked {
        assert!(a.availability(c).is_err(), "{}", c.id);
        a.run_command(&c.id);
    }
    assert!(a.effects.is_empty(), "disabled commands do nothing");
}

#[test]
fn dictation_shortcuts_check_status_before_starting_capture() {
    let mut a = app();
    press(&mut a, &["ctrl+d"]);
    assert_eq!(a.ui.dictation.phase, Phase::Checking);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Api(ApiCall::VoiceStatus { generation }))
            if *generation == a.ui.dictation.generation
    ));

    a.ui.dictation.cancel();
    a.effects.clear();
    press(&mut a, &["ctrl+x", "v"]);
    assert_eq!(a.ui.dictation.phase, Phase::Checking);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Api(ApiCall::VoiceStatus { .. }))
    ));
}

#[test]
fn enter_sends_and_escape_cancels_dictation() {
    let mut kept_enter = app();
    kept_enter.composer().set_text("typed already");
    let generation = kept_enter.ui.dictation.begin(SESSION.to_owned());
    kept_enter.ui.dictation.phase = Phase::Recording;
    kept_enter.effects.clear();
    press(&mut kept_enter, &["enter"]);
    assert_eq!(kept_enter.ui.dictation.phase, Phase::Stopping);
    assert!(kept_enter.ui.dictation.send_after);
    assert!(kept_enter
        .effects
        .contains(&Effect::Dictation(CaptureCommand::Stop { generation })));
    assert!(!kept_enter
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { .. }))));
    assert_eq!(kept_enter.composer_ref().text(), "typed already");

    let mut kept = app();
    kept.composer().set_text("keep this draft");
    let generation = kept.ui.dictation.begin(SESSION.to_owned());
    kept.ui.dictation.phase = Phase::Recording;
    kept.ui.dictation.preview = "discard speech".into();
    kept.effects.clear();
    press(&mut kept, &["esc"]);
    assert_eq!(kept.ui.dictation.phase, Phase::Idle);
    assert!(!kept.ui.dictation.send_after);
    assert!(kept.ui.dictation.preview.is_empty());
    assert!(kept
        .effects
        .contains(&Effect::Dictation(CaptureCommand::Cancel { generation })));
    for partial in [true, false] {
        kept.apply_done(ActionDone {
            call: ApiCall::VoiceTranscribe {
                generation,
                partial,
                wav: vec![],
            },
            result: Ok(Done {
                transcript: Some("late speech".into()),
                ..Done::default()
            }),
        });
    }
    assert_eq!(kept.composer_ref().text(), "keep this draft");
    assert!(!kept
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Interrupt { .. }))));
}

#[test]
fn escape_cancels_pending_final_after_dictation_key_stop() {
    use nexus_tui::dictation::CaptureEvent;
    for transcribing in [false, true] {
        let mut a = app();
        a.composer().set_text("typed ");
        let generation = a.ui.dictation.begin(SESSION.to_owned());
        a.ui.dictation.phase = Phase::Recording;
        a.ui.dictation.anchor = a.composer_ref().text().len();
        press(&mut a, &["x"]);
        assert_eq!(a.ui.dictation.phase, Phase::Stopping);
        assert!(a.ui.dictation.keep_final_on_edit);
        if transcribing {
            a.apply_capture_event(CaptureEvent::Stopped {
                generation,
                seconds: 1.0,
                wav: vec![],
            });
            assert_eq!(a.ui.dictation.phase, Phase::Transcribing);
        }
        a.effects.clear();
        press(&mut a, &["esc"]);
        assert_eq!(a.ui.dictation.phase, Phase::Idle);
        assert!(!a.ui.dictation.keep_final_on_edit);
        a.apply_done(ActionDone {
            call: ApiCall::VoiceTranscribe {
                generation,
                partial: false,
                wav: vec![],
            },
            result: Ok(Done {
                transcript: Some("late speech".into()),
                ..Done::default()
            }),
        });
        assert_eq!(a.composer_ref().text(), "typed x");
        assert!(!a
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Api(ApiCall::Interrupt { .. }))));
    }
}

#[test]
fn send_control_finishes_dictation_before_sending_the_final_words() {
    use nexus_tui::dictation::CaptureEvent;
    let scenario: serde_json::Value =
        serde_json::from_str(nexus_interface::scenarios::get("voice-transcript").unwrap()).unwrap();
    let voice = &scenario["sendWhileRecording"];
    let mut a = app();
    let generation = a.ui.dictation.begin(SESSION.to_owned());
    a.ui.dictation.phase = Phase::Recording;
    a.ui.dictation.seconds = scenario["minSeconds"].as_f64().unwrap();
    a.ui.dictation.preview = voice["preview"].as_str().unwrap().into();
    let (buf, rows) = draw(&mut a, 120, 36);
    let first = rows
        .iter()
        .position(|row| row.contains("First line"))
        .unwrap();
    assert!(rows[first + 2].contains("Second line"));
    assert!(rows[first + 3].contains("Third line"));
    let (y, row) = rows
        .iter()
        .enumerate()
        .find(|(_, row)| row.contains("[Send]"))
        .unwrap();
    assert!(row.contains("[Stop]"));
    if let Ok(path) = std::env::var("NEXUS_DICTATION_SEND_SCREENSHOT") {
        let (fg, bg) = nexus_tui::svg::page_colors(false);
        std::fs::write(path, nexus_tui::svg::to_svg(&buf, fg, bg)).unwrap();
    }
    let x = unicode_width::UnicodeWidthStr::width(&row[..row.find("[Send]").unwrap()]);
    a.effects.clear();
    click(&mut a, x as u16, y as u16);
    assert!(a.ui.dictation.send_after);
    assert!(a
        .effects
        .contains(&Effect::Dictation(CaptureCommand::Stop { generation })));
    a.apply_capture_event(CaptureEvent::Stopped {
        generation,
        seconds: scenario["minSeconds"].as_f64().unwrap(),
        wav: vec![],
    });
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { .. }))));
    a.apply_done(ActionDone {
        call: ApiCall::VoiceTranscribe {
            generation,
            partial: false,
            wav: vec![],
        },
        result: Ok(Done {
            transcript: Some(voice["transcript"].as_str().unwrap().into()),
            ..Done::default()
        }),
    });
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { text, .. })
        if text == voice["message"].as_str().unwrap())));
}

#[test]
fn enter_during_dictation_sends_final_not_preview() {
    use nexus_tui::dictation::CaptureEvent;
    let scenario: serde_json::Value =
        serde_json::from_str(nexus_interface::scenarios::get("voice-transcript").unwrap()).unwrap();
    let voice = &scenario["sendWhileRecording"];
    for preview in ["", voice["preview"].as_str().unwrap()] {
        let mut a = app();
        let generation = a.ui.dictation.begin(SESSION.to_owned());
        a.ui.dictation.phase = Phase::Recording;
        a.ui.dictation.seconds = scenario["minSeconds"].as_f64().unwrap();
        a.ui.dictation.preview = preview.into();
        a.effects.clear();
        press(&mut a, &["enter"]);
        assert!(a.ui.dictation.send_after);
        assert!(a
            .effects
            .contains(&Effect::Dictation(CaptureCommand::Stop { generation })));
        assert!(!a
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { .. }))));
        a.apply_capture_event(CaptureEvent::Stopped {
            generation,
            seconds: scenario["minSeconds"].as_f64().unwrap(),
            wav: vec![],
        });
        a.apply_done(ActionDone {
            call: ApiCall::VoiceTranscribe {
                generation,
                partial: false,
                wav: vec![],
            },
            result: Ok(Done {
                transcript: Some(voice["transcript"].as_str().unwrap().into()),
                ..Done::default()
            }),
        });
        let prompts: Vec<_> = a
            .effects
            .iter()
            .filter_map(|e| match e {
                Effect::Api(ApiCall::Prompt { text, .. }) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(prompts, vec![voice["message"].as_str().unwrap()]);
    }
}

#[test]
fn typing_takes_over_from_live_dictation_and_ignores_late_results() {
    let scenario: serde_json::Value =
        serde_json::from_str(nexus_interface::scenarios::get("voice-transcript").unwrap()).unwrap();
    let takeover = &scenario["takeover"];
    let mut a = app();
    a.composer().set_text(takeover["draft"].as_str().unwrap());
    let generation = a.ui.dictation.begin(SESSION.to_owned());
    a.ui.dictation.phase = Phase::Recording;
    a.ui.dictation.seconds = scenario["minSeconds"].as_f64().unwrap();
    a.ui.dictation.anchor = a.composer_ref().text().len();
    a.ui.dictation.preview = takeover["preview"].as_str().unwrap().into();
    press(&mut a, &[takeover["typed"].as_str().unwrap()]);
    assert_eq!(a.ui.dictation.phase, Phase::Idle);
    assert!(a.ui.dictation.preview.is_empty());
    assert!(a
        .effects
        .contains(&Effect::Dictation(CaptureCommand::Cancel { generation })));
    assert_eq!(
        a.composer_ref().text(),
        takeover["result"].as_str().unwrap()
    );

    if let Ok(path) = std::env::var("NEXUS_DICTATION_TYPING_SCREENSHOT") {
        let (buf, _) = draw(&mut a, 120, 36);
        let (fg, bg) = nexus_tui::svg::page_colors(false);
        std::fs::write(path, nexus_tui::svg::to_svg(&buf, fg, bg)).unwrap();
    }

    let generation = a.ui.dictation.begin(SESSION.to_owned());
    a.ui.dictation.phase = Phase::Transcribing;
    a.ui.dictation.anchor = a.composer_ref().text().len();
    a.ui.dictation.preview = takeover["preview"].as_str().unwrap().into();
    a.ui.dictation.send_after = true;
    a.effects.clear();
    a.handle_paste(" pasted");
    assert_eq!(a.ui.dictation.phase, Phase::Idle);
    for partial in [true, false] {
        a.apply_done(ActionDone {
            call: ApiCall::VoiceTranscribe {
                generation,
                partial,
                wav: vec![],
            },
            result: Ok(Done {
                transcript: Some("late speech".into()),
                ..Done::default()
            }),
        });
    }
    assert_eq!(
        a.composer_ref().text(),
        format!(
            "{} {} pasted",
            takeover["result"].as_str().unwrap(),
            takeover["preview"].as_str().unwrap()
        )
    );
    assert!(a.ui.dictation.preview.is_empty());
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { .. }))));
}

#[test]
fn non_editing_key_and_enter_variants_stop_dictation_and_keep_draft() {
    use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
    use nexus_tui::dictation::CaptureEvent;

    let scenario: serde_json::Value =
        serde_json::from_str(nexus_interface::scenarios::get("voice-transcript").unwrap()).unwrap();
    let key_stop = &scenario["keyStop"];

    // 1. Arrow key while preview exists: stops immediately and keeps the preview.
    let mut a = app();
    a.composer().set_text(key_stop["draft"].as_str().unwrap());
    let generation = a.ui.dictation.begin(SESSION.to_owned());
    a.ui.dictation.phase = Phase::Recording;
    a.ui.dictation.seconds = scenario["minSeconds"].as_f64().unwrap();
    a.ui.dictation.anchor = a.composer_ref().text().len();
    a.ui.dictation.preview = key_stop["preview"].as_str().unwrap().into();
    a.effects.clear();
    press(&mut a, &["left"]);
    assert_eq!(a.ui.dictation.phase, Phase::Idle);
    assert!(a.ui.dictation.preview.is_empty());
    assert!(a
        .effects
        .contains(&Effect::Dictation(CaptureCommand::Cancel { generation })));
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { .. }))));
    assert_eq!(
        a.composer_ref().text(),
        key_stop["result"].as_str().unwrap()
    );
    if let Ok(path) = std::env::var("NEXUS_DICTATION_KEY_STOP_SCREENSHOT") {
        let (buf, _) = draw(&mut a, 120, 36);
        let (fg, bg) = nexus_tui::svg::page_colors(false);
        std::fs::write(path, nexus_tui::svg::to_svg(&buf, fg, bg)).unwrap();
    }

    // 2. Modified Enter (and its repeat) stops and keeps the preview.
    for variant in [
        KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT),
        KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL),
        KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT),
    ] {
        let mut b = app();
        b.composer().set_text(key_stop["draft"].as_str().unwrap());
        let gen = b.ui.dictation.begin(SESSION.to_owned());
        b.ui.dictation.phase = Phase::Recording;
        b.ui.dictation.seconds = scenario["minSeconds"].as_f64().unwrap();
        b.ui.dictation.anchor = b.composer_ref().text().len();
        b.ui.dictation.preview = key_stop["preview"].as_str().unwrap().into();
        b.effects.clear();
        b.handle_key(variant);
        assert_eq!(b.ui.dictation.phase, Phase::Idle);
        assert!(!b.ui.dictation.send_after);
        assert!(b
            .effects
            .contains(&Effect::Dictation(CaptureCommand::Cancel {
                generation: gen
            })));
        assert!(!b
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { .. }))));
        assert_eq!(
            b.composer_ref().text(),
            key_stop["result"].as_str().unwrap()
        );
        let mut repeat = variant;
        repeat.kind = KeyEventKind::Repeat;
        b.handle_key(repeat);
        assert!(!b
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { .. }))));
    }

    // 3. Before any preview arrives: End stops so the final transcript arrives, without sending.
    #[allow(clippy::single_element_loop)]
    for key in ["end"] {
        let mut c = app();
        c.composer().set_text(key_stop["draft"].as_str().unwrap());
        let gen = c.ui.dictation.begin(SESSION.to_owned());
        c.ui.dictation.phase = Phase::Recording;
        c.ui.dictation.anchor = c.composer_ref().text().len();
        c.effects.clear();
        press(&mut c, &[key]);
        assert_eq!(c.ui.dictation.phase, Phase::Stopping);
        assert!(!c.ui.dictation.send_after);
        assert!(c
            .effects
            .contains(&Effect::Dictation(CaptureCommand::Stop { generation: gen })));
        assert!(!c
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { .. }))));

        c.apply_capture_event(CaptureEvent::Stopped {
            generation: gen,
            seconds: scenario["minSeconds"].as_f64().unwrap(),
            wav: vec![],
        });
        c.apply_done(ActionDone {
            call: ApiCall::VoiceTranscribe {
                generation: gen,
                partial: false,
                wav: vec![],
            },
            result: Ok(Done {
                transcript: Some(key_stop["preview"].as_str().unwrap().into()),
                ..Done::default()
            }),
        });
        assert_eq!(c.ui.dictation.phase, Phase::Idle);
        assert_eq!(
            c.composer_ref().text(),
            key_stop["result"].as_str().unwrap()
        );
        assert!(!c
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { .. }))));
    }

    // 4. Tab while session is busy stops and keeps without queueing.
    let mut busy = app();
    if let Some(s) = busy.state.model.sessions.get_mut(SESSION) {
        s.status = Some("running".into());
    }
    busy.composer()
        .set_text(key_stop["draft"].as_str().unwrap());
    let gen = busy.ui.dictation.begin(SESSION.to_owned());
    busy.ui.dictation.phase = Phase::Recording;
    busy.ui.dictation.seconds = scenario["minSeconds"].as_f64().unwrap();
    busy.ui.dictation.anchor = busy.composer_ref().text().len();
    busy.ui.dictation.preview = key_stop["preview"].as_str().unwrap().into();
    busy.effects.clear();
    press(&mut busy, &["tab"]);
    assert_eq!(busy.ui.dictation.phase, Phase::Idle);
    assert!(busy
        .effects
        .contains(&Effect::Dictation(CaptureCommand::Cancel {
            generation: gen
        })));
    assert!(!busy
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { .. }))));
    assert_eq!(
        busy.composer_ref().text(),
        key_stop["result"].as_str().unwrap()
    );

    // 5. Key movement while finalizing (Stopping/Transcribing) does not cancel finalization.
    let mut fin = app();
    fin.composer().set_text(key_stop["draft"].as_str().unwrap());
    let gen = fin.ui.dictation.begin(SESSION.to_owned());
    fin.ui.dictation.phase = Phase::Transcribing;
    fin.ui.dictation.anchor = fin.composer_ref().text().len();
    fin.effects.clear();
    press(&mut fin, &["end"]);
    assert_eq!(fin.ui.dictation.phase, Phase::Transcribing);
    assert!(!fin
        .effects
        .contains(&Effect::Dictation(CaptureCommand::Cancel {
            generation: gen
        })));

    // 6. Printable key before any preview arrives stops gracefully (instead of cancelling),
    // and further edits while finalizing preserve the final transcript and both typed keys.
    let mut early = app();
    early
        .composer()
        .set_text(key_stop["draft"].as_str().unwrap());
    let gen = early.ui.dictation.begin(SESSION.to_owned());
    early.ui.dictation.phase = Phase::Recording;
    early.ui.dictation.anchor = early.composer_ref().text().len();
    early.effects.clear();
    press(&mut early, &["x"]);
    assert_eq!(early.ui.dictation.phase, Phase::Stopping);
    assert!(!early.ui.dictation.send_after);
    assert!(early
        .effects
        .contains(&Effect::Dictation(CaptureCommand::Stop { generation: gen })));
    assert!(!early
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Dictation(CaptureCommand::Cancel { .. }))));
    press(&mut early, &["y"]);
    assert_eq!(early.ui.dictation.phase, Phase::Stopping);
    press(&mut early, &["esc"]);
    assert_eq!(early.ui.dictation.phase, Phase::Idle);
    assert!(!early.ui.dictation.send_after);
    early.apply_capture_event(CaptureEvent::Stopped {
        generation: gen,
        seconds: scenario["minSeconds"].as_f64().unwrap(),
        wav: vec![],
    });
    assert_eq!(early.ui.dictation.phase, Phase::Idle);
    early.apply_done(ActionDone {
        call: ApiCall::VoiceTranscribe {
            generation: gen,
            partial: false,
            wav: vec![],
        },
        result: Ok(Done {
            transcript: Some(key_stop["preview"].as_str().unwrap().into()),
            ..Done::default()
        }),
    });
    assert_eq!(early.ui.dictation.phase, Phase::Idle);
    assert_eq!(
        early.composer_ref().text(),
        format!("{}xy", key_stop["draft"].as_str().unwrap())
    );
    assert!(!early
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { .. }))));
}

#[test]
fn absent_stt_status_requires_repository_and_size_consent() {
    let mut a = app();
    let generation = a.ui.dictation.begin(SESSION.to_owned());
    a.apply_done(ActionDone {
        call: ApiCall::VoiceStatus { generation },
        result: Ok(Done {
            voice: Some(serde_json::json!({
                "stt": {
                    "state": "absent",
                    "repo": "moondream/parakeet-redux",
                    "size": 179_005_408
                }
            })),
            ..Done::default()
        }),
    });
    assert_eq!(a.ui.dictation.phase, Phase::Consent);
    let dialog = a.ui.dialog.as_ref().unwrap();
    let body = dialog.body.join(" ");
    assert!(body.contains("moondream/parakeet-redux"));
    assert!(body.contains("179 MB"));
    assert!(a.effects.is_empty(), "the model download waits for consent");

    press(&mut a, &["right", "enter"]);
    assert_eq!(a.ui.dictation.phase, Phase::Downloading);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Api(ApiCall::VoiceDownload { generation: got })) if *got == generation
    ));
}

#[test]
fn stt_ready_progress_wins_a_race_with_the_status_request() {
    let mut a = app();
    press(&mut a, &["ctrl+d"]);
    let generation = a.ui.dictation.generation;
    let log_generation = a.state.model.generation.as_deref().unwrap();
    let event = serde_json::json!({
        "id": 100_000,
        "cursor": format!("{log_generation}:100000"),
        "type": "voice.progress",
        "time": 1.0,
        "data": {"model":"stt", "state":"ready", "bytes_done":179_005_408, "bytes_total":179_005_408}
    });
    let Frame::Event(event) = Frame::from_value("voice.progress", None, &event).unwrap() else {
        panic!("expected a durable voice progress event");
    };
    a.apply_sync(SyncMsg::Event(event));
    assert_eq!(a.ui.dictation.generation, generation);
    assert_eq!(a.ui.dictation.phase, Phase::Starting);
    assert!(a
        .effects
        .contains(&Effect::Api(ApiCall::VoicePrepare { generation })));
    assert!(a.effects.contains(&Effect::DictationLoadingCue(true)));
    assert!(!a
        .effects
        .contains(&Effect::Dictation(CaptureCommand::Start { generation })));
}

#[test]
fn dictation_prepares_before_capture_and_ignores_cancelled_loads() {
    for (state, cold) in [("ready", true), ("loaded", false)] {
        let mut a = app();
        let generation = a.ui.dictation.begin(SESSION.to_owned());
        a.apply_done(ActionDone {
            call: ApiCall::VoiceStatus { generation },
            result: Ok(Done {
                voice: Some(serde_json::json!({"stt": {"state": state}})),
                ..Done::default()
            }),
        });
        assert_eq!(a.ui.dictation.phase, Phase::Starting);
        assert_eq!(a.effects.contains(&Effect::DictationLoadingCue(true)), cold);
        assert!(a
            .effects
            .contains(&Effect::Api(ApiCall::VoicePrepare { generation })));
        assert!(!a
            .effects
            .contains(&Effect::Dictation(CaptureCommand::Start { generation })));
        a.effects.clear();
        a.apply_done(ActionDone {
            call: ApiCall::VoicePrepare { generation },
            result: Ok(Done::default()),
        });
        assert!(a.effects.contains(&Effect::DictationLoadingCue(false)));
        assert!(a
            .effects
            .contains(&Effect::Dictation(CaptureCommand::Start { generation })));

        a.effects.clear();
        a.ui.dictation.cancel();
        a.apply_done(ActionDone {
            call: ApiCall::VoicePrepare { generation },
            result: Ok(Done::default()),
        });
        assert!(a.effects.is_empty());
    }
}

#[test]
fn live_words_sit_inside_the_composer_and_a_square_marks_recording() {
    let mut a = app();
    a.composer().set_text("typed text");
    a.ui.dictation.begin(SESSION.to_owned());
    a.ui.dictation.anchor = "typed".len();
    a.ui.dictation.phase = Phase::Recording;
    a.ui.dictation.preview = "pending words".into();
    let (_, rows) = draw(&mut a, 120, 36);
    let frame = rows.join("\n");
    assert!(frame.contains("typed pending words text"), "{frame}");
    assert!(!frame.contains("REC"), "{frame}");
    assert!(frame.contains('■'), "{frame}");
    assert_eq!(
        a.composer_ref().text(),
        "typed text",
        "the draft itself is untouched"
    );
}

/// Writes an SVG snapshot of a simulated recording state when `I4_SHOTS` is set.
/// It exercises the real Ratatui renderer without requiring a microphone.
#[test]
#[ignore]
fn dictation_strip_shot() {
    let Ok(dir) = std::env::var("I4_SHOTS") else {
        return;
    };
    let mut a = app();
    a.composer().set_text("typed draft stays editable");
    a.ui.dictation.begin(SESSION.to_owned());
    a.ui.dictation.phase = Phase::Recording;
    a.ui.dictation.levels.extend([
        0.02, 0.06, 0.18, 0.48, 0.83, 0.5, 0.21, 0.08, 0.28, 0.72, 0.4, 0.12,
    ]);
    a.ui.dictation.preview = "A pending transcript preview".into();
    let (buf, _) = draw(&mut a, 120, 36);
    let (fg, bg) = nexus_tui::svg::page_colors(false);
    std::fs::write(
        format!("{dir}/dictation-strip-120x36.svg"),
        nexus_tui::svg::to_svg(&buf, fg, bg),
    )
    .unwrap();
}

/// Writes an SVG snapshot of a collapsed paste in a user message when `PASTE_SHOTS` is set.
#[test]
#[ignore]
fn paste_message_shot() {
    let Ok(dir) = std::env::var("PASTE_SHOTS") else {
        return;
    };
    let mut a = app();
    let log = "2026-11-02 10:00:01 INFO  worker started\n\
         2026-11-02 10:00:02 INFO  connected to Core\n\
         2026-11-02 10:00:03 WARN  retrying request after timeout\n\
         2026-11-02 10:00:04 ERROR request failed: connection reset\n\
         2026-11-02 10:00:05 INFO  reconnecting in 250 ms\n\
         2026-11-02 10:00:06 INFO  connected to Core\n\
         2026-11-02 10:00:07 INFO  worker ready";
    a.state
        .model
        .selected
        .as_mut()
        .unwrap()
        .messages
        .push(nexus_tui::api::Message {
            id: "m_paste".into(),
            session_id: SESSION.into(),
            seq: 999,
            created: 1.0,
            role: "user".into(),
            parts: vec![
                serde_json::json!({"type": "text", "text": "Summarise this log:", "origin": null, "raw": null}),
                serde_json::json!({"type": "text", "text": log, "origin": null, "raw": null, "collapsed": true}),
            ],
            delivery: None,
            origin: None,
            notices: Vec::new(),
        });
    let (buf, _) = draw(&mut a, 140, 44);
    let (fg, bg) = nexus_tui::svg::page_colors(false);
    std::fs::write(
        format!("{dir}/paste-message-140x44.svg"),
        nexus_tui::svg::to_svg(&buf, fg, bg),
    )
    .unwrap();
}

#[test]
fn every_vocabulary_term_is_known_to_this_client() {
    let a = app();
    for t in &a.manifest.vocabulary.terms {
        assert!(a.term(t).is_some(), "term {t} not implemented");
    }
}

#[test]
fn settings_shows_every_row_note_under_its_label_in_a_bigger_modal() {
    let mut a = app();
    press(&mut a, &["ctrl+,"]);
    let (_, rows) = draw(&mut a, 160, 48);
    let widest = rows
        .iter()
        .filter_map(|r| r.find("Settings").map(|_| r.trim_end().chars().count()))
        .max()
        .unwrap_or(0);
    assert!(widest > 88, "Settings is wider than the old 88 columns");
    let section = a.settings_section().expect("a section");
    let text = rows.join("\n");
    assert!(text.contains(&section.label));
    for row in section.row.iter().filter(|r| r.for_tui()) {
        let first = row.note.split_whitespace().next().unwrap_or("");
        assert!(!first.is_empty(), "row {} has a note", row.id);
        let at = rows.iter().position(|r| r.contains(&row.label));
        let Some(at) = at else { continue };
        assert!(
            rows[at + 1].contains(first),
            "note of {} sits under its label",
            row.id
        );
    }
}

#[test]
fn settings_navigation_follows_the_manifest_order() {
    let mut a = app();
    press(&mut a, &["ctrl+,"]);
    let labels: Vec<String> = a
        .settings_sections()
        .into_iter()
        .map(|section| section.label)
        .collect();
    let sections = a.manifest.settings_for_tui();
    let manifest: Vec<String> = a
        .manifest
        .settings
        .rail
        .iter()
        .flat_map(|group| &group.sections)
        .filter_map(|id| sections.iter().find(|s| &s.id == id))
        .filter(|s| s.page || !s.row.is_empty())
        .map(|s| s.label.clone())
        .collect();
    assert_eq!(labels, manifest);
    let (_, rows) = draw(&mut a, 120, 36);
    assert!(rows.join("\n").contains("Appearance"));
    // The rail moves first, Enter moves into the pane, Esc steps back, then closes.
    press(&mut a, &["down", "down"]);
    assert_eq!(a.ui.settings_section, "notifications");
    press(&mut a, &["enter"]);
    assert!(!a.ui.settings_nav_focus);
    press(&mut a, &["esc"]);
    assert!(a.ui.settings_nav_focus);
    assert_eq!(a.ui.view, View::Settings);
    press(&mut a, &["esc"]);
    assert_eq!(a.ui.view, View::Session);
    assert_eq!(a.ui.tab, Tab::Sessions);
}

#[test]
fn searching_for_a_page_then_entering_opens_that_page() {
    let mut a = app();
    a.state.providers = vec![serde_json::json!({
        "id": "codex", "label": "Codex", "connected": true, "methods": ["device"]
    })];
    a.execute("app.settings");
    press(&mut a, &["/"]);
    typing(&mut a, "providers");
    press(&mut a, &["enter"]);
    assert_eq!(a.settings_open_page().as_deref(), Some("providers"));
    assert!(a.ui.settings_search.text().is_empty());
    assert_eq!(a.ui.view, View::Settings);
    let (_, frame) = draw(&mut a, 120, 36);
    assert!(frame.join("\n").contains("Codex"));
}

#[test]
fn appearance_groups_do_not_change_setting_navigation() {
    let mut a = app();
    a.execute("app.settings");
    a.ui.settings_section = "appearance".into();
    let items = a.settings_items();
    let headings: Vec<_> = items
        .iter()
        .filter_map(|item| match item {
            SettingsItem::Heading(label) => Some(label.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        headings,
        [
            "Appearance",
            "Display",
            "Workspace and timeline",
            "Sessions"
        ]
    );
    let rows = a.settings_rows();
    assert!(rows
        .iter()
        .all(|i| matches!(items[*i], SettingsItem::Row { .. })));
    assert!(
        matches!(&items[rows[0]], SettingsItem::Row { row, .. } if row.id == "appearance.theme")
    );
    let (_, frame) = draw(&mut a, 170, 50);
    let screen = frame.join("\n");
    assert!(screen.contains("Display"), "{screen}");
    assert!(screen.contains("Workspace and timeline"), "{screen}");
}

#[test]
fn grouped_settings_render_one_heading_per_group_with_consecutive_rows() {
    let mut a = app();
    a.execute("app.settings");
    let sections = a.manifest.settings_for_tui();
    let mut seen_group = false;
    for section in sections.iter().filter(|s| !s.page) {
        a.ui.settings_section = section.id.clone();
        let items = a.settings_items();
        let mut expected = vec![section.label.clone()];
        let mut last: Option<&str> = None;
        for row in &section.row {
            if !a.settings_row_visible(row) {
                continue;
            }
            if let Some(group) = row.group.as_deref() {
                if last != Some(group) && group != section.label {
                    expected.push(group.to_owned());
                }
            }
            last = row.group.as_deref();
        }
        let headings: Vec<String> = items
            .iter()
            .filter_map(|item| match item {
                SettingsItem::Heading(label) => Some(label.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(headings, expected, "section {}", section.id);
        let groups = section.row.iter().filter_map(|r| r.group.as_deref());
        let distinct: std::collections::BTreeSet<_> = groups.clone().collect();
        seen_group |= !distinct.is_empty();
        // A group heading is never repeated back-to-back.
        for pair in headings.windows(2) {
            assert_ne!(pair[0], pair[1], "repeated heading in {}", section.id);
        }
    }
    assert!(seen_group, "the manifest has grouped settings to check");
}

#[test]
fn the_tools_grid_edits_with_enter_then_left_right_and_toggles_with_enter() {
    let mut a = app();
    a.state.config = Some(serde_json::json!({
        "revision": "cfg-1",
        "values": {"tools": {"disabled": []}}
    }));
    a.execute("app.settings");
    a.ui.settings_section = "tools".into();
    a.ui.settings_nav_focus = false;
    let (buffer, lines) = draw(&mut a, 170, 50);
    let label_color = |label: &str| {
        let (y, x) = lines
            .iter()
            .enumerate()
            .find_map(|(y, line)| line.find(label).map(|x| (y, x)))
            .unwrap();
        buffer[(x as u16, y as u16)].fg
    };
    assert_eq!(
        label_color("Phone app (PWA)"),
        label_color("Web search service")
    );
    let rows = a.settings_rows();
    let items = a.settings_items();
    a.ui.settings_row = rows
        .iter()
        .position(
            |at| matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == "tools.defaults"),
        )
        .unwrap();
    press(&mut a, &["right"]);
    assert_eq!(a.ui.tool_cursor, 0, "Right alone does not move the grid");
    press(&mut a, &["enter", "right"]);
    assert_eq!(a.ui.tool_cursor, 1);
    press(&mut a, &["enter"]);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Sync(nexus_tui::sync::Command::PatchConfig { path, value, .. }))
            if path == "tools.disabled" && value == &serde_json::json!(["grep"])
    ));
    let (_, frame) = draw(&mut a, 120, 36);
    let text = frame.join("\n");
    assert!(text.contains("[●grep]"), "{text}");
}

#[test]
fn phone_app_status_events_and_toggle() {
    let mut a = app();
    a.state.config =
        Some(serde_json::json!({"revision":"cfg-1", "values":{"pwa":{"enabled":false}}}));
    a.execute("app.settings");
    assert!(a.effects.iter().any(|e| matches!(
        e,
        Effect::Api(nexus_tui::actions::ApiCall::PwaServiceStatus)
    )));
    for (i, (state, expected)) in [
        ("off", "Off"),
        ("building", "Building the phone app…"),
        ("starting", "Starting…"),
        ("running", "https://phone.example"),
        ("failed", "Build failed"),
    ]
    .into_iter()
    .enumerate()
    {
        let event = global_event(
            &a,
            1000 + i as i64,
            "pwa.changed",
            serde_json::json!({"id":"pwa", "state":state, "url":"https://phone.example", "error":"Build failed", "note":"Use Safari"}),
        );
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(event));
        assert_eq!(a.pwa_status_lines()[0], expected);
        if state == "running" {
            assert_eq!(a.pwa_status_lines()[1], "Use Safari");
        }
    }
    a.ui.settings_section = "tools".into();
    a.ui.settings_nav_focus = false;
    let rows = a.settings_rows();
    let items = a.settings_items();
    a.ui.settings_row = rows
        .iter()
        .position(
            |at| matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == "tools.pwa"),
        )
        .unwrap();
    a.effects.clear();
    press(&mut a, &["enter"]);
    assert!(a.effects.iter().any(|e| matches!(e, Effect::Sync(nexus_tui::sync::Command::PatchConfig { revision, path, value }) if revision == "cfg-1" && path == "pwa.enabled" && value == &serde_json::json!(true))));
}

#[test]
#[ignore]
fn phone_app_running_screenshot() {
    let Ok(dir) = std::env::var("PWA_SHOTS") else {
        return;
    };
    let mut a = app();
    a.state.config =
        Some(serde_json::json!({"revision":"cfg-1", "values":{"pwa":{"enabled":true}}}));
    a.execute("app.settings");
    a.ui.settings_section = "tools".into();
    a.ui.settings_nav_focus = false;
    a.ui.pwa_service = Some(
        serde_json::json!({"id":"pwa", "state":"running", "url":"https://nexus.example.ts.net", "note":"Available over Tailscale"}),
    );
    draw(&mut a, 170, 50);
    let buffer = nexus_tui::render::render_buffer(&mut a, 170, 50);
    let (fg, bg) = nexus_tui::svg::page_colors(false);
    std::fs::write(
        format!("{dir}/pwa-running.svg"),
        nexus_tui::svg::to_svg(&buffer, fg, bg),
    )
    .unwrap();
}

#[test]
fn unavailable_settings_are_not_shipped() {
    let a = app();
    let ids: Vec<String> = a
        .manifest
        .settings
        .section
        .iter()
        .flat_map(|section| {
            std::iter::once(section.id.clone()).chain(section.row.iter().map(|row| row.id.clone()))
        })
        .collect();
    for gone in [
        "skills",
        "skills.list",
        "providers.add_custom",
        "mcp.servers",
        "dictation.engine",
        "notifications.waiting",
        "appearance.font_size",
    ] {
        assert!(!ids.iter().any(|id| id == gone), "{gone} is still shipped");
    }
}

#[test]
fn failed_new_session_send_restores_the_originating_projects_draft() {
    let mut a = app();
    a.run_command("session.new");
    a.ui.project = Some("other-project".into());
    a.composer().set_text("other draft");
    a.apply_done(ActionDone {
        call: ApiCall::NewAndPrompt {
            project: "original-project".into(),
            text: "failed prompt".into(),
            images: Vec::new(),
            pastes: Vec::new(),
            fields: serde_json::json!({}),
            draft: None,
        },
        result: Err("offline".into()),
    });
    assert_eq!(a.composer_ref().text(), "other draft");
    a.ui.project = Some("original-project".into());
    assert_eq!(a.composer_ref().text(), "failed prompt");
}

#[test]
fn session_actions_are_wired_to_the_api() {
    use nexus_tui::actions::ApiCall;
    let mut a = app();
    typing(&mut a, "hello there");
    press(&mut a, &["enter"]);
    assert!(
        matches!(a.effects.pop(), Some(Effect::Api(ApiCall::Prompt { text, .. })) if text == "hello there")
    );
    assert!(a.composer_ref().is_empty());
    // failed send puts the draft back
    a.apply_done(nexus_tui::actions::ActionDone {
        call: ApiCall::Prompt {
            pending_id: None,
            unarchive: None,
            mode: "send".into(),
            images: Vec::new(),
            pastes: Vec::new(),
            session: SESSION.into(),
            text: "hello there".into(),
            draft: None,
        },
        result: Err("busy".into()),
    });
    assert_eq!(a.composer_ref().text(), "hello there");
    assert!(a
        .ui
        .alerts
        .toasts
        .last()
        .unwrap()
        .text
        .contains("Send failed"));
    // rename, archive
    a.execute("session.archive");
    assert!(matches!(
        a.effects.pop(),
        Some(Effect::Api(ApiCall::Archive { archived: true, .. }))
    ));
    // delete asks first and names the damage
    a.execute("session.delete");
    assert!(a.effects.is_empty());
    assert_eq!(
        a.ui.dialog.as_ref().unwrap().button,
        0,
        "the safe choice is focused"
    );
    press(&mut a, &["right", "enter"]);
    let delete_call = match a.effects.pop() {
        Some(Effect::Api(call @ ApiCall::Delete { .. })) => call,
        other => panic!("expected Delete, got {other:?}"),
    };
    a.apply_done(nexus_tui::actions::ActionDone {
        call: delete_call,
        result: Ok(nexus_tui::actions::Done::default()),
    });
    assert!(a.ui.dialog.is_none());
    // continue after a cut-short turn: the last message is not an assistant's
    // slash command runs the same command
    a.composer().set_text("/rename New title");
    press(&mut a, &["enter"]);
    assert!(
        matches!(a.effects.pop(), Some(Effect::Api(ApiCall::Rename { title, .. })) if title == "New title")
    );
}

#[test]
fn composer_paste_selection_undo_and_send_preserve_full_text() {
    use nexus_tui::actions::ApiCall;
    let mut a = app();
    a.effects.clear();
    let pasted = format!("first line\nsecond line\n{}", "third line ".repeat(48));
    a.handle_paste(&pasted);
    assert!(a.composer_ref().text().contains("Pasted ~"));
    assert_eq!(a.composer_ref().expanded_text(), pasted);
    press(&mut a, &["ctrl+z"]);
    assert!(a.composer_ref().is_empty());
    press(&mut a, &["ctrl+y"]);
    assert_eq!(a.composer_ref().expanded_text(), pasted);
    let marker = a.composer_ref().text();
    press(&mut a, &["backspace"]);
    assert!(a.composer_ref().is_empty());
    press(&mut a, &["ctrl+z"]);
    assert_eq!(a.composer_ref().text(), marker);
    assert_eq!(a.composer_ref().expanded_text(), pasted);
    press(&mut a, &["enter"]);
    assert!(a.effects.iter().any(
        |e| matches!(e, Effect::Api(ApiCall::Prompt { text, pastes, .. })
            if text == &marker && pastes == &vec![(marker.clone(), pasted.to_owned())])
    ));

    let mut a = app();
    typing(&mut a, "hello");
    press(&mut a, &["shift+left", "shift+left"]);
    assert!(a.composer_ref().selection().is_some());
    typing(&mut a, "!");
    assert_eq!(a.composer_ref().text(), "hel!");
    press(&mut a, &["ctrl+z"]);
    assert_eq!(a.composer_ref().text(), "hello");
    press(&mut a, &["end", "shift+left", "shift+left", "ctrl+c"]);
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Copy(text) if text == "lo")));
}

#[test]
fn short_multiline_pastes_stay_inline() {
    let mut a = app();
    let pasted = "one\ntwo\nthree";
    a.handle_paste(pasted);
    assert_eq!(a.composer_ref().text(), pasted);
    assert_eq!(a.composer_ref().expanded_text(), pasted);
    assert!(a.composer_ref().pastes().is_empty());
}

#[test]
fn composer_moves_and_selects_by_word() {
    let mut a = app();
    a.composer().set_text("one two three");
    press(&mut a, &["alt+left", "alt+shift+left"]);
    assert_eq!(a.composer_ref().selected_text().as_deref(), Some("two "));
    typing(&mut a, "new ");
    assert_eq!(a.composer_ref().text(), "one new three");
    let mut a = app();
    a.composer().set_text("one two three");
    press(&mut a, &["ctrl+shift+left"]);
    assert_eq!(a.composer_ref().selected_text().as_deref(), Some("three"));
    press(&mut a, &["ctrl+shift+right"]);
    assert_eq!(a.composer_ref().selected_text(), None);
    press(&mut a, &["ctrl+left", "ctrl+shift+right"]);
    assert_eq!(a.composer_ref().selected_text().as_deref(), Some("three"));
}

#[test]
fn composer_cmd_arrows_move_and_select_to_line_edges() {
    let mut a = app();
    a.composer().set_text("first line\nsecond line\nthird line");
    press(&mut a, &["up", "cmd+left", "cmd+shift+right"]);
    assert_eq!(
        a.composer_ref().selected_text().as_deref(),
        Some("second line")
    );
    press(&mut a, &["cmd+right", "cmd+shift+left"]);
    assert_eq!(
        a.composer_ref().selected_text().as_deref(),
        Some("second line")
    );
}

#[test]
fn failed_send_keeps_a_nonempty_composer() {
    use nexus_tui::actions::{ActionDone, ApiCall};
    let mut a = app();
    typing(&mut a, "sent");
    press(&mut a, &["enter"]);
    let pending = format!("first\nsecond\nthird{}", " line".repeat(100));
    a.handle_paste(&pending);
    a.apply_done(ActionDone {
        call: ApiCall::Prompt {
            pending_id: None,
            unarchive: None,
            mode: "send".into(),
            images: Vec::new(),
            pastes: Vec::new(),
            session: SESSION.into(),
            text: "sent".into(),
            draft: None,
        },
        result: Err("offline".into()),
    });
    assert_eq!(a.composer_ref().expanded_text(), pending);
}

#[test]
fn sent_draft_history_restores_the_unsent_draft() {
    let mut a = app();
    typing(&mut a, "first prompt");
    press(&mut a, &["enter"]);
    typing(&mut a, "unsent");
    press(&mut a, &["up"]);
    assert_eq!(a.composer_ref().text(), "first prompt");
    press(&mut a, &["down"]);
    assert_eq!(a.composer_ref().text(), "unsent");
}

#[test]
fn ctrl_c_clears_the_draft_and_up_recalls_it() {
    let mut a = app();
    let pasted = format!("one\ntwo\nthree{}", " four".repeat(120));
    a.handle_paste(&pasted);
    press(&mut a, &["ctrl+c"]);
    assert!(a.composer_ref().is_empty());
    assert!(!a.effects.iter().any(|e| matches!(e, Effect::Quit)));
    press(&mut a, &["up"]);
    assert_eq!(a.composer_ref().expanded_text(), pasted);
    assert!(!a.effects.iter().any(|e| matches!(e, Effect::Quit)));
}

#[test]
fn ctrl_c_twice_quits_within_the_window() {
    let mut a = app();
    press(&mut a, &["ctrl+c"]);
    assert!(!a.effects.iter().any(|e| matches!(e, Effect::Quit)));
    assert!(a
        .ui
        .alerts
        .toasts
        .iter()
        .any(|toast| toast.text == "Press Ctrl+C again to quit"));
    press(&mut a, &["ctrl+c"]);
    assert!(a.effects.iter().any(|e| matches!(e, Effect::Quit)));

    // Clearing a draft is the first press; the next one quits.
    let mut a = app();
    typing(&mut a, "draft");
    press(&mut a, &["ctrl+c", "ctrl+c"]);
    assert!(a.effects.iter().any(|e| matches!(e, Effect::Quit)));

    // A slow second press only arms the quit again.
    let mut a = app();
    press(&mut a, &["ctrl+c"]);
    a.clock += std::time::Duration::from_secs(3);
    press(&mut a, &["ctrl+c"]);
    assert!(!a.effects.iter().any(|e| matches!(e, Effect::Quit)));
}

#[test]
fn mouse_drag_selects_composer_text_for_copy() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut a = app();
    typing(&mut a, "hello world");
    let (_, _) = draw(&mut a, 120, 36);
    let x = a.regions.composer.x + 4;
    let y = a.regions.composer.y + 2;
    for (kind, column) in [
        (MouseEventKind::Down(MouseButton::Left), x + 6),
        (MouseEventKind::Drag(MouseButton::Left), x + 10),
        (MouseEventKind::Up(MouseButton::Left), x + 10),
    ] {
        a.handle_mouse(MouseEvent {
            kind,
            column,
            row: y,
            modifiers: KeyModifiers::NONE,
        });
    }
    a.effects.clear();
    press(&mut a, &["ctrl+c"]);
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Copy(text) if text == "worl")));
}

#[test]
fn history_keeps_expanded_pastes_and_is_scoped_to_each_session() {
    let mut a = app();
    let first = format!("one\ntwo\nthree{}", " one".repeat(125));
    a.handle_paste(&first);
    press(&mut a, &["enter"]);
    let scratch = format!("new\npending\npaste{}", " new".repeat(125));
    a.handle_paste(&scratch);
    press(&mut a, &["up"]);
    assert_eq!(a.composer_ref().expanded_text(), first);
    press(&mut a, &["down"]);
    assert_eq!(a.composer_ref().expanded_text(), scratch);
    a.state.model.select(None);
    assert!(!a.composer_ref().has_history());
    a.open_session(SESSION);
    assert_eq!(a.composer_ref().expanded_text(), scratch);
}

#[test]
fn mouse_drag_uses_display_cells_and_keeps_wide_graphemes_whole() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut a = app();
    typing(&mut a, "a日本b");
    let (_, _) = draw(&mut a, 120, 36);
    let x = a.regions.composer.x + 4;
    let y = a.regions.composer.y + 2;
    for (kind, column) in [
        (MouseEventKind::Down(MouseButton::Left), x + 1),
        (MouseEventKind::Drag(MouseButton::Left), x + 5),
        (MouseEventKind::Up(MouseButton::Left), x + 5),
    ] {
        a.handle_mouse(MouseEvent {
            kind,
            column,
            row: y,
            modifiers: KeyModifiers::NONE,
        });
    }
    assert_eq!(a.composer_ref().selected_text().as_deref(), Some("日本"));
}

#[test]
fn mouse_drag_maps_to_the_scrolled_composer_viewport() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut a = app();
    a.composer().set_text(
        &(1..=12)
            .map(|n| format!("line{n:02}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let (_, _) = draw(&mut a, 120, 36);
    let x = a.regions.composer.x + 4;
    let y = a.regions.composer.y + 2;
    for (kind, row, column) in [
        (MouseEventKind::Down(MouseButton::Left), y, x),
        (MouseEventKind::Drag(MouseButton::Left), y + 1, x + 3),
        (MouseEventKind::Up(MouseButton::Left), y + 1, x + 3),
    ] {
        a.handle_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
    }
    assert_eq!(
        a.composer_ref().selected_text().as_deref(),
        Some("line05\nlin")
    );
}

/// Feed one stored event for `session` (ids continue the fixture's log).
fn feed(a: &mut nexus_tui::app::App, id: u64, kind: &str, session: &str, data: &str) {
    let sse = format!(
        "id: log_c915bfc9b6d826c4:{id}\nevent: {kind}\ndata: {{\"id\": {id}, \"seq\": {id}, \"time\": 0, \"type\": \"{kind}\", \"session_id\": \"{session}\", \"data\": {data}, \"cursor\": \"log_c915bfc9b6d826c4:{id}\"}}\n\n"
    );
    for e in common::events(&sse) {
        a.apply_sync(nexus_tui::sync::SyncMsg::Event(e));
    }
}

#[test]
fn terminal_notifications_fire_only_for_sessions_out_of_view() {
    let mut a = app(); // viewing SESSION
    a.ui.sound = false; // this test is about terminal notifications
    feed(
        &mut a,
        17,
        "session.created",
        "ses_2",
        r#"{"id": "ses_2", "title": "Other", "agent": "build"}"#,
    );
    a.effects.clear();
    let approval =
        r#"{"id": "per_2", "session_id": "ses_2", "tool": "bash", "call_id": "c", "args": {}}"#;
    let waiting = Effect::Notify("Nexus: Other needs approval".into());

    // the default is waiting only: another session's approval is announced
    assert_eq!(a.ui.notify, Notify::Waiting);
    feed(&mut a, 18, "permission.asked", "ses_2", approval);
    assert!(a.effects.contains(&waiting), "{:?}", a.effects);

    // the session in view is never announced
    a.effects.clear();
    feed(
        &mut a,
        19,
        "permission.asked",
        common::SESSION,
        r#"{"id": "per_3", "session_id": "ses_1a17de160eccc428a38", "tool": "bash", "call_id": "d", "args": {}}"#,
    );
    assert!(
        !a.effects.iter().any(|e| matches!(e, Effect::Notify(_))),
        "{:?}",
        a.effects
    );

    // off announces nothing
    a.ui.notify = Notify::Off;
    a.effects.clear();
    feed(
        &mut a,
        20,
        "question.asked",
        "ses_2",
        r#"{"id": "qst_2", "session_id": "ses_2", "call_id": "e", "created": 0, "questions": []}"#,
    );
    assert!(a.effects.is_empty(), "{:?}", a.effects);

    // waiting only: a finished turn is not announced
    a.ui.notify = Notify::Waiting;
    feed(
        &mut a,
        21,
        "turn_end",
        "ses_2",
        r#"{"type": "turn_end", "stop": "end_turn", "steps": 1}"#,
    );
    assert!(a.effects.is_empty(), "{:?}", a.effects);

    // all: finished turns and errors are announced too
    a.ui.notify = Notify::All;
    feed(
        &mut a,
        22,
        "turn_end",
        "ses_2",
        r#"{"type": "turn_end", "stop": "end_turn", "steps": 1}"#,
    );
    assert!(a
        .effects
        .contains(&Effect::Notify("Nexus: Other finished".into())));
    feed(
        &mut a,
        23,
        "session.error",
        "ses_2",
        r#"{"message": "boom"}"#,
    );
    assert!(a
        .effects
        .contains(&Effect::Notify("Nexus: Other failed".into())));
}

#[test]
fn completion_sound_follows_root_turn_not_subagent_or_tree_idle() {
    use nexus_tui::app::Sound;
    let mut a = app();
    feed(
        &mut a,
        17,
        "session.created",
        "root_sound",
        r#"{"id":"root_sound","title":"Root","agent":"build"}"#,
    );
    feed(
        &mut a,
        18,
        "session.created",
        "child_sound",
        r#"{"id":"child_sound","title":"Child","agent":"build","parent_id":"root_sound"}"#,
    );
    feed(
        &mut a,
        19,
        "session.status",
        "child_sound",
        r#"{"status":"busy","turn_id":"child_turn"}"#,
    );
    a.effects.clear();
    feed(
        &mut a,
        20,
        "session.status",
        "child_sound",
        r#"{"status":"idle","turn_id":"child_turn"}"#,
    );
    feed(
        &mut a,
        21,
        "session.status",
        "root_sound",
        r#"{"status":"idle"}"#,
    );
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Sound(Sound::Finished))));
    feed(
        &mut a,
        22,
        "session.status",
        "child_sound",
        r#"{"status":"busy","turn_id":"child_turn_2"}"#,
    );
    feed(
        &mut a,
        23,
        "session.status",
        "root_sound",
        r#"{"status":"busy","turn_id":"root_turn"}"#,
    );
    a.effects.clear();
    feed(
        &mut a,
        24,
        "session.status",
        "root_sound",
        r#"{"status":"busy","turn_id":"root_turn","turn_finished":true}"#,
    );
    // The root's own turn ended but a subagent still runs: no cue yet.
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Sound(Sound::Finished))));
    feed(
        &mut a,
        25,
        "session.status",
        "root_sound",
        r#"{"status":"idle"}"#,
    );
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Sound(Sound::Finished))));
}

#[test]
fn terminal_notifications_ignore_subagent_events() {
    let mut a = app();
    a.ui.sound = false;
    a.ui.notify = Notify::All;
    feed(
        &mut a,
        17,
        "session.created",
        "ses_2",
        r#"{"id":"ses_2","title":"Other","agent":"build"}"#,
    );
    feed(
        &mut a,
        18,
        "session.created",
        "ses_child",
        r#"{"id":"ses_child","title":"Child","agent":"build","parent_id":"ses_2"}"#,
    );
    feed(
        &mut a,
        19,
        "session.created",
        "ses_grandchild",
        r#"{"id":"ses_grandchild","title":"Grandchild","agent":"build","parent_id":"ses_child"}"#,
    );
    a.effects.clear();
    for (id, kind, session, data) in [
        (
            20,
            "permission.asked",
            "ses_child",
            r#"{"id":"per_child","session_id":"ses_child","tool":"bash","call_id":"c","args":{}}"#,
        ),
        (
            21,
            "question.asked",
            "ses_child",
            r#"{"id":"qst_child","session_id":"ses_child","call_id":"d","created":0,"questions":[]}"#,
        ),
        (
            22,
            "turn_end",
            "ses_child",
            r#"{"type":"turn_end","stop":"end_turn","steps":1}"#,
        ),
        (
            23,
            "session.error",
            "ses_grandchild",
            r#"{"message":"boom"}"#,
        ),
    ] {
        feed(&mut a, id, kind, session, data);
        assert!(
            !a.effects.iter().any(|e| matches!(e, Effect::Notify(_))),
            "{kind}: {:?}",
            a.effects
        );
        a.effects.clear();
    }
    feed(
        &mut a,
        24,
        "turn_end",
        "ses_2",
        r#"{"type":"turn_end","stop":"end_turn","steps":1}"#,
    );
    assert!(a
        .effects
        .contains(&Effect::Notify("Nexus: Other finished".into())));
}

#[test]
fn terminal_notifications_setting_has_its_default_and_cycles() {
    assert_eq!(Notify::default(), Notify::Waiting);
    assert_eq!(Notify::Off.label(), "off");
    assert_eq!(Notify::Waiting.label(), "waiting only");
    assert_eq!(Notify::All.label(), "waiting, done and errors");
    assert!(App::settings_wired("notifications.terminal"));
    assert!(App::settings_wired("notifications.sound"));
    assert!(app().ui.sound, "notification sounds are on by default");
}

#[test]
fn sending_without_a_model_keeps_the_draft_and_opens_the_picker() {
    let mut a = app();
    a.state.model.select(None);
    a.state.last_model.clear();
    a.state.agents.clear();
    a.ui.draft.model = None;
    a.composer().set_text("keep this draft");
    a.effects.clear();
    press(&mut a, &["enter"]);
    assert_eq!(a.composer_ref().text(), "keep this draft");
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::NewAndPrompt { .. }))));
    assert!(a
        .inline_list()
        .is_some_and(|l| l.kind == nexus_tui::app::InlineKind::Model));
    assert!(a
        .ui
        .alerts
        .toasts
        .iter()
        .any(|t| t.text == "Pick a model first"));
}

#[test]
fn agent_and_model_chosen_before_a_session_exists_go_into_its_creation() {
    use nexus_tui::actions::ApiCall;
    let mut a = app();
    a.state.model.select(None);
    a.state.agents = vec![
        serde_json::json!({"name": "build", "source": "builtin", "mode": "primary"}),
        serde_json::json!({"name": "plan", "source": "builtin", "mode": "primary"}),
    ];
    a.state.models = vec![serde_json::json!({"ref": "codex/gpt-5", "name": "GPT-5"})];
    a.composer().set_text("/agent");
    press(&mut a, &["enter"]);
    typing(&mut a, "plan");
    press(&mut a, &["enter"]);
    assert_eq!(a.ui.draft.agent.as_deref(), Some("plan"));
    assert_eq!(a.current_agent(), "plan");
    a.composer().set_text("/model");
    press(&mut a, &["enter"]);
    press(&mut a, &["enter"]);
    assert_eq!(a.ui.draft.model.as_deref(), Some("codex/gpt-5"));
    a.effects.clear();
    a.composer().set_text("hello");
    press(&mut a, &["enter"]);
    assert!(a.effects.iter().any(|e| matches!(
        e,
        Effect::Api(ApiCall::NewAndPrompt { fields, .. })
            if fields["agent"] == "plan" && fields["model"] == "codex/gpt-5"
    )));
    assert_eq!(
        a.ui.draft.agent.as_deref(),
        Some("plan"),
        "keep the header stable until Core confirms the message"
    );
    assert!(a.pending_first_prompt().is_some());
}

#[test]
fn a_created_session_has_its_tab_before_its_event_arrives() {
    let mut a = app();
    a.state.model.select(None);
    let session: nexus_tui::api::Session = serde_json::from_value(serde_json::json!({
        "id": "ses_new",
        "project_id": "prj_1a17de160d3c070dfda",
        "directory": "/work/nexus-home/ws",
        "title": "New session",
        "agent": "build",
        "created": 1793113284.8440971,
        "updated": 1793113284.8440971,
        "revision": 1
    }))
    .unwrap();
    a.apply_done(ActionDone {
        call: ApiCall::NewAndPrompt {
            project: "prj_1a17de160d3c070dfda".into(),
            text: "hello".into(),
            images: vec![],
            pastes: Vec::new(),
            fields: serde_json::json!({}),
            draft: None,
        },
        result: Ok(Done {
            open: Some("ses_new".into()),
            session: Some(session),
            ..Done::default()
        }),
    });
    assert!(a.tab_ids().iter().any(|id| id == "ses_new"));
    assert_eq!(a.viewed_root().as_deref(), Some("ses_new"));
}

#[test]
fn the_model_picker_does_not_open_when_the_catalog_arrives() {
    let catalog = |last_model: &str| nexus_tui::sync::SyncMsg::Catalog {
        models: vec![serde_json::json!({"ref": "codex/gpt-5", "name": "GPT-5"})],
        agents: vec![serde_json::json!({"name": "build", "source": "builtin"})],
        source: "models.dev".into(),
        last_model: last_model.into(),
        providers: vec![],
        problems: vec![],
    };
    let models_open = |a: &App| {
        a.ui.overlay.is_none()
            && a.inline_list()
                .is_some_and(|l| l.kind == nexus_tui::app::InlineKind::Model)
    };
    let mut a = app();
    a.state.model.select(None);
    a.apply_sync(catalog(""));
    assert!(!models_open(&a), "does not prompt at launch");
    a.apply_sync(catalog(""));
    assert!(!models_open(&a), "a later catalog does not prompt either");

    let mut a = app();
    a.state.model.select(None);
    a.apply_sync(catalog("codex/gpt-5"));
    assert!(!models_open(&a), "a remembered model is not asked again");
}

#[test]
fn image_paste_sends_an_image_only_prompt_and_restores_it_on_failure() {
    use nexus_tui::actions::ApiCall;
    let mut a = app();
    let mut image = nexus_tui::images::Image::from_png(
        "clipboard.png".into(),
        include_bytes!("../fixtures/clipboard.png"),
    )
    .unwrap();
    a.apply_image_paste(SESSION.into(), Ok(Some(image.clone())));
    let (_, rows) = draw(&mut a, 120, 36);
    let preview_row = rows.iter().position(|row| row.contains("Image A")).unwrap();
    let input_row = rows
        .iter()
        .position(|row| row.contains("[Image A]"))
        .unwrap();
    assert!(
        preview_row < input_row,
        "attachments appear above the composer"
    );
    image.name = "Image A".into();
    press(&mut a, &["enter"]);
    let call = a
        .effects
        .iter()
        .find_map(|e| {
            if let Effect::Api(c @ ApiCall::Prompt { images, text, .. }) = e {
                assert_eq!(images, std::slice::from_ref(&image));
                assert_eq!(text, "[Image A] ");
                Some(c.clone())
            } else {
                None
            }
        })
        .expect("image-only send");
    assert!(a.composer_ref().images.is_empty());
    a.apply_done(nexus_tui::actions::ActionDone {
        call,
        result: Err("offline".into()),
    });
    assert_eq!(a.composer_ref().images, vec![image]);
    press(&mut a, &["backspace"]);
    assert!(a.composer_ref().images.is_empty());
}

#[test]
fn big_pastes_collapse_into_a_marker_and_send_their_text() {
    use nexus_tui::actions::ApiCall;
    let big = (1..=8)
        .map(|i| format!("row {i}: {}", "x".repeat(70)))
        .collect::<Vec<_>>()
        .join("\n");
    let mut a = app();
    a.composer().paste(&big);
    let marker = format!("[Pasted ~{} tokens]", big.chars().count() / 4);
    assert_eq!(a.composer_ref().text(), marker);
    let (_, rows) = draw(&mut a, 120, 40);
    assert!(rows.iter().any(|row| row.contains(&marker)));
    let shown = rows.join("\n");
    assert!(
        !shown.contains("Pasted text"),
        "no composer preview: {shown}"
    );
    press(&mut a, &["enter"]);
    let call = a
        .effects
        .iter()
        .find_map(|e| {
            if let Effect::Api(c @ ApiCall::Prompt { text, pastes, .. }) = e {
                assert_eq!(text, &marker);
                assert_eq!(pastes, &vec![(marker.clone(), big.clone())]);
                Some(c.clone())
            } else {
                None
            }
        })
        .expect("the marker and the full text are sent");
    a.apply_done(nexus_tui::actions::ActionDone {
        call,
        result: Err("offline".into()),
    });
    assert_eq!(
        a.composer_ref().text(),
        marker,
        "a failed send keeps the draft"
    );
    assert_eq!(a.composer_ref().pastes().len(), 1);
    let (_, rows) = draw(&mut a, 120, 40);
    let shown = rows.join("\n");
    assert!(
        shown.contains(&marker) && !shown.contains("Pasted text"),
        "the restored draft keeps its marker, with no preview: {shown}"
    );
}

#[test]
fn labelled_collapsed_parts_are_inline_and_open_their_text() {
    let mut a = app();
    a.state.model.selected.as_mut().unwrap().messages.push(nexus_tui::api::Message {
        id: "m_browser_chip".into(), session_id: SESSION.into(), seq: 999, created: 1.0,
        role: "user".into(),
        parts: vec![
            serde_json::json!({"type":"text", "text":"1. what is this? "}),
            serde_json::json!({"type":"text", "text":"selector: p#mwWg\nouterHTML: <p>Hello</p>", "collapsed":true, "label":"element: p#mwWg"}),
            serde_json::json!({"type":"text", "text":"\n2. make this bigger "}),
            serde_json::json!({"type":"text", "text":"box: 412,90 300×120", "collapsed":true, "label":"region 412,90 300×120"}),
        ],
        delivery: None, origin: Some("browser".into()), notices: Vec::new(),
    });
    let (_, rows) = draw(&mut a, 180, 40);
    let row = rows
        .iter()
        .position(|r| r.contains("1. what is this? [element: p#mwWg]"))
        .unwrap_or_else(|| panic!("first chip is inline: {}", rows.join("\n")));
    assert!(rows
        .iter()
        .any(|r| r.contains("2. make this bigger [region 412,90 300×120]")));
    assert!(!rows.join("\n").contains("outerHTML"));
    let column =
        unicode_width::UnicodeWidthStr::width(&rows[row][..rows[row].find("[element:").unwrap()]);
    click(&mut a, column as u16 + 1, row as u16);
    assert!(
        matches!(a.ui.overlay.as_ref().map(|o| &o.kind), Some(OverlayKind::ContextDetail { title, text, .. }) if title == "element: p#mwWg" && text == "selector: p#mwWg\nouterHTML: <p>Hello</p>")
    );
    press(&mut a, &["esc"]);
    let index =
        a.ui.timeline_blocks
            .iter()
            .position(|b| b.key == "chip:m_browser_chip:3")
            .expect("second chip is selectable");
    a.ui.timeline_sel = Some(index);
    a.ui.focus = nexus_tui::ui::Focus::Timeline;
    press(&mut a, &["enter"]);
    assert!(
        matches!(a.ui.overlay.as_ref().map(|o| &o.kind), Some(OverlayKind::ContextDetail { title, text, .. }) if title == "region 412,90 300×120" && text == "box: 412,90 300×120")
    );
    press(&mut a, &["esc"]);
    draw(&mut a, 120, 40);
    assert!(a
        .ui
        .timeline_blocks
        .iter()
        .any(|b| b.key == "chip:m_browser_chip:1"));
    assert!(a
        .ui
        .timeline_blocks
        .iter()
        .any(|b| b.key == "chip:m_browser_chip:3"));
}

#[test]
fn labelled_chip_identity_and_narrow_truncation() {
    let mut a = app();
    a.state.model.selected.as_mut().unwrap().messages.push(nexus_tui::api::Message {
        id: "m_identity".into(), session_id: SESSION.into(), seq: 999, created: 1.0,
        role: "user".into(), parts: vec![
            serde_json::json!({"type":"text", "text":"ordinary [same] "}),
            serde_json::json!({"type":"text", "text":"first secret", "collapsed":true, "label":"same"}),
            serde_json::json!({"type":"text", "text":"\nnext "}),
            serde_json::json!({"type":"text", "text":"long secret", "collapsed":true, "label":"a very long label that cannot possibly fit in this narrow message body"}),
        ], delivery: None, origin: Some("browser".into()), notices: Vec::new(),
    });
    let (_, rows) = draw(&mut a, 120, 40);
    let shown = rows.join("\n");
    assert!(shown.contains("ordinary [same]"), "{shown}");
    assert!(shown.contains('…'), "long chip truncates: {shown}");
    assert!(a
        .ui
        .timeline_blocks
        .iter()
        .any(|b| b.key == "chip:m_identity:3" && b.target.as_deref() == Some("long secret")));
    let row = rows
        .iter()
        .position(|r| r.contains("ordinary [same]"))
        .unwrap();
    let byte = rows[row].find("[same]").unwrap();
    let column = rows[row][..byte].chars().count();
    click(&mut a, column as u16 + 1, row as u16);
    assert!(
        !matches!(a.ui.overlay.as_ref().map(|o| &o.kind), Some(OverlayKind::ContextDetail { text, .. }) if text == "first secret")
    );
    let index =
        a.ui.timeline_blocks
            .iter()
            .position(|b| b.key == "chip:m_identity:3")
            .unwrap();
    a.ui.timeline_sel = Some(index);
    a.ui.focus = nexus_tui::ui::Focus::Timeline;
    press(&mut a, &["enter"]);
    assert!(
        matches!(a.ui.overlay.as_ref().map(|o| &o.kind), Some(OverlayKind::ContextDetail { text, .. }) if text == "long secret")
    );
}

#[test]
fn a_collapsed_paste_in_a_user_message_opens_in_a_modal() {
    let big = (1..=8)
        .map(|i| format!("row {i}: {}", "x".repeat(70)))
        .collect::<Vec<_>>()
        .join("\n");
    let marker = format!("[Pasted ~{} tokens]", big.chars().count() / 4);
    let mut a = app();
    a.state
        .model
        .selected
        .as_mut()
        .unwrap()
        .messages
        .push(nexus_tui::api::Message {
            id: "m_paste".into(),
            session_id: SESSION.into(),
            seq: 999,
            created: 1.0,
            role: "user".into(),
            parts: vec![
                serde_json::json!({"type": "text", "text": "Summarise this log: ", "origin": null, "raw": null}),
                serde_json::json!({"type": "text", "text": big.clone(), "origin": null, "raw": null, "collapsed": true}),
                serde_json::json!({"type": "text", "text": " and list errors", "origin": null, "raw": null}),
            ],
            delivery: None,
            origin: None,
            notices: Vec::new(),
        });
    let (buf, rows) = draw(&mut a, 180, 40);
    let marker_row = rows
        .iter()
        .position(|row| row.contains(&marker))
        .expect("the collapsed paste shows its marker");
    let line = &rows[marker_row];
    let marker_column = line[..line.find(&marker).unwrap()].chars().count() as u16;
    assert_eq!(
        Some(buf[(marker_column, marker_row as u16)].fg),
        a.theme.fg("interactive.accent").fg,
        "the marker uses the accent colour"
    );
    let text_column = line[..line.find("Summarise").unwrap()].chars().count() as u16;
    assert_eq!(
        buf[(marker_column, marker_row as u16)].bg,
        buf[(text_column, marker_row as u16)].bg,
        "the marker has no chip background"
    );
    assert!(
        !rows.iter().any(|row| row.contains("row 1:")),
        "the pasted text is not shown inline"
    );
    assert!(
        line.find("Summarise this log:").unwrap() < line.find(&marker).unwrap()
            && line.find(&marker).unwrap() < line.find("and list errors").unwrap(),
        "text, marker and text share one row in order: {line:?}"
    );
    let column = line[..line.find(&marker).unwrap()].chars().count() + 3;
    click(&mut a, column as u16, marker_row as u16);
    assert!(
        matches!(
            a.ui.overlay.as_ref().map(|overlay| &overlay.kind),
            Some(OverlayKind::ContextDetail { title, text, .. }) if title == "Pasted text" && text == &big
        ),
        "clicking the marker opens the full text"
    );
    press(&mut a, &["esc"]);
    let index =
        a.ui.timeline_blocks
            .iter()
            .position(|b| b.key == "chip:m_paste:1")
            .expect("the paste marker is selectable");
    a.ui.timeline_sel = Some(index);
    a.ui.focus = Focus::Timeline;
    press(&mut a, &["enter"]);
    assert!(
        matches!(
            a.ui.overlay.as_ref().map(|overlay| &overlay.kind),
            Some(OverlayKind::ContextDetail { title, text, .. }) if title == "Pasted text" && text == &big
        ),
        "the keyboard path also titles the pasted text"
    );
}

#[test]
fn pasted_text_modal_fills_the_frame_and_shows_a_scrollbar() {
    let big = (0..80)
        .map(|i| format!("line {i}: {}", "x".repeat(40)))
        .collect::<Vec<_>>()
        .join("\n");
    let marker = format!("[Pasted ~{} tokens]", big.chars().count() / 4);
    let mut a = app();
    a.state
        .model
        .selected
        .as_mut()
        .unwrap()
        .messages
        .push(nexus_tui::api::Message {
            id: "m_paste".into(),
            session_id: SESSION.into(),
            seq: 999,
            created: 1.0,
            role: "user".into(),
            parts: vec![
                serde_json::json!({"type": "text", "text": "Look: ", "origin": null, "raw": null}),
                serde_json::json!({"type": "text", "text": big.clone(), "origin": null, "raw": null, "collapsed": true}),
            ],
            delivery: None,
            origin: None,
            notices: Vec::new(),
        });
    let (_, rows) = draw(&mut a, 120, 36);
    let marker_row = rows
        .iter()
        .position(|row| row.contains(&marker))
        .expect("the collapsed paste shows its marker");
    let column = rows[marker_row][..rows[marker_row].find(&marker).unwrap()]
        .chars()
        .count();
    click(&mut a, (column + 3) as u16, marker_row as u16);
    let (buf, rows) = draw(&mut a, 120, 36);
    // 120x36: a 108x30 modal at (6, 3); title on its first row, body at
    // (8, 4), 104x28, with no blank rows above the text.
    let x = 6u16;
    let y = 3u16;
    let body = (8u16, 4u16, 112u16, 28u16);
    assert_eq!(
        Some(buf[(body.0, body.1)].fg),
        a.theme.role_style("user_text").fg,
        "the body uses the user message text style"
    );
    assert_ne!(
        Some(buf[(body.0, body.1)].fg),
        a.theme.fg("text.muted").fg,
        "the body is not dimmed"
    );
    let scrollbar = a.theme.fg("interactive.scrollbar").fg;
    let bar_x = body.2 - 1;
    let bar_rows = (body.1..body.1 + body.3)
        .filter(|row| Some(buf[(bar_x, *row)].fg) == scrollbar)
        .count();
    assert!(bar_rows > 0, "the overflowing body shows its scroll bar");
    assert!(
        rows.iter().any(|row| row.contains("Pasted text")),
        "the modal has its title: {}",
        rows.join("\n")
    );
    assert!(
        rows.iter().any(|row| row.contains("c copy")),
        "the footer offers copy: {}",
        rows.join("\n")
    );
    assert_eq!(
        Some(buf[(x + 2, y)].fg),
        a.theme.fg("text.primary").fg,
        "the title sits on the modal's first row"
    );
    press(&mut a, &["c"]);
    assert!(
        a.effects
            .iter()
            .any(|effect| matches!(effect, Effect::Copy(text) if text == &big)),
        "c copies the whole pasted text"
    );
}

#[test]
fn a_message_with_a_paste_marker_word_wraps_and_keeps_the_marker_whole() {
    let big = "x".repeat(4000);
    let marker = format!("[Pasted ~{} tokens]", big.chars().count() / 4);
    let words = (0..40)
        .map(|i| format!("word{i:02}"))
        .collect::<Vec<_>>()
        .join(" ");
    let mut a = app();
    a.ui.right_open = false;
    a.state
        .model
        .selected
        .as_mut()
        .unwrap()
        .messages
        .push(nexus_tui::api::Message {
            id: "m_paste_wrap".into(),
            session_id: SESSION.into(),
            seq: 999,
            created: 1.0,
            role: "user".into(),
            parts: vec![
                serde_json::json!({"type": "text", "text": "Please summarise this log: ", "origin": null, "raw": null}),
                serde_json::json!({"type": "text", "text": big, "origin": null, "raw": null, "collapsed": true}),
                serde_json::json!({"type": "text", "text": format!(" and list the distinct errors, grouped by worker. {words}"), "origin": null, "raw": null}),
            ],
            delivery: None,
            origin: None,
            notices: Vec::new(),
        });
    let (_, rows) = draw(&mut a, 140, 80);
    let all = rows.join("\n");
    assert!(all.contains(&marker), "the marker stays whole: {all}");
    let grouped = rows
        .iter()
        .find(|row| row.contains("grouped"))
        .expect("the sentence wraps");
    assert!(
        grouped.contains("grouped"),
        "the line keeps the whole word: {grouped:?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("by worker.")),
        "the line breaks at a word boundary: {all}"
    );
    for i in 0..40 {
        let word = format!("word{i:02}");
        assert!(
            all.contains(&word),
            "the long sentence never splits {word}: {all}"
        );
    }
}

#[test]
fn old_nexus_shortcuts_open_available_actions() {
    let mut a = app();
    press(&mut a, &["ctrl+g"]);
    assert!(
        a.inline_list().is_some(),
        "ctrl+g opens the inline agent list"
    );
    press(&mut a, &["esc", "ctrl+x", "s"]);
    assert_eq!(a.ui.view, View::Settings);
    press(&mut a, &["esc", "ctrl+o"]);
    assert!(a.ui.overlay.is_some());
}

#[test]
fn backspace_removes_only_the_pasted_image_before_the_caret() {
    let scenario: serde_json::Value =
        serde_json::from_str(nexus_interface::scenarios::get("image-backspace").unwrap()).unwrap();
    let before = scenario["before"].as_str().unwrap();
    let between = scenario["between"].as_str().unwrap();
    let after = scenario["after"].as_str().unwrap();
    let first = scenario["first"].as_str().unwrap();
    let second = scenario["second"].as_str().unwrap();
    let mut a = app();
    let image = nexus_tui::images::Image::from_png(
        "clipboard.png".into(),
        include_bytes!("../fixtures/clipboard.png"),
    )
    .unwrap();
    a.composer().insert_str(before);
    a.apply_image_paste(SESSION.into(), Ok(Some(image.clone())));
    a.composer().insert_str(between);
    a.apply_image_paste(SESSION.into(), Ok(Some(image)));
    a.composer().insert_str(after);
    assert_eq!(
        a.composer_ref().text(),
        format!("{before}{first} {between}{second} {after}")
    );
    assert_eq!(a.composer_ref().images[1].name, "Image B");
    for _ in after.chars() {
        press(&mut a, &["left"]);
    }
    press(&mut a, &["backspace"]);
    assert_eq!(
        a.composer_ref().text(),
        format!("{before}{first} {between}{after}")
    );
    assert_eq!(a.composer_ref().images.len(), 1);
    assert_eq!(a.composer_ref().images[0].name, "Image A");
}

#[test]
fn alt_enter_while_busy_sends_with_interrupt_mode_and_idle_does_not() {
    use nexus_tui::actions::ApiCall;
    let mut a = app();
    typing(&mut a, "no turn running");
    press(&mut a, &["alt+enter"]);
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { mode, .. }) if mode == "interrupt")));
    a.composer().take();
    a.effects.clear();
    busy(&mut a);
    typing(&mut a, "stop and do this");
    press(&mut a, &["alt+enter"]);
    assert!(a.effects.iter().any(|e| matches!(e, Effect::Api(ApiCall::Prompt { mode, text, .. }) if mode == "interrupt" && text == "stop and do this")));
}

#[test]
fn clipboard_paste_takes_image_then_text_then_reports_empty() {
    use nexus_tui::images::Clip;
    let mut a = app();
    let image = nexus_tui::images::Image::from_png(
        "clipboard.png".into(),
        include_bytes!("../fixtures/clipboard.png"),
    )
    .unwrap();
    a.apply_clipboard_paste(SESSION.into(), Ok(Clip::Image(image)));
    assert_eq!(a.composer_ref().text(), "[Image A] ");
    a.apply_clipboard_paste(SESSION.into(), Ok(Clip::Text(" hello".into())));
    assert_eq!(a.composer_ref().text(), "[Image A]  hello");
    a.apply_clipboard_paste(SESSION.into(), Ok(Clip::Text("word ".repeat(400))));
    assert!(
        a.composer_ref().text().contains("[Pasted"),
        "long text collapses"
    );
    let toasts = a.ui.alerts.toasts.len();
    a.apply_clipboard_paste(SESSION.into(), Ok(Clip::Empty));
    assert_eq!(a.ui.alerts.toasts.len(), toasts + 1);
    assert!(format!("{:?}", a.ui.alerts.toasts.last()).contains("The clipboard is empty"));
}

#[test]
fn busy_composer_steers_queues_and_completion_wins_tab() {
    use nexus_tui::actions::ApiCall;
    let mut a = app();
    busy(&mut a);
    typing(&mut a, "run linter");
    press(&mut a, &["enter"]);
    assert!(a.effects.iter().any(|e| matches!(e, Effect::Api(ApiCall::Prompt { mode, text, .. }) if mode == "steer" && text == "run linter")));
    a.effects.clear();
    typing(&mut a, "write changelog");
    press(&mut a, &["tab"]);
    assert!(a.effects.iter().any(|e| matches!(e, Effect::Api(ApiCall::Prompt { mode, text, .. }) if mode == "queue" && text == "write changelog")));
    a.effects.clear();
    press(&mut a, &["tab"]);
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { .. }))));
    typing(&mut a, "/mod");
    press(&mut a, &["tab"]);
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Prompt { .. }))));
}

#[test]
fn pending_input_is_selected_and_edited_for_restoration() {
    use nexus_tui::actions::ApiCall;
    let mut a = app();
    a.state.inputs.insert(
        SESSION.into(),
        serde_json::json!({"held": true, "inputs": [
            {"id": "in_1", "mode": "queue", "parts": [{"type": "text", "text": "follow up"}]}
        ]}),
    );
    press(&mut a, &["up", "enter"]);
    // Edit happens in place: nothing is removed; Enter later saves with a PATCH.
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Input { .. }))));
    assert_eq!(a.composer_ref().text(), "follow up");
    assert_eq!(
        a.ui.editing_input,
        Some((SESSION.to_owned(), "in_1".to_owned()))
    );
    press(&mut a, &["enter"]);
    assert!(a.effects.iter().any(|e| matches!(e, Effect::Api(ApiCall::Input { id, action, .. }) if id == "in_1" && action == "edit")));
}

#[test]
fn removing_a_pending_input_asks_first_and_deletes_it() {
    use nexus_tui::actions::ApiCall;
    let mut a = app();
    a.state.inputs.insert(
        SESSION.into(),
        serde_json::json!({"held": true, "inputs": [
            {"id": "in_1", "mode": "queue", "parts": [{"type": "text", "text": "follow up"}]}
        ]}),
    );
    press(&mut a, &["up", "backspace"]);
    assert!(a.effects.is_empty(), "removing asks before it deletes");
    let dialog = a.ui.dialog.as_ref().expect("remove requires confirmation");
    assert_eq!(dialog.title, "Remove pending input");
    let body = dialog.body.join(" ");
    assert!(body.contains("follow up"), "{body}");
    assert!(body.contains("This cannot be undone."), "{body}");
    assert_eq!(dialog.button, 0, "Cancel is the default selection");
    press(&mut a, &["right", "enter"]);
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Input { id, action, .. }) if id == "in_1" && action == "delete")));
}

#[test]
fn interrupt_returns_the_queue_and_steers_to_the_composer_on_new_lines() {
    use nexus_tui::actions::ApiCall;
    let mut a = app();
    busy(&mut a);
    a.state.inputs.insert(
        SESSION.into(),
        serde_json::json!({"held": true, "inputs": [
            {"id": "in_1", "mode": "queue", "parts": [{"type": "text", "text": "follow up"}]},
            {"id": "in_2", "mode": "steer", "parts": [{"type": "text", "text": "second thought"}]}
        ]}),
    );
    typing(&mut a, "my draft");
    a.ui.focus = Focus::Timeline;
    a.effects.clear();
    press(&mut a, &["esc"]);
    let call = a
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::Api(c @ ApiCall::Interrupt { .. }) => Some(c.clone()),
            _ => None,
        })
        .expect("Esc interrupts the running turn");
    a.apply_done(ActionDone {
        call,
        result: Ok(Done {
            input_parts: Some(vec![
                serde_json::json!({"type": "text", "text": "follow up"}),
                serde_json::json!({"type": "text", "text": "second thought"}),
            ]),
            ..Done::default()
        }),
    });
    assert_eq!(
        a.composer_ref().text(),
        "follow up\nsecond thought\nmy draft"
    );
    assert_eq!(a.ui.focus, Focus::Composer);
    assert_eq!(a.ui.pending_selected, None);
}

#[test]
fn core_history_recalls_multiline_entries_whole_and_keeps_the_draft() {
    let mut a = app();
    a.composer()
        .set_history(vec!["older".into(), "line one\nline two".into()]);
    typing(&mut a, "mine");
    press(&mut a, &["up"]);
    assert_eq!(a.composer_ref().text(), "line one\nline two");
    // Up inside a recalled multi-line entry moves the cursor first.
    press(&mut a, &["up"]);
    assert_eq!(a.composer_ref().text(), "line one\nline two");
    assert_eq!(a.composer_ref().cursor().0, 0);
    press(&mut a, &["up"]);
    assert_eq!(a.composer_ref().text(), "older");
    press(&mut a, &["down"]);
    assert_eq!(a.composer_ref().text(), "line one\nline two");
    press(&mut a, &["down"]);
    press(&mut a, &["down"]);
    assert_eq!(a.composer_ref().text(), "mine");
}

#[test]
fn up_in_the_middle_of_a_multiline_draft_moves_the_cursor() {
    let mut a = app();
    a.composer().set_history(vec!["older".into()]);
    typing(&mut a, "a");
    press(&mut a, &["ctrl+j"]);
    typing(&mut a, "b");
    press(&mut a, &["up"]);
    assert_eq!(a.composer_ref().text(), "a\nb");
    assert!(!a.composer_ref().in_history());
}

fn message_event(a: &mut App, id: i64, seq: i64, role: &str, delivery: Option<&str>, text: &str) {
    let mut data = serde_json::json!({"id": format!("m_h{id}"), "session_id": SESSION, "seq": seq, "created": 1793113300.0,
        "role": role, "parts": [{"type": "text", "text": text}]});
    if let Some(d) = delivery {
        data["delivery"] = d.into();
    }
    let v = serde_json::json!({"id": id, "type": "message.added", "session_id": SESSION,
        "cursor": format!("log_c915bfc9b6d826c4:{id}"), "data": data});
    if let Ok(Frame::Event(e)) = Frame::from_value("message.added", None, &v) {
        a.apply_sync(SyncMsg::Event(e));
    }
}

#[test]
fn handoff_summary_is_a_three_line_box_that_opens_whole() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (110, 34));
    a.open_session(SESSION);
    a.effects.clear();
    let summary = "[Handoff from session ses_abcdef123456]\n\n## Goal\nFix the login bug.\n## State\nHalf done.\n## Decisions\nNone.\n## Next steps\nRun the tests.";
    message_event(&mut a, 900, 1, "user", Some("handoff"), summary);
    let (_, rows) = draw(&mut a, 110, 34);
    let text = rows.join("\n");
    assert!(text.contains("Continued from ses_abcdef12"), "{text}");
    assert!(text.contains("Fix the login bug."));
    assert!(text.contains("more lines · enter show all"));
    assert!(!text.contains("Run the tests."), "only the first rows show");
    let y = rows
        .iter()
        .position(|r| r.contains("Continued from"))
        .unwrap() as u16;
    click(&mut a, 40, y);
    match &a.ui.overlay {
        Some(nexus_tui::ui::Overlay {
            kind: OverlayKind::ContextDetail { title, text, .. },
            ..
        }) => {
            assert!(title.starts_with("Handoff from"));
            assert!(text.contains("Run the tests."));
        }
        other => panic!("expected the full summary, got {other:?}"),
    }
}

#[test]
fn handoff_session_shows_replies_and_tools_before_any_prompt() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (110, 34));
    a.open_session(SESSION);
    a.effects.clear();
    let summary = "[Handoff from session ses_abcdef123456]\n\n## Goal\nFix the login bug.";
    message_event(&mut a, 900, 1, "user", Some("handoff"), summary);
    let data = serde_json::json!({"id": "m_h901", "session_id": SESSION, "seq": 2, "created": 1793113301.0,
        "role": "assistant", "parts": [
            {"type": "text", "text": "Looking at the login code now."},
            {"type": "tool_call", "id": "call_1", "name": "bash", "arguments": "{\"command\": \"echo handoff-tool\"}"}]});
    let v = serde_json::json!({"id": 901, "type": "message.added", "session_id": SESSION,
        "cursor": "log_c915bfc9b6d826c4:901", "data": data});
    if let Ok(Frame::Event(e)) = Frame::from_value("message.added", None, &v) {
        a.apply_sync(SyncMsg::Event(e));
    }
    let (_, rows) = draw(&mut a, 110, 34);
    let text = rows.join("\n");
    assert!(text.contains("Looking at the login code now."), "{text}");
    assert!(text.contains("1 command"), "{text}");
}

#[test]
fn handoff_and_btw_commands_call_core() {
    let mut a = app();
    a.run_command("session.handoff");
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Handoff { .. }))));
    a.effects.clear();
    typing(&mut a, "/btw what is the port?");
    press(&mut a, &["enter"]);
    assert!(a.effects.iter().any(|e| matches!(e, Effect::Api(ApiCall::Btw { question, .. }) if question == "what is the port?")));
}

#[test]
fn handoff_threshold_setting_steps_by_five_and_zero_is_off() {
    let mut a = app();
    a.state.config = Some(
        serde_json::json!({"revision": "cfg-1", "values": {"context": {"handoff_percent": 5}}}),
    );
    a.execute("app.settings");
    a.ui.settings_section = "context".into();
    a.ui.settings_nav_focus = false;
    let rows = a.settings_rows();
    let items = a.settings_items();
    a.ui.settings_row = rows
        .iter()
        .position(|at| matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == "context.handoff_percent"))
        .unwrap();
    a.effects.clear();
    press(&mut a, &["enter", "left"]);
    assert!(
        a.effects.is_empty(),
        "stepping the draft changes nothing yet"
    );
    press(&mut a, &["enter"]);
    assert!(
        matches!(a.effects.last(), Some(Effect::Sync(nexus_tui::sync::Command::PatchConfig { path, value, .. }))
        if path == "context.handoff_percent" && value == &serde_json::json!(0))
    );
}

#[test]
fn btw_answer_opens_in_an_overlay_without_touching_the_timeline() {
    let mut a = app();
    let before = draw(&mut a, 110, 34).1.join("\n");
    typing(&mut a, "/btw what is the port?");
    press(&mut a, &["enter"]);
    assert!(draw(&mut a, 110, 34).1.join("\n").contains("Running"));
    a.apply_done(ActionDone {
        call: ApiCall::Btw {
            session: SESSION.into(),
            question: "what is the port?".into(),
            request_id: a.ui.btw.as_ref().unwrap().request_id.clone(),
        },
        result: Ok(Done {
            answer: Some("ses_btw".into()),
            ..Done::default()
        }),
    });
    for (kind, data) in [
        ("btw.budget", serde_json::json!({"calls": 1})),
        (
            "tool_start",
            serde_json::json!({"call": {"id": "r1", "name": "read"}}),
        ),
        (
            "tool_end",
            serde_json::json!({"call": {"id": "r1", "name": "read"}, "result": {"is_error": false}}),
        ),
        ("text_delta", serde_json::json!({"text": "It is 4747."})),
        ("session.status", serde_json::json!({"status": "idle"})),
    ] {
        a.apply_sync(SyncMsg::Event(nexus_tui::api::Event {
            id: 0,
            cursor: None,
            seq: None,
            time: 0.0,
            kind: kind.into(),
            session_id: Some("ses_btw".into()),
            data,
        }));
    }
    let (_, rows) = draw(&mut a, 110, 34);
    let text = rows.join("\n");
    assert!(text.contains("Side question"), "{text}");
    assert!(text.contains("It is 4747."));
    assert!(text.contains("1/10 tool calls"));
    assert!(text.contains("Not added to the session's context."));
    press(&mut a, &["esc"]);
    assert!(a.ui.overlay.is_none());
    assert_eq!(draw(&mut a, 110, 34).1.join("\n"), before);
}

#[test]
fn continued_sessions_link_back_and_title_models_are_editable() {
    let mut a = app();
    a.run_command("session.open_origin");
    assert!(a.effects.is_empty(), "no link, nothing to open");
    let origin = a.manifest.command("session.open_origin").unwrap().clone();
    assert!(a.availability(&origin).is_err());
    let id = a.viewed_id().unwrap().to_owned();
    // the viewed session continued from another one the list knows
    let mut other = a.state.model.sessions.get(&id).unwrap().clone();
    other.id = "ses_original".into();
    other.title = "Original work".into();
    a.state.model.sessions.insert(other.id.clone(), other);
    a.state.model.sessions.get_mut(&id).unwrap().continued_from = Some("ses_original".into());
    assert!(a.availability(&origin).is_ok());
    a.run_command("session.open_origin");
    assert_eq!(a.viewed_id(), Some("ses_original"));

    a.state.config = Some(serde_json::json!({"revision": "cfg-1",
        "values": {"context": {"handoff_percent": 80, "title_models": ["copilot/gpt-6-luna", "codex/gpt-6-luna"]}}}));
    a.execute("app.settings");
    a.ui.settings_section = "context".into();
    a.ui.settings_nav_focus = false;
    let rows = a.settings_rows();
    let items = a.settings_items();
    a.ui.settings_row = rows
        .iter()
        .position(|at| matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == "context.title_models"))
        .unwrap();
    press(&mut a, &["enter"]);
    let edit = a.ui.edit.as_ref().expect("an inline editor opens");
    assert_eq!(edit.buf.text(), "copilot/gpt-6-luna, codex/gpt-6-luna");
    a.ui.edit
        .as_mut()
        .unwrap()
        .buf
        .set_text("copilot/gpt-6-luna");
    a.effects.clear();
    press(&mut a, &["enter"]);
    assert!(
        matches!(a.effects.last(), Some(Effect::Sync(nexus_tui::sync::Command::PatchConfig { path, value, .. }))
        if path == "context.title_models" && value == &serde_json::json!(["copilot/gpt-6-luna"]))
    );
}

#[test]
fn wake_reply_phrases_round_trip_comma_joined_to_a_config_patch() {
    let mut a = app();
    let manifest = nexus_interface::MANIFEST.replace(
        "[[settings.section]]\nid = \"manager\"",
        "[[settings.section.row]]\nid = \"dictation.wake_acknowledgements\"\nlabel = \"Wake reply phrases\"\nkind = \"text\"\nscope = \"core\"\nclients = \"both\"\nnote = \"Said right after the wake word, one picked at random. Empty to turn off.\"\n\n[[settings.section]]\nid = \"manager\"",
    );
    a.manifest = std::sync::Arc::new(nexus_tui::manifest::Manifest::parse(&manifest).unwrap());
    a.state.config = Some(serde_json::json!({"revision": "cfg-1",
        "values": {"wake": {"acknowledgements": ["On it", "Right away"]}}}));
    a.execute("app.settings");
    a.ui.settings_section = "dictation".into();
    a.ui.settings_nav_focus = false;
    let rows = a.settings_rows();
    let items = a.settings_items();
    a.ui.settings_row = rows
        .iter()
        .position(|at| matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == "dictation.wake_acknowledgements"))
        .expect("the wake reply phrases row is listed");
    press(&mut a, &["enter"]);
    let edit = a.ui.edit.as_ref().expect("an inline editor opens");
    assert_eq!(edit.buf.text(), "On it, Right away");
    a.ui.edit
        .as_mut()
        .unwrap()
        .buf
        .set_text(" Yes sir ,  , On it ");
    a.effects.clear();
    press(&mut a, &["enter"]);
    assert!(
        matches!(a.effects.last(), Some(Effect::Sync(nexus_tui::sync::Command::PatchConfig { path, value, .. }))
        if path == "wake.acknowledgements" && value == &serde_json::json!(["Yes sir", "On it"]))
    );
}

#[test]
fn core_answers_the_starting_context_of_the_current_draft_only() {
    let mut a = nexus_tui::app::App::new(
        nexus_tui::state::AppState::new(),
        nexus_tui::theme::Theme::new(opts(Mode::Dark, Tier::TrueColor)),
        (120, 36),
    );
    a.state.apply(SyncMsg::Snapshot {
        snapshot: Box::new(common::snapshot()),
        cause: nexus_tui::sync::ResyncCause::Initial,
    });
    a.state
        .apply(SyncMsg::Connection(nexus_tui::state::ConnectionState::Live));
    a.effects.clear();
    let request = a.draft_request().expect("a project and no viewed session");
    a.tick(std::time::Instant::now());
    let asked = |a: &App| {
        a.effects
            .iter()
            .filter(|e| matches!(e, Effect::Sync(nexus_tui::sync::Command::DraftContext(_))))
            .count()
    };
    assert_eq!(asked(&a), 1);
    a.tick(std::time::Instant::now());
    assert_eq!(asked(&a), 1, "an unchanged draft is asked once");
    a.apply_sync(SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({"used": 1234, "parts": {"tools": 9}})),
    });
    assert_eq!(
        a.draft_context().map(|d| d["used"].as_u64()),
        Some(Some(1234))
    );
    a.ui.draft.effort = Some("high".into());
    assert_eq!(
        a.draft_context().map(|d| d["used"].as_u64()),
        Some(Some(1234)),
        "effort steers the model; it is not part of the context"
    );
    a.tick(std::time::Instant::now());
    assert_eq!(asked(&a), 2);
    a.ui.draft.disabled_tools.push("read".into());
    assert!(
        a.draft_context().is_none(),
        "an answer for a draft with a different context is not shown"
    );
}

#[test]
fn fresh_draft_uses_the_model_core_resolved_for_the_agent() {
    let mut a = App::new(
        nexus_tui::state::AppState::new(),
        nexus_tui::theme::Theme::new(opts(Mode::Dark, Tier::TrueColor)),
        (120, 36),
    );
    a.state.apply(SyncMsg::Snapshot {
        snapshot: Box::new(common::snapshot()),
        cause: nexus_tui::sync::ResyncCause::Initial,
    });
    a.state
        .apply(SyncMsg::Connection(nexus_tui::state::ConnectionState::Live));
    let scenario: serde_json::Value =
        serde_json::from_str(nexus_interface::scenarios::get("model-memory").unwrap()).unwrap();
    a.state.agents = vec![serde_json::json!({
        "name": "build", "model": scenario["configured"]["ref"]
    })];
    a.state.last_model = scenario["global"]["ref"].as_str().unwrap().into();
    let request = a.draft_request().expect("a new-session draft");
    a.tick(std::time::Instant::now());
    a.apply_sync(SyncMsg::DraftContext {
        request: request.clone(),
        data: Ok(serde_json::json!({"model": scenario["remembered"]["ref"], "agent": "build"})),
    });
    assert_eq!(
        a.effective_model(None),
        scenario["remembered"]["ref"].as_str().unwrap()
    );
    a.run_command("session.new");
    a.effects.clear();
    a.tick(std::time::Instant::now());
    assert!(a.effects.iter().any(|effect| matches!(effect,
        Effect::Sync(nexus_tui::sync::Command::DraftContext(body)) if body == &request
    )));
}

#[test]
fn draft_tool_switch_stays_visible_through_replanning() {
    let mut a = App::new(
        nexus_tui::state::AppState::new(),
        nexus_tui::theme::Theme::new(opts(Mode::Dark, Tier::TrueColor)),
        (120, 36),
    );
    a.state.apply(SyncMsg::Snapshot {
        snapshot: Box::new(common::snapshot()),
        cause: nexus_tui::sync::ResyncCause::Initial,
    });
    let request = a.draft_request().expect("draft request");
    a.apply_sync(SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({"tools": ["read", "grep"]})),
    });
    a.ui.draft.disabled_tools.push("read".into());
    assert!(a.context_items().iter().any(|i| i.key == "read" && !i.on));
    let request = a.draft_request().unwrap();
    a.apply_sync(SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({"tools": ["grep"]})),
    });
    assert!(a.context_items().iter().any(|i| i.key == "read" && !i.on));
    a.ui.draft.disabled_tools.clear();
    assert!(a.context_items().iter().any(|i| i.key == "read" && i.on));
}

#[test]
fn usage_ctrl_u_reads_plan_limits_into_a_table_modal() {
    let mut app = app();
    app.effects.clear();
    press(&mut app, &["ctrl+u"]);
    let (_, loading) = draw(&mut app, 120, 36);
    assert!(loading.join("\n").contains("Reading provider usage"));
    assert!(app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::Usage))));
    let usage = serde_json::json!({"providers": [
        {"id": "codex", "label": "ChatGPT (Codex)", "plan": "plus", "notes": ["Limit reached: blocked"], "windows": [
            {"label": "5-hour", "used_percent": 100.0, "resets_at": 1e12},
            {"label": "weekly", "used_percent": 24.0, "resets_at": 302400.0, "period_seconds": 604800}]},
        {"id": "grok", "label": "xAI", "notes": ["GrokChat: 1% of credits"], "windows": []},
        {"id": "copilot", "label": "Copilot", "windows": [{"label": "Premium", "used_percent": 9, "detail": "225 of 300 left"}]},
        {"id": "copilot", "label": "GitHub Copilot", "error": "timed out", "windows": []}]});
    let fixed_rows = nexus_tui::usage::rows(&usage, 0.0);
    app.apply_done(ActionDone {
        call: ApiCall::Usage,
        result: Ok(Done {
            usage: Some(usage),
            ..Done::default()
        }),
    });
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::Usage { .. })
    ));
    if let Some(OverlayKind::Usage { rows, .. }) = app.ui.overlay.as_mut().map(|o| &mut o.kind) {
        *rows = fixed_rows;
    }
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("Provider usage"), "{text}");
    assert!(text.contains("ChatGPT (Codex)"), "{text}");
    for expected in [
        "Window",
        "Progress",
        "Left",
        "Reserve",
        "Runs out",
        "Expires",
        "━━━━━━━━━━",
        "━━╴───────",
        "76%",
        "0%",
        "+26%",
    ] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }
    for hidden in ["Limit reached", "of credits", "of 300 left"] {
        assert!(!text.contains(hidden), "{text}");
    }
    app.theme.opts.ascii = true;
    let (_, ascii_rows) = draw(&mut app, 120, 36);
    let ascii = ascii_rows.join("\n");
    assert!(ascii.contains("##########"), "{ascii}");
    assert!(ascii.contains("###-------"), "{ascii}");
    assert!(
        text.contains("Could not read the limits: timed out"),
        "{text}"
    );
    assert!(text.contains("r refresh"), "{text}");
    app.effects.clear();
    press(&mut app, &["r"]);
    assert!(app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::RefreshUsage))));
    press(&mut app, &["esc"]);
    assert!(app.ui.overlay.is_none());
    app.apply_done(ActionDone {
        call: ApiCall::Usage,
        result: Ok(Done::default()),
    });
    assert!(app.ui.overlay.is_none());
}

#[test]
fn usage_shared_scenario_renders_table_at_desktop_sizes() {
    let data: serde_json::Value =
        serde_json::from_str(nexus_interface::scenarios::PROVIDER_USAGE).unwrap();
    let mut app = app();
    press(&mut app, &["ctrl+u"]);
    app.apply_done(ActionDone {
        call: ApiCall::Usage,
        result: Ok(Done {
            usage: Some(data.clone()),
            ..Done::default()
        }),
    });
    if let Some(OverlayKind::Usage { rows, .. }) = app.ui.overlay.as_mut().map(|o| &mut o.kind) {
        *rows = nexus_tui::usage::rows(&data, 1.0);
    } else {
        panic!("usage overlay missing");
    }
    for (w, h) in [(170, 50), (120, 36)] {
        let (buffer, rows) = draw(&mut app, w, h);
        if let Ok(dir) = std::env::var("USAGE_SHOT_DIR") {
            let (fg, bg) = nexus_tui::svg::page_colors(false);
            std::fs::write(
                std::path::Path::new(&dir).join(format!("usage-{w}x{h}.svg")),
                nexus_tui::svg::to_svg(&buffer, fg, bg),
            )
            .unwrap();
        }
        let text = rows.join("\n");
        for expected in [
            "Window",
            "Progress",
            "Reserve",
            "Expires",
            "ChatGPT (Codex)",
            "━━╴───────",
            "76%",
            "━━━━━━━━━━",
            "0%",
            "Claude (Agent SDK)",
            "━━━╸──────",
        ] {
            assert!(text.contains(expected), "missing {expected}: {text}");
        }
        for hidden in ["Limit reached", "of credits", "of 300 left"] {
            assert!(!text.contains(hidden), "{text}");
        }
        press(&mut app, &["pagedown", "pagedown", "pagedown", "pagedown"]);
        let (_, rows) = draw(&mut app, w, h);
        let text = rows.join("\n");
        assert!(
            text.contains("Window")
                && text.contains("Unavailable provider")
                && text.contains("Updated"),
            "{text}"
        );
        press(&mut app, &["pageup", "pageup", "pageup", "pageup"]);
    }
}

#[test]
fn a_new_session_keeps_the_drafts_tools_until_its_snapshot_loads() {
    let mut a = app();
    a.state.model.selected.as_mut().unwrap().starting = None;
    assert!(a.context_items().iter().all(|item| item.key != "skill"));
    a.state.apply(nexus_tui::sync::SyncMsg::DraftContext {
        request: serde_json::json!({}),
        data: Ok(serde_json::json!({"tools": ["read", "skill"]})),
    });
    assert!(a.context_items().iter().any(|item| item.key == "skill"));
}

#[test]
fn the_draft_shows_the_model_core_will_create_the_session_with() {
    let mut a = nexus_tui::app::App::new(
        nexus_tui::state::AppState::new(),
        nexus_tui::theme::Theme::new(opts(Mode::Dark, Tier::TrueColor)),
        (120, 36),
    );
    a.state.apply(nexus_tui::sync::SyncMsg::Snapshot {
        snapshot: Box::new(common::snapshot()),
        cause: nexus_tui::sync::ResyncCause::Initial,
    });
    let Some(request) = a.draft_request() else {
        return;
    };
    a.state.apply(nexus_tui::sync::SyncMsg::DraftContext {
        request,
        data: Ok(serde_json::json!({"agent": "plan", "session": {"model": "codex/configured", "effort": "high"}})),
    });
    assert_eq!(a.effective_model(None), "codex/configured");
    assert_eq!(a.current_agent(), "plan");
    assert_eq!(a.current_effort(), "high");
}

#[test]
fn only_the_root_turn_end_and_every_wait_play_their_cue() {
    fn event(id: i64, kind: &str, session: &str, data: serde_json::Value) -> SyncMsg {
        let v = serde_json::json!({"id": id, "type": kind, "session_id": session,
            "cursor": format!("log_c915bfc9b6d826c4:{id}"), "data": data});
        SyncMsg::Event(match Frame::from_value(kind, None, &v) {
            Ok(Frame::Event(e)) => e,
            other => panic!("{other:?}"),
        })
    }
    fn cues(a: &App) -> Vec<nexus_tui::app::Sound> {
        a.effects
            .iter()
            .filter_map(|e| match e {
                Effect::Sound(sound) => Some(*sound),
                _ => None,
            })
            .collect()
    }
    let mut a = app();
    let mut child = a.state.model.sessions[SESSION].clone();
    child.id = "ses_child".into();
    child.parent_id = Some(SESSION.into());
    child.title = "Child".into();
    child.status = Some("idle".into());
    a.state.model.sessions.insert(child.id.clone(), child);
    a.effects.clear();

    // The root's own turn ending is silent while a subagent keeps running.
    a.apply_sync(event(
        100,
        "session.status",
        SESSION,
        serde_json::json!(
        {"status": "busy", "turn_id": "trn_root"}),
    ));
    a.effects.clear();
    a.apply_sync(event(
        101,
        "session.status",
        SESSION,
        serde_json::json!(
        {"status": "busy", "turn_id": "trn_root", "turn_finished": true}),
    ));
    assert!(cues(&a).is_empty());

    // A subagent finishing while the root is busy must be silent.
    a.apply_sync(event(
        102,
        "session.status",
        "ses_child",
        serde_json::json!(
        {"status": "busy", "turn_id": "trn_child"}),
    ));
    a.effects.clear();
    a.apply_sync(event(
        103,
        "session.status",
        "ses_child",
        serde_json::json!(
        {"status": "idle", "turn_id": "trn_child"}),
    ));
    assert!(cues(&a).is_empty());

    // The tree settling (an idle with no turn after the busy root) sounds the cue once.
    a.effects.clear();
    a.apply_sync(event(
        104,
        "session.status",
        SESSION,
        serde_json::json!({"status": "idle"}),
    ));
    assert_eq!(cues(&a), vec![nexus_tui::app::Sound::Finished]);

    // Descendants finishing never sound the cue.
    let mut grandchild = a.state.model.sessions["ses_child"].clone();
    grandchild.id = "ses_grandchild".into();
    grandchild.parent_id = Some("ses_child".into());
    grandchild.status = Some("busy".into());
    a.state
        .model
        .sessions
        .insert(grandchild.id.clone(), grandchild);
    a.state.model.sessions.get_mut("ses_child").unwrap().status = Some("busy".into());
    let mut unrelated = a.state.model.sessions[SESSION].clone();
    unrelated.id = "ses_unrelated".into();
    unrelated.status = Some("busy".into());
    a.state
        .model
        .sessions
        .insert(unrelated.id.clone(), unrelated);
    for index in 0..375 {
        let mut archived = a.state.model.sessions["ses_child"].clone();
        archived.id = format!("ses_archived_{index}");
        archived.parent_id = Some("ses_unrelated".into());
        archived.status = Some("idle".into());
        archived.archived = true;
        a.state.model.sessions.insert(archived.id.clone(), archived);
    }
    a.effects.clear();
    a.apply_sync(event(
        105,
        "session.status",
        "ses_child",
        serde_json::json!({"status": "idle"}),
    ));
    assert!(cues(&a).is_empty(), "a child finishing is silent");
    for id in 106..1106 {
        a.apply_sync(event(
            id,
            "wire_event",
            "ses_grandchild",
            serde_json::json!({}),
        ));
    }
    assert!(cues(&a).is_empty());
    assert!(a.is_busy(SESSION));
    a.apply_sync(event(
        1106,
        "session.status",
        "ses_grandchild",
        serde_json::json!({"status": "idle"}),
    ));
    assert!(cues(&a).is_empty());
    assert!(!a.is_busy(SESSION));
    assert!(a.is_busy("ses_unrelated"));

    // A wait in either session asks for the user with the other cue.
    a.effects.clear();
    a.apply_sync(event(
        1107,
        "permission.asked",
        "ses_child",
        serde_json::json!(
        {"id": "per_1", "session_id": "ses_child", "tool": "bash"}),
    ));
    assert_eq!(cues(&a), vec![nexus_tui::app::Sound::Input]);
    assert_eq!(a.session_state(SESSION), "needs input");

    // The Settings toggle silences both cues.
    a.ui.sound = false;
    a.effects.clear();
    a.apply_sync(event(
        1108,
        "question.asked",
        "ses_child",
        serde_json::json!(
        {"id": "qst_1", "session_id": "ses_child", "questions": []}),
    ));
    assert!(cues(&a).is_empty());
}

#[test]
fn launching_in_a_registered_project_selects_it_without_adding_or_toasting() {
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.effects.clear();
    a.ui.alerts.toasts.clear();
    a.ui.launch_dir = Some("/work/nexus-home/ws".into());
    a.apply_sync(SyncMsg::Snapshot {
        snapshot: Box::new(snapshot()),
        cause: nexus_tui::sync::ResyncCause::Initial,
    });
    assert_eq!(
        a.current_project().as_deref(),
        Some("prj_1a17de160d3c070dfda")
    );
    assert!(
        !a.effects
            .iter()
            .any(|effect| matches!(effect, Effect::Api(ApiCall::AddProject { .. }))),
        "{:?}",
        a.effects
    );
    assert!(a.ui.alerts.toasts.is_empty(), "{:?}", a.ui.alerts.toasts);
}

#[test]
fn launching_in_a_new_directory_adds_the_project_with_one_toast() {
    let path = std::env::temp_dir()
        .join(format!("nexus-tui-new-project-{}", std::process::id()))
        .to_string_lossy()
        .into_owned();
    let mut a = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    a.effects.clear();
    a.ui.alerts.toasts.clear();
    a.ui.launch_dir = Some(path.clone());
    a.apply_sync(SyncMsg::Snapshot {
        snapshot: Box::new(snapshot()),
        cause: nexus_tui::sync::ResyncCause::Initial,
    });
    let call = a
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Api(call @ ApiCall::AddProject { path: found }) if found == &path => {
                Some(call.clone())
            }
            _ => None,
        })
        .expect("a new directory is added");
    a.apply_done(ActionDone {
        call,
        result: Ok(Done {
            project: Some("prj_new".into()),
            ..Done::default()
        }),
    });
    let texts: Vec<&str> =
        a.ui.alerts
            .toasts
            .iter()
            .map(|toast| toast.text.as_str())
            .collect();
    assert_eq!(texts, ["Project added"]);
}

#[test]
fn a_project_added_from_the_rail_opens_on_its_new_session_screen() {
    let mut a = app();
    a.effects.clear();
    a.apply_done(ActionDone {
        call: ApiCall::AddProject {
            path: "/work/new-project".into(),
        },
        result: Ok(Done {
            project: Some("prj_new".into()),
            ..Done::default()
        }),
    });
    assert_eq!(a.ui.project.as_deref(), Some("prj_new"));
    assert!(a.viewed_id().is_none(), "the new-session screen is shown");
}

#[test]
fn configuration_problems_are_listed_in_settings_instead_of_toasted() {
    let mut a = app();
    a.ui.alerts.toasts.clear();
    a.apply_sync(SyncMsg::Config(Ok(serde_json::json!({
        "revision": "cfg-1",
        "values": {"ui": {"detail": "medium", "reduced_motion": false}},
        "errors": ["defaults.model: unknown setting"]
    }))));
    assert!(a.ui.alerts.toasts.is_empty(), "{:?}", a.ui.alerts.toasts);
    a.execute("app.settings");
    assert!(a.settings_items().iter().any(
        |item| matches!(item, SettingsItem::Note(text) if text == "defaults.model: unknown setting")
    ));
    let (_, rows) = draw(&mut a, 120, 36);
    assert!(
        rows.join("\n").contains("defaults.model: unknown setting"),
        "{}",
        rows.join("\n")
    );
}

#[test]
fn workers_settings_show_core_s_unavailable_reason_and_change_nothing() {
    let reason =
        "External workers require POSIX PTYs/process groups; they are unavailable on this platform";
    let mut a = app();
    a.state.config = Some(serde_json::json!({
        "revision": "cfg-1", "workers_unavailable": reason,
        "values": {"workers": {"claude_backend": "sdk", "antigravity": false}}
    }));
    a.execute("app.settings");
    a.ui.settings_section = "workers".into();
    a.ui.settings_nav_focus = false;
    let rows = a.settings_rows();
    let items = a.settings_items();
    #[allow(clippy::single_element_loop)]
    for id in ["workers.antigravity"] {
        let at = rows
            .iter()
            .position(|at| matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == id))
            .unwrap();
        let SettingsItem::Row {
            row,
            section_reason,
            ..
        } = &items[rows[at]]
        else {
            unreachable!()
        };
        assert_eq!(
            a.settings_reason(row, section_reason.as_deref()).as_deref(),
            Some(reason)
        );
        a.ui.settings_row = at;
        a.effects.clear();
        press(&mut a, &["right"]);
        assert!(
            a.effects.is_empty(),
            "{id} must not patch while external workers are unavailable"
        );
    }
    // Where external workers can run, the rows are editable again.
    a.state.config.as_mut().unwrap()["workers_unavailable"] = serde_json::Value::Null;
    let found = rows.iter().find_map(|at| match &items[*at] {
        SettingsItem::Row {
            row,
            section_reason,
            ..
        } if row.id == "workers.antigravity" => {
            Some(a.settings_reason(row, section_reason.as_deref()))
        }
        _ => None,
    });
    assert_eq!(found, Some(None));

    // The choices name the transport, and the section uses the neutral umbrella.
    a.state.config = Some(serde_json::json!({
        "revision": "cfg-1", "workers_unavailable": null,
        "values": {"workers": {"claude_backend": "cli", "antigravity": true}}
    }));
    let shown = draw(&mut a, 120, 36).1.join("\n");
    assert!(shown.contains("External workers"), "{shown}");
    assert!(
        shown.contains("ACP") && !shown.contains("Claude Code subagents"),
        "{shown}"
    );
}

#[test]
fn browser_always_allow_user_setting_is_off_by_default_and_patches_core() {
    let mut a = app();
    a.state.config = Some(serde_json::json!({
        "revision": "cfg-1",
        "values": {"browser": {"always_allow_user": false}}
    }));
    a.execute("app.settings");
    a.ui.settings_section = "browser".into();
    a.ui.settings_nav_focus = false;
    let rows = a.settings_rows();
    let items = a.settings_items();
    let at = rows
        .iter()
        .position(|at| {
            matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == "browser.always_allow_user")
        })
        .expect("Browser > Always allow your browser");
    a.ui.settings_row = at;
    a.effects.clear();
    press(&mut a, &["right"]);
    assert!(
        !a.effects.iter().any(|e| matches!(
            e,
            Effect::Sync(nexus_tui::sync::Command::PatchConfig { .. })
        )),
        "Right on a row never changes a value"
    );
    press(&mut a, &["space"]);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Sync(nexus_tui::sync::Command::PatchConfig { revision, path, value }))
            if revision == "cfg-1" && path == "browser.always_allow_user" && value == &serde_json::json!(true)
    ));
    a.effects.clear();
    press(&mut a, &["enter"]);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Sync(nexus_tui::sync::Command::PatchConfig { path, value, .. }))
            if path == "browser.always_allow_user" && value == &serde_json::json!(true)
    ));
}

#[test]
fn browser_settings_show_chromium_state_ask_before_download_and_confirm_clear() {
    let mut a = app();
    a.state.config = Some(serde_json::json!({"revision": "cfg-1", "values": {"browser": {}}}));
    a.execute("app.settings");
    a.ui.settings_section = "browser".into();
    a.ui.settings_nav_focus = false;
    let at = |a: &App, id: &str| {
        let rows = a.settings_rows();
        let items = a.settings_items();
        rows.iter()
            .position(|at| matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == id))
            .unwrap_or_else(|| panic!("missing Settings row {id}"))
    };
    let status = |install: serde_json::Value| {
        serde_json::json!({"ok": true, "mode": "own", "uvx": "/u", "browser": null, "chrome": null,
            "problems": [], "note": "", "install": install, "window": "stopped", "profile": "/p", "extension": false})
    };
    a.ui.browser_status = Some(status(serde_json::json!({"state": "missing"})));
    assert_eq!(a.browser_chromium_line(), "Not installed");
    let frame = draw(&mut a, 120, 70).1.join("\n");
    for label in [
        "Nexus Chromium",
        "Always allow your browser",
        "Show browser window",
        "Clear browser data",
    ] {
        assert!(frame.contains(label), "{label}: {frame}");
    }
    assert!(!frame.contains("Use my Chrome profile"), "{frame}");

    a.ui.settings_row = at(&a, "browser.download");
    a.effects.clear();
    press(&mut a, &["enter"]);
    let dialog = a.ui.dialog.as_ref().expect("download asks first");
    assert!(dialog.body.join(" ").contains("200 MB"));
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::BrowserInstall))));
    press(&mut a, &["right", "enter"]);
    let install = a
        .effects
        .iter()
        .find_map(|e| match e {
            Effect::Api(call @ ApiCall::BrowserInstall) => Some(call.clone()),
            _ => None,
        })
        .expect("BrowserInstall");
    a.apply_done(nexus_tui::actions::ActionDone {
        call: install,
        result: Ok(nexus_tui::actions::Done::default()),
    });
    assert!(a.ui.dialog.is_none());

    a.ui.browser_status = Some(status(
        serde_json::json!({"state": "downloading", "bytes": 90_000_000u64, "total": 200_000_000u64}),
    ));
    assert_eq!(a.browser_chromium_line(), "Downloading 45% · 90 of 200 MB");
    assert!(a.browser_download_reason().is_some());
    a.effects.clear();
    a.apply_sync(SyncMsg::Event(global_event(
        &a,
        80_010,
        "browser.install",
        serde_json::json!({"state": "downloading", "bytes": 100_000_000u64, "total": 200_000_000u64}),
    )));
    assert_eq!(a.browser_chromium_line(), "Downloading 50% · 100 of 200 MB");
    a.apply_sync(SyncMsg::Event(global_event(
        &a,
        80_011,
        "browser.install",
        serde_json::json!({"state": "broken", "error": "checksum mismatch"}),
    )));
    assert_eq!(a.browser_chromium_line(), "Broken: checksum mismatch");
    assert!(
        a.browser_download_reason().is_none(),
        "Retry is allowed when broken"
    );
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::BrowserStatus))));
    a.ui.browser_status = Some(status(
        serde_json::json!({"state": "ready", "version": "158.0.8127.107"}),
    ));
    assert_eq!(a.browser_chromium_line(), "Installed 158.0.8127.107");

    a.ui.settings_row = at(&a, "browser.clear");
    a.effects.clear();
    press(&mut a, &["enter"]);
    let dialog = a.ui.dialog.as_ref().expect("clear asks first");
    assert_eq!(
        dialog.body,
        ["Delete the Nexus browser's sign-ins, cookies and history?"]
    );
    assert!(!a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::BrowserClear))));
    press(&mut a, &["right", "enter"]);
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::BrowserClear))));
}

#[test]
fn browser_show_window_setting_is_off_by_default_and_patches_core() {
    let mut a = app();
    a.state.config = Some(serde_json::json!({
        "revision": "cfg-1",
        "values": {"browser": {}}
    }));
    a.execute("app.settings");
    a.ui.settings_section = "browser".into();
    a.ui.settings_nav_focus = false;
    let rows = a.settings_rows();
    let items = a.settings_items();
    let ids: Vec<&str> = rows
        .iter()
        .filter_map(|at| match &items[*at] {
            SettingsItem::Row { row, .. } => Some(row.id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        ids,
        [
            "browser.chromium",
            "browser.download",
            "browser.show_window",
            "browser.clear",
            "browser.open_links",
            "browser.status",
            "browser.engine",
            "browser.always_allow_user",
            "browser.user_browser",
            "browser.user_browser_path",
            "browser.user_browser_profile"
        ]
    );
    let at = rows
        .iter()
        .position(|at| {
            matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == "browser.show_window")
        })
        .expect("Browser > Show browser window");
    a.ui.settings_row = at;
    a.effects.clear();
    press(&mut a, &["space"]);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Sync(nexus_tui::sync::Command::PatchConfig { revision, path, value }))
            if revision == "cfg-1" && path == "browser.show_window" && value == &serde_json::json!(true)
    ));
}

#[test]
fn browser_status_row_says_what_is_missing_and_asks_again_when_the_mode_changes() {
    let mut a = app();
    assert_eq!(
        a.browser_status_lines(),
        vec!["loading status…".to_string()]
    );
    a.execute("app.settings");
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(nexus_tui::actions::ApiCall::BrowserStatus))));
    a.ui.browser_status = Some(serde_json::json!({
        "ok": false, "mode": "own", "uvx": "/u/uvx", "browser": null, "chrome": null,
        "problems": ["no Chrome or Chromium found: install Google Chrome or Chromium (macOS: brew install --cask google-chrome)"],
        "note": "The browser tools use their own profile; your Chrome profile is never touched."
    }));
    let lines = a.browser_status_lines();
    assert_eq!(lines[0], "not ready");
    assert!(
        lines[1].starts_with("no Chrome or Chromium found")
            && lines[1].contains("install Google Chrome")
    );
    assert!(lines[2].contains("never touched"));
    a.ui.browser_status = Some(serde_json::json!({
        "ok": true, "mode": "own", "uvx": "/u/uvx", "problems": [], "note": "n", "chrome": null,
        "browser": {"name": "Google Chrome", "path": "/Applications/Google Chrome.app"}
    }));
    assert_eq!(
        a.browser_status_lines()[..2],
        [
            "ready".to_string(),
            "Google Chrome · own profile".to_string()
        ]
    );
    a.effects.clear();
    a.apply_sync(SyncMsg::Config(Ok(serde_json::json!({
        "revision": "cfg-2", "values": {"browser": {"always_allow_user": true}}
    }))));
    assert!(a
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(nexus_tui::actions::ApiCall::BrowserStatus))));
}

/// An app on the Settings view with `section` open and its rows focused, the row `id` selected.
fn settings_row_app(section: &str, id: &str) -> nexus_tui::app::App {
    let mut a = app();
    a.state.config = Some(serde_json::json!({
        "revision": "cfg-1",
        "values": {"browser": {"always_allow_user": false}, "defaults": {"permission": "allow"}}
    }));
    a.execute("app.settings");
    a.ui.settings_section = section.into();
    a.ui.settings_nav_focus = false;
    let rows = a.settings_rows();
    let items = a.settings_items();
    a.ui.settings_row = rows
        .iter()
        .position(|at| matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == id))
        .unwrap_or_else(|| panic!("row {id}"));
    a.effects.clear();
    a
}

#[test]
fn right_on_a_section_enters_it_and_changes_nothing() {
    let mut a = app();
    a.execute("app.settings");
    a.ui.settings_nav_focus = true;
    a.effects.clear();
    let theme = a.theme.opts.mode;
    press(&mut a, &["right"]);
    assert!(!a.ui.settings_nav_focus);
    assert_eq!(a.ui.settings_row, 0);
    assert_eq!(a.theme.opts.mode, theme);
    assert!(a.ui.settings_edit.is_none());
    assert!(a.effects.is_empty());
    // Left (and Esc) go back to the sections; Esc there closes Settings.
    press(&mut a, &["left"]);
    assert!(a.ui.settings_nav_focus);
    press(&mut a, &["right", "esc"]);
    assert!(a.ui.settings_nav_focus);
    assert_eq!(a.ui.view, View::Settings);
    press(&mut a, &["esc"]);
    assert_ne!(a.ui.view, View::Settings);
}

#[test]
fn arrows_on_a_row_never_change_config() {
    let mut a = settings_row_app("tools", "tools.default_permission");
    press(&mut a, &["right", "right", "down", "up"]);
    assert!(a.effects.is_empty());
    assert!(a.ui.settings_edit.is_none());
    press(&mut a, &["left"]);
    assert!(a.ui.settings_nav_focus);
    assert!(a.effects.is_empty());
}

#[test]
fn enter_and_space_flip_a_switch() {
    for key in ["enter", "space"] {
        let mut a = settings_row_app("browser", "browser.always_allow_user");
        press(&mut a, &[key]);
        assert!(
            a.ui.settings_edit.is_none(),
            "a switch flips without an edit state"
        );
        assert!(matches!(
            a.effects.last(),
            Some(Effect::Sync(nexus_tui::sync::Command::PatchConfig { path, value, .. }))
                if path == "browser.always_allow_user" && value == &serde_json::json!(true)
        ));
    }
}

#[test]
fn an_enum_edits_in_place_enter_sets_and_esc_restores() {
    let mut a = settings_row_app("appearance", "appearance.timeline_detail");
    let before = a.ui.detail;
    press(&mut a, &["enter"]);
    assert!(a.ui.settings_edit.is_some());
    let shown = draw(&mut a, 120, 36).1.join("\n");
    assert!(
        shown.contains("choose") && shown.contains("cancel"),
        "{shown}"
    );
    press(&mut a, &["right"]);
    assert_eq!(a.ui.detail, before, "choosing is a draft until Enter");
    press(&mut a, &["esc"]);
    assert!(a.ui.settings_edit.is_none());
    assert_eq!(a.ui.detail, before, "Esc restores the previous value");
    assert!(
        !a.ui.settings_nav_focus,
        "Esc cancels the edit, not the pane"
    );
    press(&mut a, &["enter", "right", "enter"]);
    assert_ne!(a.ui.detail, before, "Enter sets the chosen value");
    assert!(a.ui.settings_edit.is_none());
}

#[test]
fn settings_footer_shows_the_keys_of_the_current_mode() {
    let mut a = app();
    a.execute("app.settings");
    a.ui.settings_nav_focus = true;
    let shown = draw(&mut a, 120, 36).1.join("\n");
    assert!(
        shown.contains("section") && shown.contains("focus") && shown.contains("close"),
        "{shown}"
    );
    press(&mut a, &["enter"]);
    let shown = draw(&mut a, 120, 36).1.join("\n");
    assert!(
        shown.contains("move") && shown.contains("change") && shown.contains("back"),
        "{shown}"
    );
}

fn usage_scenario() -> serde_json::Value {
    serde_json::from_str(nexus_interface::scenarios::PROVIDER_USAGE).unwrap()
}

/// The scenario's timestamps are written against `fetched: 1`; move them to `now`.
fn usage_at(now: f64) -> serde_json::Value {
    fn shift(v: &mut serde_json::Value, by: f64) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, v) in map.iter_mut() {
                    if matches!(k.as_str(), "resets_at" | "fetched") {
                        if let Some(n) = v.as_f64() {
                            *v = serde_json::json!(n + by);
                        }
                    } else if k == "expires_at" {
                        if let Some(list) = v.as_array_mut() {
                            for e in list {
                                *e = serde_json::json!(e.as_f64().unwrap() + by);
                            }
                        }
                    } else {
                        shift(v, by);
                    }
                }
            }
            serde_json::Value::Array(list) => list.iter_mut().for_each(|v| shift(v, by)),
            _ => {}
        }
    }
    let mut data = usage_scenario();
    shift(&mut data, now - 1.0);
    data
}

fn mouse_to(app: &mut nexus_tui::app::App, x: u16, y: u16) {
    app.handle_mouse(crossterm::event::MouseEvent {
        kind: crossterm::event::MouseEventKind::Moved,
        column: x,
        row: y,
        modifiers: crossterm::event::KeyModifiers::NONE,
    });
}

fn shot(name: &str, text: &str) {
    if let Some(dir) = std::env::var_os("NEXUS_SHOT_DIR") {
        std::fs::write(std::path::Path::new(&dir).join(name), text).unwrap();
    }
}

fn usage_done(app: &mut nexus_tui::app::App, call: ApiCall) {
    app.apply_done(ActionDone {
        call,
        result: Ok(Done {
            usage: Some(usage_at(nexus_tui::app::now_secs())),
            ..Done::default()
        }),
    });
}

#[test]
fn usage_hides_codex_notes_and_breakdown_and_links_reset_credits() {
    use nexus_tui::usage::{rows, Row};
    let data = usage_scenario();
    let all = rows(&data, 1.0);
    let text = format!("{all:?}");
    assert!(!text.contains("Other Codex note"), "{text}");
    assert!(!text.contains("Breakdown"), "{text}");
    assert!(text.contains("Other xAI note"));
    let url = "https://chatgpt.com/codex/settings/usage";
    assert!(all
        .iter()
        .any(|r| matches!(r, Row::Provider { url: u, .. } if u == url)));
    assert!(
        all.iter().any(|r| matches!(r, Row::Resets { text, url: u }
        if u == url && text == "2 resets · expires in 3d")),
        "{text}"
    );
    let none = serde_json::json!({"providers": [{"id": "codex", "label": "C", "windows": [], "reset_credits": {"available": 0, "expires_at": []}}]});
    assert!(!format!("{:?}", rows(&none, 1.0)).contains("Resets"));
}

#[test]
fn usage_reserve_levels_use_four_shared_thresholds() {
    use nexus_tui::usage::{reserve_level, rows, Level, Row};
    for (value, level) in [
        (Some(26.0), Level::Green),
        (Some(3.0), Level::Green),
        (Some(2.4), Level::Gray),
        (Some(0.0), Level::Gray),
        (Some(-2.4), Level::Gray),
        (Some(-3.0), Level::Orange),
        (Some(-14.0), Level::Orange),
        (Some(-15.0), Level::Red),
        (Some(-40.0), Level::Red),
        (None, Level::Gray),
    ] {
        assert_eq!(reserve_level(value), level, "{value:?}");
    }
    let levels: Vec<(String, Level)> = rows(&usage_scenario(), 1.0)
        .into_iter()
        .filter_map(|r| match r {
            Row::Window { reserve, level, .. } if reserve != "—" => Some((reserve, level)),
            _ => None,
        })
        .collect();
    for level in [Level::Green, Level::Gray, Level::Orange, Level::Red] {
        assert!(
            levels.iter().any(|(_, l)| *l == level),
            "{level:?} {levels:?}"
        );
    }
    assert!(
        levels.contains(&("+26%".into(), Level::Green)),
        "{levels:?}"
    );
}

#[test]
fn usage_modal_links_open_the_dashboard_url() {
    use nexus_tui::app::Effect;
    use nexus_tui::ui::Target;
    let mut app = app();
    press(&mut app, &["ctrl+u"]);
    usage_done(&mut app, ApiCall::Usage);
    let (_, rows) = draw(&mut app, 120, 40);
    let text = rows.join("\n");
    assert!(text.contains("2 resets · expires in"), "{text}");
    assert!(text.contains("+26%") && text.contains("-25%"), "{text}");
    assert!(!text.contains("expires now"), "{text}");
    shot("tui-usage-modal.txt", &text);
    let url = "https://chatgpt.com/codex/settings/usage".to_string();
    let rect = app
        .hits
        .rect_of(&Target::OpenUrl(url.clone()))
        .expect("link");
    app.effects.clear();
    click(&mut app, rect.x, rect.y);
    assert!(app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::OpenUrl(u) if *u == url)));
}

#[test]
fn rail_usage_button_sits_above_add_previews_on_hover_and_opens_the_modal() {
    use nexus_tui::ui::Target;
    use unicode_width::UnicodeWidthStr;
    assert_eq!("◔".width(), 1);
    let mut app = app();
    let (_, _) = draw(&mut app, 120, 36);
    let usage = app.hits.rect_of(&Target::RailUsage).expect("usage button");
    let add = app.hits.rect_of(&Target::AddProject).expect("add");
    assert_eq!(usage.bottom(), add.y);
    app.effects.clear();
    mouse_to(&mut app, usage.x, usage.y + 1);
    assert!(app
        .effects
        .iter()
        .any(|e| matches!(e, Effect::Api(ApiCall::UsagePreview))));
    usage_done(&mut app, ApiCall::UsagePreview);
    assert!(app.ui.overlay.is_none());
    let (_, rows) = draw(&mut app, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("◔"), "{text}");
    for expected in [
        "5h 0%",
        "wk 76%",
        "+26%",
        "2 resets",
        "wk 32%",
        "-25%",
        "mo 91%",
        "timed out",
    ] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }
    for name in ["ChatGPT (Codex)", "Claude (Agent SDK)", "OpenCode Go"] {
        let line = text
            .lines()
            .find(|l| l.contains(name))
            .expect("preview row");
        assert!(!line.contains('·'), "separators are gone: {line}");
    }
    assert!(text.contains("OpenCode Go"), "{text}");
    assert!(text.contains("timed out"), "{text}");
    shot("tui-rail-usage-hover.txt", &text);
    app.effects.clear();
    click(&mut app, usage.x, usage.y + 1);
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::Usage { .. })
    ));
}

/// Root cause of "it vanished after I clicked it": the hover read used `ApiCall::Usage`, whose
/// failure handler closes the modal and toasts. A hover read landing after the click closed the
/// modal that had just opened. The hover read is now `ApiCall::UsagePreview` and never touches it.
#[test]
fn rail_usage_preview_failure_after_click_keeps_the_modal_and_the_button() {
    use nexus_tui::ui::Target;
    let mut app = app();
    let (_, _) = draw(&mut app, 120, 36);
    let usage = app.hits.rect_of(&Target::RailUsage).expect("usage button");
    mouse_to(&mut app, usage.x, usage.y + 1);
    click(&mut app, usage.x, usage.y + 1);
    app.apply_done(ActionDone {
        call: ApiCall::UsagePreview,
        result: Err("timed out".into()),
    });
    assert!(matches!(
        app.ui.overlay.as_ref().map(|o| &o.kind),
        Some(OverlayKind::Usage { .. })
    ));
    usage_done(&mut app, ApiCall::Usage);
    let (_, open) = draw(&mut app, 120, 36);
    assert!(open.join("\n").contains("2 resets"));
    press(&mut app, &["esc"]);
    assert!(app.ui.overlay.is_none());
    let (_, rows) = draw(&mut app, 120, 36);
    assert!(app.hits.rect_of(&Target::RailUsage).is_some());
    // The failed read is retried on the next entry, so the preview recovers.
    mouse_to(&mut app, 60, 5);
    app.effects.clear();
    mouse_to(&mut app, usage.x, usage.y + 1);
    let (_, after) = draw(&mut app, 120, 36);
    assert!(after.join("\n").contains("Provider usage"));
    shot("tui-rail-after-close.txt", &after.join("\n"));
    let _ = rows;
}

#[test]
fn browser_engine_setting_defaults_to_auto_and_patches_core() {
    let mut a = app();
    a.state.config = Some(serde_json::json!({
        "revision": "cfg-1",
        "values": {"browser": {}}
    }));
    a.execute("app.settings");
    a.ui.settings_section = "browser".into();
    a.ui.settings_nav_focus = false;
    let rows = a.settings_rows();
    let items = a.settings_items();
    let at = rows
        .iter()
        .position(
            |at| matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == "browser.engine"),
        )
        .expect("Browser > Browser engine");
    a.ui.settings_row = at;
    let row = match &items[rows[at]] {
        SettingsItem::Row { row, .. } => row.clone(),
        _ => unreachable!(),
    };
    let (options, current) = a.settings_segments(&row).unwrap();
    assert_eq!(options, ["auto", "cef", "chrome-for-testing", "system"]);
    assert_eq!(current, "auto");
    a.effects.clear();
    press(&mut a, &["space", "right", "enter"]);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Sync(nexus_tui::sync::Command::PatchConfig { revision, path, value }))
            if revision == "cfg-1" && path == "browser.engine" && value == &serde_json::json!("cef")
    ));
}

#[test]
fn browser_open_links_setting_defaults_to_nexus_and_patches_core() {
    let mut a = app();
    a.state.config = Some(serde_json::json!({
        "revision": "cfg-1",
        "values": {"browser": {}, "links": {"open_in": "nexus"}}
    }));
    a.execute("app.settings");
    a.ui.settings_section = "browser".into();
    a.ui.settings_nav_focus = false;
    let rows = a.settings_rows();
    let items = a.settings_items();
    let at = rows
        .iter()
        .position(|at| {
            matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == "browser.open_links")
        })
        .expect("Browser > Open links in");
    a.ui.settings_row = at;
    let row = match &items[rows[at]] {
        SettingsItem::Row { row, .. } => row.clone(),
        _ => unreachable!(),
    };
    assert_eq!(row.label, "Open links in");
    let (options, current) = a.settings_segments(&row).unwrap();
    assert_eq!(options, ["Nexus browser", "System browser"]);
    assert_eq!(current, "Nexus browser");
    a.effects.clear();
    press(&mut a, &["space", "right", "enter"]);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Sync(nexus_tui::sync::Command::PatchConfig { revision, path, value }))
            if revision == "cfg-1" && path == "links.open_in" && value == &serde_json::json!("system")
    ));
}

#[test]
fn wake_settings_default_hide_off_macos_and_persist() {
    let home = std::env::temp_dir().join(format!("nexus-tui-wake-prefs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let mut a = App::new(
        nexus_tui::state::AppState::new(),
        nexus_tui::theme::Theme::new(opts(Mode::Dark, Tier::TrueColor)),
        (120, 36),
    );
    let prefs = nexus_tui::prefs::Prefs::default();
    a.apply_prefs(&home, prefs.clone(), nexus_tui::prefs::Overrides::default());
    assert!(!a.ui.wake, "wake listening is off by default");
    assert!(a.ui.wake_nexus);
    assert!(a.ui.wake_hey_nexus);
    assert_eq!(a.ui.wake_sensitivity.as_str(), "normal");

    a.ui.settings_section = "dictation".into();
    let rows = a.settings_items();
    let wake_rows: Vec<&str> = rows
        .iter()
        .filter_map(|item| match item {
            SettingsItem::Row { row, .. } if row.id.starts_with("dictation.wake") => {
                Some(row.id.as_str())
            }
            _ => None,
        })
        .collect();
    if cfg!(target_os = "macos") {
        assert_eq!(
            wake_rows,
            vec![
                "dictation.wake",
                "dictation.wake_nexus",
                "dictation.wake_hey_nexus",
                "dictation.wake_sensitivity",
                "dictation.wake_acknowledgements"
            ]
        );
    } else {
        assert!(wake_rows.is_empty());
    }

    a.ui.wake = true;
    a.ui.wake_nexus = false;
    a.ui.wake_hey_nexus = false;
    a.ui.wake_sensitivity = nexus_tui::wake::WakeSensitivity::High;
    a.ui.wake_status = nexus_tui::wake::WakeHeader::Listening;
    a.persist_prefs();
    let saved = nexus_tui::prefs::load(&home);
    assert_eq!(saved.dictation.wake, Some(true));
    assert_eq!(saved.dictation.wake_nexus, Some(false));
    assert_eq!(saved.dictation.wake_hey_nexus, Some(false));
    assert_eq!(saved.dictation.wake_sensitivity.as_deref(), Some("high"));

    let mut restored = App::new(
        nexus_tui::state::AppState::new(),
        nexus_tui::theme::Theme::new(opts(Mode::Dark, Tier::TrueColor)),
        (120, 36),
    );
    restored.apply_prefs(&home, saved, nexus_tui::prefs::Overrides::default());
    assert!(restored.ui.wake);
    assert!(!restored.ui.wake_nexus);
    assert!(!restored.ui.wake_hey_nexus);
    assert_eq!(restored.ui.wake_sensitivity.as_str(), "high");
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn wake_settings_rows_change_and_push_the_listener_settings() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let mut a = app();
    a.execute("app.settings");
    a.ui.settings_section = "dictation".into();
    a.ui.settings_nav_focus = false;
    let position = |a: &App, id: &str| {
        let rows = a.settings_rows();
        let items = a.settings_items();
        rows.iter()
            .position(|at| matches!(&items[*at], SettingsItem::Row { row, .. } if row.id == id))
            .unwrap_or_else(|| panic!("missing Settings row {id}"))
    };
    a.ui.settings_row = position(&a, "dictation.wake");
    a.effects.clear();
    press(&mut a, &["enter"]);
    assert!(a.ui.wake);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Sync(nexus_tui::sync::Command::Wake(
            nexus_tui::wake::WakeAction::Settings(settings)
        ))) if settings.enabled
    ));

    a.ui.settings_row = position(&a, "dictation.wake_nexus");
    a.effects.clear();
    press(&mut a, &["enter"]);
    assert!(!a.ui.wake_nexus);
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Sync(nexus_tui::sync::Command::Wake(
            nexus_tui::wake::WakeAction::Settings(settings)
        ))) if !settings.nexus
    ));

    a.ui.settings_row = position(&a, "dictation.wake_sensitivity");
    a.effects.clear();
    press(&mut a, &["enter", "right", "enter"]);
    assert_eq!(a.ui.wake_sensitivity.as_str(), "high");
    assert!(matches!(
        a.effects.last(),
        Some(Effect::Sync(nexus_tui::sync::Command::Wake(
            nexus_tui::wake::WakeAction::Settings(settings)
        ))) if settings.sensitivity == nexus_tui::wake::WakeSensitivity::High
    ));
}

#[test]
fn wake_detection_starts_the_manager_exactly_once() {
    let mut a = app();
    a.effects.clear();
    let wakes = |a: &App| {
        a.effects
            .iter()
            .filter(|effect| {
                matches!(effect, Effect::Sync(nexus_tui::sync::Command::Manager(c))
                    if c.path == "/api/manager/wake")
            })
            .count()
    };
    a.apply_sync(SyncMsg::Wake(nexus_tui::wake::WakeUpdate::Detected {
        phrase: "nexus".into(),
        score: 0.91,
        token: "tok-1".into(),
        at: 12.0,
    }));
    // The wake word always starts the Manager; it never starts dictation.
    assert_eq!(a.ui.dictation.phase, Phase::Idle);
    assert_eq!(wakes(&a), 1);
    a.apply_sync(SyncMsg::Wake(nexus_tui::wake::WakeUpdate::Detected {
        phrase: "nexus".into(),
        score: 0.95,
        token: "tok-1".into(),
        at: 12.0,
    }));
    assert_eq!(wakes(&a), 1, "a call already starting is not restarted");
}

#[test]
fn header_manager_control_shows_a_dim_dot_grid_when_wake_listens() {
    use nexus_tui::wake::WakeHeader;
    let mut a = app();
    a.state.config = Some(serde_json::json!({"values": {"manager": {"enabled": true}}}));
    let blue = a.theme.color("agent.blue").unwrap();
    let violet = a.theme.color("agent.violet").unwrap();
    let grid = |a: &mut App| {
        let (buf, rows) = draw(a, 120, 36);
        let rect = a
            .hits
            .rect_of(&Target::ManagerSession)
            .expect("manager control");
        let symbols: Vec<char> = (rect.x..rect.right())
            .filter_map(|x| buf[(x, rect.y)].symbol().chars().next())
            .collect();
        let fg = (rect.x..rect.right())
            .map(|x| buf[(x, rect.y)].clone())
            .find(|c| c.symbol() != "\u{28ff}")
            .map(|c| c.fg)
            .unwrap_or(buf[(rect.x, rect.y)].fg);
        (symbols, fg, rows)
    };
    a.ui.wake_status = WakeHeader::Off;
    a.ui.wake = false;
    let (off_symbols, off_fg, off_rows) = grid(&mut a);
    assert!(
        off_symbols.iter().all(|c| *c == '\u{28ff}'),
        "the idle control is only the dot grid"
    );
    assert!(!off_rows[0].contains("Manager"), "{}", off_rows[0]);
    assert_ne!(off_fg, blue);
    assert_ne!(off_fg, violet);

    a.ui.wake = true;
    for status in [WakeHeader::Listening, WakeHeader::Elsewhere] {
        a.ui.wake_status = status;
        let (symbols, on_fg, rows) = grid(&mut a);
        assert!(
            symbols.iter().any(|c| *c != '\u{28ff}'),
            "{status:?}: wake armed scatters blinking dots"
        );
        assert!(
            symbols.contains(&'\u{28ff}'),
            "{status:?}: the grid stays mostly unlit"
        );
        assert_ne!(
            on_fg, off_fg,
            "{status:?}: the dark-blue wake dots differ from the dim grey grid"
        );
        assert_ne!(on_fg, blue);
        assert_ne!(on_fg, violet);
        assert!(!rows[0].contains("Manager"), "{}", rows[0]);
    }
}

#[test]
fn wake_word_menu_item_toggles_setting_acquire_and_release_and_persists() {
    use nexus_tui::ui::ManagerMenuItem;
    use nexus_tui::wake::{WakeAction, WakeHeader};
    let home = std::env::temp_dir().join(format!("nexus-tui-wake-click-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let mut a = app();
    a.state.config = Some(serde_json::json!({"values": {"manager": {"enabled": true}}}));
    a.ui.wake_status = WakeHeader::Off;
    a.apply_prefs(
        &home,
        nexus_tui::prefs::Prefs::default(),
        nexus_tui::prefs::Overrides::default(),
    );
    a.effects.clear();

    let toggle_wake = |a: &mut App, on: bool| {
        let _ = draw(a, 120, 36);
        let control = a
            .hits
            .rect_of(&Target::ManagerSession)
            .expect("manager control");
        right_click(a, control.x + 2, control.y);
        let _ = draw(a, 120, 36);
        let item = a
            .hits
            .rect_of(&Target::ManagerMenuItem(ManagerMenuItem::WakeWord))
            .expect("Wake word item");
        click(a, item.x + 2, item.y);
        assert_eq!(a.ui.wake, on);
    };

    toggle_wake(&mut a, true);
    let settings = a
        .effects
        .iter()
        .rev()
        .find_map(|effect| match effect {
            Effect::Sync(nexus_tui::sync::Command::Wake(WakeAction::Settings(settings))) => {
                Some(settings.clone())
            }
            _ => None,
        })
        .expect("the menu item sends the Shell settings to the wake listener");
    assert!(settings.enabled);
    a.persist_prefs();
    assert_eq!(
        nexus_tui::prefs::load(&home).dictation.wake,
        Some(true),
        "the menu toggle is saved like the Settings switch"
    );

    a.effects.clear();
    a.ui.wake_status = WakeHeader::Listening;
    toggle_wake(&mut a, false);
    let settings = a
        .effects
        .iter()
        .rev()
        .find_map(|effect| match effect {
            Effect::Sync(nexus_tui::sync::Command::Wake(WakeAction::Settings(settings))) => {
                Some(settings.clone())
            }
            _ => None,
        })
        .expect("the menu item sends the release settings to the wake listener");
    assert!(!settings.enabled);
    a.persist_prefs();
    assert_eq!(nexus_tui::prefs::load(&home).dictation.wake, Some(false));
    let _ = std::fs::remove_dir_all(home);
}

fn subagent_tree() -> App {
    let mut a = app();
    let base = a.state.model.sessions[SESSION].clone();
    for (id, parent, title, status, updated) in [
        ("sub_busy", SESSION, "Busy helper", "busy", 3.0),
        ("sub_done", SESSION, "Finished helper", "idle", 2.0),
        ("sub_wait", SESSION, "Approval helper", "idle", 4.0),
        ("sub_grand", "sub_busy", "Nested helper", "busy", 5.0),
    ] {
        let mut s = base.clone();
        s.id = id.into();
        s.parent_id = Some(parent.into());
        s.title = title.into();
        s.status = Some(status.into());
        s.updated = updated;
        s.last_user_message_at = Some(10.0 - updated);
        a.state.model.sessions.insert(id.into(), s);
    }
    a.state.model.approvals.insert(
        "ap1".into(),
        serde_json::from_value(
            serde_json::json!({"id": "ap1", "session_id": "sub_wait", "tool": "bash"}),
        )
        .unwrap(),
    );
    a
}

#[test]
fn subagents_sort_by_latest_message_not_latest_activity() {
    let mut a = subagent_tree();
    a.state
        .model
        .sessions
        .get_mut("sub_wait")
        .unwrap()
        .last_user_message_at = Some(20.0);
    a.state.model.sessions.get_mut("sub_done").unwrap().updated = 100.0;
    let ids: Vec<_> = a.subagent_rows().into_iter().map(|(id, _, _)| id).collect();
    assert_eq!(ids, ["sub_wait", "sub_done", "sub_busy", "sub_grand"]);
}

#[test]
fn subagents_section_lists_direct_children_with_nested_grandchildren_and_statuses() {
    let mut a = subagent_tree();
    a.state.model.sessions.get_mut("sub_busy").unwrap().status = Some("idle".into());
    let rows: Vec<_> = a.subagent_rows().into_iter().collect();
    assert_eq!(
        rows,
        [
            ("sub_done".to_owned(), 0, "Finished"),
            ("sub_busy".to_owned(), 0, "Waiting on child"),
            ("sub_grand".to_owned(), 1, "Working"),
            ("sub_wait".to_owned(), 0, "Waiting for approval"),
        ]
    );
    assert_eq!(a.work_status("sub_busy"), "Waiting on child");
}

#[test]
fn subagents_section_opens_a_child_in_one_click_and_the_parent_row_returns() {
    let mut a = subagent_tree();
    let (_, text) = draw(&mut a, 120, 36);
    let all = text.join("\n");
    assert!(all.contains("Subagents"), "{all}");
    assert!(all.contains("3 active"), "{all}");
    assert!(all.contains("Waiting for approval"), "{all}");
    assert!(all.contains("Finished"), "{all}");
    let rect = a
        .hits
        .rect_of(&Target::SubagentRow("sub_wait".into()))
        .expect("child row has a hit");
    click(&mut a, rect.x + 2, rect.y);
    assert_eq!(a.viewed_id(), Some("sub_wait"));
    draw(&mut a, 120, 36);
    let parent = a
        .hits
        .rect_of(&Target::SubagentRow(SESSION.into()))
        .expect("parent row stays");
    click(&mut a, parent.x + 2, parent.y);
    assert_eq!(a.viewed_id(), Some(SESSION));
}

#[test]
fn subagent_status_falls_back_to_working_and_reports_disconnected() {
    let mut a = subagent_tree();
    a.state.model.approvals.clear();
    a.state.model.sessions.get_mut("sub_wait").unwrap().status = Some("busy".into());
    assert_eq!(a.work_status("sub_wait"), "Working");
    a.ui.failed_sessions.insert("sub_done".into());
    assert_eq!(a.work_status("sub_done"), "Failed");
    a.apply_sync(SyncMsg::Connection(
        nexus_tui::state::ConnectionState::Offline {
            reason: "down".into(),
        },
    ));
    assert_eq!(a.work_status("sub_wait"), "Disconnected");
}

#[test]
fn subagents_section_is_reachable_and_openable_by_keyboard() {
    let mut a = subagent_tree();
    draw(&mut a, 120, 36);
    let entries = a.side_entries().len();
    a.ui.cursor.insert(Tab::Sessions, 0);
    // alt+h focuses the sidebar, then Down through the session rows reaches the parent row.
    press(&mut a, &["alt+h"]);
    assert_eq!(a.ui.focus, Focus::Sidebar);
    for _ in 0..entries {
        press(&mut a, &["down"]);
    }
    assert_eq!(a.cursor(Tab::Sessions), entries);
    press(&mut a, &["enter"]);
    assert_eq!(
        a.viewed_id(),
        Some(SESSION),
        "the parent row returns to the parent"
    );
    // Opening a session puts focus in the composer; alt+h brings it back to the sidebar.
    press(&mut a, &["alt+h", "down"]);
    assert_eq!(a.cursor(Tab::Sessions), entries + 1);
    press(&mut a, &["enter"]);
    assert_eq!(
        a.viewed_id(),
        Some("sub_done"),
        "Enter opens the focused child row"
    );
    draw(&mut a, 120, 36);
    let text = draw(&mut a, 120, 36).1.join("\n");
    assert!(text.contains("Finished"), "{text}");
    // Up from the first child reaches the parent row and returns to the parent.
    press(&mut a, &["alt+h", "up"]);
    assert_eq!(a.cursor(Tab::Sessions), entries);
    press(&mut a, &["enter"]);
    assert_eq!(a.viewed_id(), Some(SESSION));
}
