# nexus-tui

## Part of Nexus

`nexus-tui` is a terminal client of [Nexus Core](https://github.com/nottherealsanta/nexus)'s HTTP API. It is one
component of Nexus, composed by [Nexus Prime](https://github.com/nottherealsanta/nexus), which includes it as a git
submodule. Shared pieces come from published repos: [nexus-vt](https://github.com/nottherealsanta/nexus-vt),
[nexus-mermaid](https://github.com/nottherealsanta/nexus-mermaid),
[nexus-annotate](https://github.com/nottherealsanta/nexus-annotate),
[nexus-recorder-spool](https://github.com/nottherealsanta/nexus-recorder-spool) and
[nexus-interface](https://github.com/nottherealsanta/nexus-interface) (manifest, theme, shared scenarios).

Standalone:

```sh
cargo build                 # fetches the component repos by pinned git rev
cargo run                   # needs a running Nexus Core (or `nexus` on PATH; see NEXUS_TUI_CORE_CMD)
cargo test --locked && cargo clippy --locked --all-targets -- -D warnings && cargo fmt --check
```

Tests need no Core. `tools/*` helper scripts need a Nexus Core checkout (`NEXUS_CORE_DIR`).

In split layouts, opening a subagent or returning to its root stays in the root session tab without adding tabs to the other groups.


The Ratatui terminal client for Nexus Core (Rust). It speaks only the Core HTTP
API (`/api/*` plus the `/api/event` stream, see [docs/api.md](https://github.com/nottherealsanta/nexus/blob/main/docs/api.md)) and never
reads Nexus state files, SQLite or provider credentials. The one file it owns in
the Nexus home is its own preferences file, `tui.json` (see Preferences below). Old Nexus's client in
`~/repos/nexus-old/rust/tui` is reference.

Core's experimental `claude` Messages provider has unprefixed model names,
model-specific effort choices, regular/1-year browser sign-in, read-only signed-in CLI profiles and direct subscription usage. Connection notes preserve line
breaks, matching NSH. Shared fixture: `claude-direct.json` in [nexus-interface](https://github.com/nottherealsanta/nexus-interface).
Direct's user-approved Claude Code compatibility instruction is included verbatim in System prompt details;
the frozen agent instructions follow unchanged, matching NSH.

This client is also the visual reference for `nexus nsh tui`, which runs the shared
NSH TSX app rather than this Rust implementation. NSH uses the shared Unicode
sidebar/fold/tool glyphs and compact reading gutters and a centred session column of at most 120 cells (NSH: 946 px). Its interface and
prose use proportional text, while the TUI uses the terminal's monospace font;
code and commands remain monospace in both.

Light-theme panel fills (including tool output and table headers) use neutral gray `#efefef`, shared with NSH, without the previous yellow tint.

In a session timeline, hold the left mouse button and scroll to extend a text
selection beyond the visible rows. Releasing the button copies the selected text;
the half-opacity highlight remains until the next click. Limited-colour terminals
use a palette highlight, and monochrome uses reverse video.

Persistent timeline **Copy** controls briefly show a checkmark after the OSC 52
clipboard request is written and flushed. OSC 52 has no acknowledgement, so this
confirms the terminal write, not that the terminal or operating system accepted it.

**Fork from a message.** A user message has a **Fork** control beside **Copy** (TUI: `fork` beside `copy` on the hovered or
focused band; key `f` on a focused user message, `message.fork`). It asks first (`Fork from this message`: the source
message, the destination a new session, parent unchanged, draft unsent), and Cancel sends nothing. Confirm posts once to
`POST /api/session/{id}/fork` with one `Idempotency-Key` that a retry after a failure reuses, then opens the new idle
session with the message's text, collapsed pastes and images in its composer. Nothing runs. Not a Git snapshot and not
the read-only agent fork. Unavailable while the session is busy.

**Terminal** in the command palette, and ``Ctrl+` `` from anywhere (including while
the terminal screen owns the keys), focus the most recent terminal tab, or open a new
terminal in a split below the focused group when there is none. ``Ctrl+Shift+` `` /
`Ctrl+~` spell the same physical key. The shortcut is never sent to the shell. A
terminal is a tab (`●` running, `○` ended) in a group, beside file, diff and session
tabs; there is no dock and no hiding. The group menu and the palette (**New
terminal**) open more; splitting a terminal tab creates a new terminal in the new
group. Closing a terminal tab terminates it (one running a command asks `Close running
terminal?` first; an idle shell closes without asking). On the focused terminal tab `c` takes control, `r` releases it and
Enter focuses its screen; Ctrl+] hands the keys back to the strip.
Input is sent only while this attachment has control. Terminal applications receive
mouse events when they request them; hold Shift to select text instead.
The toolbar row above the screen offers rename, take/release control, attach and
copy; hover a control for its label. Terminals are the user's only; the
agent's running background shells have their own `N shell` indicator, which opens the Shells modal.
In the Shells modal (the shared list modal), ↑/↓ select, Enter opens details and `s` (or its `[stop]` / **Stop** action) stops a running one (`DELETE /api/bash/{id}`).
The terminal list is read when a restored layout has terminal tabs to check; closed
resources are dropped from the layout. The PTY resizes with its pane (controller only).
Exit immediately disables input and updates the tab; a late control acknowledgment
cannot make an ended terminal writable again. `--dump-frame` also runs the real
terminal attachment and stream, so captures include the actual VT screen. Every terminal
tab that is drawn streams into its own screen; only the focused one takes input and control.

**Attach selected output** (`[Attach]`) freezes the rendered terminal selection and
previews the exact payload before **Add to draft**. Use Up/Down or PageUp/PageDown
to read the entire preview. It includes resource/project/workspace provenance, a
stream-sequence watermark, an untrusted-data warning and exact UTF-8 clipping counts
(16 KiB selection cap). Actual source session/turn/tool/job IDs are retained when
recorded, never guessed. Missing earlier terminal history is disclosed separately.
Confirmation appends without replacing selected draft text. Cancel is inert; normal composer send alone commits it into model context. Live
output cannot mutate it, and a changed/read-only destination draft fails visibly.

**Open inspector** opens the native inspector modal (Inspector API v2), shared with NSH,
instead of a browser. Views: `1` Timing (one shared-axis Gantt, lanes grouped by
session, a fixed ruler), `2` Conversation, `3` Steps, `4` Requests, `5` Raw, `6`
Questions. Lists show each record's `summary`; Enter expands the exact `detail`
JSON and `e` loads the full record when it was clipped. Rows and session-tree entries are clickable (click a row to select and expand it). `n`/`p` page to older/newer
records by cursor (never page numbers); `[`/`]` inspect another session of the
tree without leaving the chat; `/` searches, `f`/`s` cycle the kind/status filter,
`t` filters event types, `x` clears. `w` pauses live updates, `r` refreshes. The
state line says `Live`, `Paused` or `Disconnected` (disconnected data says it is
not current). While open the modal coalesces session stream changes, checks `/inspect/head`, and refetches
only when the head or generation moved; nothing runs while it is closed. Selection,
expanded rows, zoom/pan, filters and the cursor stack are kept per session and view
across refreshes and view switches. `+`/`-` zoom, `h`/`l` pan, `z` fits the selected
operation (again: the whole range), `c` copies the row (or the view), `i` shows the
cache notes. The cache panel labels the session lifetime and the displayed page
separately, with coverage ("n of m requests reported usage"), the hit-rate
denominator and a per-model breakdown; cache writes say unknown. `omitted` and
notes (what was left out and why) show below it. Esc closes without changing the
session or draft. All keys are the `inspector.*` commands in `manifest.toml` (nexus-interface).
**Toggle inspector panel** (`alt+i`, `inspector.toggle_panel`) opens the right sidebar's **Inspector** section: model,
context and input tokens, cache hit, turn time, the current or last request and the recent steps; Up/Down and Enter
(or a click) open the modal on that step. Its open state and section are remembered in `tui.json`
(`right_section`); it folds away, keeping the saved state, when the window leaves the conversation under 60 cells.
See [the inspector guide](https://github.com/nottherealsanta/nexus/blob/main/docs/inspector.md).

A new session's first message appears immediately below its context preview in a
user-message band, without waiting for MCP startup. The chosen agent/model/tool
settings remain visible until Core's message and starting history arrive, avoiding
a default-header flash. Pending text is local submission state, not model context;
failed creation restores the new-session draft, and failed submission after creation
restores it in the created session. Creation opens the tab before prompt submission.

Final dictation adds the editable note `[ transcribed voice ]`
at the top of the composer, once per message (including mixed typed/dictated
drafts), when the recording lasted at least 10 seconds. A shorter recording
inserts its words as plain text with no note; a later recording of 10 seconds or
more adds it then. The same note stays in the sent context and model input. Empty
or cancelled dictation does not mark a draft; OS keyboard dictation cannot be
identified automatically. See [Voice](https://github.com/nottherealsanta/nexus/blob/main/docs/voice.md#transcript-provenance).

**Status (PLAN.md Steps 12.3 and most of 12.4):** the keyboard-first shell is
usable against a real Core: workspace header, both sidebars, session view, waiting
card, composer, command palette, the settings modal and unified alerts, with an
explicit focus model, the manifest's Esc chain, mouse and keyboard parity, and
terminal hygiene. The status footer has been removed; key hints are available
in the palette and F1, and stop appears in the composer. Existing sessions
show their branch and linked-worktree marker from Core below the composer; a
project with no session shows its own branch. The linked-worktree `⑂` (ASCII `*`)
icon is a button: hovering it says `Worktree session`, and clicking it opens the
compact **Worktree** modal with the full wrapped worktree path, branch and main
checkout path. Each value is copyable (OSC 52) with a `Copied` toast; Enter copies
the path, Esc closes. The composer is a soft card
(half-row `▄`/`▀` edges in the card's fill, focused or not, so an unfocused card has no dark line; `─` rules in mono and ASCII) whose
control row starts at the same left edge as the draft and the folder line. It shows the agent in its colour,
the catalog model name with its provider as one `Model · provider` control (or a pending model change), effort, and on the right the `╱` meter with
the muted `82.0K · 41%` readout, explained on hover. Clicking it opens a scrollable Context panel with
estimated prompt and message breakdown, session counts, and lifetime token usage and cost.
Esc, a click outside, or another click on the meter closes it. Before the first send it
shows the draft's estimated breakdown instead.
The first row is a band on the chrome surface (`surface.sidebar`, shared
with both sidebars). It holds the centred left toggle over the project rail, the
`[Sessions]` / `[Files]` tabs over the left sidebar, aligned with session titles (the drawer's first row when narrow), the
breadcrumb of the viewed session, the waiting status at the centre's right edge, the notification
count and the right toggle. The session tabs are not here: they are tabs of the centre's groups (below). Sidebars are 34 / 36 cells from 160 columns and 28 / 30
below. `paint::scrim` dims a buffer under a modal (see the modal recipe below). Every surface is a
rectangle on the cell grid; the TUI has no rounded corners, and only circular status marks and
meters are round. The project rail is five cells wide and always there, from 70 columns, whether
the sidebar is open or not; a border separates it from the open sidebar.
Projects use one uppercase initial; collisions have distinct dark text colours, cycling in rail order and brightening while a session is running. The rail shows projects in Core's saved order without inactive ones. Drag a tile to reorder (the target tile is highlighted; Esc or dropping outside the rail cancels; a click without a drag still selects), or press `alt+up` / `alt+down` on a project; passive projects are dimmed, and the project picker (`project.switch`) lists inactive ones and restores the chosen one. Removing a project (confirmed) only unregisters it: Core keeps its sessions and files stay. The rail has one empty row above its projects. The selected project tile draws the gray selected fill (`interactive.row_selected`, no bar); the selected session row in the sidebar gets the same fill across both of its lines, with its title in `text.highlight` (white in dark mode) and not bold. Running or recently active projects
(within one hour) are lighter gray. Each tile has a counter in each corner:
attention (purple) and unread (blue) on top, running (green) and idle (white) below,
counting root sessions, with archived sessions left out and subagents counted under
their root. Counts above nine display `*`, and a project with no counts shows a
three-cell muted rule. Hovering shows the full project name, its directory (home as `~`, muted, tail kept when long) and the `N attention`, `N unread`, `N running` and `N idle` lines that are above zero right beside the rail, over the sidebar when it is open. A `+`
Add project control opens Core's native folder picker on the machine running Core. If it is unavailable, an inline absolute-path editor opens with the error. Cancel leaves projects unchanged.
The rail's foot is pinned below the projects, each control three cells high with no gap: Automations (`⟳`), Scheduled (`◷`), Usage (`◔`), Add project (`+`) and Settings (`⚙`), in that order. On a short rail the newest controls give way first, Automations then Scheduled then Usage, so at least one project stays visible. When there are more projects than fit, the mouse wheel over the rail scrolls them (the rail otherwise keeps the current project in view). A right-click opens a project's
actions. Activating a project restores
its open tabs and last selected session or new-session view in this client; pressing
the project already open toggles its Sessions sidebar. On first
selection it falls back to its newest unarchived root session or an empty new-session
view. New-session composer text and images are kept separately per project, for the
client process.
The Scheduled button (`scheduled.open`, also `/scheduled`) opens **Scheduled messages**: every
project's pending and failed sends in time order, with time, project, agent/model and the
message's first line. Pending rows send now on Enter and cancel after asking on `d`; failed rows
copy their text on Enter and dismiss on `d`, and show their reason in the error colour. A live
`scheduled_send.updated` removes sent, cancelled and dismissed records, and a failed send raises
a **Scheduled message not sent** notification (`Nexus: Scheduled message not sent: <project>:
<error>`) once.
`/schedule` (or the clock button beside the new-session composer's send hint) puts the
new-session composer into **schedule mode**; from an existing session it opens the
new-session composer for the current project first. A strip above the composer holds the
project (`‹ ›`, strip-local), the send time (`In 1 hour`, `In 2 hours`, `Tomorrow 09:00`,
`When <provider> usage resets` when the model's provider reports a future reset, or
`Custom…` with a typed time), the resolved local time and an `×`. Alt+Up moves into the strip;
Tab/Shift+Tab walk its fields, ←/→ change them, and Enter or Esc return to the composer. The
composer's agent, model and effort chips are its own; Send reads `Schedule` (hint
`enter schedule`) and Enter posts the message. Success clears the composer, leaves schedule
mode and says `Scheduled for <time>`; a Core error shows in the strip and keeps the text.
Images and pastes are refused (`Scheduled messages are text only`). A concrete model is
required, and without one the strip says "Choose a model first". Esc in the composer or the
strip's `×` leaves schedule mode and keeps the text.
The left sidebar (D03) lists the current project only (`ctrl+k` opens the switcher). `+ New session` and `Search sessions` are pinned above the session list, and `Show archived` sits at the top right of the list on the first date-header row (or on its own top row above the empty message when there are no sessions), so it never moves. The archive control lists archived sessions after the active ones, with a rule between the two.
Sessions group under **Today**, **Yesterday** and **Earlier** headers by the local calendar date of the last user message (creation date when there is none); Yesterday is the previous calendar day, not the last 36 hours. Below the list, a **Subagents** section follows the viewed session tree: the direct children, their own children indented, siblings sorted by latest user or parent message (launch time before one arrives), the timeline's agent-coloured activity marks, `N active` in the header, one status line per row (`Working`, `Waiting for approval`, `Waiting for answer`, `Waiting on child`, `Disconnected`, `Failed`, `Finished`, with the age after it) and a `↑` row for the parent. Click a row to open it. A folder link that cannot be revealed (outside the workspace, missing, not a folder) says why in a toast and neither changes the workspace nor opens a file. `copy.file_path` (Copy Path) copies the selected file or folder's full path.
You can type and send in an archived session: **Resume archived session** warns
that a large uncached context may be slower and cost more, and that code kernels
restart fresh. Cancel keeps the draft; Resume unarchives the whole tree before
sending. Explicit Unarchive shows the same warning without sending a message.
Archiving closes the session's tab and any archived descendant's tab in every
connected client, whoever archived it (this client, another client, the Manager
or Core's idle auto-archive); focus moves to the neighbouring tab, or the
new-session screen when none is left. `/archive` performs the same archive.
The pinned footer stays put as the list scrolls; sessions are flat across worktrees and sorted by their latest user message (or creation time before the first message) within the active and archived sections. Agent replies and metadata changes don't move rows. Every row shows its checkout branch, or the linked worktree's folder when its branch is unavailable, with no worktree headings. Rows have two lines (mark slot, title, time;
`⌥ branch`, `2 ↳`); `Settings` stays at the rail's foot.
Drag its inner edge to resize it (20–60 columns); dragging below 14 columns closes it.
Settings → Sidebar switches full / rail. The project
strip under the card shows the project name (bold), its path (muted),
`⌥ branch` and `checkout` (muted) or `worktree` (bold violet); `ctrl+p commands`
sits muted at the right while idle. The card has no rail and no status band.
Rows, top to bottom: the live row (while busy: `◐ Working · 12s · ↓4.1k`, with
Working shimmering), the top edge, the input at three cells in, a blank row, the
control row, the bottom edge and the strip. The control row sheds effort, then
the provider, then the meter as the column narrows; while busy its right side
reads `esc stop` instead of the meter. The focus bar at the card's left edge is
drawn only in ANSI-16 and mono. Pending inputs reserve space in a padded card between
the timeline and composer; their text starts where the input starts (after a `via Browser` label when the extension queued it),
with a primary-colour,
normal-weight `Q` for a queued message or `S` for a steer one cell to its left. Alt+Enter (`ESC CR` in Ghostty, a modified Enter with the kitty protocol) while busy cancels the turn and sends the draft first (`composer.interrupt_send`); the busy placeholder lists `Enter steer · Tab queue · Alt+Enter interrupt`. A held queue says `held`
after the message. Hovering or selecting a pending row right-aligns labeled actions: `Edit`, then on a
**queued** row `↑ ↓` (ASCII `^ v`) and `Promote to steer`, then `×`. Edit puts the text in the
composer while the input stays in the stack with its id, mode and attachments; Enter saves it with a PATCH
(never a new send) and Esc cancels. If Core dispatched the input meanwhile (the PATCH answers 404/409, or it
leaves the list), a toast says it was already sent and the edited text stays in the composer as an unsent
draft; nothing is resent. Up and down move a row within the queued group only (disabled on the first and last
queued row), and remove asks before deleting it. The keyboard path is unchanged: Enter edits, Backspace
removes, `s` promotes a queued row, Shift+↑/↓ moves. With text in the composer the footer's right side offers
labeled `[Send]` (idle) or `[Interrupt] [Queue] [Steer]` (busy); a click runs `session.send`,
`composer.interrupt_send`, `composer.queue` or `composer.steer`, whose keys come from the manifest. The draft,
caret and focus survive streaming, status updates and reconnects, and cancelling the inline model/agent/effort
list keeps focus in the composer. Up from an empty composer selects the last pending row;
on a held queue, `n` or the shared **Send next** control releases the next input.
The centre is a tree of groups of tabs (plan 45, [docs/layout.md](https://github.com/nottherealsanta/nexus/blob/main/docs/layout.md); `groups.rs` is the pure
tree, `app/tabs.rs` the glue and `render/groups_ui.rs` the strips). Middle-click closes the pointed tab with the usual
confirmations. Each group has a one-row strip of tabs
(`×`, `+` for a new session, `⋯` for the group menu; `alt+x`, `alt+[`, `alt+]` act on the focused group) in
one cell width for every tab, so a long title ellipsises, and a gap-free strip scrolls around the active tab with a
`…`. **New session** opens its tab at once and keeps it until closed or sent from, with its text and picks kept and saved with the layout; its **×** closes it without discarding the draft. A group that is not focused still shows its session's own timeline, read-only (its view is pinned and watched
while drawn); only the focused group has the composer. Session tabs show their status mark, files a `●` when they hold unsaved text, terminals a status dot and diffs
`±`. A parent remains working in the sidebar, tab and composer activity bar while any subagent runs, even after its own turn ends.
The close cell of every tab is reserved: `×` appears on pointer hover (`ctrl+w` / `alt+x` close the active tab) without changing the tab's width. A group's active tab is bold, underlined primary text on the page surface; the others
are muted on the band. Below the strip the session page keeps exactly one heading row: a root session leaves it blank (the full title is already its tab), while a viewed subagent shows its title on the left and right-aligned `agent · model · provider · effort` metadata, shifted right by a full-height four-cell muted-grey back strip at the far left of the centre. The strip runs from the heading through the composer, centres its `←` both vertically and horizontally, and the whole strip is clickable; it and Left outside the composer, text fields, the editor and overlays return straight to the root. Esc still returns to the immediate parent, and a root session has no strip. There is no second subagent-tab row; child cards remain the navigation path to a subagent. The viewed tab is bold on the page surface, the others muted on the band. `alt+d`
(or Settings → Timeline detail) cycles the timeline between low (one line per
activity group), medium (each tool on a collapsed line, the default) and high
(every tool expanded, long output capped). Drag the left sidebar's edge to resize it.
Turn footer token counts use `K` for thousands and `M` for millions.
The starting context is a list of `◆` sections (DESIGN_PLAN D10, `paint::context_rows`, one
renderer for the timeline and the new-session view): System prompt, AGENTS.md, Tools, Skills,
MCP and Child agents or Workspace tools when present. Tools, Skills, MCP and other
inventories show their names inline in up to four columns (fewer when the width
does not fit them), each with its on/off marker and its switch; an inventory longer than 25
rows shows only its heading, count and `(N off)`, and every row is in the list modal. Hovering
a heading (System prompt, AGENTS.md, Tools, Skills, MCP) lifts it and shows a right chevron `›`;
a click opens its document for the first two and its list modal for the rest. In a draft,
click anywhere on a cell (marker or name) to switch it, or focus the timeline and use ↑/↓ then
Enter/Space; the regular-weight `Worktree` row above `total`, aligned with the section headings (Git checkouts only; the switch index after the last inventory row is the last
cursor stop) asks the agent to start in a new worktree (its `›` opens the notice; when on, the row shows the notice's estimated tokens). From the first send the header is fixed
(plan 48): no `PANEL` background, no inline switches, its cells are inert, and header dialogs are read-only.
Use `/tools`, `/skills` or `/mcp` to switch the started session. Tests: `behaviour.rs` `draft_worktree_*`,
`the_header_is_fixed_from_the_first_send`, `started_header_is_fixed_and_slash_skills_switches_the_session`,
`draft_header_cells_switch_anywhere_and_headings_hover_and_open_their_list`, `timeline.rs`
`started_header_headings_hover_but_their_cells_are_inert`, `paint.rs`
`an_inventory_over_the_inline_limit_shows_only_its_heading_and_count`.
The heading opens the Skills list at any count. Tools, Skills and MCP use one large master-detail modal (90% of the width capped at 160 columns, 85% of the height): the title reads `Tools [21] · ~5.2K`, a compact left column lists the on/off marker and name (30% of the body, at least 20 columns), and the right pane shows the selected entry's name, facts (scope, state, tool count, estimated schema tokens), full description and details: a tool's parameters schema as pretty JSON, a skill's complete `SKILL.md`, an MCP server's facts and tool names. ↑/↓ move the selection and the pane follows, PgUp/PgDn or the wheel over the pane scroll it, a click selects a row, and clicking the marker or Space switches it (draft and `/tools`, `/skills`, `/mcp`; a header dialog of a started session is read-only). The footer reads `↑↓ select · space toggle · esc close` with `N entries` on the right. Below 70 columns it falls back to one column: Enter shows the selected entry's details full-width and Esc goes back before closing. Kernels and shells keep the shared fold-out list modal. For a skill the details are

The `/resources` command ("Kernels, shells and browser tabs") also lists **Browser tabs** the agent opened in the viewed session tree (`GET /api/browser/tabs`, filtered like kernels and shells; the `browser.tabs` event reloads the list). The location strip shows `N tabs` after the shell count (absent at zero) and a click opens the modal filtered to them. Each entry shows its title and URL; Enter or a click expands the URL, session and browser plus a screenshot preview (`GET /api/browser/tabs/{id}/screenshot`, half-block cells, or the terminal's image protocol), refreshed about every 2 s only while it is expanded and the modal is open. `x` closes the selected tab and `f` brings it to the front; Core refuses the front call while its own browser is hidden and its message ("turn on Show browser window") is shown as is.

The location strip also shows `N subagent(s)`, the count of every child session of the viewed session (running and done; absent at zero), after the tab count. A click, or `/subagents` (`session.subagents`), opens a list of the children with title, status and agent; Enter or a click opens that child. Rune shows the same chip and list.

Settings > Browser shows **Nexus Chromium** (Not installed / Downloading 45% · 90 of 200 MB / Installed <version> / Broken: <error>) with a Download Nexus Chromium row that asks first (about 200 MB, `POST /api/browser/install`, live progress from the `browser.install` event), the Browser tools status, **Always allow your browser** (`browser.always_allow_user`), a detected-browser picker and custom executable and user-data directory fields, Show browser window (restore the window at launch) and **Clear browser data** (confirms, then `POST /api/browser/clear`; a 409 while a browser call runs is shown). Desktop only: the phone Settings has none of these rows.
the full description, complete `SKILL.md` and names of other files and folders.
Locked session rows are dimmed and say `new session`; in the new-session preview a locked row
names its state or configuration instead, because that view already is the next session. Each header keeps its estimated count
(`~2.1K`, characters ÷ 4) and meta, a compact text row gives the total and the share of the model's
window (`total  ~13,425 · 1.3%`, without `tok` or `of the window`), and there is no bar. The instruction file is part of the system prompt, so the total
counts the prompt and the tool schemas only. Previews clip with `…`. After the first turn the
whole section folds to `▸ Context · 4 items · ~2.9k tokens`. The new-session view shows the same
sections under a header block (`New session in <project>`, agent, model, effort, directory and
branch, then the `Tab`/`ctrl+m`/`ctrl+e`/`ctrl+d` hints); it loads project skills, the global MCP
list and the project's actual MCP-file inventory from Core (`.mcp.json` and `.agents/mcp.json`;
enabled, disabled, failed and invalid entries, including a whole-file `(file)` error row; read
without starting a server). A name defined in both files shows the duplicate notice on the
server's details, naming the winning file, and the section meta says `.mcp.json` wins. The TUI
sends draft switches with session creation. Only servers in Core's draft plan count as model
context; a project row wins over a same-named global row, so a disabled global default never
hides the project's enabled entry. Enabled, valid project entries start automatically with the
new session and are shown on; disabled, failed and invalid rows are shown off and locked with
their state named. There is no per-project approval step (Core removed the approve/revoke
endpoints, fingerprints and `pending_approval` state): the file is trusted configuration, and
`"enabled": false` is the opt-out. Click a row (or the marker of a blocked row) for its details:
the file, state, error and warnings, the command name and argument count or sanitized URL,
working directory, environment and header names, tool filters and timeouts, and the exact action
to take. The TUI never starts a project server. Its prompt preview is built
from the first line of the agent's prompt body, the project's `AGENTS.md` when the TUI can read
it, and the selected agent's tool list or the default tools. Counts read `~N` with "estimated"
on hover. Finished-turn footers show model, tool count, input, output and reasoning
tokens, cached input percentage, elapsed time and recorded finish time. Click the
footer or select it in the timeline and press Enter for an anchored Turn details popover
(right-aligned with the footer, above or below as space allows) listing effort, reasoning,
cached input and speed; it closes on Esc, an outside click, or when the pointer leaves both
the footer and the popover, and `c` copies its text. Hovering or focusing the footer shows
`copy` (the last assistant message, raw Markdown) and `copy all` (the complete turn), on a row of their own above the
stats when the width leaves no room beside them; their shared format is in
[Timeline copying](https://github.com/nottherealsanta/nexus/blob/main/docs/timeline-copy.md). Running turns have no footer. Missing usage is
marked unknown, and finish time is omitted when it was not recorded; elapsed
time based on the last available message is prefixed `~`.

**Keyboard flow from an empty composer (PLAN 15.4).** Only when the composer is empty (with text, Left moves the
cursor as always): Left opens the session sidebar and focuses it; Left again focuses the **project rail** (the Projects
sidebar tab is gone): the focused tile gets the gray selected fill and its popup opens beside it with the full project
name and the four session counts, Up/Down move between projects, Enter opens the project and returns to its session
list. Esc or Right steps back out: the rail returns to the session list, then the composer takes the keys. The
projects overview is reached only by the palette command `project.overview`. The overview is a modal listing the projects in their saved order; under each a `├`/`└`
tree of only its active root sessions with their state (`running`, `needs input`, `finished`, `idle`), and a
`N archived` toggle (`a` or Enter; collapsed by default) that lists the archived ones. Passive projects are dimmed;
inactive projects are grouped at the end under `Inactive` and restored with `r` (`1`/`2`/`3` set current, passive,
inactive; Enter opens a session or a project's new-session view). NSH draws the same rows (`overviewRows` in
`nexus-nsh/src/project-rail.ts`). Tests: `tests/keyboard_flow.rs`.

`/learn <source>` asks whether to install into this project or every project, previews the
source, then either installs an unambiguous set of new skills or opens a checklist. The checklist
uses ↑/↓, Space, `a` (all), `n` (none), `i` (invert), Enter (install) and Esc (cancel); ticking
an installed skill replaces it. Successful installs load immediately in the session `/learn` ran from, which gets one
`context · Nexus notice: skills added` row; other sessions see them in their next session's index. Settings →
MCP is a page (like Providers): *Add a remote server* (an address; Core names it), *Add to this project*, then
the servers with their state; Enter opens one in a modal with Sign in (the link opens in the browser; Core waits for the
redirect), Add a header (`Name: value`, masked), Switch off/on, Restart and Remove (confirmed). Below them, the
full-definitions switch and the 1–1000 name-listing limit. Code: `src/app/mcp.rs`, `draw_mcp_detail` in `render.rs`;
tests `shell.rs` `the_mcp_page_…`. NSH: `src/ui/mcp-settings.tsx`.

Settings keys: two panes, the section list and the section's settings. Enter or Right on a section enters its
settings; Left, Esc or Tab returns (Esc on the sections closes). Moving never changes a value. Enter or Space on a row
flips a switch, or edits an enum, number or the tools grid in place (←/→ choose, Enter sets, Esc cancels); the footer
shows the keys of the current mode. In an enum, the saved option stays filled while the draft is underlined.
Tests: `behaviour.rs` `an_enum_edits_in_place_…`, `shell.rs` `settings_segments_…`.

Every overlay (palette and pickers, Settings, confirms, help, notifications) is one
square modal recipe (`render.rs` `modal`, DESIGN_PLAN D13): the scrim over the whole frame, then
a borderless `surface.raised` block, 2 cells of padding left and right and 1 row top and
bottom, within 2 cells of the frame edge and at most 70% of its height. NSH draws the same
square recipe and the same two-pane Settings, with no rounded corners. The title is the
first row inside, key hints (including Esc) the last row, the selected row is on
the gray selected fill (`interactive.row_selected`, no left bar). Confirms default to `[ Cancel ]`; `[ Delete ]`
is in `status.error`. The `.` row menu stays an unscrimmed popover beside its row.

Modal widths use three classes: small 60, medium 72 and large 88 cells, clamped to
the frame. All are centred, including the command palette. Model information stays
inside its picker above the footer. Long confirmations retain the existing height
fallback until their bodies can scroll. See `interface/design-language.md` for the
shared rules. The pasted-text detail modal is the exception: 90% of the frame's
width and 85% of its height, with the body in the user message's text style and a
scroll bar in its last column when the text overflows.

Settings is that modal, 120 cells wide and up to 90% of the terminal's height (other modals keep
the 70% cap), with a grouped section rail (a blank line between groups) and the actual selected page
on the right. At narrow widths the rail collapses to a `‹ Section ›` selector row above the pane, long
values stack under their note, descriptions wrap within two cells of the right edge, and the scrolling
pane draws a quiet scroll bar in its last column. The page opens with the section's title and its note;
each row is a block with the label and its value on one line, the row's note always shown beneath in
muted text, and a blank line between rows. The selection covers the whole block, and the footer shows
only extra detail (status, disabled reasons), never the note again. ↑/↓ moves within the focused pane,
Enter or → focuses the settings, Tab swaps panes and Esc steps back to the rail and then closes.
Press `/` to search settings by name,
description or available value. ↑/↓ selects a result; Enter jumps to its row without changing it,
and Esc or **Clear** returns to the prior browse position. Choice and switch rows retain the
same segmented controls as NSH.
`/login` opens Providers. Providers: Enter opens that provider's detail modal;
its connection actions live there, one row per method Core lists (`Sign in with
browser`, `Sign in with a device code`, the provider's CLI or local server). A
sign-in link and code are their own rows, so Enter opens the link (the URL is
underlined) and Enter on the code copies it. Agents: the default agent and effort, a warning while `orchestrate`'s
delegates (scout, quick, build) have no model and so would run on its model (the agent picker's hint says the same),
then one line per subagent; Enter opens its pane with its Models (and their odds) and Fallbacks,
where Enter on `+ add …` picks a model, `d` removes one, `K`/`J` move a
fallback, Enter on a model opens its effort picker, and Right cycles its effort. The picker offers catalog-listed
levels and the effective agent or model default; a model without listed levels has no control unless an override can be cleared.
After the subagents, `Built-in agents` lists every agent Core ships, primary-only ones such as `orchestrate` included:
each row shows `built-in` with `Customize`, or `customized` with the copy's `~`-shortened path (or
`customized · built-in updated since your copy`) and `Reset to built-in`. Enter calls Core's customize or reset
endpoint, shows `Copied to <path>` or `Moved your copy to <backup>`, and reloads the catalog. Tools shows one permission choice and one tool grid; Right chooses a tool
and Enter toggles it.
Session outcomes appear in a non-dismissible strip immediately above the composer, not in the timeline or
footer. The latest error/interruption, retry or recovery wins, with a count of additional diagnostics. The strip
restores on revisit, clears on busy and offers `/continue` when applicable plus Inspect for the full HTTP/body/history.
Context notices and `via Manager` decisions remain in the timeline; operational metadata stays in the inspector.

`/btw <question>` opens a live read-only side-question modal, even while the parent is busy. It shares the parent's
settled cached prefix but never changes its context. Compact tool rows and a `N/10` budget accompany streamed
Markdown replies. `i` expands the inherited request prefix; `c` expands the full ordered side-run context, including
the marker, tool arguments/results and notices. Esc/close cancels a running side question, not the parent.
Checkpoints recover missed stream events after reconnect. Past-answer navigation is not yet offered.
`/continuation` is removed; `/continue` and `/origin` stay.

The timeline is complete for one session: turn headers and footers, folding,
collapsed reasoning, old-Nexus CommonMark text (supported Mermaid diagrams draw
as shared text rows or the shared PNG, with a clickable label to copy their
source; unsupported diagrams show the source), tool-specific expansion (diffs, output
caps, raw arguments/results), child cards, context notices, Manager decisions, and the
frozen starting-context section. Selecting a session loads its stored history
in the background while the event stream stays open, with one request
(`GET /api/session/{id}/open`): the session row, the starting-context snapshot, the
newest 200 messages and exactly the turn summaries covering them. The event
log is not read. A select never resyncs (no global snapshot, no stream reopen).

**Session views are cached.** The views of the last 8 sessions left behind stay
in `Model::cached` and keep taking their sessions' events, so switching back (a
tab, a child and its parent) shows the timeline at once; the history fetched on
select merges into it (held messages and older pages stay; a turn summary that
closed live wins over a fetch that read it running; turns older than the
fetched pages are not counted in the ledger twice). A resync keeps cached views
of sessions that still exist and drops their live scratch, as it does for the
selected view. Git and worktree reads run beside the stream, at launch too, so
they never hold up the next switch. Context reads (`GET …/context`, rebuilt by
Core on each `message.added`, `turn.summary` and `session.updated`) run beside it
one at a time, and requests made meanwhile coalesce into one more read per
session. `--bench WxH` also prints `switch_away_ms`,
`switch_back_first_frame_ms` and `switch_back_history_ms`.

**Turn details come from turn summaries** (`GET /api/session/{id}/turn`, Core
API 1.2; TURN_SUMMARY_PLAN.md). Open brings the summaries covering the loaded messages (`/open`), older
message pages bring theirs (`message?before=&turns=1`), and a reconnect catches up with `/turn?after=`.
They live in `SelectedView::turns`:

| Shown | From |
| --- | --- |
| Turn footer and details: models, effort, tokens, cache %, speed, duration, finish time | the turn's requests (`model`, `effort`, `usage`, `output_tps`), `finished` |
| Tool timing and failure | `tools[]` |
| Retry stack and the turn's error row | `requests[].attempts`, `error` |
| Composer context and the sidebar's Used | the newest request with usage (`usage.input`) |
| Header "(next call)" model | the newest request's `model` |
| Sidebar Tokens and Cost | the session ledger (`usage`), which survives pruned turns; a `Since <date>` row when it began after the session |

A stored turn covers the messages with `seq` after its `start_seq`; a prompt's
timeline turn gathers every stored turn that starts inside it (continuations,
notice turns). Usage Core does not know is shown as `usage unknown`, never as
zero. Messages below `floor.seq` (pruned turns, or history from before turn
records) have no summary: the row "the turns above have no recorded details"
says so where they end; so does a session with over 500 turns in the loaded range. A failed open is announced at the top.

Live events still arrive over SSE. The running turn's events are kept as
scratch (`SelectedView::scratch`): deltas are folded into the streaming text,
raw wire traffic is dropped, a `wire_request` keeps only its model, and
`request_speed` feeds the status line below the composer's `· N tok/s`
(rounded, hidden until a request reports a value, cleared on a new request or
turn end). A
`turn.summary` event replaces the turn's summary (and its share of the ledger)
and clears the scratch. After a dropped stream resumes from its cursor, the
supervisor also re-reads `/turn?after=<newest closed turn>` (following
`more_after`). Model, effort and agent
pickers, session export and a directory change are wired.

### Markdown and diffs (DESIGN_PLAN.md D08, D09)

`markdown.rs` draws assistant text, including the live scratch while it
streams: formatting appears as the deltas arrive, and an unclosed fence draws
as a code block until its closing line lands. These streaming frames are not
cached (every delta is a new body); the durable message is. Headings are bold: H1 and H2 in
`text.primary` (H1 with a muted `─` underline as wide as its text), H3 and
below in `text.secondary`. Tables have a bold header and ruled rows and columns. Inline code is `text.primary` on `surface.panel`,
padded by one space, never accent, unless the code span is a URL, or a path Core confirms exists in the workspace: then it keeps the panel background and is styled as a
link (normal body text colour, underlined). Unknown or missing paths stay plain inline code. A fence has no background, framed as in old Nexus: a `╭─ language` header and a `╰─`
footer in `text.muted`, each code line behind a muted `│ ` and drawn in
`status.warning` (ASCII: `+-` and `| `). A focused or hovered fence or table shows `copy` at the right end of its header
(a click copies the source or, for a table, plain tab-separated cells); a table too wide for it beside its top edge keeps
a row above itself for `copy`. Lists use `•` and `◦`; block quotes sit behind a
`│` in `border.strong` with `text.secondary` text; links are normal body text colour and
underlined, followed by `(url)` unless the target is a file path; task items
show `[✓]` (success) or `[ ]`. Mermaid renders pie/Gantt/timeline as shared `nexus-mermaid` text rows, simple flowcharts (`graph`/`flowchart` with `TD`/`TB`/`LR` or omitted direction, plain nodes, and directed arrows, without subgraphs/styles/directives, fitting the available width) as Unicode box-drawing art via `mermaid.rs`, other diagrams as the shared `nexus-mermaid` PNG (with monochrome emoji in labels), and the source as the fallback. Without a terminal image protocol (or in monochrome), diagrams the box-art renderer supports are drawn as Unicode art instead of the PNG, and the rest show their source under a `◇ mermaid · copy source` label: never the half-block raster. The TUI still uses half blocks for images clipped by the viewport or when a terminal image protocol is unavailable. The box-art renderer also handles monochrome mode. In assistant timeline Markdown, a plain click on a link opens an HTTP(S)
target in the browser chosen by `links.open_in` (default the Nexus browser), and a Ctrl-click opens it in the other browser (Nexus ↔ system). A plain click on a workspace file
target opens it in the TUI file view at its `:line` or `:line:col` line; a Ctrl-click opens it in the system default app through Core, falling back to the file view when Core refuses. A missing file says "File not found". Inline-code paths become links only when Core reports that the path exists (checked in batches through `/api/project/{id}/files/exists` and cached); exact `http(s)://` URLs are always links. Both use the same behavior; links in other Markdown surfaces and table cells are not clickable.

An expanded Code tool shows its cell source and marks its output hidden; raw view reveals the result.

`diff.rs` is the one diff renderer, for edit, write and patch tool details and
for the Git diff view. It parses `git diff` text, `apply_patch` text, an
old/new pair (no line numbers: the position is unknown) or new file content
(numbered from 1). A column of 110 cells or more gets the split view: old
number and text, a `│` rule in `border.strong`, new number and text; removed
lines tint the left with `diff.del_bg`, added lines tint the right with
`diff.add_bg`, and the empty side of an add or delete is hatched with `╱` in
`border.default` (`/` in ASCII). Below 110 cells the unified view shows the new
line numbers, then `+` or `-`, then the text on the tint. Tinted text is
primary, context text is muted, long lines wrap inside their column (wide CJK
characters included), hunks are separated by a muted `⋯ @@ … @@` row, and a
diff with several files gets a `path  +a −r` header per file.

The Files tab (DESIGN_PLAN D16) is a lazy tree under a root header: the checkout's name in
capitals (bold) and `⌥ branch` muted at the right. With several checkouts the header shows `▾`
and a click or `files.root_toggle` switches between the project and the open session's
worktree. Folders expand one level at a time, each level has a `│` guide in `border.default`,
folders are bold, ignored entries are muted and can be hidden, and Git status letters are
right-aligned and coloured (`M` warning, `A` and `?` success, `D` error). Enter opens the
editable, syntax-highlighted source as a tab of the focused group (the group's body; no modal, no dimmed page). The first
row has the path (basename bold), and `editing`, `● modified` or `changed on disk · reload`. Esc ends a search but does
not close the file; close the tab with its `×`, `alt+x` or Ctrl+X W (Save, Discard or Cancel when it holds unsaved text).
One buffer serves every tab of a file, and unsaved text survives switching to another tab.
The vendored editor supplies line numbers (the cursor's line bright), quiet `▾`/`▸` fold marks and soft wrapping at the
tab's width (words stay whole where they fit; only a line's first row is numbered; Up and Down move by displayed row, Home
and End by line); the wheel scrolls the text without moving the cursor, and a click or drag places it or selects.
End reaches the insertion point after the final character. Markdown files (`.md`, `.markdown`)
open as rendered prose (Mermaid fences drawn as in the timeline), every time; `ctrl+shift+p` switches to the wrapped source and back,
Find and a jump to a line show the source first.
Image files (`.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`, `.bmp`, `.ico`) open in an image viewer instead: Core's raw file bytes are
decoded and drawn centered and fit to the tab, never upscaled past their natural size, with a line naming the file, its pixel
size (`W×H`) and byte size; the graphics protocol is used where the terminal has one and half blocks otherwise.
When a session needs approval or an answer, its header shows `⚠ N waiting`.
The selected file can be copied as an absolute path, inserted as `@path`, or opened in
`$VISUAL`/`$EDITOR` with the terminal suspended. Core serves whole files up to 1 MiB as text. A binary file, a non-UTF-8 file,
a video or a file over 1 MiB (415 `not_text`) keeps its tab and shows an info card centered in it instead: filename, type
(the mime or `unknown`), size, `Binary file` or `File too large for the editor (max 1 MiB)`, and `o Open in default app` to
hand it to the OS default application on Core's machine.

The left Git tab (plan 40) shows the active worktree only (the open session's, else the main checkout): a
`folder · branch` line, then `N files changed · +A −D` and `S staged · U unstaged · T untracked`, then the changes
in two collapsible sections, `Staged Changes` then `Changes` (unstaged modified, deleted and renamed files and
untracked ones), each header with its count. Inside a section the files form a nested folder tree: a folder that holds
only one folder is one row (`src/components/ui`), folders come before files and each level is alphabetical. Folders
start open; Enter or a click toggles a section or folder, and on a file opens its diff tab (untracked files too, from
Core's new-file patch). A file row shows its name indented under its folder, its `+A −D` counts when not zero, and a
right-aligned status letter (`M` warning, `A` and `U` success, `R` info, `D` error with the name dimmed). File rows
keep stage/unstage/discard. With nothing changed it reads `No changes`. There is no branch list (switch from the
worktree picker). Line counts come from Core's per-change `added`/`removed`.

**Editor (K10).** The cursor starts at the top; `ctrl+s` saves and `ctrl+z`/`ctrl+y` undo and
redo. Drag selects text, `ctrl+a` selects the whole file and `ctrl+c` copies the selection
through OSC 52; the bottom row hints at both keys while Find is closed. `ctrl+f` opens
Find/Replace: Enter/Shift+Enter cycle matches, Tab switches between the
query and replacement, `alt+c` toggles case sensitivity, `ctrl+r` replaces one match and
`ctrl+shift+r` replaces all. Matches are highlighted. Esc ends Find first, then closes
the file, asking before discarding unsaved changes; Back and outside clicks use the same guard.
Save is `PUT …/file` with the revision the file was read at; a stale write keeps the text.
`editor.reload` (palette) re-reads, asking first when dirty; `files.changed` reloads a clean
editor and warns a dirty one. Opening another session or a Git diff is refused while the text
is unsaved. See [development.md](https://github.com/nottherealsanta/nexus/blob/main/docs/development.md#vendored-crates) for the editor crate.

The read-only file source (no editor buffer attached) selects file text, never the line numbers
or gutter: drag with the left button, or `ctrl+a` for the whole file, and `ctrl+c` copies the
exact source through OSC 52. Esc or a click clears the selection. The bottom row hints at the
keys. NSH keeps browser-native text selection, so this is TUI-only.

**K5-K11 client parts.** The session switcher (`ctrl+k`) leads each session with the same status
glyph as its tab (running spinner, attention/error dot or idle dot), then the title and age, and also
lists sessions whose user messages match (Core's `/api/search`) after the title matches, with
the snippet in the hint column. `/search` opens the same switcher with the search field focused and
empty, or prefilled by `/search <text>`; typing filters immediately. A
session opens with its newest 200 messages; Enter on `older messages are not loaded` (or the
palette's Load older turns) reads the page before the oldest, with the turns covering it. A running session loads every older page on its own, and pages already read stay cached across snapshot resyncs. An `automation` approval shows the action and name as its summary line, the schedule, agent and notify frontmatter as short rows, and the prompt body as plain text; other actions show just the action and name. An approval that carries a Core `title` (the Chrome call's `Use your Chrome`) uses it as the card heading instead of `Allow <tool>?`, and its `reason` is the summary line above the arguments (left out of the parameter table). The approval card offers `y` allow
once, `a` allow for the session, `n` deny, `d` deny with the composer's text as the note. A newly shown approval
gets keyboard focus (unless a dialog or editor is open), as does an already-waiting card when its session opens;
arrows and Enter choose a row. The composer draft is retained.
A card with `grantable: false` offers no allow-for-session row, and its key is refused.
Choosing a model or agent for an existing session first asks `…/switch-cost` and confirms when
the cache would be lost. `/usage` or Ctrl+U shows provider usage (`GET /api/usage`): every connected provider, with plan
windows where it reports them, in a table of ten-cell used gauge, percent left, reserve, runs out (time until the window is used up if usage continues
at the same rate, `—` when it would outlast the window) and expiry. Reserve is
available for windows of at least seven days with a future reset. Granted early resets show as `2 resets · expires in 3d`
(singular `1 reset`) and link to the provider's usage page. The modal hides Codex limit-reached and xAI
per-product notes, window details, xAI prepaid credits and Copilot chat, completions and AI-credit details.
Core stores the latest snapshot and refreshes it every 10 minutes by default;
Settings → Context changes the interval, and `r` refreshes it on demand. Use ↑/↓ or Page Up/Down to scroll the table; Esc closes the modal without waiting. A tool result's images
are named under its output (`▣ image name · mime · artifact id`); a terminal cannot show them.

Responsive layout (D17, `layout::Breakpoint`): from 160 columns both sidebars are docked at 34
and 36 cells; at 120-159 they are 28 and 30; at 100-119 the left stays docked and the right is
closed until opened (the toggle docks it; a saved preference wins); below 100 both are drawers
of 34 and 36 cells over the page, which `paint::scrim` dims (a click on the scrim closes the
drawer). Under 100 the header keeps the two toggles, the run status and the bell, and the tab
strip gives way to a breadcrumb of the viewed session cut from the left (`… › child`). The old subagent-tab row is gone: a viewed child keeps the root tab at the top and uses the heading rail and its timeline child cards for navigation.

States (D18): launch shows the splash (`nexus-tui/src/splash.rs`): the `_/` logo in
`text.primary` (white in the dark theme). There is no progress bar, percentage or step name: the
ambient dots, intro particles and a light sweep across the logo run on the clock, so the launch
moves from the first frame (painted before the terminal capability probes); after 5 s of waiting one
quiet `Starting Nexus Core…` line shows. The milestones (`daemon` … `ready`) are tracked only to
know when `ready` is reached.
When the launch had to start Core, the logo flashes once the stream is live and a `▓▒░` curtain
wipes into the first frame; with animations off the logo is static and the frame follows with a
cut. A Core that is already running answers within a frame, so the shell shows at once with no
flash. A failed start
dismisses the splash so the error is readable. After launch, the connecting screen and the
empty workspace show the same logo (`paint::LOGO`, five rows of `_/` strokes, accent, bold in
mono, centred as one block) over the title. An empty workspace reads `No projects yet` with
`alt+3 add a project · ctrl+p commands`
(the manifest has no key for adding a project yet, so the hint names the rail's `+`). A lost
stream or an unreachable Core shows `✕ offline` in the header, the banner `Disconnected from
Core · retrying in 4s` with retry, and the composer placeholder `Reconnecting to Core… your
draft is kept`; with nothing loaded the page says `Not connected to Core`. The banner's `r`
key of the mock-up is not bound (a bare letter would clash with typing), so it shows `retry`
only.

Alerts: a session that waits for approval or an answer is announced with a
terminal notification (OSC 9, or OSC 777 in foot, kitty, Ghostty and WezTerm),
only for root sessions while they are out of view; subagent events do not send
terminal notifications. Settings › Notifications › Terminal notifications
sets off, waiting only (the default) or waiting, done and errors (a finished
turn or a failed session too). Terminal focus is not tracked, so a session in
view never notifies. Settings › Notifications › Notification sounds (on by
default) plays a rising cue when a root session and all its subagents have finished, and
a higher cue when one needs input; `NEXUS_COMPLETION_SOUNDS=off` silences both.

The composer context meter shows the share of the known window (`23%`), or the token count when the
window is unknown (`80 tok`), with `~` marking estimates; it reads Core's context budget.
Click it for occupancy, remaining tokens, price tiers when known, cached-input
percentage, and session token usage and cost. There is no hover readout. Click the **More** button or press Enter
to open **Context** in the right sidebar for the estimated breakdown (conversation, tool calls and results,
and tool definitions are separate), session counts and usage.
The sidebar labels estimates once per section, without `~` on the figures.
When the sidebar has focus, Left/Right switch between **Context** and
**Subagents**, which shows last measured context, retained tool-call count, and estimated cost per child.
Use Up/Down to scroll Context or select a subagent, and Enter to open the selected session.
The composer’s subagent count and `/subagents` open that tab directly.

Timeline rhythm (DESIGN_PLAN.md D04-D07): the user message is a band across the
whole page width on the raised surface (rail `▌` at its edge, muted or the focus
colour, the fold marker inside, `#n · time` at the right, `copy` on hover or
focus; only its left edge folds it, and a click on the text just selects). A message Core recorded with an origin
says `via Manager`, `via Browser` or `via <Origin>` in its meta, before `#n`. When its text has scrolled off the top,
`sticky.rs` pins a copy under
the header (three rows at most, a `░` shade row with `↑ N lines of this turn
above`); the next band pushes it up and a click scrolls back. The timeline keeps one
scroll per session and adopts it after a sync-driven selection, so a root's pinned
band never appears over a child. Sending the first prompt of a new session anchors that message one row below the
top of the viewport, with the blank gap above its band and the context header only a scroll away. A trailing spacer
(as tall as the space between the anchored row and the end of the viewport) keeps "follow the bottom" equal to that
anchor while the reply is shorter than the viewport; as the reply grows the spacer shrinks to nothing and the normal
tail follows. The jump from the old top to the anchor eases in over three 125 ms ticks (instant with reduced motion).
It applies only to a session whose first prompt was sent from this view, never to a session opened later.
The timeline's scroll bar is a thin `interactive.scrollbar` line with a heavier thumb in the
right gutter, drawn only while the mouse is over that column or while dragging; Settings →
Appearance → Scroll bar turns it off. It never takes content space or shifts the layout.
The latest control appears only when timeline content extends below the viewport; scrolling back to the end resumes following.

**Message rail.** Once a session has two user-side inputs (typed messages, steers, `via Manager`
messages and delivered queued messages), a centred column of dots one cell left of the scroll bar
gives one dot per turn, evenly spaced down the timeline's right gutter. The turn in view is the
largest, strongest dot (`●`); neighbours step down (`•`), the rest are muted (`·`), and a long
column windows around the current turn with dimmed ends. Hovering a dot highlights it and shows the
message excerpt only, never a number; clicking a dot jumps to its turn. Keyboard users can also
reach an exact turn with **Go to turn** (`turn.go_to`, from the command palette), which leaves the
live tail too. A jump from the rail leaves the live tail; **Jump to latest** resumes following. The
rail takes no content space and is not drawn in a peer timeline. `[` / `]` in the TUI (and
`cmd+[` / `cmd+]` in NSH), with `alt+up` / `alt+down` as the alias in both, select the previous or next
message and scroll only as far as needed. Settings → Appearance → Message rail (default on) turns it off.
Desktop and web only: a phone never draws the rail or binds its keys, and its Settings omits the row.

The turn footer is
the right-aligned `▪ Agent · models · effort · tools · duration · tokens · cost`
row with no end status or continue hint: a failed turn puts its first error line
(`✕`) above, and the usage units (`i`, `o`, `r`, `c`) are fainter than their
counts. Durations read `0.4s`, `4.2s`, `1m 05s`, `1h 02m`. Activity groups fold to
`3 thoughts, 50 commands, 8 tools, 9 reads` with `+N −M`; failed members stay visible with their
own `failed` mark while the group is collapsed; a live group is
`Working` (shimmer) over its newest five members and `… N earlier`. The status line
below the composer reads `Working · 25s · 610 tok/s` while the running request reports speed
(the `tok/s` suffix is muted, cleared on a new request or turn end). The anchored Turn details
popover (opened from the footer by Enter or click) lists Effort, Reasoning, Cached input and
Speed, with `Speed: 83 tok/s` weighted across requests that report both output tokens and
`output_tps`; it shows `c copy` and `esc close` and does not dim or block the rest of the UI. Group markers are `⏷` open and `⏵` closed (ASCII `v` and `>`); the marker
flashes the accent for six frames when it finishes (not with reduced motion).
A parent's `fork` call (PLAN.md section 10, F6) is a minor task run like a tool
call, so it is a tool member, not a child card: `Fork ‹title›` in its activity
group, counted as `N forks`; open, it shows the task (as a command's rows) and
then the report the parent received, and an `╰ open fork ↗` row (its own
`Child` block, so Enter or a click opens the fork's session) once the fork's
session is known. As in NSH.
A fork (whose session JSON carries `fork: {parent_id, inherited}`) is labelled
`Fork` in the heading metadata. Its timeline folds the first `inherited`
messages, copied from the parent, into one group row at the top,
`▸ Forked from ‹parent title› · N messages` (the parent id when the parent is
unknown), folded by default and toggled like a group (Enter/Space, a click,
Left/Right). Open, the copied messages render as usual, three cells in under
the chevron; the `[Nexus fork]` task message after them is a normal user band.
An external worker child (session JSON `worker`, [docs/external-workers.md](https://github.com/nottherealsanta/nexus/blob/main/docs/external-workers.md)) is labelled
with its agent name on the parent's child card, with `PTY · Claude Code`, `ACP · Antigravity` or `CLI · Antigravity` for a legacy history in the metadata below and in its heading. Its timeline
opens with the worker card instead of the starting context: `context incomplete`, then `Needs attention`, then
`Denied through Nexus` for an ACP denial or `Denied by the CLI` for Claude/legacy, `Run`, `Settings` and `Not applied`
rows as the worker reports them (shared `interface/scenarios/zmx-*.json`). The `Needs attention` detail wraps
under its title, so a long error is never clipped to one line. Claude Code's
own subagents show read-only inside the calling tool's card. As in NSH.
Claude Code PTY workers are retired; their existing histories remain readable, but cannot be continued.
New Antigravity children use Auto by default and decline any remaining permission requests without a card. Use the
Ask permission policy for a new child to review requests.
Group headers, thoughts, tools, child cards and notices share one left icon column and label edge;
expanded members have no tree prefix. Every icon occupies one cell, like the group fold.
Members lead with a verb glyph (`→ ← $ * λ ? ↳ ↗`, ASCII `> < $ * L ? ^ ^`,
from `paint::verb_glyph` and `[glyphs.verb]` in `theme.toml`) that the status
glyph replaces while running, failed, denied or waiting. Opening a member shows
indented output (`│ ╰` in `border.strong`): the command's first two rows, the last
eight output rows behind `↑ N earlier lines · enter show all` (a diff or the raw
view keeps a head and a tail), and a `raw` toggle on the head row. `o`, or Enter
on the open tool, shows all; `r` raw and `i` inspector work on a focused tool.
Reasoning reads `◇ Thought · preview` (its own icon where a group would show a
fold, including inside an expanded group; ASCII `o Thought`;
no duration, see Interface notes) and strips raw Markdown emphasis from the
one-line preview. It stays open with its last ten wrapped lines while it streams,
with a count of earlier lines hidden. Once finished, opening it shows the full
text. Named subagents launch in the background by default in new sessions.
Their cards update as the child's details arrive and keep spinning after the
launch acknowledgement while the child works. A child continued with
`message_session` gets a card per run; only the current or most recently
finished run's card shows a duration, and a zero-length run shows none.
A finished background subagent is one row, `⣿ Agent · title`
with `failed` or `interrupted` in the error colour; Enter opens a modal with the
agent, title, model, duration and the exact notice text the model received, and
`enter open session` opens the child. Other context notices keep
`context · … · show details`. The header status reads
`◆ waiting for you` or `✕ offline`; it has no busy state.

Right-click (or `m`) on a session sidebar row opens
its action menu; the Projects view (`alt+3`) ends with `+ Add project` (an inline path
field; the added project opens on its new-session screen) and removal asks first. Settings shows provider connections and
per-subagent model lists in the right pane. Every row it shows can change.

Still Step 12.4: the vendored code editor in the file panel, worktree management
in the UI, `path:line` links and steering/queueing
(blocked on Core, Step 12a). Unavailable commands are listed disabled with their
reason.

## Build, run, test

If the repo launcher is installed (`docs/development.md`, “Shortcuts”), run
`nexus` or `nexus tui` from anywhere. Otherwise:

```sh
cd nexus-tui
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check

cargo run                  # the TUI (starts Core if needed)
cargo run -- --once        # no UI: print connection state + sessions once live, then exit
cargo run -- --dump-frame 80x24,120x36 --open first --out DIR
                           # no TTY: render the real shell against the real Core to text files
# also: --svg (write <name>.svg, real colours), --keys "ctrl+p down enter /mo"
# (press keys first, space separated), --name NAME (file stem)
tools/shots.sh ROOT OUT    # node-free: seeded Cores -> standard shots -> PNG (see https://github.com/nottherealsanta/nexus/blob/main/docs/development.md)
tools/bench.sh ROOT [turns] [runs]
                           # seed a ~30 000-event session in ROOT/home, start its Core and run
                           # the release build's --bench 160x48: history load, first frame,
                           # RSS, frame time while scrolling (numbers in the Nexus Prime plans)
NEXUS10_REDUCED_MOTION=1 cargo run -- --dark --bench 160x48 --replay
                           # no Core: replay a deterministic 200-message / ~900-event stream
                           # through the real batch policy; prints burst and paced frame counts,
                           # timeline build time, cache hits/misses and chrome-only frames.
                           # NEXUS_TUI_REPLAY_MESSAGES and NEXUS_TUI_REPLAY_EVENTS set the fixture;
                           # NEXUS_TUI_REPLAY_TOOLS=1 adds long edit diffs and opens high detail.
```

Display options (flags override the environment): `--dark | --light`, `--mono`
(also `NO_COLOR` or `TERM=dumb`), `--256 | --16` (otherwise `COLORTERM=truecolor`
means truecolor), `--ascii` (also `NEXUS10_ASCII=1` or a non-UTF-8 locale),
`--reduced-motion` (also `NEXUS10_REDUCED_MOTION=1`: spinners stay still and an
idle terminal is never redrawn).

Running marks use four-row braille: a clockwise perimeter snake for ordinary activity,
a back-and-forth snake for Shell, and a separate sequence for session sidebar and tab marks and subagent cards. ASCII mode uses `| / - \`
for all three, and reduced motion uses the static running mark.

**The loop draws only when the model changed.** One sync message wakes the
select; up to 64 queued sync messages then join it within an 8 ms soft budget
(`src/frames.rs`). Ready input, a due tick (125 ms) and image/done/dictation
replies are barriers, so input is always rendered before the next input and
effects run in order between items. `wire_event` and `wire_response` still
advance the reducer's cursor but need no frame; every other event kind is
conservative. A finite burst's last visible state is drawn before the loop waits
again, and an invisible-only burst does not clear a pending draw.
Completion sounds check a session tree only on events that can change its busy
state; wire diagnostics do not trigger this check.

**Rendered bodies are cached per app** (`timeline::LayoutCache`). Markdown
bodies (including fenced-code block offsets), wrapped plain text and unclipped
tool detail rows are keyed by their content, width and a resolved theme
fingerprint; focus, selection and clipping stay outside the cached value.
Entries are FIFO-evicted under a 32 MiB cap, and the replay reports hits,
misses and evictions. The built timeline itself is reused when only chrome
changes (typing, scrolling, idle ticks, toasts); `App::timeline_for` hashes the
model revision, viewed session, width, theme, focus/selection, fold/raw state,
detail and animation phase, and conservative sync-message revisions keep child
cards and waits from going stale. This is what keeps a 200-message draw near
1 ms, a 1,000-message draw near 5 ms and chrome-only frames near 0.4–0.5 ms in
the release build; `--bench ... --replay`
measures it without a Core or PTY (results in
`git show e438b61:TUI_PERFORMANCE_PLAN.md`; remaining work in [../plans/](https://github.com/nottherealsanta/nexus/blob/main/plans/README.md)).

Session rows in the left sidebar (D03) have two lines. Line 1 has a mark slot
(waiting `◆`, error `✕`, running spinner, unread `●`, in that order of
precedence), a space, the title (bold when open, ending in `…` when clipped), which has the whole line. Line 2 is
`⌥ branch` muted, with the time of last activity and the descendant-session count right-aligned
(`now`, `3m · 2 ↳`); the time is always there, so the line is never empty and rows keep one height. The
open session has the gray selected fill on both lines; the focused row has the same fill (no bar).
The title or branch is truncated first. Hovering a session shows an archive box at the upper right and an
actions menu below it; archived sessions show only the menu. The `.`/`m` row menu is a raised popover beside the row (Delete in
red, going to the usual confirmation); the rail's open item has the gray selected fill.
The Git rows are `name  +2 −3 M` (`M` warning, `A` and `U` success, `R` info, `D` error
with the name dimmed); a side that is 0 is left out. Set `NEXUS_PORT` and `NEXUS_PORT_EMPTY` to run the shots
on other ports than 4799/4798.

Preferences: the TUI keeps its own client preferences in `$NEXUS10_HOME/tui.json`
(mode 0600, written atomically through a temporary file and a rename). This is
not Nexus state: Core never reads it and the TUI still reads no other Nexus file.
It holds `ui.left_width`, `ui.left_open`, `ui.right_open` and
`theme.mode`, `theme.monochrome`, `theme.animations` (`false` is reduced
motion). They are loaded at startup and saved when one changes (the sidebar
edge drag is saved when the button is released). A missing or corrupt file is
ignored and replaced by the next save. Flags and the environment override the
file for the run and are not written back: `--dark|--light` over the saved mode,
`--mono|--256|--16` or `NO_COLOR` over monochrome, and `--reduced-motion` or
`NEXUS10_REDUCED_MOTION` over animations. Theme offers System, Light and Dark;
System follows macOS appearance at startup and while running (checked every three
seconds). On other platforms, or if macOS detection fails, it uses `COLORFGBG`
at startup or when selected, falling back to dark. A saved explicit mode wins over it.

Environment:

| Variable | Meaning |
| --- | --- |
| `NEXUS10_HOME` | Nexus home (default `~/.nexus`). The default is refused until `nexus migrate` has marked it (old Nexus or a pre-release `~/.nexus10` is there). |
| `NEXUS_TUI_CORE_CMD` | Command that runs the Core CLI, default `nexus`. Used as `<cmd> daemon start`, for example `uv run --project /path/to/nexus-core nexus`. |
| `NEXUS_TUI_NO_START` | If set, never start Core; report offline instead. |

Dependencies are pinned to exact versions in `Cargo.toml` (`=x.y.z`) and
`Cargo.lock` is checked in. Rust 1.97+: the shared `nexus-mermaid` crate's
`raster` feature is enabled here, and Ondine's compiler requires 1.97.

Try it against a real isolated Core:

```sh
export NEXUS10_HOME=$(mktemp -d) NEXUS_PORT=4799   # any free port
chmod 700 $NEXUS10_HOME          # Core requires a private home
NEXUS_TUI_CORE_CMD="uv run --project /path/to/nexus-core nexus" cargo run
```

## Prompt history search

`Ctrl+R` (`composer.history_search`, the same command and key as NSH) opens the palette in a prompt-history mode: this project's earlier prompts from Core (the list Up/Down recall walks), newest first and each once, filtered as you type. Enter replaces the draft with the chosen prompt and focuses the composer; Esc leaves the draft alone. Reconnect to Core is on its leader key (`Ctrl+X` then `r`), the banner button and the palette; `Ctrl+R` no longer reconnects. Images appear as `[N images]` text, as they do in Up/Down recall. Reload window (`app.reload_window`, slash `/reload`, palette; `Cmd+Shift+R` in NSH, `Ctrl+Shift+R` in the TUI) throws away what the client learned from Core (model, caches, timelines, pending UI state), fetches `/api/info`, the snapshot, the selected and watched history again on a new event stream, and repaints. The selection, open tabs, layout, preferences and unsent drafts survive. `Ctrl+Shift+R` needs a terminal with the kitty keyboard protocol (a legacy terminal sends plain `Ctrl+R`, history search); the palette and `/reload` always work.

## Voice dictation

`/voice`, `ctrl+d`, or the TUI's `ctrl+x v` shortcut starts dictation. The TUI
checks `GET /api/voice` first. If the STT model is absent, a confirmation names
its Hugging Face repository and approximate download size before the client
starts `POST /api/voice/stt/download`; Core's `voice.progress` events update the
download strip above the composer. Missing runtimes and unsupported platforms
show Core's status error instead of opening the microphone. Starting dictation
while a Manager call is active or starting ends that call first, releasing the
Manager's microphone before dictation captures.

Capture uses the default input device through `cpal` on a dedicated thread.
Interleaved channels are downmixed and resampled to mono 16 kHz PCM16 WAV. The
start cue plays before capture opens and the stop cue after it closes. While
recording, a red `■` blinks left of the agent name (`#` in ASCII; steady under
reduced motion) and a muted braille-dot ribbon follows the microphone level behind
the composer, fading after capture stops. The placeholder is hidden while listening,
and the field dims behind draft text. The partial transcript appears at the
cursor where recording began; changed words decode from glyphs left to right over
about 400 ms per word, staggered. The real text remains unchanged. Reduced motion
keeps a static dot ribbon and displays the words immediately; ASCII mode uses plain
dots and immediate text. Previews are requested
only after at least 0.4 seconds of new audio, with
one transcription request in flight. A keypress in the composer stops recording
and keeps the transcript in the editable draft. Typed text still applies; Esc cancels
dictation and discards its transcript. Enter and the **Send** button finish transcription and
submits it; **Stop** finishes it without sending. When dictation finishes normally,
the final transcript replaces the preview at the position where recording
began. Capture is capped at 60 minutes; Core transcribes recordings longer than a minute in windows.

## Wake word

On native macOS, Settings → **Voice and speech** offers **Listen for wake word**
(off by default), the **Nexus** and **Hey Nexus** phrases and `low`/`normal`/`high`
sensitivity. The header always shows a clickable sound-wave icon on native
macOS (`∿`, ASCII fallback `~`): muted when off or listening elsewhere (with a
small dot), `status.info` while this client holds Core's single wake listener
lease, and `status.error` after a listener failure. Hover shows `Listen for wake
word`, `Listening` or `Listening elsewhere`; clicking toggles the setting and
acquires or releases the listener. The listener pauses while
Core reports Nexus speech playback or this client dictates, records or has a
Manager call, and yields the shared microphone owner to those features,
resuming afterwards. A detection reports `{phrase, score, at}` to Core and starts
dictation through the normal path without transcribing the wake phrase. Audio
stays in memory; model load, microphone and Core failures stop listening and
show an error toast while the setting remains on. The Core ML detector and
capture run on dedicated threads; audio only feeds a bounded in-memory queue.

## Standalone recorder

The TUI's recorder (plan 54) is separate from dictation and the Manager. A
`◉` record entry sits in the header against the right toggle, right of
the bell and Manager button (the word `Record` in ASCII mode); while capturing
the glyph keeps its state text after it and shows the elapsed time in the error
tone, and another client's capture reads `◉ REC elsewhere`. Opening the modal never opens the microphone: `Start recording`
creates the Core recording first, then opens the default input device with
`cpal` on its own thread. The modal shows the microphone and `Saving to this
computer`, separate Capture, Audio and Transcript rows, a level meter and the
transcript with a provisional tail. Esc or Minimize hides the modal without
stopping; Stop releases the microphone and drains the final audio independently
of transcription. Auto-follow only holds while the reader is at the bottom;
otherwise `Jump to live` appears. `Copy transcript`, `Retry transcription`,
`Recover unsaved audio`, Recent recordings and confirmed deletion are the
available actions.

Capture is mono 16 kHz PCM16 in roughly one-second chunks. Unacknowledged audio
is spooled durably under `<Nexus home>/recorder-spool/<recording-id>/` with the
recovery capability, bounded to 30 seconds; only Core-acknowledged chunks are
shown as saved. The same process-wide microphone owner is shared with dictation
and the Manager's live call, so only one of them can hold the device. If the
stream or lease is lost, capture stops and the recording is `Interrupted`; the
microphone is never restarted automatically, and recovery uploads only the
already-spooled chunks up to the sealed final sample count. Missing audio is
shown as a gap, never filled with silence.

Recordings stay in the configured Core's Nexus home (`recordings/<id>/`); the
TUI offers no Save As or download. They remain until explicitly deleted, and an
abandoned empty recording is kept the same way. Quitting while this client owns
a capture asks `Stop and exit` / `Keep recording`.

Core's current create contract requires a client-generated
`X-Recorder-Recovery` capability and supports resume-by-idempotency-key; the TUI
driver is still being adapted to it, so an end-to-end recording against this
Core is not yet verified. The recorder has deterministic controller, spool,
view-model and UI tests, but no real microphone, real STT model, ten-minute or
hour-long run, recovery drill or latency measurement has been performed.

Settings → **Tools** lists `firecrawl` in the grid of tools (the local Firecrawl; install with `nexus firecrawl init`, no start button, it starts with the first call). It shows as `Firecrawl` in the timeline with its action and URL. It also shows the **Web search service** (the local SearXNG behind
`web_search`: running, stopped, not set up or unavailable, with its address and
runtime) and a **Start web search** row, also in the palette as `search.start`.
Starting calls `POST /api/search/service/start` (Apple `container`, else Docker)
and Core answers before the container is ready, so the TUI polls
`GET /api/search/service` every two seconds while Settings is open, following
`starting` to running or to the last error, which the status row shows.

Settings → **Voice and speech** reads both model statuses from Core and shows
each as Rune does: one compact `repo · state · size` status line (stacked under
the note at narrow widths), with the assistant voice choice shown as a
capitalised name such as `Default`. Downloads require an explicit confirmation
showing the repository and approximate size; it says the files come from Hugging
Face and go into the standard cache. `voice.progress` updates the relevant row
while downloading.
Remove confirms that only that repository will be removed from the Hugging Face
cache. The modal refreshes its status when opened and after each download/remove
action; it never reads the cache directly.

## Module layout

Lower layers know nothing of higher ones.

| Module | Role |
| --- | --- |
| `transport` | HTTP (bearer auth, `Idempotency-Key`, `If-Match`, raw audio bodies, error classification, keyed transport retries) and SSE (incremental parser, `Last-Event-ID`, `EventStream`), `Backoff`. No Nexus types. |
| `api` | Typed responses and the endpoints the TUI needs; `/api/info` and the API-version check (`check_compat`); cursors; SSE `Frame` decoding; `RequestId`, `PendingMutation`, `Outcome` (done vs revision conflict). |
| `reduce` | Pure `Model` (projects, sessions, running turns, waits, streaming text, selected session's messages, turn summaries, spend ledger and the running turn's live events, plus cached views of recently viewed sessions): `apply_snapshot`, `apply_history`, `apply_turns`, `apply_event` (`turn.summary` replaces the scratch), dedup by durable id, generation check. |
| `prefs` | `<home>/tui.json`: the TUI's own client preferences, load, atomic 0600 save, merge of changed fields. |
| `discovery` | `daemon.json` under the Nexus home, `/api/info` verification, `nexus daemon start` bootstrap, daemon log tail. |
| `sync` | The connection supervisor task: handshake, snapshot, SSE, reconnect with backoff, resync, restart detection. Emits `SyncMsg`, takes `Command`. |
| `state` | `ConnectionState`, `Banner`, `AppState` (model + connection + banners; `apply(SyncMsg)`). |
| `manifest`, `theme` | `manifest.toml` (nexus-interface) and `interface/theme.toml` embedded with `include_str!` and parsed into typed structs: commands, keys, Esc chain, navigation, settings; colour tokens per mode and tier (truecolor, 256, ANSI-16, monochrome), glyph tables (Unicode/ASCII). No command list, key, reason, colour or glyph is copied by hand. |
| `completion` | Ranking (`rank_menu`, typo distance), acceptance text and the per-token reply cache for the composer's completion popup, copied from old Nexus. |
| `dictation` | Local `cpal` capture on its own thread, mono conversion, streaming resampling, PCM16 WAV encoding, cue tones, waveform levels and preview pacing. No device handle crosses threads. |
| `audio_capture` | Shared continuous `cpal` capture primitives and the process-wide microphone owner used by dictation, the Manager's live call, the recorder and the preemptable wake listener. |
| `wake` | Offline wake-word listener (native macOS Core ML): Core listener lease/status machine, playback pause, microphone preemption/resume, bounded audio queue, detection reporting and start-dictation signal. |
| `recorder` | The standalone recorder's I/O-free capture controller: one-second chunks with integer sample offsets, bounded spool hand-off, heartbeat/stop/retry commands, explicit loss reporting and lease-loss interruption. |
| `recorder_driver` | Executes the recorder controller's commands over Core's HTTP API, persists recovery material and drives recovery uploads to Core. |
| `recorder_spool` | Durable 30-second client spool under `<Nexus home>/recorder-spool/`, private files, crash reconciliation and recovery planning. |
| `recorder_view` | Pure recorder view-model: header, status rows, actions, focus, Esc outcome and Recent list, shared with NSH through `interface/scenarios/recorder-view.json`. |
| `text`, `keys`, `composer`, `editor` | Display-width helpers, key names, and the multi-line composer. The grapheme editor and visual layout are adapted from old Nexus; composer movement and deletion respect grapheme boundaries. The composer uses the editor
for selection, undo/redo and collapsed large pastes; a send keeps the marker and sends the full text separately, and the message renders the marker as plain accent text that opens the pasted text. |
| `ui`, `layout` | View-state types (focus, overlays, dialogs, alerts, mouse targets). `Regions::compute` is the one geometry function; the renderer registers every clickable rect in a `HitMap` as it draws it and the map is rebuilt each frame. |
| `app` | Focus model, `when`-term evaluation, command availability, the palette, the Esc chain, keyboard/mouse/paste handling. Produces `Effect`s (API call, microphone capture, supervisor command, clipboard, quit, suspend). |
| `actions` | Core actions (prompt, session changes, voice status/download/transcription, and others), each with its own `RequestId` where applicable; failed sends restore their draft. |
| `timeline` | The session timeline: blocks in model order (starting context, turns, user/assistant text, reasoning, tools and their diffs, notices, diagnostics, child cards) with fold state and the list of selectable blocks. Folding is view state only. `LayoutCache` keeps rendered bodies, wrapped text and tool detail rows keyed by content, width and theme, with a bounded FIFO cache shared by every frame in one app. |
| `paint` | Buffer-level drawing helpers: `scrim` (dim a buffer under a modal), `modal_rect` (the modal block's geometry), `meter`. |
| `render` | Ratatui drawing from the model, theme and manifest. Timeline blocks become hit targets as they are drawn. `render_text` renders to a text grid for tests and frame dumps. |
| `term` | Raw mode, alternate screen, mouse, bracketed paste, kitty keyboard flags; restored on error, panic (hook) and Ctrl+Z suspend/resume. |
| `frames` | Batch policy for the interactive loop: tick interval, soft budget, message bound and the dirty/halt result of a batch. |

Tests: unit tests live in the modules; `tests/timeline.rs` covers turn
grouping and footers, folding (including "all but last"), tool diffs and the raw
toggle, history merging, and keyboard/mouse block selection; `tests/frames.rs`
drives the production batch policy with deterministic queues and compares
batched replay with per-event rendering (buffer, hit map, scroll and model);
`tests/sync.rs` runs the supervisor
against a scripted loopback mock Core (live, reconnect, cursor rejection,
overflow, restart, auth failure, API major/minor, offline, selection);
`tests/mutations.rs` covers keyed retry, replay and conflicts. Shared fixtures
are in `fixtures/` (see `fixtures/README.md`): captures from a real daemon and
shapes from the docs.

## Connection contract (as implemented)

- **Discovery.** Read `<home>/daemon.json` (`url`, `pid`, `token`), trust it only
  after `GET /api/info` answers with that token. If absent or stale, run
  `nexus daemon start` once per outage, then rediscover.
- **Running code.** `/api/info` also carries `stale` (`code` differs from
  `code_disk`). A live session shows a "Core is running old code" banner with
  Restart; the supervisor re-reads `/api/info` every 10 s so it appears without a
  reconnect. Restart asks first when a turn is running, then calls
  `POST /api/restart` with `force`; the client reconnects and resyncs by itself.
- **Handshake.** `/api/info` `api_version` (`"1.2"`, `"1"` or `{major, minor}`):
  same major goes; newer Core minor gives a banner; a different major halts in
  `Incompatible` naming which side to update, and no other request is sent until
  `daemon.json` changes. Core reports `{major, minor}`; `Unreported` remains a
  fallback for older daemons.
- **Snapshot, then stream.** `GET /api/snapshot` (with the selected session's
  bounded messages), then `GET /api/event` with `Last-Event-ID: <head_cursor>`.
  The cursor advances only after an event reached the app; reconnect resumes from
  it, dropping events at or below the applied id. A rejected cursor
  (`invalid_cursor`, `cursor_generation`, `cursor_ahead`, `history_unavailable`),
  `bus.overflow` or an undecodable event refetches the snapshot and resumes after
  its watermark. Gaps in ids are never treated as loss.
- **Restart.** Every reconnect rereads `daemon.json` and `/api/info`; a different
  pid or token forces a full snapshot (`ResyncCause::DaemonRestarted`).
- **View reporting.** Each `/api/event` connection carries its own ephemeral
  `stream_id` on `server.connected`. When the selected project, session or panel
  changes, and again after every reconnect, the supervisor sends
  `POST /api/client/view` with that id, a per-process `client_id` and the view:
  project and session ids plus a panel label (`files`, `file` or `diff`; none
  otherwise). It never sends paths, drafts, scroll position or screen contents.
  One report runs at a time in a background task, so event consumption never
  waits for it and a later view always supersedes an earlier one. A transient
  failure is quiet and retried after 1–30 s; a real view change sends at once.
  The stream id is a capability and is never logged, shown or printed by
  `Debug`; `stream_closed` drops the id and `client_mismatch` reopens the stream.
- **States.** `Starting`, `Connecting`, `Live`, `Reconnecting`, `Offline`,
  `AuthFailed` (401; waits for a new token), `Incompatible`. Anything but `Live`
  is read-only: the last model stays visible.
- **Mutations.** One `RequestId` (an `Idempotency-Key`) per user action, reused
  for transport retries only (three attempts, same key; HTTP errors are never
  retried). A stale revision (`If-Match`) is `Outcome::Conflict { current_revision }`,
  not an error: re-read, ask the user, retry with a new key. `PendingMutation::retry_safe`
  checks the server's deduplication lifetime before retrying a lost response.

## The shell

**Starting a turn (plan 37):** `/continue` and sends add a pending working row (`⠋ Waiting for Core · 2s`, then `Waiting for the model · 3s` once `session.status busy` arrives, or `Waiting for network · retrying in 8.0s` from plan 34) in the same frame, and the composer behaves as busy. It is driven by real events and goes away on the first output, a refusal or the turn ending. While Core is not connected the `/continue` call is queued and sent once with its one idempotency key; Esc cancels it before it is sent. A refusal (running turn, unfinished durable turn, external worker, archived, empty) removes the row and the strip reads `× Continue refused · <reason>`; with no answer after 10 s the strip says `! No answer from Core yet` with `Retry` (same key). `NEXUS_TUI_TIMING=<file>` appends one line per turn start (`command=0ms sent=1ms 202=14ms busy=16ms first_delta=1840ms`). Tests: `tests/pending_turn.rs`.

**Sending messages:** A send, steer or queue immediately adds a muted user band with its text, attachment labels and `sending…` to that session's timeline. It is local only and is replaced in session order by Core's user-message or pending-input confirmation. A failed request removes its own band, restores the draft and attachments if the composer is empty, and shows the error; reconnecting or applying a snapshot drops unconfirmed bands. Tests: `tests/optimistic_send.rs`.

Anchors (INTERFACE_PLAN.md): left sidebar toggle at the header's leading edge,
title and breadcrumbs centred, notification count and right toggle trailing;
the toggles stay when a sidebar is closed. Left tabs Sessions, Files
with Settings fixed at the bottom; right sidebar Context, Subagents and Inspector
(Git lives in the left sidebar's Git tab only). Below 100 columns the sidebars become drawers
opened from the same toggles. The waiting card sits directly above the composer
(DESIGN_PLAN D14): a heavy accent rail, `Allow bash?`, `waiting on you · 0:42`, the
parameters (each value wraps to at most three rows, then ends in `…`; for edit,
write and patch, the diff capped at 12 rows; for automation, the action summary,
schedule/agent/notify rows and the prompt body as plain text), and a choice list with key chips
(`y` allow once, `n` deny; Up/Down and Enter also choose; choices
Core does not offer show their reason). Toasts (D15) are top-right under the header, three
at a time with `+N more`; a click, or Enter on the focused toast (`F6` to it), opens
the full text in a modal (`c` copies, Esc closes), and the notifications modal opens the
same text for an entry. The `↓ N new · end` pill sits on the row above the composer card.
The card also answers `ask` questions and takes the keys on arrival. Questions, option labels
and previews wrap fully, and Page Up/Page Down scroll the card. The question sits above the
normal composer, whose placeholder says **Add more details here**. Type or dictate in the composer to
answer or add context; the text is kept separately for each question and the ordinary composer
draft is preserved. The options have
the keys first: Up/Down move, and a single-choice answer follows the highlight, using a bare
`•` for the selected option and no square brackets; Space and Enter
both go on (`space/enter send`, `next` or `review`). A multi-select draws checkboxes and `Select all that apply`: arrows
move, Space ticks and stays, and Enter with nothing ticked ticks the highlight and stays (the next
Enter goes on). Left/Right also move a lone question's options. A number key (1-9, 0 for the tenth)
or a click chooses a single option and goes on at once (on a multi-select it ticks). Typing, or
Down from the last option, moves into the line, where Space types normally; Up from its first
line, or Esc, returns to the
options (the text stays; Esc on the options keeps its normal meaning). A question with no
options starts in the line. **With
exactly one question**, Space or Enter sends a ready answer at once (a multi-select with nothing
ticked ticks the highlight first) and never shows a review page. **Two or more questions** keep
the step-through: Space or Enter locks the answer
and moves to the next question, the last leads to a review page whose rail is `text.primary`
(white in the dark theme), and Enter there sends the reply (Space does nothing on the review). `Alt+Left`/`Alt+Right` move between
the questions and review, while Left/Right page when the options have the keys and move the
caret in the line. A multi-select question uses the violet `interactive.multi` rail and
ticks. The reply is sent once, as a
keyed `POST …/question/{id}` (`Ctrl+Enter` submits from any page). While a question is
pending in the viewed session the composer is the question: no send, steer, queue or
slash command, and the draft already there is kept untouched and returns when the question
is answered. On a terminal shorter than 20 rows the line stays inside the card and the
composer says `Answer the question above`, as before. Questions in other sessions do not
lock it; Esc still follows the manifest chain (while busy it interrupts, which cancels the
question).
Tab and Shift+Tab switch between parallel asks, each of which keeps its own answers.
Settings opens in a centered
modal using old Nexus's panel geometry and a searchable root/drill list. Press
`/` to filter settings; Enter opens a section, and Esc returns to the root
before closing the panel. Existing Core-backed controls retain their own focus
and keyboard handling.

**Onboarding.** While Core's `ui.onboarded` is false the TUI opens a full-window tour (`View::Onboarding`, `onboarding.rs`, `render/onboarding_ui.rs`): welcome, connect a provider, choose models for agents (scout and quick are advised small, fast models), start web search, then lessons on the timeline, subagents, permissions and navigation. ↑↓ choose a row, Enter changes it (a provider opens its connection modal, an agent opens the model picker, the default agent cycles), →/← or Next/Back move, `s` or Skip finishes it. Selecting a model with listed effort levels opens its per-agent effort picker; `e` reopens it. On the search step Core is asked for SearXNG's state and, unless it already runs or cannot start, the TUI starts it in the background and keeps polling while the step is open; the state, address, runtime and last error are shown, Enter on Retry starts it again, and Next never waits for the container. Finish and Skip both write `ui.onboarded`. `/onboarding` or Settings > About replays it. Wording is `[onboarding]` in `manifest.toml` (nexus-interface). Tests: `tests/onboarding.rs` (the shared `interface/scenarios/web-search.json` included).

Keys come from the manifest (`F1` lists them; the palette shows each command's
key). `Shift+Tab` cycles the composer's eligible agents (primary agents, or subagents
in a child) and wraps; an existing session uses the same next-call switch and cache
warning as the agent picker. New-session draft selections of agent, model and effort
update silently, without a toast; changing the draft's model clears its explicit effort
so Core's remembered effort for the newly selected model applies, and picking an effort
afterwards still wins.
Beyond the manifest: `F6`/`Shift+F6` cycle focus, `Ctrl+J` inserts a
newline where `Shift+Enter` is not reported, `Ctrl+C` copies a composer
selection, or clears the draft and keeps the cleared text in Up history; twice
within two seconds quits (`Ctrl+Z` undoes in the composer and suspends
elsewhere, and `Ctrl+Y` redoes).
`/name` in the composer runs the command with that slash name (`/rename New
title`, `/continue`, `/new`, `/settings`...); an unknown `/word` is sent as text.

As-you-type completion: a borderless popup of up to ten rows, exactly as wide as
the composer card and flush with its top edge, sits above it on the raised
surface (the selected row has the gray selected fill, no bar; the last row
holds the key hints and `n of N`). Typing `/word` as the draft's first word ranks the manifest's
slash commands locally (prefix, then subsequence, then typo, then the rest, so
the height stays steady), each with its title as muted help and the reason when
it is off. A token starting with `@` asks Core for paths
(`GET /api/project/{id}/files/search`, directories end with `/`), keeps replies
cached per token, drops a reply for an old token and pads a short list from an
empty-query listing. Up/Down move, Tab or Enter accepts without sending (`@path ` or `/name `;
a `dir/` gets no space so completion continues inside it), Enter on a lone
`/command` runs the highlighted one, a click accepts a row, and Esc hides the
popup for that token without reaching the Esc chain. Nothing completes while a
question, dialog or palette is open.

Choosing the agent, model or reasoning effort opens no palette: the same overlay
(same place, row look, selection fill, footer and eight-row window that follows the
selection) shows an inline list, as in NSH. `agent.change` (`Ctrl+G`), `model.change`
(`Ctrl+M`), `model.effort` and the composer's chips open it in `own` mode: typing and
Backspace edit the list's query, never the draft, and Esc closes it with the draft
untouched. Composer text `/model <filter>`, `/agent <filter>` or `/effort <filter>` shows the
same list filtered by the argument (`argument` mode); accepting removes that command
text from the draft, and Esc hides the list until the text changes. The header reads
`Change model`, `Change agent` or `Reasoning effort`, then `filter: <query>` and
`N matches`. Rows lead with an accent `✓` for the current choice, then the label; a model's
provider follows its name as a muted suffix (`GPT-6.2 Sol  codex`, the composer's
`Model · provider` order), while an agent's source, mode and unset-delegates warning or an
effort's hint sit at the end of the row (efforts: `reasoning effort`, and `(default)` follows the
agent/provider); the model tray omits model
ref, context window, efforts list and selected-row details. Models list favorites first with a `★`;
`Ctrl+F` toggles one (models only; `ui.favorite_models`). The filter is an ordered fuzzy
match on label, id and hint (so filtering still matches model ref and provider). Up/Down move, Tab or Enter accepts, Esc closes; the footer
reads `↑↓ move · tab/enter accept · ctrl+f favorite · esc close` (the `ctrl+f` part only for
models) with `N of M` at the right. Accepting runs the existing actions: the switch-cost check
and confirmation, revision-aware session writes, draft writes before a session exists, agent
eligibility (primary or subagent), external-worker models only for child sessions, and the
catalog's effort levels. Tests: `tests/inline_pickers.rs`.

In the timeline, Up/Down (or j/k) move between blocks, Enter or Space opens or
closes the selected block (a child card opens the child), Left/Right close or
open it, PageUp/PageDown scroll, and `[`/`]` jump between turns. F1 lists the
manifest keys (`alt+z` fold all but last, `r` raw, `y` copy, `i` inspector).
An export is written to `<Nexus home>/exports/<session>-<scope>-<utc>.<md|json>`
and the success toast names the path.

A user-started compaction (`/compact`, reason `user`) is a timeline entry reading
`Compacting · a new session opens soon` with a **Stop** button; while cancellation is pending it reads
`Stopping…` with the button disabled, and once Core confirms it stays in place reading
`Compaction stopped` with the same button now **Remove**, which dismisses only that entry (kept from the
session JSON across reopen/reconnect). Each button carries the handoff id drawn with the entry, so a stale
action cannot touch another run or session. Automatic compaction has no controls or Esc rule, and older Core
(only `handing_off`) keeps the plain row. The control is a timeline block: focus the timeline (`alt+k` or `F6`),
move to the entry with Up/Down, and Enter/Space (or a click) presses it; completion winning the stop race
shows the completed state, and the original `/handoff` request's `409 handoff_stopped` is not an error toast.

**Esc** walks the manifest's chain once, top to bottom, and stops at the first
rule that holds: overlay, dialog, inline edit, narrow drawer, focused alert,
stop a user-started compaction, interrupt a running turn, (editor), back from
a child, leave settings, refocus the composer. Esc never clears composer text.
Overlays record the focus and scroll they replaced and give them back.

Read-only: anything but a live connection disables every mutating command with
"Read-only until Core is connected again"; the last view stays visible and the
draft is kept. A different API major shows a blocking dialog and nothing else
reacts except `Ctrl+Q`.

## Visual test harness

The real binary in a real PTY, shown by xterm.js with Monaspace Argon and
truecolor, photographed by headless Chromium. Needs Node 22, `uv` and the
built binary; nothing calls a provider.

```sh
cd nexus-tui && cargo build
cd tools/webterm && npm ci                    # pinned: xterm 5.5.0, node-pty 1.1.0, playwright 1.64.1
npx playwright install chromium               # once
ROOT=/tmp/nexus-shots
./seed.sh $ROOT                               # two isolated Cores (mode 700, ports 4799/4798 by default; override with NEXUS_PORT and NEXUS_PORT_EMPTY): seeded and empty
node shots.mjs --env $ROOT/env --out $ROOT/png            # all shots (add --only palette to filter)
./seed.sh $ROOT stop
```

`shots.mjs` captures 80x24, 120x36 and 160x48 in dark and light, monochrome,
ASCII and 256-colour variants, and the states: empty workspace, session with
messages, palette (plain, filtered, light, narrow), settings, confirm dialog,
toast, multi-line composer, drawers, closed sidebars, Projects and Files tabs,
and the offline banner (it stops the seeded daemon under a live TUI). Each PNG
has a `.txt` of the screen beside it. `npm run serve` serves one profile so the
TUI can be driven by hand in a browser.

## Interface notes

- Background shell completions (`→ Background Shell Done: <command>`, then the
  job id, status, exit code, retained output tail and the `bash_output` hint)
  stay model context but show as a one-line expandable notice, not a user card or
  turn. The collapsed label is only `Background Shell Done`: no command, output or extra hint until opened. One completion shows `$` in place of the fold;
  consecutive completions stay one group with `▸`, and expanding shows the full
  context in order, including any output clipping notice.
- Clipboard paste: **Ctrl+V** in the composer in a local macOS or Linux
  terminal reads the clipboard once: an image if present (it wins when the
  clipboard holds both), otherwise text, otherwise the toast "The clipboard is
  empty". Text takes the bracketed-paste path, so long text collapses into the
  paste preview and a pending question card keeps its lock (up to 1 MiB; macOS
  uses AppKit for images and `pbpaste` for text, Linux uses `wl-paste` or
  `xclip`, and a missing tool is named in the error; over SSH the read is
  refused: use the terminal's paste shortcut). An image paste inserts `[Image A]`,
  `[Image B]`, … at the cursor. The composer shows a square thumbnail for each
  attachment above its input, with the muted name above the thumbnail. Backspace
  immediately after a marker deletes the entire marker and its attachment in one press.
  Clicking a thumbnail opens the drawing modal:
  drag to draw, `1`-`4` or the swatches pick a colour, `u` undoes, `x` clears, `enter`
  or Done merges the marks into the image through `nexus-annotate`, and `esc` cancels.
  Only the marked-up image is sent. Ghostty run directly gets pixel-precise, live
  strokes (SGR 1016 mouse, kitty graphics tiles; `src/annotate.rs`). Elsewhere, and
  under a multiplexer, the pen follows cells and the picture redraws when a stroke ends. Up to eight images, 8 MiB combined; image-only
  sends work and a failed send restores the images. In the timeline the
  `[Image A]` marker stays ordinary message text (no accent colour) and the
  generated attachment labels are not repeated after the text. Attachments sit side by side above the message in bordered square thumbnails with their
  muted names above them; the sticky user header never shows them. Clicking a
  thumbnail opens a full-size preview (`ratatui-image`: kitty, iTerm2 or sixel
  where the terminal supports it, half-blocks otherwise).
- A large text paste (at least 500 characters, regardless of line count) collapses into one
  `[Pasted ~N tokens]` marker at the cursor, as in the old editor; pasting the
  same text again reveals it in place of its marker (the one before the cursor,
  else the first in the draft); the composer shows no preview row, as in NSH. Undoing
  an edit to the marker restores its backing text. Sending
  sends the marker and the full text separately: Core stores the text as a
  collapsed part, so the model reads it while the user message shows only the
  marker. In the message the marker is plain accent-coloured text inline at its
  position in the text (no chip or padding; it takes the focus treatment when
  selected), with no pasted content shown; clicking it opens the full text in a
  modal titled `Pasted text` that fills 90% of the frame's width and 85% of its
  height, in the user message's text style and with a scroll bar when the text
  overflows; `c` copies the whole text. A failed send
  restores the marker. Smaller pastes stay inline.
- The top header omits the busy spinner, working label and elapsed time.
- The inline model list shows favorite stars in a dedicated column to the left of
  aligned model names, with providers on the right, and the selected model's ref,
  context and efforts under the list. Explicit model choices on root sessions
  are remembered for future sessions with that agent, across projects.
- The startup draft shows its estimated starting context under the same Context
  heading as an opened session. Expanded Context uses spaced label-and-count
  rows, with the tool inventory and full prompt contents in the section details;
  estimates use `~`, Skills and MCP are labelled unavailable until Core supports
  them, disabled tools are counted, and the system prompt opens in its detail
  view without an inline preview. Draft tool switches remain visible when off
  and while Core recalculates the estimate, so they can be turned back on.
  The starting context stays expanded.
- The composer supports mouse and Shift selection, Alt/Control+Left and Right
  word movement (with Shift to select), Alt+B/F and Control+Home/End. It has one
  row of top padding above the input and a half-height bottom edge. Its status
  shows the latest reported input tokens, the percentage of any known
  pricing-tier boundary and of the context window; hovering explains them. The
  location strip keeps the current path and branch, centered gray indicators for a live
  kernel, running background shells and browser tabs when present. The kernel and
  background-shell indicators open separate detail lists,
  and a rule below it shows context occupancy when idle (against the first
  pricing tier until reached, then the window); during a turn an
  agent-coloured segment moves along it (stationary with reduced motion, a
  heavier glyph in monochrome).
- User message bands and their sticky headers sit inside the timeline's
  gutters; image labels align with the message text; agent output is indented to
  the user text and wrapped Markdown stays within the timeline. While a turn is
  busy, three empty rows separate its latest content from the composer.
- Shell command and error previews are limited to 80 characters with `...`;
  expanding the tool shows everything. Error text is neutral and the failure
  glyph coloured. Only shell tools show an elapsed time; reasoning and activity
  groups do not (so there is no "Thought for Ns", although turn summaries carry
  `reasoning_seconds`).
- Old Nexus shortcuts: Ctrl+N (new session), Ctrl+G (agent), Ctrl+O/Ctrl+S
  (sessions), Ctrl+L (right sidebar), Ctrl+T (cycle effort), Ctrl+R (prompt history search);
  Ctrl+X then M, N, O/B, G, S, L, T, R or ? opens model, new session, sessions,
  agent, settings, sidebar, effort, reconnect or shortcuts, and Ctrl+X Shift+N
  notifications. Shortcuts for capabilities Core lacks are omitted.

Settings reads the shared defaults, timeline detail, reduced-motion choice and disabled tools from Core's `/api/config`.
Use left/right or Enter to change a choice or tool switch; Core checks the file
revision before each write. Configuration errors are listed at the top of
Settings, and rejected writes appear as warnings. A `config.changed` event
refreshes Settings after an external edit.
The session context meter reads Core's context budget; `~` marks estimates.

## The Manager

The header's **Manager** label toggles a borderless, fully opaque notification dropdown: caption, recent model-context lines,
current tool/status, the Manager's card, **Tell the Manager…** input, **Open Manager session** and, right below it, **View all sessions** (closes the dropdown and lists the Manager sessions in the sessions sidebar under General; the project rail has no General entry). While it or a
call is open, a one-row field of braille cells replaces the label: three slow sine waves travel across ten cells,
lighting only a few dots. Waves travel only while the voice is connected (disconnected: a frozen quiet wave; muted microphone: a frozen flat line; no animation frames). Idle, thinking, listening and speaking change the speed and brightness; idle and thinking are gray, listening is
drawn in `manager.listening` and speaking in `manager.speaking`, and their height follows the measured voice level.
Reduced motion freezes the field (still in the speaker colour) and ASCII terminals get one state glyph. Click the field to toggle the dropdown; an open
dropdown dims everything outside it except the indicator. With the live voice connected, hovering the field shows **Stop** and clicking it stops the
voice (`/api/manager/live/stop`) while the control call, backend session and typed field stay.
The dropdown has two voice buttons: **Connect** / **Disconnect** (opening Manager or choosing Connect starts the selected voice; Disconnect stops only audio) and **Mute** / **Unmute** (live voice only; keeps the connection, sends no microphone audio, wave gray and still, caption "Muted"; Disconnect clears it). The input has a solid inset surface; debug navigation does not start audio. Enter sends text; with the voice disconnected, the first typed request starts a control
call with audio disabled. Esc/outside click closes the dropdown while audio continues. Automatic cards do not steal
keyboard focus. With the dropdown closed, session keys work normally. The explicit stop shortcut or `/manager stop`
ends the control call. The debug button reuses the current persistent Manager session and follows episode rollover;
it shows canonical context inside Nexus with its composer disabled. The palette's Manager context view and the raw
inspector remain available. See [Manager](https://github.com/nottherealsanta/nexus/blob/main/docs/manager.md).

Choose `duplex` (Nexus Full Duplex, the default), `live` (GPT-Live) or `cascade` (local Cascade, same client audio as duplex) in Settings → Manager. Set **Nexus Full Duplex URL** to the independent service's WebSocket endpoint; the default is `ws://127.0.0.1:8765/voice`. A connection failure does not switch providers. None of the backends requires Dictation setup. The header indicator appears immediately with
**Connecting…** in the dropdown. Playback uses an adaptive jitter buffer (120 ms, growing by 60 ms per mid-speech underrun up to 300 ms for that call) and the speaking state holds through
350 ms pauses. Both clients draw the same braille field; real audio quality and talk-over interruption still need listening checks.

Working labels use the shared travelling shimmer: one pass every 1.5 seconds,
with a brighter highlight over secondary text. Reduced motion keeps the label static.

Settings sections have no gaps between rows. Selected sections and setting rows use a
neutral gray highlight (`interactive.row_selected`) across the entire row, including its value; no left bar marks the focused pane;
←/→ move the focused segment; Tab returns focus to the section heading without
changing the setting. Shift+Right steps a value backward; Right advances it.

Live starts the microphone before reporting audio ready. Its echo guard follows audible playback and a short echo tail; continuous silent output does not mute capture. Without headphones the microphone is held while the model's audio plays (half duplex); speech above the barge-in threshold and the talk key still interrupt. Expected speaker shutdown is quiet.

Running responses use request-local streaming checkpoints: after subscribing,
the client reads `/turn`, seeds the running partial, and merges newer deltas by
request id and sequence. A completed part replaces its folded text; a saved
assistant message clears scratch. Token deltas have no durable cursor. Finished
session compaction leaves messages, starting context and turn summaries intact.


The Files command palette offers New file, New folder, Rename file or folder,
and Delete file or folder. Paths are relative to the displayed workspace root.
Delete is permanent and asks for confirmation; a folder's descendant count is
shown when Core can count it within its safety budget. Open with system app
(row menu and palette) hands the file to the OS default application on Core's
machine; opening a file Core cannot show as text (415 `not_text`: binary, not
UTF-8, over 1 MiB) keeps its tab with the info card, and `o` opens it with the
default app. Open location (row menu)
shows the row in the system file manager on Core's machine (`?reveal=1`);
right-clicking the blank area under the rows opens a menu with Open location
(the workspace root), New file and New folder, created at the root.

Known text terminal types (`TERM=dumb`, `linux`, `vt100`, `ansi`) skip the image
capability query at launch; other terminals keep automatic protocol detection.

Desktop Files and editor views renew a 60-second workspace watcher lease while
visible and release it on close. Disk changes refresh the file tree; clean text
follows its disk revision, while unsaved edits remain intact with a changed-on-disk
notice. Native watcher failure shows **Polling every 3 seconds**. These global
resource events never enter a session's model context.

A user message band sits on the neutral `surface.panel` fill (role `user_text`) with its rail, so it reads in light and dark. A successful copy (message, code block, table, turn) swaps only the activated control's label for `✓` for about 1.4 s and keeps it visible while the pointer is elsewhere; a failed terminal write never shows it.

## Notices

An identical notice (same level, session and normalized text) pushed while visible or within 10 s refreshes the
existing toast and history row and shows `×N`. Resync and restart banners replace each other by kind. Notices that
carry an action or report a blocked state (a failed Core restart) stay until dismissed; informational toasts expire
as before. The header badge counts unread drawer entries; **Mark all read** marks them read and keeps the history. The Core update banner reads "Nexus Core update ready · Nexus Core is running older code
than is on disk. Restart Core to load it; running turns are interrupted and are not resumed automatically."
with a **Restart Core** action (same text in Rune).
