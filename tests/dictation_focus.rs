mod common;
use common::*;
use nexus_tui::dictation::Phase;
use nexus_tui::theme::{Mode, Tier};
use nexus_tui::ui::Focus;

#[test]
fn starting_dictation_focuses_the_composer() {
    let mut app = empty(opts(Mode::Dark, Tier::TrueColor), (120, 36));
    app.open_session(SESSION);
    app.ui.focus = Focus::Timeline;
    app.run_command("voice.dictate");
    assert_eq!(app.ui.focus, Focus::Composer);
    assert_eq!(app.ui.dictation.phase, Phase::Checking);
}
