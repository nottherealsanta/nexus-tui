//! View state: what the UI needs on top of the reduced client model.
//!
//! `ConnectionState` is the single answer to "can I trust what I see": the last
//! view stays visible but read-only whenever the connection is not `Live`.

use std::time::Duration;

use crate::api::{Compat, Info, UpdateSide};
use crate::reduce::{Applied, Model, ResyncReason};
use crate::sync::{ResyncCause, SyncMsg};

#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionState {
    /// Core is not running; the bootstrap is starting it (`nexus daemon start`).
    Starting,
    /// Looking for Core, handshaking, loading the snapshot.
    Connecting,
    /// The event stream is open and the model is current.
    Live,
    /// The connection dropped; retrying with backoff. The model is stale.
    Reconnecting {
        attempt: usize,
        retry_in: Duration,
        reason: String,
    },
    /// Core cannot be reached or started; still retrying slowly.
    Offline { reason: String },
    /// 401: the token is wrong. Waits for `daemon.json` to change.
    AuthFailed { reason: String },
    /// Different API major: halted, nothing is sent until Core changes.
    Incompatible { core: String, update: UpdateSide },
}

impl ConnectionState {
    pub fn is_live(&self) -> bool {
        matches!(self, Self::Live)
    }

    /// Mutations are only offered while live; otherwise the view is read-only.
    pub fn read_only(&self) -> bool {
        !self.is_live()
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Connecting => "connecting",
            Self::Live => "live",
            Self::Reconnecting { .. } => "reconnecting",
            Self::Offline { .. } => "offline",
            Self::AuthFailed { .. } => "auth failed",
            Self::Incompatible { .. } => "incompatible",
        }
    }

    pub fn detail(&self) -> String {
        match self {
            Self::Starting => "starting Nexus Core".into(),
            Self::Connecting => "connecting to Nexus Core".into(),
            Self::Live => "connected".into(),
            Self::Reconnecting {
                attempt,
                retry_in,
                reason,
            } => {
                format!(
                    "connection lost ({reason}); retry {attempt} in {:.1}s",
                    retry_in.as_secs_f64()
                )
            }
            Self::Offline { reason } => format!("Nexus Core is not reachable: {reason}"),
            Self::AuthFailed { reason } => format!("authentication failed: {reason}"),
            Self::Incompatible { core, update } => {
                let who = match update {
                    UpdateSide::Client => "update nexus-tui",
                    UpdateSide::Core => "update Nexus Core",
                };
                format!(
                    "incompatible API (Core {core}, client {}): {who}",
                    crate::api::CLIENT_API
                )
            }
        }
    }
}

/// A non-blocking notice shown above the view.
#[derive(Debug, Clone, PartialEq)]
pub enum Banner {
    /// Core has a newer API minor than this client: some features are missing.
    NewerCore {
        core: String,
    },
    /// Core does not report an API version yet; compatibility is unchecked.
    ApiUnreported,
    DaemonRestarted,
    Resynced(String),
}

pub type FileResponse = (
    String,
    Option<String>,
    String,
    Result<serde_json::Value, crate::file_info::FileError>,
);

/// A raw image read (`/file/raw`) for the open file tab: its scope and result.
pub type FileImageResponse = (
    String,
    Option<String>,
    String,
    Result<crate::file_info::FileImage, String>,
);

#[derive(Debug, Clone, PartialEq)]
pub struct AppState {
    pub model: Model,
    pub connection: ConnectionState,
    pub core: Option<Info>,
    /// Core runs code other than the checkout's current fingerprint.
    pub stale: bool,
    pub banners: Vec<Banner>,
    /// Set by the reducer when it cannot continue; the app asks the supervisor
    /// for a resync.
    pub resync_wanted: Option<ResyncReason>,
    pub snapshots_applied: u64,
    pub events_applied: u64,
    pub duplicates: u64,
    /// Picker data, loaded on demand by the supervisor.
    pub models: Vec<serde_json::Value>,
    pub agents: Vec<serde_json::Value>,
    /// `/api/provider` and the agent files that failed to load, for the Settings pages.
    pub providers: Vec<serde_json::Value>,
    pub agent_problems: Vec<serde_json::Value>,
    pub catalog_source: String,
    /// The model last selected anywhere (Core's `/api/model/last`), what a new session starts with; empty when none was chosen.
    pub last_model: String,
    pub config: Option<serde_json::Value>,
    pub context: std::collections::BTreeMap<String, serde_json::Value>,
    /// Core's starting context for the newest draft it was asked about: the request and its answer.
    pub draft_context: Option<(serde_json::Value, Result<serde_json::Value, String>)>,
    pub inputs: std::collections::BTreeMap<String, serde_json::Value>,
    pub config_error: Option<String>,
    /// Last worktree listing per session; validated against the current directory.
    pub worktrees: std::collections::BTreeMap<String, serde_json::Value>,
    /// Last worktree listing per project's own checkout (no session yet).
    pub project_worktrees: std::collections::BTreeMap<String, serde_json::Value>,
    /// Fetched artifacts as data URLs, by id (`None`: the fetch failed). A
    /// user's image is stored by reference and fetched when a thumbnail shows.
    pub artifacts: std::collections::HashMap<String, Option<String>>,
    /// Live kernels (compact, without retained cell bodies) and background bash jobs.
    pub kernels: Vec<serde_json::Value>,
    pub jobs: Vec<serde_json::Value>,
    /// Full kernel metadata (cells, variables, users) fetched when a kernel's details open.
    pub kernel_details: std::collections::HashMap<String, Result<serde_json::Value, String>>,
    /// Why the last resource read failed; the previous lists stay visible.
    pub resources_error: Option<String>,
    /// The agent's browser tabs (`GET /api/browser/tabs`), global; the app filters them to the viewed session tree.
    pub browser_tabs: Vec<serde_json::Value>,
    /// The latest screenshot of an expanded browser tab, as a data URL, or why it could not be taken.
    pub tab_previews: std::collections::HashMap<String, Result<String, String>>,
    /// Directory listings for the Files tree, keyed by relative path (`""` is
    /// the selected root). A failure is kept so an expanded folder can say why.
    pub file_dirs: std::collections::BTreeMap<String, Result<Vec<serde_json::Value>, String>>,
    /// Project/session the tree listings belong to, so a late response for an
    /// old selection is ignored.
    pub file_scope: Option<(String, Option<String>)>,
    pub project_git: Option<(String, Result<serde_json::Value, String>)>,
    pub file: Option<FileResponse>,
    /// The image viewer for the open tab (an extension the viewer handles).
    pub file_image: Option<FileImageResponse>,
    /// The file tab's current project, session and path, so a late read for a
    /// file the user already left is ignored.
    pub file_request: Option<(String, Option<String>, String)>,
    /// Last diff read: session, path and the `/git/diff` body.
    pub diff: Option<(String, String, Result<serde_json::Value, String>)>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            model: Model::new(),
            connection: ConnectionState::Connecting,
            core: None,
            stale: false,
            banners: Vec::new(),
            resync_wanted: None,
            snapshots_applied: 0,
            events_applied: 0,
            duplicates: 0,
            models: Vec::new(),
            agents: Vec::new(),
            providers: Vec::new(),
            agent_problems: Vec::new(),
            catalog_source: String::new(),
            last_model: String::new(),
            config: None,
            context: std::collections::BTreeMap::new(),
            draft_context: None,
            inputs: std::collections::BTreeMap::new(),
            config_error: None,
            worktrees: std::collections::BTreeMap::new(),
            project_worktrees: std::collections::BTreeMap::new(),
            artifacts: std::collections::HashMap::new(),
            kernels: Vec::new(),
            jobs: Vec::new(),
            kernel_details: std::collections::HashMap::new(),
            resources_error: None,
            browser_tabs: Vec::new(),
            tab_previews: std::collections::HashMap::new(),
            file_dirs: std::collections::BTreeMap::new(),
            file_scope: None,
            project_git: None,
            diff: None,
            file: None,
            file_image: None,
            file_request: None,
        }
    }
}

impl AppState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, msg: SyncMsg) {
        match msg {
            SyncMsg::Connection(state) => self.connection = state,
            SyncMsg::Inputs { session, data } => {
                self.inputs.insert(session, data);
            }
            SyncMsg::DraftContext { request, data } => self.draft_context = Some((request, data)),
            SyncMsg::Context { session, mut data } => {
                if data.get("parts").is_none() {
                    if let (Some(previous), Some(object)) =
                        (self.context.get(&session), data.as_object_mut())
                    {
                        for key in ["parts", "parts_exact", "stats", "totals"] {
                            if let Some(value) = previous.get(key) {
                                object.insert(key.to_owned(), value.clone());
                            }
                        }
                    }
                }
                self.context.insert(session, data);
            }
            SyncMsg::Config(result) => match result {
                Ok(config) => {
                    self.config = Some(config);
                    self.config_error = None;
                }
                Err(error) => self.config_error = Some(error),
            },
            SyncMsg::Handshake { info, compat } => {
                self.banners
                    .retain(|b| !matches!(b, Banner::NewerCore { .. } | Banner::ApiUnreported));
                match compat {
                    Compat::NewerMinor { core } => self.banners.push(Banner::NewerCore {
                        core: core.to_string(),
                    }),
                    Compat::Unreported => self.banners.push(Banner::ApiUnreported),
                    Compat::Compatible | Compat::Incompatible { .. } => {}
                }
                self.stale = info.stale;
                self.model.disk.set(&info.disk);
                self.core = Some(info);
            }
            SyncMsg::CoreStale { stale } => self.stale = stale,
            SyncMsg::Disk(disk) => self.model.disk.set(&disk),
            SyncMsg::Snapshot { snapshot, cause } => {
                self.model.apply_snapshot(*snapshot);
                self.snapshots_applied += 1;
                self.resync_wanted = None;
                let banner = match cause {
                    ResyncCause::Initial | ResyncCause::Requested => None,
                    ResyncCause::DaemonRestarted => Some(Banner::DaemonRestarted),
                    ResyncCause::Cursor(c) => Some(Banner::Resynced(c)),
                    ResyncCause::Overflow => Some(Banner::Resynced("event stream overflow".into())),
                };
                if let Some(banner) = banner {
                    // One at a time per kind, like Rune's keyed banners.
                    self.banners
                        .retain(|b| std::mem::discriminant(b) != std::mem::discriminant(&banner));
                    self.banners.push(banner);
                }
            }
            SyncMsg::History(history) => self.model.apply_history(*history),
            SyncMsg::Turns { session, page } => self.model.apply_turns(&session, *page),
            SyncMsg::Catalog {
                models,
                agents,
                source,
                last_model,
                providers,
                problems,
            } => {
                self.models = models;
                self.agents = agents;
                self.providers = providers;
                self.agent_problems = problems;
                self.catalog_source = source;
                self.last_model = last_model;
            }
            // The app owns completion replies.
            SyncMsg::Completion { .. } => {}
            SyncMsg::ProjectWorktrees { project, data } => match data {
                Ok(listing) => {
                    self.project_worktrees.insert(project, listing);
                }
                Err(_) => {
                    self.project_worktrees.remove(&project);
                }
            },
            SyncMsg::Artifact { id, data } => {
                self.artifacts.insert(id, data.ok());
            }
            SyncMsg::TabPreview { id, data } => {
                self.tab_previews.insert(id, data);
            }
            SyncMsg::KernelDetails { id, data } => {
                self.kernel_details.insert(id, data);
            }
            SyncMsg::Resources {
                kernels,
                jobs,
                tabs,
            } => match (kernels, jobs) {
                (Ok(kernels), Ok(jobs)) => {
                    // An older Core has no browser tabs; a failed read keeps the last list.
                    if let Ok(tabs) = tabs {
                        self.browser_tabs = tabs;
                    }
                    self.kernel_details.retain(|id, _| {
                        kernels
                            .iter()
                            .any(|k| k["id"].as_str() == Some(id.as_str()))
                    });
                    self.kernels = kernels;
                    self.jobs = jobs;
                    self.resources_error = None;
                }
                (kernels, jobs) => {
                    let error = kernels.err().or_else(|| jobs.err());
                    self.resources_error = error;
                }
            },
            // The TUI owns this view-only inventory cache; it is applied in
            // `App::apply_sync`, alongside the rest of the UI state.
            SyncMsg::SkillMcp { .. } | SyncMsg::Recorder(_) => {}
            SyncMsg::Files {
                project,
                session,
                path,
                data,
                file,
            } => {
                if file {
                    if self.file_request.as_ref().is_some_and(|request| {
                        request != &(project.clone(), session.clone(), path.clone())
                    }) {
                        return;
                    }
                    self.file_image = None;
                    self.file = Some((project, session, path, data));
                } else {
                    self.file_scope = Some((project, session));
                    let entries = data
                        .map(|value| value["entries"].as_array().cloned().unwrap_or_default())
                        .map_err(|error| error.to_string());
                    self.file_dirs.insert(path, entries);
                }
            }
            SyncMsg::FileRaw {
                project,
                session,
                path,
                data,
            } => {
                if self.file_request.as_ref().is_some_and(|request| {
                    request != &(project.clone(), session.clone(), path.clone())
                }) {
                    return;
                }
                self.file = None;
                self.file_image = Some((project, session, path, data));
            }
            SyncMsg::Event(event) => match self.model.apply_event(&event) {
                Applied::Applied => {
                    self.events_applied += 1;
                    if let Some(id) = &event.session_id {
                        match event.kind.as_str() {
                            "worktree.listed" => {
                                self.worktrees.insert(id.clone(), event.data.clone());
                            }
                            "session.directory_changed" | "session.deleted" => {
                                self.worktrees.remove(id);
                            }
                            _ => {}
                        }
                    }
                }
                Applied::Duplicate => self.duplicates += 1,
                Applied::NeedsResync(reason) => self.resync_wanted = Some(reason),
            },
        }
    }

    pub fn dismiss_banners(&mut self) {
        self.banners.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{ApiVersion, Frame, Snapshot};

    fn snapshot() -> Snapshot {
        serde_json::from_str(include_str!("../fixtures/real/snapshot.json")).unwrap()
    }

    #[test]
    fn only_live_is_writable() {
        assert!(!ConnectionState::Live.read_only());
        for s in [
            ConnectionState::Starting,
            ConnectionState::Connecting,
            ConnectionState::Reconnecting {
                attempt: 1,
                retry_in: Duration::from_secs(1),
                reason: "x".into(),
            },
            ConnectionState::Offline { reason: "x".into() },
            ConnectionState::AuthFailed { reason: "x".into() },
            ConnectionState::Incompatible {
                core: "2.0".into(),
                update: UpdateSide::Client,
            },
        ] {
            assert!(s.read_only(), "{}", s.label());
        }
    }

    #[test]
    fn incompatible_detail_names_the_side_to_update() {
        let d = ConnectionState::Incompatible {
            core: "2.0".into(),
            update: UpdateSide::Client,
        }
        .detail();
        assert!(d.contains("update nexus-tui"));
        let d = ConnectionState::Incompatible {
            core: "0.9".into(),
            update: UpdateSide::Core,
        }
        .detail();
        assert!(d.contains("update Nexus Core"));
    }

    #[test]
    fn handshake_banners_replace_each_other() {
        let mut s = AppState::new();
        let info = Info::default();
        s.apply(SyncMsg::Handshake {
            info: info.clone(),
            compat: Compat::Unreported,
        });
        s.apply(SyncMsg::Handshake {
            info: info.clone(),
            compat: Compat::NewerMinor {
                core: ApiVersion { major: 1, minor: 4 },
            },
        });
        assert_eq!(s.banners, [Banner::NewerCore { core: "1.4".into() }]);
        s.apply(SyncMsg::Handshake {
            info,
            compat: Compat::Compatible,
        });
        assert!(s.banners.is_empty());
    }

    #[test]
    fn snapshot_then_events_and_resync_flag() {
        let mut s = AppState::new();
        s.apply(SyncMsg::Event(sample_event(4, "log_c915bfc9b6d826c4")));
        assert!(s.resync_wanted.is_some());
        s.apply(SyncMsg::Snapshot {
            snapshot: Box::new(snapshot()),
            cause: ResyncCause::DaemonRestarted,
        });
        assert!(s.resync_wanted.is_none());
        assert_eq!(s.banners, [Banner::DaemonRestarted]);
        s.apply(SyncMsg::Event(sample_event(4, "log_c915bfc9b6d826c4")));
        s.apply(SyncMsg::Event(sample_event(4, "log_c915bfc9b6d826c4")));
        assert_eq!((s.events_applied, s.duplicates), (1, 1));
    }

    #[test]
    fn resync_twice_keeps_one_banner() {
        let mut s = AppState::new();
        for _ in 0..2 {
            s.apply(SyncMsg::Snapshot {
                snapshot: Box::new(snapshot()),
                cause: ResyncCause::DaemonRestarted,
            });
            s.apply(SyncMsg::Snapshot {
                snapshot: Box::new(snapshot()),
                cause: ResyncCause::Cursor("x".into()),
            });
        }
        assert_eq!(
            s.banners,
            [Banner::DaemonRestarted, Banner::Resynced("x".into())]
        );
    }

    fn sample_event(id: i64, generation: &str) -> crate::api::Event {
        let v = serde_json::json!({"id": id, "type": "project.updated", "session_id": null, "cursor": format!("{generation}:{id}"),
            "data": {"id": "prj_1a17de160d3c070dfda", "name": "x", "revision": 2}});
        match Frame::from_value("project.updated", None, &v).unwrap() {
            Frame::Event(e) => e,
            _ => unreachable!(),
        }
    }
}
