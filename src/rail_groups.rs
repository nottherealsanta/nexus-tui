//! Grouped dots on the message rail: marks that land on the same rail row share one dot, with a
//! count, a label and every member kept, so activating a multi-member dot can list exact
//! destinations. The same rules as Rune's `timeline_rail::group_marks`.

/// Marks on the same rail row share one dot; different rows are different, hittable cells.
pub const GAP_ROWS: usize = 1;

/// One turn's mark: its block index, its turn number (`#n`), its rail row and whether it is on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    pub block: usize,
    pub n: usize,
    pub row: usize,
    pub seen: bool,
}

/// One dot: the marks that collide at this row, in timeline order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub row: usize,
    pub seen: bool,
    pub members: Vec<Mark>,
}

impl Group {
    pub fn count(&self) -> usize {
        self.members.len()
    }

    /// `3 messages · #4–#6` for several members; `None` for a single one (its own `#n · text` label).
    pub fn label(&self) -> Option<String> {
        match self.members.as_slice() {
            [first, .., last] => Some(format!(
                "{} messages \u{b7} #{}\u{2013}#{}",
                self.members.len(),
                first.n,
                last.n
            )),
            _ => None,
        }
    }

    /// The glyph for the count: the digit up to 9, then `+`.
    pub fn count_glyph(&self) -> char {
        match self.count() {
            n @ 2..=9 => char::from_digit(n as u32, 10).unwrap_or('+'),
            _ => '+',
        }
    }
}

/// Coalesce marks (in timeline order) whose rows are within `gap` rows of the group's first mark.
pub fn group(marks: Vec<Mark>, gap: usize) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for mark in marks {
        match groups.last_mut() {
            Some(g) if mark.row.saturating_sub(g.row) < gap => {
                g.seen |= mark.seen;
                g.members.push(mark);
            }
            _ => groups.push(Group {
                row: mark.row,
                seen: mark.seen,
                members: vec![mark],
            }),
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(block: usize, n: usize, row: usize, seen: bool) -> Mark {
        Mark {
            block,
            n,
            row,
            seen,
        }
    }

    #[test]
    fn marks_on_one_row_share_a_dot_and_keep_every_member() {
        let g = group(
            vec![
                mark(0, 1, 0, false),
                mark(3, 2, 0, false),
                mark(6, 3, 0, true),
                mark(9, 4, 5, false),
            ],
            1,
        );
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].count(), 3);
        assert_eq!(
            g[0].members.iter().map(|m| m.block).collect::<Vec<_>>(),
            [0, 3, 6]
        );
        assert!(g[0].seen, "a group is seen when any member is");
        assert_eq!(g[1].count(), 1);
        assert_eq!(g[1].label(), None);
    }

    #[test]
    fn a_group_is_labelled_with_its_count_and_range() {
        let g = group(
            vec![
                mark(0, 4, 2, false),
                mark(1, 5, 2, false),
                mark(2, 6, 2, false),
            ],
            1,
        );
        assert_eq!(
            g[0].label().as_deref(),
            Some("3 messages \u{b7} #4\u{2013}#6")
        );
        assert_eq!(g[0].count_glyph(), '3');
    }

    #[test]
    fn the_count_glyph_caps_at_a_plus() {
        let many: Vec<Mark> = (0..12).map(|i| mark(i, i + 1, 0, false)).collect();
        assert_eq!(group(many, 1)[0].count_glyph(), '+');
    }
}
