//! `nexus-tui`: the keyboard-first terminal client for Nexus Core.
//!
//! `nexus-tui`                  run the TUI
//! `nexus-tui --once`           connect, print state once live, exit (no UI)
//! `nexus-tui --dump-frame WxH` connect, render the real shell to text (or SVG), exit
//! See `--help` for the display options.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use nexus_tui::actions::{self, ActionDone, ApiCall};
use nexus_tui::api::{Event as ApiEvent, History, Message, Snapshot};
use nexus_tui::app::{App, Effect, Sound};
use nexus_tui::discovery;
use nexus_tui::frames::{self, Applied};
use nexus_tui::keys;
use nexus_tui::prefs;
use nexus_tui::render;
use nexus_tui::state::{AppState, ConnectionState};
use nexus_tui::svg;
use nexus_tui::sync::{self, ResyncCause, SyncConfig, SyncMsg};
use nexus_tui::term;
use nexus_tui::text::base64;
use nexus_tui::theme::{Mode, Options, Theme, Tier};
use tokio::sync::mpsc;

const HELP: &str = "nexus-tui - terminal client for Nexus Core

USAGE: nexus-tui [options]

Display options (flags override the environment):
  --dark | --light       colour mode (default: system, else COLORFGBG or dark)
  --mono                 monochrome (also NO_COLOR or TERM=dumb)
  --256 | --16           colour tier when COLORTERM does not say truecolor
  --ascii                ASCII glyphs (also NEXUS10_ASCII=1 or a non-UTF-8 locale)
  --reduced-motion       no spinner animation (also NEXUS10_REDUCED_MOTION=1)

Layout and appearance changes are remembered in $NEXUS10_HOME/tui.json;
flags and the environment override it for the run.

Other:
  --once                 print connection state and sessions once live, then exit
  --dump-frame W,HxW,H   render the shell as text at these sizes, then exit
                         (e.g. 80x24,120x36); add --open first (or --open SESSION_ID) to
                         select the most recent (or that) session, --out DIR to write files
  --keys \"SPEC\"         with --dump-frame: press keys before rendering, space
                         separated: ctrl+p esc down enter alt+2; any other
                         token is typed as text (\"/mo\")
  --svg                  with --dump-frame --out: also write <name>.svg
                         (real colours and styles; truecolor unless --256/--16)
  --name NAME            with --dump-frame --out: file stem (default
                         frame-WxH; with several sizes NAME-WxH)
  --bench WxH            open the most recent session and print load time,
                         RSS and frame times while scrolling (tools/bench.sh)
  --replay               with --bench: replay a deterministic in-memory stream
                         instead of opening Core; reports burst and paced
                         frames (NEXUS_TUI_REPLAY_MESSAGES, _EVENTS)
  --help
";

struct Args {
    opts: Options,
    over: prefs::Overrides,
    once: bool,
    dump: Vec<(u16, u16)>,
    out: Option<PathBuf>,
    open_first: bool,
    open_id: Option<String>,
    svg: bool,
    keys: Vec<Vec<KeyEvent>>,
    name: Option<String>,
    bench: Option<(u16, u16)>,
    replay: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut opts = Options::from_env();
    let mut a = Args {
        opts,
        over: prefs::Overrides::default(),
        once: false,
        dump: Vec::new(),
        out: None,
        open_first: false,
        open_id: None,
        svg: false,
        keys: Vec::new(),
        name: None,
        bench: None,
        replay: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                print!("{HELP}");
                std::process::exit(0);
            }
            "--dark" => {
                opts.mode = Mode::Dark;
                a.over.mode = true;
            }
            "--light" => {
                opts.mode = Mode::Light;
                a.over.mode = true;
            }
            "--mono" => {
                opts.tier = Tier::Mono;
                a.over.tier = true;
            }
            "--256" => {
                opts.tier = Tier::Ansi256;
                a.over.tier = true;
            }
            "--16" => {
                opts.tier = Tier::Ansi16;
                a.over.tier = true;
            }
            "--ascii" => opts.ascii = true,
            "--reduced-motion" => opts.reduced_motion = true,
            "--once" => a.once = true,
            "--open" => match it.next().as_deref() {
                Some("first") => a.open_first = true,
                Some(id) if !id.starts_with('-') => a.open_id = Some(id.to_owned()),
                _ => return Err("--open takes: first or a session id".into()),
            },
            "--svg" => a.svg = true,
            "--keys" => a.keys = keys::parse_spec(&it.next().ok_or("--keys needs a spec")?)?,
            "--name" => a.name = Some(it.next().ok_or("--name needs a file stem")?),
            "--out" => a.out = Some(PathBuf::from(it.next().ok_or("--out needs a directory")?)),
            "--replay" => a.replay = true,
            "--bench" => {
                let v = it.next().ok_or("--bench needs a size such as 120x36")?;
                let (w, h) = v.split_once('x').ok_or_else(|| format!("bad size {v}"))?;
                let size = (w.parse(), h.parse());
                let (Ok(w), Ok(h)) = size else {
                    return Err(format!("bad size {v}"));
                };
                a.bench = Some((w, h));
            }
            "--dump-frame" => {
                let v = it.next().ok_or("--dump-frame needs sizes such as 80x24")?;
                for s in v.split(',') {
                    let (w, h) = s.split_once('x').ok_or_else(|| format!("bad size {s}"))?;
                    a.dump.push((
                        w.parse().map_err(|_| format!("bad size {s}"))?,
                        h.parse().map_err(|_| format!("bad size {s}"))?,
                    ));
                }
            }
            other => return Err(format!("unknown option {other}; see --help")),
        }
    }
    a.opts = opts;
    Ok(a)
}

#[tokio::main]
async fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("nexus-tui: {e}");
            std::process::exit(2);
        }
    };
    let home = match discovery::home() {
        Ok(h) => h,
        Err(e) => {
            eprintln!("nexus-tui: {e}");
            std::process::exit(2);
        }
    };
    nexus_tui::perf::init(&home);
    nexus_tui::wake::init_log(&home);
    let mut cfg = SyncConfig::new(home.clone());
    cfg.bootstrap = std::env::var_os("NEXUS_TUI_NO_START").is_none();
    let code = if args.once {
        once(cfg).await
    } else if let Some(size) = args.bench {
        if args.replay {
            replay(args.opts, size)
        } else {
            bench(cfg, args.opts, size).await
        }
    } else if !args.dump.is_empty() {
        dump(cfg, &args).await
    } else {
        match run(cfg, home, args.opts, args.over).await {
            Ok(()) => 0,
            Err(e) => {
                term::leave();
                eprintln!("nexus-tui: {e}");
                1
            }
        }
    };
    std::process::exit(code);
}

// ---- interactive -------------------------------------------------------------

/// Everything the loop owns besides the four channels it wakes on. Splitting
/// these out lets one item's effects be dispatched before the next item is
/// applied.
struct Interactive {
    app: App,
    terminal: term::Term,
    commands: mpsc::UnboundedSender<sync::Command>,
    home: PathBuf,
    done_tx: mpsc::UnboundedSender<ActionDone>,
    image_tx: mpsc::UnboundedSender<(String, Result<nexus_tui::images::Clip, String>)>,
    capture_tx: mpsc::UnboundedSender<nexus_tui::dictation::CaptureEvent>,
    capture: Option<nexus_tui::dictation::CaptureHandle>,
    loading_cue: Option<tokio::task::JoinHandle<()>>,
    program_status: nexus_tui::program_status::Tracker,
    terminal_tx: mpsc::UnboundedSender<nexus_tui::terminal_panel::TerminalEvent>,
    /// One stream task per attached terminal, by generation.
    terminal_tasks: std::collections::HashMap<u64, tokio::task::JoinHandle<()>>,
    /// The dictation gesture setting last pushed to the terminal.
    option_key: bool,
    presence_last_sent: Option<Instant>,
    window_focused: bool,
}

fn presence_due(last_sent: Option<Instant>, now: Instant) -> bool {
    last_sent.is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_secs(30))
}

fn presence_for_input(
    event: &Event,
    last_sent: &mut Option<Instant>,
    now: Instant,
) -> Option<ApiCall> {
    use crossterm::event::MouseEventKind;
    let active = match event {
        Event::Key(key) => key.kind != KeyEventKind::Release,
        Event::Mouse(mouse) => matches!(
            mouse.kind,
            MouseEventKind::Down(_)
                | MouseEventKind::ScrollDown
                | MouseEventKind::ScrollUp
                | MouseEventKind::ScrollLeft
                | MouseEventKind::ScrollRight
        ),
        Event::Paste(_) | Event::FocusGained => true,
        _ => false,
    };
    if active && presence_due(*last_sent, now) {
        *last_sent = Some(now);
        Some(ApiCall::Presence)
    } else {
        None
    }
}

/// Draw one frame; shared by the first splash paint and the main loop.
fn draw_terminal(terminal: &mut term::Term, app: &mut App) -> std::io::Result<()> {
    let _output = term::output_lock();
    term::synchronized_update(&mut std::io::stdout(), || {
        terminal.draw(|f| render::render(f, app)).map(|_| ())?;
        let graphics = app.annotate_live.borrow_mut().take();
        if !graphics.is_empty() {
            use std::io::Write;
            let mut out = std::io::stdout();
            out.write_all(graphics.as_bytes())?;
            out.flush()?;
        }
        Ok(())
    })
}

impl Interactive {
    fn report_presence(&mut self, event: &Event) {
        if let Some(call) = presence_for_input(event, &mut self.presence_last_sent, Instant::now())
        {
            let home = self.home.clone();
            tokio::spawn(async move {
                let api = actions::api_for(&home);
                let _ = actions::run(api, call).await;
            });
        }
    }

    fn apply_probe(&mut self, probe: ProbeResult) {
        term::set_keyboard_enhancement_supported(probe.keyboard_supported);
        self.app.annotate_live.borrow_mut().configure(
            nexus_tui::annotate::ghostty_env(
                std::env::var("TERM_PROGRAM").ok().as_deref(),
                std::env::var("TMUX").ok().as_deref(),
            ) && probe.picker.protocol_type() == ratatui_image::picker::ProtocolType::Kitty,
            probe.picker.font_size(),
        );
        self.app.image_viewer.borrow_mut().set_picker(probe.picker);
    }

    fn draw(&mut self) -> std::io::Result<()> {
        draw_terminal(&mut self.terminal, &mut self.app)?;
        self.app.terminal_resize();
        // Stored images a drawn thumbnail needs: fetched once each, then redrawn.
        for id in self.app.image_viewer.borrow_mut().take_wanted() {
            let _ = self.commands.send(sync::Command::Artifact(id));
        }
        Ok(())
    }

    /// Reconcile program status and run this item's effects, in order. Effects
    /// are the barrier between items; `halt` means the loop must exit now
    /// (Quit), and a suspend or external editor always asks for a redraw.
    fn settle(&mut self) -> std::io::Result<Applied> {
        let mut dirty = false;
        nexus_tui::program_status::emit(self.program_status.reconcile(&self.app.state));
        self.app.persist_prefs();
        if self.option_key != self.app.ui.option_key {
            self.option_key = self.app.ui.option_key;
            term::set_option_key(self.option_key);
        }
        for effect in std::mem::take(&mut self.app.effects) {
            match effect {
                Effect::TerminalStop(generation) => {
                    if let Some(task) = self.terminal_tasks.remove(&generation) {
                        task.abort();
                    }
                }
                Effect::TerminalAttach {
                    id,
                    client,
                    generation,
                } => {
                    let api = actions::api_for(&self.home)
                        .map(|api| nexus_tui::terminal_api::TerminalApi(api.http));
                    let tx = self.terminal_tx.clone();
                    let task = tokio::spawn(async move {
                        use nexus_tui::terminal_panel::TerminalEvent;
                        let result: Result<(), String> = async {
                            let api = api.ok_or("Core is not reachable")?;
                            let attachment =
                                api.attach(&id, &client).await.map_err(|e| e.to_string())?;
                            let mut stream = api
                                .stream(&id, &attachment, None)
                                .await
                                .map_err(|e| e.to_string())?;
                            let _ = tx.send(TerminalEvent::Attached {
                                generation,
                                attachment,
                            });
                            while let Some(frame) =
                                stream.next().await.map_err(|e| e.to_string())?
                            {
                                let frame = serde_json::from_str(&frame.data)
                                    .map_err(|e| format!("Invalid terminal frame: {e}"))?;
                                if tx.send(TerminalEvent::Frame { generation, frame }).is_err() {
                                    return Ok(());
                                }
                            }
                            Err("connection ended".into())
                        }
                        .await;
                        if let Err(error) = result {
                            let _ = tx.send(TerminalEvent::Ended { generation, error });
                        }
                    });
                    self.terminal_tasks.insert(generation, task);
                }
                Effect::Quit => return Ok(Applied::halt(dirty)),
                Effect::Suspend => {
                    nexus_tui::program_status::emit(self.program_status.release());
                    term::suspend(&mut self.terminal)?;
                    self.app.annotate_live.borrow_mut().forget();
                    self.app
                        .set_size(self.terminal.size()?.width, self.terminal.size()?.height);
                    nexus_tui::program_status::emit(self.program_status.reconcile(&self.app.state));
                    dirty = true;
                }
                Effect::Redraw => {
                    self.app.annotate_live.borrow_mut().forget();
                    self.terminal.clear()?;
                    dirty = true;
                }
                Effect::OpenEditor(path) => {
                    let editor = std::env::var("VISUAL")
                        .ok()
                        .filter(|value| !value.is_empty())
                        .or_else(|| {
                            std::env::var("EDITOR")
                                .ok()
                                .filter(|value| !value.is_empty())
                        })
                        .unwrap_or_else(|| "vi".into());
                    nexus_tui::program_status::emit(self.program_status.release());
                    term::run_external(&mut self.terminal, &editor, &path)?;
                    self.app.annotate_live.borrow_mut().forget();
                    self.app
                        .set_size(self.terminal.size()?.width, self.terminal.size()?.height);
                    nexus_tui::program_status::emit(self.program_status.reconcile(&self.app.state));
                    dirty = true;
                }
                Effect::Sync(command) => {
                    let _ = self.commands.send(command);
                }
                Effect::Api(call) => {
                    let api = actions::api_for(&self.home);
                    let tx = self.done_tx.clone();
                    tokio::spawn(async move {
                        let _ = tx.send(actions::run(api, call).await);
                    });
                }
                Effect::Dictation(command) => match command {
                    nexus_tui::dictation::CaptureCommand::Start { generation } => {
                        if let Some(old) = self.capture.take() {
                            // Never join on the UI thread: a capture thread can be
                            // stuck opening the device or playing the start cue.
                            old.retire();
                        }
                        self.capture = Some(nexus_tui::dictation::CaptureHandle::start(
                            generation,
                            self.capture_tx.clone(),
                        ));
                    }
                    command => {
                        if let Some(handle) = self.capture.as_ref() {
                            handle.send(command);
                        }
                    }
                },
                Effect::DictationLoadingCue(start) => {
                    if let Some(task) = self.loading_cue.take() {
                        task.abort();
                    }
                    if start {
                        self.loading_cue = Some(tokio::spawn(async {
                            loop {
                                nexus_tui::dictation::play_loading_cue();
                                tokio::time::sleep(Duration::from_millis(1500)).await;
                            }
                        }));
                    }
                }
                Effect::PasteImage(key) => {
                    let tx = self.image_tx.clone();
                    tokio::spawn(async move {
                        let _ = tx.send((key, nexus_tui::images::clipboard_any().await));
                    });
                }
                Effect::Copy(text) => {
                    // OSC 52: ask the terminal to put the text on the clipboard.
                    use std::io::Write;
                    let mut out = std::io::stdout();
                    let _ = write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()));
                    let _ = out.flush();
                }
                Effect::CopyControl { text, control } => {
                    // OSC 52 has no acknowledgement, so successful output and
                    // flush are the strongest confirmation available here.
                    use std::io::Write;
                    let mut out = std::io::stdout();
                    let payload = format!("\x1b]52;c;{}\x07", base64(text.as_bytes()));
                    let success = out
                        .write_all(payload.as_bytes())
                        .and_then(|_| out.flush())
                        .is_ok();
                    let now = Instant::now();
                    self.app.clock = now;
                    self.app.confirm_copy_control(control, now, success);
                    dirty |= success;
                }
                Effect::Notify(text) => term::notify(&text),
                Effect::Sound(sound) => {
                    nexus_tui::dictation::play_notification_cue(match sound {
                        Sound::Finished => "complete",
                        Sound::Input => "input",
                        Sound::Thinking => "loading",
                        Sound::ManagerStart => "manager_start",
                        Sound::LiveConnected => "live_connected",
                    });
                }
                Effect::WakeAck {
                    token,
                    detected_at,
                } => {
                    let api = actions::api_for(&self.home);
                    tokio::spawn(async move {
                        if let Some(api) = api {
                            if let Err(error) = nexus_tui::speech::acknowledge(
                                &api.http,
                                token.as_deref(),
                                detected_at,
                            )
                            .await
                            {
                                nexus_tui::wake::wake_log(format!(
                                    "acknowledge failed: {error}"
                                ));
                            }
                        }
                    });
                }
                Effect::OpenUrl(url) => {
                    let (cmd, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
                        ("open", &[])
                    } else if cfg!(target_os = "windows") {
                        ("cmd", &["/C", "start", ""])
                    } else {
                        ("xdg-open", &[])
                    };
                    let _ = std::process::Command::new(cmd).args(args).arg(&url).spawn();
                }
            }
        }
        Ok(Applied::dirty(dirty))
    }

    /// Apply one sync message through the reducer, then its effects. The
    /// program-status accepted-event guard is exactly the reference loop's.
    fn apply_sync_item(&mut self, msg: SyncMsg) -> std::io::Result<Applied> {
        let snapshot = matches!(&msg, sync::SyncMsg::Snapshot { .. });
        let event = match &msg {
            sync::SyncMsg::Event(event) if event.id > self.app.state.model.last_id => {
                Some(event.clone())
            }
            _ => None,
        };
        let mut applied = Applied::dirty(self.app.apply_sync_tracked(msg));
        if snapshot {
            self.program_status.snapshot();
        }
        if let Some(event) = event.filter(|event| self.app.state.model.last_id == event.id) {
            self.program_status.event(&event);
        }
        let settled = self.settle()?;
        applied.dirty |= settled.dirty;
        applied.halt = settled.halt;
        Ok(applied)
    }

    /// One input event. Input is a render boundary: its result is always drawn
    /// before another input is handled, so hit maps and scrolls are current.
    fn apply_input(&mut self, ev: Event) -> std::io::Result<Applied> {
        self.report_presence(&ev);
        self.note_focus(&ev);
        if self
            .app
            .ui
            .splash
            .holds_input(Instant::now(), self.app.size.0)
            && !splash_lets_through(&ev)
        {
            return Ok(Applied::dirty(false));
        }
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release || keys::is_option_modifier(&k) => {
                self.app.handle_key(k)
            }
            Event::Mouse(m) => self.app.handle_mouse(m),
            Event::Paste(s) => self.app.handle_paste(&s),
            Event::Resize(w, h) => self.app.set_size(w, h),
            _ => {}
        }
        let mut applied = self.settle()?;
        applied.dirty = true;
        Ok(applied)
    }

    /// Report terminal focus to the wake listener. The TUI enables focus
    /// reporting; the first key or mouse input also recovers focus when a
    /// terminal does not send focus-in.
    fn note_focus(&mut self, event: &Event) {
        use crossterm::event::MouseEventKind;
        match event {
            Event::FocusLost => {
                if self.window_focused {
                    self.window_focused = false;
                    let _ = self.commands.send(sync::Command::Wake(
                        nexus_tui::wake::WakeAction::Focus(false),
                    ));
                }
            }
            Event::FocusGained => {
                if !self.window_focused {
                    self.window_focused = true;
                }
                let _ =
                    self.commands
                        .send(sync::Command::Wake(nexus_tui::wake::WakeAction::Focus(
                            true,
                        )));
            }
            Event::Paste(_)
            | Event::Key(_)
            | Event::Mouse(crossterm::event::MouseEvent {
                kind:
                    MouseEventKind::Down(_)
                    | MouseEventKind::ScrollDown
                    | MouseEventKind::ScrollUp
                    | MouseEventKind::ScrollLeft
                    | MouseEventKind::ScrollRight,
                ..
            }) if !self.window_focused
                || self.app.ui.wake_status == nexus_tui::wake::WakeHeader::Elsewhere =>
            {
                self.window_focused = true;
                let _ =
                    self.commands
                        .send(sync::Command::Wake(nexus_tui::wake::WakeAction::Focus(
                            true,
                        )));
            }
            _ => {}
        }
    }

    fn apply_tick(&mut self, now: Instant) -> std::io::Result<Applied> {
        let mut applied = Applied::dirty(self.app.tick(now));
        let settled = self.settle()?;
        applied.dirty |= settled.dirty;
        applied.halt = settled.halt;
        Ok(applied)
    }

    /// A frame of the Manager's indicator: move the clock on and draw.
    fn apply_indicator(&mut self, now: Instant) -> std::io::Result<Applied> {
        self.app.manager_tick(now);
        let mut applied = self.settle()?;
        applied.dirty = true;
        Ok(applied)
    }

    fn apply_image(
        &mut self,
        key: String,
        image: Result<nexus_tui::images::Clip, String>,
    ) -> std::io::Result<Applied> {
        self.app.apply_clipboard_paste(key, image);
        let mut applied = self.settle()?;
        applied.dirty = true;
        Ok(applied)
    }

    fn apply_done(&mut self, done: ActionDone) -> std::io::Result<Applied> {
        self.app.apply_done(done);
        let mut applied = self.settle()?;
        applied.dirty = true;
        Ok(applied)
    }

    fn apply_capture(
        &mut self,
        event: nexus_tui::dictation::CaptureEvent,
    ) -> std::io::Result<Applied> {
        use nexus_tui::dictation::CaptureEvent;
        let finished = matches!(
            &event,
            CaptureEvent::Stopped { .. }
                | CaptureEvent::Cancelled { .. }
                | CaptureEvent::Failed { .. }
        );
        let generation = match &event {
            CaptureEvent::Started { generation }
            | CaptureEvent::Level { generation, .. }
            | CaptureEvent::Preview { generation, .. }
            | CaptureEvent::Stopped { generation, .. }
            | CaptureEvent::Cancelled { generation }
            | CaptureEvent::CueWarning { generation, .. }
            | CaptureEvent::Failed { generation, .. } => *generation,
        };
        self.app.apply_capture_event(event);
        if finished
            && self
                .capture
                .as_ref()
                .is_some_and(|handle| handle.generation() == generation)
        {
            if let Some(handle) = self.capture.take() {
                handle.retire();
            }
        }
        let mut applied = self.settle()?;
        applied.dirty = true;
        Ok(applied)
    }

    fn shutdown(&mut self) {
        for (_, task) in self.terminal_tasks.drain() {
            task.abort();
        }
        if let Some(handle) = self.capture.take() {
            handle.retire();
        }
        if let Some(task) = self.loading_cue.take() {
            task.abort();
        }
        let _ = self.commands.send(sync::Command::Shutdown);
    }
}

enum Wake {
    SystemTheme(Option<Mode>),
    Terminal(Option<nexus_tui::terminal_panel::TerminalEvent>),
    Input(Option<Event>),
    Sync(Option<SyncMsg>),
    Image(Option<(String, Result<nexus_tui::images::Clip, String>)>),
    Done(Option<Box<ActionDone>>),
    Capture(Option<nexus_tui::dictation::CaptureEvent>),
    Probe(Option<ProbeResult>),
    Splash,
    /// A frame of the Manager's indicator; the clock runs only while something of it moves.
    Indicator,
    /// A frame of the detail page's playhead, only while a recording plays.
    Recorder,
    Tick,
}

/// Ctrl-Q and Ctrl-C always work; resize is a terminal event, not input. All
/// other input waits while the splash covers the chat.
fn splash_lets_through(ev: &Event) -> bool {
    match ev {
        Event::Resize(..) => true,
        Event::Key(k) if k.kind != KeyEventKind::Release => {
            k.modifiers.contains(KeyModifiers::CONTROL)
                && matches!(k.code, KeyCode::Char('q') | KeyCode::Char('c'))
        }
        _ => false,
    }
}

fn should_probe_images(term: Option<&str>) -> bool {
    !matches!(term, Some("dumb" | "linux" | "vt100" | "ansi"))
}

fn should_probe_keyboard() -> bool {
    let program = std::env::var("TERM_PROGRAM").unwrap_or_default();
    let term = std::env::var("TERM").unwrap_or_default();
    !(matches!(term.as_str(), "dumb" | "linux" | "vt100" | "ansi") || program == "Apple_Terminal")
}

struct ProbeResult {
    keyboard_supported: bool,
    picker: ratatui_image::picker::Picker,
}

/// The terminal input stream, owned by the startup probe worker until the
/// replies are consumed. Reading one byte at a time leaves any later keypress
/// in the tty for the event reader.
struct ProbeInput {
    fd: std::os::fd::RawFd,
    _tty: Option<std::fs::File>,
}

impl ProbeInput {
    fn open() -> Option<Self> {
        use std::os::fd::AsRawFd;
        if unsafe { libc::isatty(libc::STDIN_FILENO) } == 1 {
            return Some(Self {
                fd: libc::STDIN_FILENO,
                _tty: None,
            });
        }
        let tty = std::fs::File::open("/dev/tty").ok()?;
        let fd = tty.as_raw_fd();
        Some(Self {
            fd,
            _tty: Some(tty),
        })
    }

    fn read_byte(&self, deadline: Instant) -> Option<u8> {
        loop {
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let millis = deadline
                .saturating_duration_since(now)
                .as_millis()
                .min(i32::MAX as u128) as i32;
            let mut pfd = libc::pollfd {
                fd: self.fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pfd, 1, millis) };
            if ready == 0 {
                return None;
            }
            if ready < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return None;
            }
            let mut byte = 0u8;
            let read =
                unsafe { libc::read(self.fd, (&mut byte as *mut u8).cast::<libc::c_void>(), 1) };
            if read == 1 {
                return Some(byte);
            }
            if read == 0 {
                return None;
            }
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted
                || error.kind() == std::io::ErrorKind::WouldBlock
            {
                continue;
            }
            return None;
        }
    }
}

/// Ask the terminal for its kitty keyboard protocol flags and primary device
/// attributes. A terminal without the protocol answers only the attributes;
/// an unanswered query gives up after the same two seconds as crossterm.
fn probe_keyboard_enhancement(input: &ProbeInput) -> bool {
    if term::write_query(b"\x1b[?u\x1b[c").is_err() {
        return false;
    }
    let deadline = Instant::now() + Duration::from_millis(2000);
    let mut sequence = Vec::new();
    let mut flags_at: Option<Instant> = None;
    loop {
        if flags_at.is_some_and(|at| at.elapsed() >= Duration::from_millis(40)) {
            return true;
        }
        let wait_until = match flags_at {
            Some(at) => (at + Duration::from_millis(40)).min(deadline),
            None => deadline,
        };
        let Some(byte) = input.read_byte(wait_until) else {
            return flags_at.is_some();
        };
        if sequence.is_empty() {
            if byte == 0x1b {
                sequence.push(byte);
            }
            continue;
        }
        if sequence.len() == 1 {
            match byte {
                b'[' => sequence.push(byte),
                0x1b => {}
                _ => sequence.clear(),
            }
            continue;
        }
        sequence.push(byte);
        if !(0x40..=0x7e).contains(&byte) {
            continue;
        }
        let body = &sequence[2..sequence.len() - 1];
        let reply = body.first() == Some(&b'?');
        if reply && byte == b'u' {
            flags_at.get_or_insert_with(Instant::now);
        } else if reply && byte == b'c' {
            return flags_at.is_some();
        }
        sequence.clear();
    }
}

fn in_tmux() -> bool {
    std::env::var("TERM").is_ok_and(|term| term.starts_with("tmux"))
        || std::env::var("TERM_PROGRAM").is_ok_and(|program| program == "tmux")
}

fn font_size_fallback() -> Option<(u16, u16)> {
    let mut winsize: libc::winsize = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut winsize) } == 0;
    if !ok
        || winsize.ws_xpixel == 0
        || winsize.ws_ypixel == 0
        || winsize.ws_col == 0
        || winsize.ws_row == 0
    {
        return None;
    }
    Some((
        winsize.ws_xpixel / winsize.ws_col,
        winsize.ws_ypixel / winsize.ws_row,
    ))
}

fn default_picker() -> ratatui_image::picker::Picker {
    let mut picker = ratatui_image::picker::Picker::from_fontsize((10, 20));
    picker.set_protocol_type(ratatui_image::picker::ProtocolType::Halfblocks);
    picker
}

/// Query terminal graphics capabilities and cell size without a detached
/// reader: the query is written between frames, and this worker consumes the
/// replies before the crossterm event reader starts.
fn probe_image_picker(input: &ProbeInput) -> ratatui_image::picker::Picker {
    use ratatui_image::picker::cap_parser::{Parser, QueryStdioOptions, Response};
    use ratatui_image::picker::ProtocolType;

    let query = Parser::query(
        in_tmux(),
        QueryStdioOptions {
            text_sizing_protocol: false,
        },
    );
    if term::write_query(query.as_bytes()).is_err() {
        return default_picker();
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut parser = Parser::new();
    let mut responses = Vec::new();
    let mut status = false;
    while !status {
        let Some(byte) = input.read_byte(deadline) else {
            break;
        };
        for response in parser.push(char::from(byte)) {
            if matches!(response, Response::Status) {
                status = true;
                break;
            }
            responses.push(response);
        }
    }
    if !status {
        return default_picker();
    }
    if responses.is_empty() {
        return default_picker();
    }
    let mut capability = None;
    let mut cell_size = None;
    for response in responses {
        match response {
            Response::Kitty => capability = Some(ProtocolType::Kitty),
            Response::Sixel => {
                if capability.is_none() {
                    capability = Some(ProtocolType::Sixel);
                }
            }
            Response::CellSize(Some(size)) => cell_size = Some(size),
            _ => {}
        }
    }
    let Some(font_size) = cell_size.or_else(font_size_fallback) else {
        return default_picker();
    };
    let mut picker = ratatui_image::picker::Picker::from_fontsize(font_size);
    if picker.protocol_type() == ProtocolType::Halfblocks {
        if let Some(protocol) = capability {
            picker.set_protocol_type(protocol);
        }
    }
    picker
}

async fn run(
    cfg: SyncConfig,
    home: PathBuf,
    opts: Options,
    over: prefs::Overrides,
) -> std::io::Result<()> {
    let prefs = prefs::load(&home);
    let option_key = prefs.dictation.option_key.unwrap_or(true);
    let mut terminal = term::enter(option_key)?;
    let _guard = term::Guard;
    let size = terminal.size()?;
    let mut app = App::new(AppState::new(), Theme::new(opts), (size.width, size.height));
    app.apply_prefs(&home, prefs, over);
    // Paint the splash before the terminal capability probes: they may wait for
    // an answer, and the launch must start animating immediately. Connect to
    // (or start) Core while the probes run in the background.
    draw_terminal(&mut terminal, &mut app)?;
    let mut handle = sync::spawn(cfg);
    let _ = handle
        .commands
        .send(sync::Command::Wake(nexus_tui::wake::WakeAction::Settings(
            app.wake_settings(),
        )));
    let _ = handle
        .commands
        .send(sync::Command::Wake(nexus_tui::wake::WakeAction::Focus(
            true,
        )));
    // The launcher runs cargo from the repo, so it passes the directory you started in.
    app.ui.launch_dir = std::env::var("NEXUS_TUI_LAUNCH_DIR")
        .ok()
        .filter(|d| !d.is_empty())
        .or_else(|| {
            std::env::current_dir()
                .ok()
                .map(|d| d.to_string_lossy().into_owned())
        });

    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Event>();
    let (probe_tx, mut probe_rx) = mpsc::unbounded_channel::<ProbeResult>();
    let probe_images = should_probe_images(std::env::var("TERM").ok().as_deref());
    let probe_keyboard = should_probe_keyboard();
    std::thread::spawn(move || {
        let (keyboard_supported, picker) = {
            let input = ProbeInput::open();
            let keyboard_supported = if probe_keyboard {
                input.as_ref().is_some_and(probe_keyboard_enhancement)
            } else {
                false
            };
            let picker = if probe_images {
                input
                    .as_ref()
                    .map(probe_image_picker)
                    .unwrap_or_else(default_picker)
            } else {
                ratatui_image::picker::Picker::from_fontsize((10, 20))
            };
            (keyboard_supported, picker)
        };
        let _ = probe_tx.send(ProbeResult {
            keyboard_supported,
            picker,
        });
        drop(probe_tx);
        while let Ok(ev) = crossterm::event::read() {
            if ev_tx.send(ev).is_err() {
                break;
            }
        }
    });
    let (done_tx, mut done_rx) = mpsc::unbounded_channel::<ActionDone>();
    let (image_tx, mut image_rx) =
        mpsc::unbounded_channel::<(String, Result<nexus_tui::images::Clip, String>)>();
    let (capture_tx, mut capture_rx) =
        mpsc::unbounded_channel::<nexus_tui::dictation::CaptureEvent>();
    let (terminal_tx, mut terminal_rx) = mpsc::unbounded_channel();
    let (theme_tx, mut theme_rx) = mpsc::unbounded_channel();
    #[cfg(target_os = "macos")]
    std::thread::spawn(move || {
        let mut last = None;
        loop {
            let mode = nexus_tui::theme::system_mode();
            if last != Some(mode) {
                if theme_tx.send(mode).is_err() {
                    break;
                }
                last = Some(mode);
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    });
    #[cfg(not(target_os = "macos"))]
    drop(theme_tx);
    let mut theme_open = true;
    let mut inter = Interactive {
        app,
        option_key,
        terminal,
        commands: handle.commands.clone(),
        home,
        done_tx,
        image_tx,
        capture_tx,
        capture: None,
        loading_cue: None,
        program_status: nexus_tui::program_status::Tracker::default(),
        terminal_tx,
        terminal_tasks: std::collections::HashMap::new(),
        presence_last_sent: None,
        window_focused: true,
    };
    inter.report_presence(&Event::FocusGained);

    let mut tick = tokio::time::interval(frames::TICK_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // The splash runs on its own 8 ms clock and needs smooth frames; the shell
    // itself redraws on the slower tick.
    let mut splash_tick = tokio::time::interval(Duration::from_millis(16));
    splash_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // The Manager's indicator needs about 30 frames a second, but only while it is on
    // screen: at rest this branch is disabled and costs no wakeup.
    let mut indicator_tick = tokio::time::interval(Duration::from_millis(33));
    indicator_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // The detail page's playhead needs a smooth clock, but only while audio plays.
    let mut recorder_tick = tokio::time::interval(Duration::from_millis(50));
    recorder_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // The first interval tick is ready immediately, as before. Tracking the
    // deadline lets a batch stop before taking more sync work when a tick is
    // due; the tick itself still runs at the next service opportunity.
    let mut next_tick = tokio::time::Instant::now();
    // Auxiliary channels are closed by dropping their senders. On closure the
    // branch is disabled rather than re-polled, so the loop never spins.
    let mut image_open = true;
    let mut done_open = true;
    let mut capture_open = true;
    let mut probe_open = true;

    let mut dirty = true;
    'main: loop {
        if dirty {
            inter.draw()?;
            dirty = false;
        }
        let splash_animating = inter
            .app
            .ui
            .splash
            .animating(Instant::now(), inter.app.size.0);
        let indicator_animating = inter.app.manager_animating(Instant::now());
        let recorder_animating = inter.app.recorder_animating();
        // tokio's select! picks a ready branch at random, so a continuously
        // ready input channel cannot starve sync or the tick (or the reverse).
        // Ready input is also a batch barrier, so a long sync queue cannot
        // delay it by more than the one message already being applied.
        let wake = tokio::select! {
            ev = ev_rx.recv() => Wake::Input(ev),
            msg = handle.messages.recv() => Wake::Sync(msg),
            res = image_rx.recv(), if image_open => Wake::Image(res),
            res = done_rx.recv(), if done_open => Wake::Done(res.map(Box::new)),
            res = capture_rx.recv(), if capture_open => Wake::Capture(res),
            res = terminal_rx.recv() => Wake::Terminal(res),
            mode = theme_rx.recv(), if theme_open => Wake::SystemTheme(mode),
            res = probe_rx.recv(), if probe_open => Wake::Probe(res),
            _ = splash_tick.tick(), if splash_animating => Wake::Splash,
            _ = indicator_tick.tick(), if indicator_animating => Wake::Indicator,
            _ = recorder_tick.tick(), if recorder_animating => Wake::Recorder,
            _ = tick.tick() => Wake::Tick,
        };
        match wake {
            Wake::SystemTheme(Some(mode)) => dirty |= inter.app.update_system_theme(mode),
            Wake::SystemTheme(None) => theme_open = false,
            Wake::Probe(Some(probe)) => {
                inter.apply_probe(probe);
                probe_open = false;
                dirty = true;
            }
            Wake::Probe(None) => probe_open = false,
            Wake::Terminal(Some(event)) => {
                inter.app.terminal_event(event);
                let applied = inter.settle()?;
                dirty = true;
                if applied.halt {
                    break 'main;
                }
            }
            Wake::Terminal(None) => {}
            Wake::Input(Some(ev)) => {
                let applied = inter.apply_input(ev)?;
                dirty |= applied.dirty;
                if applied.halt {
                    break 'main;
                }
            }
            Wake::Input(None) => break 'main,
            Wake::Sync(Some(first)) => {
                let started = Instant::now();
                let mut failure = None;
                let outcome = frames::run_batch(
                    first,
                    started,
                    Instant::now,
                    || handle.messages.try_recv().ok(),
                    // Ready input, a due tick or an auxiliary reply ends the
                    // batch. Checked before each additional message.
                    || {
                        !ev_rx.is_empty()
                            || (image_open && !image_rx.is_empty())
                            || (done_open && !done_rx.is_empty())
                            || (capture_open && !capture_rx.is_empty())
                            || tokio::time::Instant::now() >= next_tick
                    },
                    |msg| match inter.apply_sync_item(msg) {
                        Ok(applied) => applied,
                        Err(error) => {
                            failure = Some(error);
                            Applied::halt(true)
                        }
                    },
                );
                if let Some(error) = failure {
                    return Err(error);
                }
                dirty |= outcome.dirty;
                if outcome.halt {
                    break 'main;
                }
            }
            Wake::Sync(None) => break 'main,
            Wake::Image(Some((key, image))) => {
                let applied = inter.apply_image(key, image)?;
                dirty |= applied.dirty;
                if applied.halt {
                    break 'main;
                }
            }
            Wake::Image(None) => image_open = false,
            Wake::Done(Some(done)) => {
                let applied = inter.apply_done(*done)?;
                dirty |= applied.dirty;
                if applied.halt {
                    break 'main;
                }
            }
            Wake::Done(None) => done_open = false,
            Wake::Capture(Some(event)) => {
                let applied = inter.apply_capture(event)?;
                dirty |= applied.dirty;
                if applied.halt {
                    break 'main;
                }
            }
            Wake::Capture(None) => capture_open = false,
            Wake::Splash => dirty = true,
            Wake::Indicator => {
                let applied = inter.apply_indicator(Instant::now())?;
                dirty |= applied.dirty;
            }
            Wake::Recorder => {
                dirty |= inter.app.recorder_playback_tick(Instant::now());
            }
            Wake::Tick => {
                let applied = inter.apply_tick(Instant::now())?;
                dirty |= applied.dirty;
                next_tick = tokio::time::Instant::now() + frames::TICK_INTERVAL;
                if applied.halt {
                    break 'main;
                }
            }
        }
    }
    inter.shutdown();
    // Let the supervisor drop the wake task's channel and the task release
    // any held wake listener lease before the process exits.
    tokio::time::sleep(Duration::from_millis(150)).await;
    Ok(())
}

// ---- headless modes ------------------------------------------------------------

async fn wait_live(handle: &mut sync::SyncHandle, app: &mut App, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_millis(200), handle.messages.recv()).await {
            Ok(Some(m)) => {
                let live_snapshot = matches!(m, SyncMsg::Snapshot { .. });
                app.apply_sync(m);
                if live_snapshot && app.state.connection.is_live() {
                    return true;
                }
            }
            Ok(None) => return false,
            Err(_) => {
                if app.state.connection.is_live() && app.state.snapshots_applied > 0 {
                    return true;
                }
            }
        }
    }
    false
}

/// Time given to Core's replies after each `--keys` token.
const KEY_SETTLE: Duration = Duration::from_millis(350);

struct DumpTerminal {
    tx: mpsc::UnboundedSender<nexus_tui::terminal_panel::TerminalEvent>,
    rx: mpsc::UnboundedReceiver<nexus_tui::terminal_panel::TerminalEvent>,
    tasks: std::collections::HashMap<u64, tokio::task::JoinHandle<()>>,
}

impl Drop for DumpTerminal {
    fn drop(&mut self) {
        for (_, task) in self.tasks.drain() {
            task.abort();
        }
    }
}

/// Run the app's effects and apply Core's replies for `limit`, as the
/// interactive loop does between key presses.
/// The viewed session is selected but its history has not arrived (the
/// condition behind the timeline's "Loading session…" row).
fn session_loading(app: &App) -> bool {
    app.pending_first_prompt().is_none()
        && app.viewed().is_some()
        && app
            .state
            .model
            .selected
            .as_ref()
            .is_some_and(|v| !v.loaded && v.messages.is_empty() && v.starting.is_none())
}

async fn pump(
    handle: &mut sync::SyncHandle,
    app: &mut App,
    home: &std::path::Path,
    done_tx: &mpsc::UnboundedSender<ActionDone>,
    done_rx: &mut mpsc::UnboundedReceiver<ActionDone>,
    terminal: &mut DumpTerminal,
    limit: Duration,
) {
    let deadline = Instant::now() + limit;
    loop {
        for effect in std::mem::take(&mut app.effects) {
            match effect {
                Effect::Sync(c) => {
                    let _ = handle.commands.send(c);
                }
                Effect::WakeAck {
                    token,
                    detected_at,
                } => {
                    let api = actions::api_for(home);
                    tokio::spawn(async move {
                        if let Some(api) = api {
                            if let Err(error) = nexus_tui::speech::acknowledge(
                                &api.http,
                                token.as_deref(),
                                detected_at,
                            )
                            .await
                            {
                                nexus_tui::wake::wake_log(format!(
                                    "acknowledge failed: {error}"
                                ));
                            }
                        }
                    });
                }
                Effect::Api(call) => {
                    let api = actions::api_for(home);
                    let tx = done_tx.clone();
                    tokio::spawn(async move {
                        let _ = tx.send(actions::run(api, call).await);
                    });
                }
                Effect::TerminalStop(generation) => {
                    if let Some(task) = terminal.tasks.remove(&generation) {
                        task.abort();
                    }
                }
                Effect::TerminalAttach {
                    id,
                    client,
                    generation,
                } => {
                    let api = actions::api_for(home)
                        .map(|api| nexus_tui::terminal_api::TerminalApi(api.http));
                    let tx = terminal.tx.clone();
                    let task = tokio::spawn(async move {
                        use nexus_tui::terminal_panel::TerminalEvent;
                        let result: Result<(), String> = async {
                            let api = api.ok_or("Core is not reachable")?;
                            let attachment =
                                api.attach(&id, &client).await.map_err(|e| e.to_string())?;
                            let mut stream = api
                                .stream(&id, &attachment, None)
                                .await
                                .map_err(|e| e.to_string())?;
                            let _ = tx.send(TerminalEvent::Attached {
                                generation,
                                attachment,
                            });
                            while let Some(frame) =
                                stream.next().await.map_err(|e| e.to_string())?
                            {
                                let frame = serde_json::from_str(&frame.data)
                                    .map_err(|e| format!("Invalid terminal frame: {e}"))?;
                                if tx.send(TerminalEvent::Frame { generation, frame }).is_err() {
                                    return Ok(());
                                }
                            }
                            Err("connection ended".into())
                        }
                        .await;
                        if let Err(error) = result {
                            let _ = tx.send(TerminalEvent::Ended { generation, error });
                        }
                    });
                    terminal.tasks.insert(generation, task);
                }
                _ => {}
            }
        }
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        tokio::select! {
            m = handle.messages.recv() => match m {
                Some(m) => app.apply_sync(m),
                None => break,
            },
            Some(done) = done_rx.recv() => app.apply_done(done),
            Some(event) = terminal.rx.recv() => app.terminal_event(event),
            _ = tokio::time::sleep(left) => {}
        }
        app.tick(Instant::now());
    }
}

async fn dump(cfg: SyncConfig, args: &Args) -> i32 {
    let mut handle = sync::spawn(cfg);
    let mut opts = args.opts;
    if !args.over.tier {
        // Frames are reviewed in colour whatever the terminal running this says.
        opts.tier = Tier::TrueColor;
    }
    let mut app = App::new(AppState::new(), Theme::new(opts), (120, 36));
    // No audio device is touched in a captured frame: speech is shown as text,
    // and `NEXUS_TUI_MANAGER_PIN=state[:level]` (or `none`) holds the indicator still.
    // `NEXUS_TUI_MANAGER_LIVE=1` fakes the live voice, and `NEXUS_TUI_MOUSE=x,y` puts
    // the pointer there for a captured hover (the Stop label); both are frame-only.
    app.ui.manager.silent = true;
    app.ui.manager.pin = std::env::var("NEXUS_TUI_MANAGER_PIN")
        .ok()
        .and_then(|spec| nexus_tui::manager::parse_pin(&spec));
    app.ui.manager.live_call = std::env::var("NEXUS_TUI_MANAGER_LIVE").is_ok();
    if std::env::var("NEXUS_TUI_WAKE").is_ok() {
        app.ui.wake = true;
    }
    if std::env::var("NEXUS_TUI_MANAGER_MENU").is_ok() {
        app.ui.manager.menu_open = true;
    }
    app.mouse = std::env::var("NEXUS_TUI_MOUSE").ok().and_then(|spec| {
        let (x, y) = spec.split_once(',')?;
        Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
    });
    if !wait_live(&mut handle, &mut app, Duration::from_secs(30)).await {
        eprintln!(
            "nexus-tui: Core did not become live: {}",
            app.state.connection.detail()
        );
    }
    if args.open_first || args.open_id.is_some() {
        let first = match &args.open_id {
            Some(id) => app
                .state
                .model
                .sessions
                .contains_key(id)
                .then(|| id.clone()),
            None => app
                .state
                .model
                .sessions_recent()
                .first()
                .map(|s| s.id.clone()),
        };
        if let Some(id) = first {
            app.open_session(&id);
            for e in std::mem::take(&mut app.effects) {
                match e {
                    Effect::Sync(c) => {
                        let _ = handle.commands.send(c);
                    }
                    // The prompt history is the one Core read a frame (Ctrl+R) needs.
                    Effect::Api(call @ nexus_tui::actions::ApiCall::Prompts { .. }) => {
                        app.effects.push(Effect::Api(call));
                    }
                    _ => {}
                }
            }
            // Wait for the opened session's own history, not a snapshot: `Select` never
            // bumps `snapshots_applied`, so a dump of a session other than the first
            // used to render before its messages arrived (plan 10).
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut loaded = false;
            while !loaded && Instant::now() < deadline {
                if let Ok(Some(m)) =
                    tokio::time::timeout(Duration::from_millis(200), handle.messages.recv()).await
                {
                    loaded = matches!(&m, SyncMsg::History(h) if h.session_id == id);
                    app.apply_sync(m);
                }
            }
            if !loaded {
                eprintln!("nexus-tui: the history of {id} did not load");
            }
        }
    }
    if !args.keys.is_empty() {
        let (w, h) = args.dump[0];
        app.set_size(w, h);
        let (done_tx, mut done_rx) = mpsc::unbounded_channel::<ActionDone>();
        let (tx, rx) = mpsc::unbounded_channel();
        let mut terminal = DumpTerminal {
            tx,
            rx,
            tasks: std::collections::HashMap::new(),
        };
        let home = discovery::home().unwrap_or_default();
        for token in &args.keys {
            // A frame first, so keys that need the last layout (scrolling,
            // mouse targets) see it, as they do in the live app.
            let _ = render::render_buffer(&mut app, w, h);
            for k in token {
                app.handle_key(*k);
            }
            pump(
                &mut handle,
                &mut app,
                &home,
                &done_tx,
                &mut done_rx,
                &mut terminal,
                KEY_SETTLE,
            )
            .await;
        }
        pump(
            &mut handle,
            &mut app,
            &home,
            &done_tx,
            &mut done_rx,
            &mut terminal,
            KEY_SETTLE * 2,
        )
        .await;
        // A session opened by the keys may still be loading (its history is a
        // separate read from Core): wait for it, bounded, so a capture never
        // shows "Loading session…".
        let deadline = Instant::now() + Duration::from_secs(10);
        while session_loading(&app) && Instant::now() < deadline {
            pump(
                &mut handle,
                &mut app,
                &home,
                &done_tx,
                &mut done_rx,
                &mut terminal,
                Duration::from_millis(100),
            )
            .await;
        }
        if session_loading(&app) {
            eprintln!("nexus-tui: the opened session did not finish loading");
        }
    }
    if let Ok(spec) = std::env::var("NEXUS_TUI_MANAGER_HEADER") {
        if let Some(mode) = nexus_tui::manager::HeaderMode::parse(&spec) {
            app.ui.manager.header_pin = Some(mode);
            if let Ok(t) = std::env::var("NEXUS_TUI_MANAGER_T") {
                app.ui.manager.header_time_pin = t.parse().ok();
            }
            if let Some(from) = std::env::var("NEXUS_TUI_MANAGER_ENDING_FROM")
                .ok()
                .and_then(|v| nexus_tui::manager::HeaderMode::parse(&v))
            {
                app.ui.manager.ending_from = from;
            } else if mode == nexus_tui::manager::HeaderMode::Ending {
                app.ui.manager.ending_from = nexus_tui::manager::HeaderMode::ManagerSpeaking;
            }
            // NEXUS_TUI_MANAGER_OVERLAP=1 lights both lanes, as in a barge-in.
            let overlap = std::env::var("NEXUS_TUI_MANAGER_OVERLAP").is_ok();
            match mode {
                nexus_tui::manager::HeaderMode::UserSpeaking => {
                    app.ui.manager.wave_user = 0.8;
                    app.ui.manager.wave_mgr = if overlap { 0.8 } else { 0.0 };
                }
                nexus_tui::manager::HeaderMode::ManagerSpeaking
                | nexus_tui::manager::HeaderMode::Ending
                | nexus_tui::manager::HeaderMode::Interrupt => {
                    app.ui.manager.wave_user = if overlap { 0.8 } else { 0.0 };
                    app.ui.manager.wave_mgr = 0.8;
                }
                _ => {}
            }
        }
    }
    // A frame-only working state (green field) for captured frames.
    if let Ok(t) = std::env::var("NEXUS_TUI_MANAGER_WORKING") {
        app.ui.manager.working = true;
        app.ui.manager.working_t = t
            .parse()
            .unwrap_or(nexus_tui::manager::WORKING_HANDOFF_SECS);
    }
    // A frame-only dictation fixture, like the Manager pin above: no microphone is opened.
    if std::env::var("NEXUS_TUI_MANAGER_CALL").is_ok() {
        app.ui.manager.call = Some(nexus_tui::manager::Call {
            id: "call_1".into(),
            holder: "TUI".into(),
            live: true,
        });
    }
    // Frame-only card modal fixtures for captured frames: `NEXUS_TUI_MANAGER_CARD`
    // names a preset (`markdown`, `diff`, `choices`, `sessions`) or a JSON payload,
    // and `NEXUS_TUI_MANAGER_LAST_CARD=1` supplies a dismissed card for the menu.
    if let Ok(spec) = std::env::var("NEXUS_TUI_MANAGER_CARD") {
        use serde_json::json;
        let value = match spec.as_str() {
            "markdown" => json!({
                "id": "card-markdown",
                "type": "markdown",
                "focused": true,
                "title": "Release notes",
                "markdown": "# Release notes\n\nThe migration adds `expires_at` and backfills it in batches.\n\n- Run `alembic upgrade head`\n- Then `pytest -q`",
                "clipped": false
            }),
            "diff" => json!({
                "id": "card-diff",
                "type": "diff",
                "focused": true,
                "title": "Uncommitted changes",
                "handle": "auth-refactor",
                "path": "db.py",
                "diff": "--- a/db.py\n+++ b/db.py\n@@ -1,3 +1,4 @@\n def upgrade():\n-    create_table()\n+    add_expires_at()\n+    backfill_batches(500)\n",
                "clipped": false
            }),
            "choices" => json!({
                "id": "card-choices",
                "type": "choices",
                "focused": true,
                "title": "Deployment target",
                "prompt": "Where should the migration run?",
                "options": ["Staging", "Production", "Not yet"]
            }),
            "sessions" => json!({
                "id": "card-sessions",
                "type": "sessions",
                "focused": true,
                "title": "Matching sessions",
                "rows": [
                    {"n": 1, "session_id": "s_auth01", "handle": "auth-refactor", "title": "Refactor auth to tokens", "project": "nexus", "state": "waiting", "why": "matched \"auth\""},
                    {"n": 2, "session_id": "s_mig02", "handle": "migration", "title": "Add expires_at column", "project": "nexus", "state": "waiting", "why": "matched \"migrate\""}
                ],
                "more": 3
            }),
            other => serde_json::from_str(other)
                .unwrap_or_else(|e| panic!("NEXUS_TUI_MANAGER_CARD is not a card payload: {e}")),
        };
        app.ui.manager.card = Some(nexus_tui::manager::CardState {
            id: value["id"].as_str().unwrap_or("").to_owned(),
            value,
            focused: true,
            shown: Instant::now(),
            scroll: 0,
            choice: 0,
            max_scroll: std::cell::Cell::new(0),
        });
    }
    if std::env::var("NEXUS_TUI_MANAGER_LAST_CARD").is_ok() {
        app.ui.manager.last_card = Some(serde_json::json!({
            "id": "card-last",
            "type": "note",
            "focused": true,
            "markdown": "Earlier card"
        }));
    }
    if let Ok(pin) = std::env::var("NEXUS_TUI_WAKE_PIN") {
        app.ui.wake_status = match pin.as_str() {
            "listening" => nexus_tui::wake::WakeHeader::Listening,
            "elsewhere" => nexus_tui::wake::WakeHeader::Elsewhere,
            "error" => nexus_tui::wake::WakeHeader::Error,
            _ => nexus_tui::wake::WakeHeader::Off,
        };
    }
    if let (Ok(kind), Some(id)) = (
        std::env::var("NEXUS_TUI_DICTATION_PIN"),
        app.viewed_id().map(str::to_owned),
    ) {
        app.ui.dictation.begin(id);
        app.ui.dictation.phase = nexus_tui::dictation::Phase::Recording;
        app.ui.dictation.level = if kind == "silence" { 0.0 } else { 0.85 };
        app.frame = 11;
        if kind == "preview" {
            app.ui
                .dictation
                .set_preview("hello from dictation".to_owned());
        } else if kind == "text" {
            app.composer().set_text("hello from dictation");
        }
    }
    // Stored images the frames show are fetched first, as the live loop
    // fetches them after a frame.
    for (w, h) in &args.dump {
        app.set_size(*w, *h);
        let _ = render::render_buffer(&mut app, *w, *h);
    }
    let wanted = app.image_viewer.borrow_mut().take_wanted();
    if !wanted.is_empty() {
        for id in &wanted {
            let _ = handle.commands.send(sync::Command::Artifact(id.clone()));
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while wanted
            .iter()
            .any(|id| !app.state.artifacts.contains_key(id))
            && Instant::now() < deadline
        {
            if let Ok(Some(m)) =
                tokio::time::timeout(Duration::from_millis(200), handle.messages.recv()).await
            {
                app.apply_sync(m);
            }
        }
    }
    for (w, h) in &args.dump {
        app.set_size(*w, *h);
        let buf = render::render_buffer(&mut app, *w, *h);
        let text = render::buffer_rows(&buf).join("\n");
        match &args.out {
            Some(dir) => {
                let _ = std::fs::create_dir_all(dir);
                let stem = match (&args.name, args.dump.len()) {
                    (Some(n), 1) => n.clone(),
                    (Some(n), _) => format!("{n}-{w}x{h}"),
                    (None, _) => format!("frame-{w}x{h}"),
                };
                let mut files = vec![(format!("{stem}.txt"), format!("{text}\n"))];
                if args.svg {
                    let (fg, bg) = svg::page_colors(opts.mode == Mode::Light);
                    files.push((format!("{stem}.svg"), svg::to_svg(&buf, fg, bg)));
                }
                for (name, body) in files {
                    if let Err(e) = std::fs::write(dir.join(&name), body) {
                        eprintln!("nexus-tui: {e}");
                        return 1;
                    }
                    println!("wrote {}", dir.join(name).display());
                }
            }
            None => println!("--- {w}x{h} ---\n{text}"),
        }
    }
    let _ = handle.commands.send(sync::Command::Shutdown);
    0
}

/// `--bench WxH`: open the most recent session and measure what opening and
/// scrolling a long session costs. Frame time is `render_buffer` (timeline
/// build, layout and painting into a buffer), not terminal output.
async fn bench(cfg: SyncConfig, opts: Options, (w, h): (u16, u16)) -> i32 {
    let mut handle = sync::spawn(cfg);
    let mut app = App::new(AppState::new(), Theme::new(opts), (w, h));
    if !wait_live(&mut handle, &mut app, Duration::from_secs(30)).await {
        eprintln!("nexus-tui: Core did not become live");
        return 1;
    }
    let Some(id) = app
        .state
        .model
        .sessions_recent()
        .first()
        .map(|s| s.id.clone())
    else {
        eprintln!("nexus-tui: no session to open");
        return 1;
    };
    let rss_before = rss_kib();
    let opened = Instant::now();
    if !open_and_load(&mut app, &mut handle, &id).await {
        eprintln!("nexus-tui: the session history did not load");
        return 1;
    }
    let history = opened.elapsed();
    let _ = render::render_buffer(&mut app, w, h);
    let first_frame = opened.elapsed();
    let rss_after = rss_kib();
    // Scroll up a page per frame from the newest end, then back down.
    let page = (h / 2).max(1) as isize;
    let mut frames = Vec::new();
    for i in 0..400 {
        app.scroll_timeline(if i < 200 { -page } else { page });
        let t = Instant::now();
        let _ = render::render_buffer(&mut app, w, h);
        frames.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let mean = frames.iter().sum::<f64>() / frames.len() as f64;
    frames.sort_by(f64::total_cmp);
    let p95 = frames[frames.len() * 95 / 100];
    let view = app.state.model.selected.as_ref();
    println!("session {id}");
    println!("messages {}", view.map_or(0, |v| v.messages.len()));
    println!("history_ms {:.1}", history.as_secs_f64() * 1000.0);
    println!("first_frame_ms {:.1}", first_frame.as_secs_f64() * 1000.0);
    println!(
        "rss_kib before {} after {}",
        rss_before.unwrap_or(0),
        rss_after.unwrap_or(0)
    );
    println!(
        "frame_ms mean {mean:.2} p95 {p95:.2} max {:.2} (n={})",
        frames.last().copied().unwrap_or(0.0),
        frames.len()
    );
    // Switch to the next most recent session and back: the first view is
    // cached, so it shows at once while its history reloads.
    if let Some(other) = app
        .state
        .model
        .sessions_recent()
        .get(1)
        .map(|s| s.id.clone())
    {
        let t = Instant::now();
        if open_and_load(&mut app, &mut handle, &other).await {
            println!("switch_away_ms {:.1}", t.elapsed().as_secs_f64() * 1000.0);
            let t = Instant::now();
            app.open_session(&id);
            let shown = app
                .state
                .model
                .selected
                .as_ref()
                .map_or(0, |v| v.messages.len());
            let _ = render::render_buffer(&mut app, w, h);
            println!(
                "switch_back_first_frame_ms {:.1} (messages shown {shown})",
                t.elapsed().as_secs_f64() * 1000.0
            );
            if open_and_load(&mut app, &mut handle, &id).await {
                println!(
                    "switch_back_history_ms {:.1}",
                    t.elapsed().as_secs_f64() * 1000.0
                );
            }
        }
    }
    let _ = handle.commands.send(sync::Command::Shutdown);
    0
}

const REPLAY_SESSION: &str = "ses_1a17de160eccc428a38";
const REPLAY_GEN: &str = "log_c915bfc9b6d826c4";

fn replay_event(id: i64, kind: &str, data: serde_json::Value) -> ApiEvent {
    ApiEvent {
        id,
        cursor: Some(format!("{REPLAY_GEN}:{id}")),
        seq: Some(id),
        time: 1793113400.0 + id as f64,
        kind: kind.into(),
        session_id: Some(REPLAY_SESSION.into()),
        data,
    }
}

/// 1.2 KB of Markdown and a code fence per message, so a frame pays for the
/// parser and wrapper as a long real session does. With
/// `NEXUS_TUI_REPLAY_TOOLS`, every tenth assistant message also carries an
/// `edit` call and a tool result with a long diff, exercising tool details.
fn replay_history(n: usize) -> History {
    let with_tools = std::env::var_os("NEXUS_TUI_REPLAY_TOOLS").is_some();
    let mut messages = Vec::with_capacity(n);
    let mut seq = 0i64;
    for i in 0..n {
        let mut text = format!("**Message {}**\n\n", i + 1);
        for _ in 0..10 {
            text.push_str(
                "the loader caches each manifest by mtime so edits still show up and a test counts parses; ",
            );
        }
        text.push_str(&format!(
            "\n\n- first item\n- second item\n\n```rust\nfn parse_{i}() -> usize {{\n    {i}\n}}\n```\n"
        ));
        let mut parts = vec![serde_json::json!({"type": "text", "text": text})];
        let tool = with_tools && i % 10 == 9;
        if tool {
            let old: String = (0..80)
                .map(|line| format!("old line {line}: the loader caches each manifest\n"))
                .collect();
            let new: String = (0..90)
                .map(|line| format!("new line {line}: the loader caches each manifest\n"))
                .collect();
            parts.push(serde_json::json!({
                "type": "tool_call", "id": format!("call_replay_{i}"), "name": "edit",
                "arguments": serde_json::json!({
                    "path": format!("src/module_{i}.rs"),
                    "old_string": old, "new_string": new
                }).to_string()
            }));
        }
        messages.push(Message {
            id: format!("msg_replay_{i}"),
            session_id: REPLAY_SESSION.into(),
            seq,
            created: 1793113000.0 + seq as f64,
            role: if i % 2 == 0 { "user" } else { "assistant" }.into(),
            parts,
            delivery: None,
            origin: None,
            notices: Vec::new(),
        });
        seq += 1;
        if tool {
            let output: String = (0..120)
                .map(|line| format!("src/module_{i}.rs:{line}: parse_manifest(path)\n"))
                .collect();
            messages.push(Message {
                id: format!("msg_replay_tool_{i}"),
                session_id: REPLAY_SESSION.into(),
                seq,
                created: 1793113000.0 + seq as f64,
                role: "tool".into(),
                parts: vec![serde_json::json!({
                    "type": "tool_result", "call_id": format!("call_replay_{i}"),
                    "output": output, "is_error": false
                })],
                delivery: None,
                origin: None,
                notices: Vec::new(),
            });
            seq += 1;
        }
    }
    History {
        session_id: REPLAY_SESSION.into(),
        messages,
        ..Default::default()
    }
}

/// A deterministic stream: one invisible `wire_event` per visible `text_delta`
/// (the reported Core shape), plus reasoning, a final message and summary.
fn replay_stream(target: usize) -> Vec<SyncMsg> {
    let mut out = Vec::new();
    let mut id = 10_000i64;
    out.push(replay_event(
        id,
        "session.status",
        serde_json::json!({"status": "busy", "turn_id": "trn_replay", "origin": "prompt"}),
    ));
    id += 1;
    while out.len() < target {
        out.push(replay_event(
            id,
            "wire_event",
            serde_json::json!({"type": "wire_event", "name": "response.output_text.delta",
                "data": {"delta": "word "}}),
        ));
        id += 1;
        if out.len() >= target {
            break;
        }
        out.push(replay_event(
            id,
            "text_delta",
            serde_json::json!({"type": "text_delta", "text": "word "}),
        ));
        id += 1;
        if id % 21 == 0 && out.len() < target {
            out.push(replay_event(
                id,
                "reasoning_delta",
                serde_json::json!({"type": "reasoning_delta", "text": "thinking "}),
            ));
            id += 1;
        }
    }
    out.push(replay_event(
        id,
        "message.added",
        serde_json::json!({
            "id": "msg_replay_final", "session_id": REPLAY_SESSION,
            "seq": 100_000, "created": 1793114000.0, "role": "assistant",
            "parts": [{"type": "text", "text": "replay complete"}]
        }),
    ));
    id += 1;
    out.push(replay_event(
        id,
        "turn.summary",
        serde_json::json!({"id": "trn_replay", "status": "completed",
            "started": 1793113400.0, "finished": 1793114000.0,
            "start_seq": 100_000, "steps": 1, "stop": "end_turn",
            "ended": {"stop": "end_turn", "steps": 1}}),
    ));
    out.into_iter().map(SyncMsg::Event).collect()
}

fn replay_app(opts: Options, (w, h): (u16, u16), messages: usize) -> App {
    let snapshot: Snapshot =
        serde_json::from_str(include_str!("../fixtures/real/snapshot.json")).expect("fixture");
    let mut state = AppState::new();
    state.apply(SyncMsg::Connection(ConnectionState::Live));
    state.apply(SyncMsg::Snapshot {
        snapshot: Box::new(snapshot),
        cause: ResyncCause::Initial,
    });
    let mut app = App::new(state, Theme::new(opts), (w, h));
    if std::env::var_os("NEXUS_TUI_REPLAY_TOOLS").is_some() {
        app.ui.detail = nexus_tui::ui::Detail::High;
    }
    app.open_session(REPLAY_SESSION);
    app.effects.clear();
    app.apply_sync(SyncMsg::History(Box::new(replay_history(messages))));
    app
}

fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

fn timing(label: &str, mut values: Vec<f64>) {
    if values.is_empty() {
        println!("{label} n 0");
        return;
    }
    let n = values.len();
    let mean = values.iter().sum::<f64>() / n as f64;
    values.sort_by(f64::total_cmp);
    println!(
        "{label} mean {mean:.2} p95 {:.2} max {:.2} (n={n})",
        values[n * 95 / 100],
        values[n - 1]
    );
}

/// Draw only when dirty and apply one burst at a time, as the interactive loop
/// does. Returns the frame count and its draw and reducer timings.
fn replay_burst(
    app: &mut App,
    stream: &[SyncMsg],
    (w, h): (u16, u16),
) -> (usize, Vec<f64>, Vec<f64>) {
    let mut queue: VecDeque<SyncMsg> = stream.iter().cloned().collect();
    let mut dirty = true;
    let mut frames = 0;
    let mut draws = Vec::new();
    let mut reduces = Vec::new();
    let clock = Instant::now();
    loop {
        if dirty {
            let start = Instant::now();
            let _ = render::render_buffer(app, w, h);
            draws.push(elapsed_ms(start));
            frames += 1;
            dirty = false;
        }
        let Some(first) = queue.pop_front() else {
            break;
        };
        let outcome = frames::run_batch(
            first,
            clock,
            || clock,
            || queue.pop_front(),
            || false,
            |msg| {
                let start = Instant::now();
                let dirty = app.apply_sync_tracked(msg);
                reduces.push(elapsed_ms(start));
                Applied::dirty(dirty)
            },
        );
        dirty |= outcome.dirty;
    }
    (frames, draws, reduces)
}

/// One event per batch (its arrival found the queue empty), the paced case in
/// which coalescing cannot help.
fn replay_paced(
    app: &mut App,
    stream: &[SyncMsg],
    (w, h): (u16, u16),
) -> (usize, Vec<f64>, Vec<f64>) {
    let mut dirty = true;
    let mut frames = 0;
    let mut draws = Vec::new();
    let mut reduces = Vec::new();
    for msg in stream {
        if dirty {
            let start = Instant::now();
            let _ = render::render_buffer(app, w, h);
            draws.push(elapsed_ms(start));
            frames += 1;
            dirty = false;
        }
        let outcome = frames::run_batch(
            msg.clone(),
            Instant::now(),
            Instant::now,
            || None,
            || false,
            |msg| {
                let start = Instant::now();
                let dirty = app.apply_sync_tracked(msg);
                reduces.push(elapsed_ms(start));
                Applied::dirty(dirty)
            },
        );
        dirty |= outcome.dirty;
    }
    if dirty {
        let start = Instant::now();
        let _ = render::render_buffer(app, w, h);
        draws.push(elapsed_ms(start));
        frames += 1;
    }
    (frames, draws, reduces)
}

/// This process's user and system CPU seconds, for benchmark deltas.
fn cpu_ms() -> (f64, f64) {
    // SAFETY: `getrusage` fills a zeroed struct on success.
    unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        if libc::getrusage(libc::RUSAGE_SELF, &mut usage) == 0 {
            (
                usage.ru_utime.tv_sec as f64 * 1000.0 + usage.ru_utime.tv_usec as f64 / 1000.0,
                usage.ru_stime.tv_sec as f64 * 1000.0 + usage.ru_stime.tv_usec as f64 / 1000.0,
            )
        } else {
            (0.0, 0.0)
        }
    }
}

/// Chrome-only frames: composer typing and scrolling, which must redraw the
/// shell without rebuilding the timeline. Returns `(frames, builds, draws)`.
fn replay_chrome(app: &mut App, (w, h): (u16, u16)) -> (usize, u64, Vec<f64>) {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let _ = render::render_buffer(app, w, h);
    let base = app.timeline_builds.get();
    let mut draws = Vec::new();
    let mut frames = 0;
    for i in 0..100 {
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        let start = Instant::now();
        let _ = render::render_buffer(app, w, h);
        draws.push(elapsed_ms(start));
        frames += 1;
        if i % 10 == 9 {
            app.scroll_timeline(-2);
            let start = Instant::now();
            let _ = render::render_buffer(app, w, h);
            draws.push(elapsed_ms(start));
            frames += 1;
        }
    }
    (frames, app.timeline_builds.get() - base, draws)
}

/// `--bench WxH --replay`: a deterministic in-memory stream through the
/// production batch policy. No Core and no PTY: this measures scheduling,
/// layout and paint, not terminal output or input latency.
fn replay(opts: Options, (w, h): (u16, u16)) -> i32 {
    let cpu_start = cpu_ms();
    let messages = std::env::var("NEXUS_TUI_REPLAY_MESSAGES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200usize);
    let target = std::env::var("NEXUS_TUI_REPLAY_EVENTS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(900usize);
    let stream = replay_stream(target);
    let mut app = replay_app(opts, (w, h), messages);
    let start = Instant::now();
    let _ = render::render_buffer(&mut app, w, h);
    let first = elapsed_ms(start);
    let build_start = Instant::now();
    for _ in 0..10 {
        let _ = nexus_tui::timeline::build(&app, &app.theme, app.frame, 85);
    }
    let build = elapsed_ms(build_start) / 10.0;

    let start = Instant::now();
    let (burst_frames, burst_draws, burst_reduces) = replay_burst(&mut app, &stream, (w, h));
    let burst_total = elapsed_ms(start);
    let burst_cache = app.layout.borrow().stats();
    let burst_entries = app.layout.borrow().len();
    let burst_bytes = app.layout.borrow().bytes();
    let mut paced = replay_app(opts, (w, h), messages);
    let start = Instant::now();
    let (paced_frames, paced_draws, paced_reduces) = replay_paced(&mut paced, &stream, (w, h));
    let paced_total = elapsed_ms(start);
    let paced_cache = paced.layout.borrow().stats();
    let paced_entries = paced.layout.borrow().len();
    let paced_bytes = paced.layout.borrow().bytes();

    println!("replay session {REPLAY_SESSION} size {w}x{h}");
    println!(
        "replay messages {messages} events {} invisible_events {}",
        stream.len(),
        stream
            .iter()
            .filter(|m| matches!(m, SyncMsg::Event(e) if e.kind == "wire_event"))
            .count()
    );
    println!("replay_first_frame_ms {first:.2}");
    println!("timeline_build_ms {build:.2} (width 85)");
    println!(
        "burst frames {burst_frames} applied {} total_ms {burst_total:.1} applied_per_s {:.0}",
        stream.len(),
        stream.len() as f64 / (burst_total / 1000.0)
    );
    timing("burst_draw_ms", burst_draws);
    timing("burst_reduce_ms", burst_reduces);
    println!(
        "burst_cache hits {} misses {} evictions {} entries {burst_entries} bytes {burst_bytes}",
        burst_cache.0, burst_cache.1, burst_cache.2
    );
    println!(
        "paced frames {paced_frames} applied {} total_ms {paced_total:.1} applied_per_s {:.0}",
        stream.len(),
        stream.len() as f64 / (paced_total / 1000.0)
    );
    timing("paced_draw_ms", paced_draws);
    timing("paced_reduce_ms", paced_reduces);
    println!(
        "paced_cache hits {} misses {} evictions {} entries {paced_entries} bytes {paced_bytes}",
        paced_cache.0, paced_cache.1, paced_cache.2
    );
    let mut chrome = replay_app(opts, (w, h), messages);
    let (chrome_frames, chrome_builds, chrome_draws) = replay_chrome(&mut chrome, (w, h));
    println!("chrome frames {chrome_frames} timeline_builds {chrome_builds}");
    timing("chrome_draw_ms", chrome_draws);
    let cpu_end = cpu_ms();
    println!(
        "cpu_ms user {:.0} sys {:.0}",
        cpu_end.0 - cpu_start.0,
        cpu_end.1 - cpu_start.1
    );
    println!("rss_kib {}", rss_kib().unwrap_or(0));
    0
}

/// Open `id` and apply sync messages until its stored history has been
/// applied (at most 120 s). False when it never arrived.
async fn open_and_load(app: &mut App, handle: &mut sync::SyncHandle, id: &str) -> bool {
    app.open_session(id);
    for e in std::mem::take(&mut app.effects) {
        if let Effect::Sync(c) = e {
            let _ = handle.commands.send(c);
        }
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        if let Ok(Some(m)) =
            tokio::time::timeout(Duration::from_millis(200), handle.messages.recv()).await
        {
            let loaded = matches!(&m, SyncMsg::History(h) if h.session_id == id);
            app.apply_sync(m);
            if loaded {
                return true;
            }
        }
    }
    false
}

/// This process's resident set size from `ps`, in KiB.
fn rss_kib() -> Option<u64> {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

async fn once(cfg: SyncConfig) -> i32 {
    let mut handle = sync::spawn(cfg);
    let mut state = AppState::new();
    let mut printed = String::new();
    while let Some(msg) = handle.messages.recv().await {
        state.apply(msg);
        let line = format!(
            "[{}] {}",
            state.connection.label(),
            state.connection.detail()
        );
        if line != printed {
            println!("{line}");
            printed = line;
        }
        if let Some(core) = state.core.as_ref().filter(|_| state.connection.is_live()) {
            println!("core {} pid {} home {}", core.version, core.pid, core.home);
            for b in &state.banners {
                println!("banner: {b:?}");
            }
            for p in state.model.projects.values() {
                println!("project {} {}", p.id, p.name);
            }
            for s in state.model.sessions_recent() {
                println!(
                    "session {} {} [{}]{}",
                    s.id,
                    s.title,
                    s.status.as_deref().unwrap_or("?"),
                    if s.archived { " archived" } else { "" }
                );
            }
            break;
        }
        if matches!(
            state.connection,
            ConnectionState::AuthFailed { .. } | ConnectionState::Incompatible { .. }
        ) {
            let _ = handle.commands.send(sync::Command::Shutdown);
            return 1;
        }
    }
    let _ = handle.commands.send(sync::Command::Shutdown);
    0
}

#[cfg(test)]
mod presence_tests {
    use super::*;
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

    #[test]
    fn throttle_waits_thirty_seconds() {
        let now = Instant::now();
        assert!(presence_due(None, now));
        assert!(!presence_due(Some(now), now + Duration::from_secs(29)));
        assert!(presence_due(Some(now), now + Duration::from_secs(30)));
        assert!(!presence_due(Some(now), now - Duration::from_secs(1)));
    }

    #[test]
    fn real_input_queues_one_presence_call() {
        let now = Instant::now();
        let mut last = None;
        let key = Event::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert_eq!(
            presence_for_input(&key, &mut last, now),
            Some(ApiCall::Presence)
        );
        assert_eq!(
            presence_for_input(&Event::Paste("text".into()), &mut last, now),
            None
        );
        let click = Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(
            presence_for_input(&click, &mut last, now + Duration::from_secs(30)),
            Some(ApiCall::Presence)
        );
        assert_eq!(
            presence_for_input(
                &Event::Resize(80, 24),
                &mut last,
                now + Duration::from_secs(60)
            ),
            None
        );
    }
}

#[cfg(test)]
mod image_probe_tests {
    use super::should_probe_images;

    #[test]
    fn known_text_terminals_do_not_wait_for_image_query_replies() {
        for term in ["dumb", "linux", "vt100", "ansi"] {
            assert!(!should_probe_images(Some(term)));
        }
        for term in [
            None,
            Some("xterm-256color"),
            Some("xterm-kitty"),
            Some("foot"),
        ] {
            assert!(should_probe_images(term));
        }
    }
}
