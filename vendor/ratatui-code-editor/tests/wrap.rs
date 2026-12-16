use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::widgets::Widget;
use ratatui_code_editor::actions::{MoveDown, MoveUp};
use ratatui_code_editor::editor::Editor;

const TEXT: &str = "alpha beta gamma delta epsilon zeta\nshort\n";

fn editor(text: &str) -> Editor {
    let mut editor = Editor::new("text", text, vec![]).unwrap();
    editor.set_wrap(true);
    editor
}

/// Draw and return the screen rows, trailing blanks trimmed.
fn draw(editor: &mut Editor, area: Rect) -> Vec<String> {
    editor.focus(&area);
    paint(editor, area)
}

/// Draw without following the cursor, as after the wheel.
fn paint(editor: &Editor, area: Rect) -> Vec<String> {
    let mut buf = Buffer::empty(area);
    Widget::render(editor, area, &mut buf);
    (area.top()..area.bottom())
        .map(|y| {
            (area.left()..area.right())
                .map(|x| buf[(x, y)].symbol().to_owned())
                .collect::<String>()
                .trim_end()
                .to_owned()
        })
        .collect()
}

// The gutter is 7 columns (3 digits, padding and the fold glyph), leaving 14 for text.
const AREA: Rect = Rect::new(0, 0, 21, 6);

#[test]
fn long_lines_wrap_at_words_and_number_only_their_first_row() {
    let mut e = editor(TEXT);
    let rows = draw(&mut e, AREA);
    assert_eq!(rows[0], "  1    alpha beta");
    assert_eq!(rows[1], "       gamma delta");
    assert_eq!(rows[2], "       epsilon zeta");
    assert_eq!(rows[3], "  2    short");
}

#[test]
fn without_wrap_the_line_scrolls_sideways() {
    let mut e = editor(TEXT);
    e.set_wrap(false);
    let rows = draw(&mut e, AREA);
    assert_eq!(rows[0], "  1    alpha beta gam");
    assert_eq!(rows[1], "  2    short");
}

#[test]
fn up_and_down_move_by_display_row_and_keep_the_column() {
    let mut e = editor(TEXT);
    draw(&mut e, AREA);
    e.set_cursor(2);
    e.apply(MoveDown { shift: false });
    // Row two starts at "gamma" (char 11); column 2 lands inside it.
    assert_eq!(e.get_cursor(), 13);
    e.apply(MoveDown { shift: false });
    assert_eq!(e.get_cursor(), "alpha beta gamma delta ".len() + 2);
    e.apply(MoveDown { shift: false });
    assert_eq!(e.get_cursor(), TEXT.find("short").unwrap() + 2);
    e.apply(MoveUp { shift: false });
    e.apply(MoveUp { shift: false });
    e.apply(MoveUp { shift: false });
    assert_eq!(e.get_cursor(), 2);
    e.apply(MoveUp { shift: false });
    assert_eq!(e.get_cursor(), 2, "the first row stays put");
}

#[test]
fn the_cursor_follows_wrapped_rows_and_clicks_map_back() {
    let mut e = editor(TEXT);
    draw(&mut e, AREA);
    e.set_cursor("alpha beta gamma delta epsilon".len());
    assert_eq!(e.get_visible_cursor(&AREA), Some((7 + 7, 2)));
    // A click on the third row, fourth text column.
    assert_eq!(
        e.cursor_from_mouse(7 + 3, 2, &AREA),
        Some("alpha beta gamma delta ".len() + 3)
    );
    // Past the end of a wrapped row stays on it, before its trailing space.
    let past = e.cursor_from_mouse(20, 0, &AREA).unwrap();
    assert!(past <= "alpha beta ".len(), "{past}");
}

#[test]
fn the_cursor_at_the_end_of_a_full_row_rests_inside_the_area() {
    let mut e = editor("abcdefghijklm\nnext\n");
    draw(&mut e, AREA);
    e.set_cursor(13);
    let (x, y) = e.get_visible_cursor(&AREA).expect("visible");
    assert!(x < AREA.right() && y < AREA.bottom());
}

#[test]
fn scrolling_and_following_work_in_display_rows() {
    let text: String = (0..10)
        .map(|n| format!("{n} one two three four five\n"))
        .collect();
    let mut e = editor(&text);
    let area = Rect::new(0, 0, 21, 5);
    let rows = draw(&mut e, area);
    assert!(rows[0].contains("0 one"), "{rows:?}");
    e.scroll_down(5);
    let rows = paint(&e, area);
    assert!(rows[0].contains("three"), "mid-line: {rows:?}");
    e.scroll_down(5);
    let rows = paint(&e, area);
    assert!(rows[0].contains("five"), "mid-line: {rows:?}");
    for _ in 0..200 {
        e.scroll_down(5);
    }
    let rows = paint(&e, area);
    assert!(rows.iter().any(|r| r.contains("9 one")), "end: {rows:?}");
    for _ in 0..200 {
        e.scroll_up();
    }
    let rows = paint(&e, area);
    assert!(rows[0].contains("0 one"), "top: {rows:?}");
    // Moving the cursor down far enough scrolls the view with it.
    for _ in 0..30 {
        e.apply(MoveDown { shift: false });
        draw(&mut e, area);
    }
    let (_, y) = e.get_visible_cursor(&area).expect("visible");
    assert!(y < area.bottom());
}
