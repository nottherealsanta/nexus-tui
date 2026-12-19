//! Nexus 0.10 terminal client.
//!
//! Layers, bottom to top (each depends only on the ones above it in this list):
//! `transport` (HTTP + SSE) -> `api` (typed endpoints) -> `reduce` (client
//! model) -> `discovery` / `sync` (connection supervisor) -> `state` (view
//! state). The shell on top: `manifest` and `theme` (shared interface data,
//! embedded at build time), `ui` (view-state types), `layout` (geometry and
//! hit-testing), `app` (focus, commands, input), `actions` (API mutations),
//! `render` (drawing) and `term` (terminal hygiene).

pub mod actions;
pub mod annotate;
pub mod api;
pub mod app;
pub mod audio_capture;
mod audio_output;
pub mod btw;
pub mod code_editor;
pub mod completion;
pub mod composer;
pub mod dictation;
pub use nexus_interface::dictation_fx;
pub mod diff;
pub mod discovery;
pub mod editor;
pub mod file_info;
pub mod file_view;
pub mod frames;
pub mod groups;
pub mod images;
pub mod indicator;
pub mod inspector;
pub mod keys;
pub mod layout;
pub mod live;
pub mod manager;
pub mod manifest;
pub mod markdown;
pub mod mermaid;
pub use nexus_mermaid::text as mermaid_text;
pub mod onboarding;
pub mod paint;
pub mod partial;
pub mod perf;
pub mod prefs;
pub mod program_status;
pub mod recorder;
pub mod recorder_driver;
pub mod recorder_export;
pub mod recorder_player;
pub mod recorder_spool;
pub mod recorder_view;
pub mod rail_groups;
pub mod reduce;
pub mod render;
pub mod selection;
pub mod speech;
pub mod splash;
pub mod stage;
pub mod state;
pub mod stats;
pub mod sticky;
pub mod svg;
pub mod sync;
pub mod term;
pub mod terminal_api;
pub mod terminal_links;
pub mod terminal_panel;
pub mod terminal_paste;
pub mod terminal_screen;
pub mod text;
pub mod theme;
pub mod timeline;
pub mod transport;
pub mod ui;
pub mod usage;
pub mod wake;
