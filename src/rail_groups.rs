//! The message rail is a centred column of one dot per turn, evenly spaced down the timeline's
//! right gutter; a long conversation windows the column around the current turn and fades the
//! ends. The same rules as Rune's `timeline_rail::layout`. Dots never group.

/// The column's maximum share of the viewport height.
pub const DOT_SPAN: f32 = 0.6;

/// The visible dot window `start..end` for `n` turns around `current` in `h` rows. Every dot
/// fits when the column is short enough; otherwise the window is centred on the current turn and
/// clamped to the column's ends.
pub fn window(n: usize, current: usize, h: u16) -> (usize, usize) {
    if n == 0 {
        return (0, 0);
    }
    let available = ((h as f32 * DOT_SPAN).floor() as usize)
        .max(2)
        .min(h as usize)
        .min(n);
    let current = current.min(n - 1);
    if available >= n {
        return (0, n);
    }
    let start = current.saturating_sub(available / 2).min(n - available);
    (start, start + available)
}

/// The screen row `r.y + h / 2` offsets for the window's dots, top to bottom, centred in the
/// viewport. Even counts sit just below the centre.
pub fn rows(start: usize, end: usize, r_y: u16, h: u16) -> Vec<u16> {
    let count = end.saturating_sub(start);
    if count == 0 {
        return Vec::new();
    }
    let center = r_y + h / 2;
    let mid = ((count - 1) / 2) as i32;
    (0..count)
        .map(|k| {
            let y = center as i32 + k as i32 - mid;
            y.clamp(r_y as i32, (r_y + h).saturating_sub(1) as i32) as u16
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_column_keeps_every_turn_evenly_centred() {
        let (start, end) = window(8, 3, 30);
        assert_eq!((start, end), (0, 8));
        let ys = rows(start, end, 10, 30);
        assert_eq!(ys.len(), 8);
        assert!(ys.windows(2).all(|w| w[1] == w[0] + 1), "{ys:?}");
        // 8 dots centred in rows 10..40: first at 22, last at 29.
        assert_eq!((ys[0], ys[7]), (22, 29));
    }

    #[test]
    fn a_long_column_windows_around_the_current_turn() {
        let (start, end) = window(40, 30, 30);
        // 60% of 30 rows is 18 rows.
        assert_eq!(end - start, 18);
        assert!(
            start <= 30 && 30 < end,
            "current turn stays in the window: {start}..{end}"
        );
        assert_eq!(window(40, 0, 30), (0, 18));
        assert_eq!(window(40, 39, 30), (22, 40));
        let ys = rows(start, end, 10, 30);
        assert!(ys.iter().all(|&y| (10..40).contains(&y)), "{ys:?}");
    }
}
