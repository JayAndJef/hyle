//! Text in columns.

use alloc::string::String;
use alloc::vec::Vec;

use protocol::terminal;

/// On which side of its column a text stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// For words.
    Left,
    /// For numbers.
    Right,
}

/// Returns how many columns of a terminal a text takes.
pub fn width(text: &str) -> usize {
    text.chars().map(terminal::width).sum()
}

/// Adds as many spaces.
pub fn space(text: &mut String, count: usize) {
    text.extend(core::iter::repeat_n(' ', count));
}

/// Returns the rows as lines. Each column is as wide as its longest text, with two spaces to
/// the next one.
pub fn table<const COLUMNS: usize>(sides: [Side; COLUMNS], rows: &[[String; COLUMNS]]) -> String {
    let mut widths = [0; COLUMNS];
    for row in rows {
        for (most, cell) in widths.iter_mut().zip(row) {
            *most = width(cell).max(*most);
        }
    }
    let mut text = String::new();
    for row in rows {
        // Spaces that nobody sees, up to the next text.
        let mut gap = 0;
        for ((cell, side), most) in row.iter().zip(sides).zip(widths) {
            let rest = most.saturating_sub(width(cell));
            let (before, after) = match side {
                Side::Left => (0, rest),
                Side::Right => (rest, 0),
            };
            space(&mut text, gap + before);
            text.push_str(cell);
            gap = after + 2;
        }
        text.push('\n');
    }
    text
}

/// Returns names in as many columns as fit into `limit`, as `ls` does: sorted from top to
/// bottom, then to the right, with two spaces between two columns. Each name comes with the text
/// that is printed for it, which can also have a colour.
pub fn columns(names: &[(String, String)], limit: usize) -> String {
    let widths: Vec<usize> = names.iter().map(|(name, _)| width(name)).collect();
    let rows = fewest_rows(&widths, limit);
    let columns: Vec<_> = names
        .chunks(rows)
        .zip(widths.chunks(rows))
        .map(|(names, widths)| (names, widths, widest(widths)))
        .collect();
    let mut text = String::new();
    for row in 0..rows.min(names.len()) {
        let mut gap = 0;
        for (names, widths, most) in &columns {
            if let (Some((_, shown)), Some(width)) = (names.get(row), widths.get(row)) {
                space(&mut text, gap);
                text.push_str(shown);
                gap = most.saturating_sub(*width).saturating_add(2);
            }
        }
        text.push('\n');
    }
    text
}

/// Returns the largest of some widths.
fn widest(widths: &[usize]) -> usize {
    widths.iter().copied().max().unwrap_or(0)
}

/// Returns how many rows are needed so that no row is wider than `limit`. If a name is wider
/// than that alone, each gets a row. Never 0.
fn fewest_rows(widths: &[usize], limit: usize) -> usize {
    // Each column but the last one takes at least 2, for the space behind it. A name of characters
    // that the terminal does not show takes no more.
    let most = widths.len().min(limit.saturating_add(2) / 2).max(1);
    for columns in (2..=most).rev() {
        let rows = widths.len().div_ceil(columns);
        let sum = widths.chunks(rows).fold(0, |sum: usize, column| {
            sum.saturating_add(widest(column)).saturating_add(2)
        });
        // There is no space behind the last column.
        if sum.saturating_sub(2) <= limit {
            return rows;
        }
    }
    widths.len().max(1)
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use super::*;

    /// Returns what `ls` prints for some files.
    fn print(names: &[&str], limit: usize) -> String {
        let names: Vec<_> = names
            .iter()
            .map(|name| (String::from(*name), format!("<{name}>")))
            .collect();
        columns(&names, limit)
    }

    #[test]
    fn a_table_has_straight_columns() {
        let rows = [["No", "Name", "x"], ["100", "ü", "yy"]].map(|row| row.map(String::from));
        let sides = [Side::Right, Side::Left, Side::Right];
        assert_eq!(table(sides, &rows), " No  Name   x\n100  ü     yy\n");
    }

    /// `漢` takes two columns, and the terminal does not show the accent U+0301.
    #[test]
    fn wide_and_invisible_characters_leave_the_columns_straight() {
        let rows = [["漢字", "1"], ["e\u{301}", "漢"], ["abcde", "x"]];
        let rows = rows.map(|row| row.map(String::from));
        assert_eq!(
            table([Side::Left, Side::Right], &rows),
            "漢字    1\ne\u{301}      漢\nabcde   x\n"
        );
        let names = ["漢字", "a", "e\u{301}", "b"];
        // The columns are 4 and 1 wide, with a gap of 2.
        assert_eq!(print(&names, 7), "<漢字>  <e\u{301}>\n<a>     <b>\n");
        assert_eq!(print(&names, 6), "<漢字>\n<a>\n<e\u{301}>\n<b>\n");
        // Names without any width have only the gaps between them.
        assert_eq!(
            print(&["\u{301}"; 3], 4),
            "<\u{301}>  <\u{301}>  <\u{301}>\n"
        );
    }

    #[test]
    fn names_go_down_and_then_to_the_right() {
        let names = ["f1", "f2", "f3", "f4", "f5"];
        // 5 names of 2 characters and 4 gaps take 18.
        assert_eq!(print(&names, 18), "<f1>  <f2>  <f3>  <f4>  <f5>\n");
        assert_eq!(print(&names, 17), "<f1>  <f3>  <f5>\n<f2>  <f4>\n");
        assert_eq!(print(&names, 9), "<f1>  <f4>\n<f2>  <f5>\n<f3>\n");
        let alone = "<f1>\n<f2>\n<f3>\n<f4>\n<f5>\n";
        assert_eq!(print(&names, 5), alone);
        assert_eq!(print(&names, 0), alone);
        assert_eq!(print(&[], 80), "");
    }

    #[test]
    fn each_column_has_its_own_width() {
        let names = ["a", "long-name", "b", "ü", "c", "d"];
        assert_eq!(
            print(&names, 18),
            "<a>          <b>  <c>\n<long-name>  <ü>  <d>\n"
        );
    }

    /// Tries every number of columns, also those that can never fit.
    #[test]
    fn no_other_number_of_columns_would_be_better() {
        for count in 1..20 {
            let widths: Vec<usize> = (0..count).map(|index| index * 7 % 11).collect();
            for limit in 0..60 {
                let rows = |columns: usize| count.div_ceil(columns);
                let fits = |columns: &usize| {
                    let columns = widths.chunks(rows(*columns)).map(widest);
                    columns.map(|column| column + 2).sum::<usize>() - 2 <= limit
                };
                let best = (1..=count).rev().find(fits).unwrap_or(1);
                assert_eq!(
                    fewest_rows(&widths, limit),
                    rows(best),
                    "{count} in {limit}"
                );
            }
        }
    }
}
