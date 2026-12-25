//! How this terminal draws the core's page rows: indents, marks, heading lines, columns, cards.

use super::*;
use crate::screen::{fit, wrap};

impl Terminal {
    /// A page's panes as this terminal draws them: entry `selected` (counted over every pane)
    /// gets `> `, or a double border when it is an agent card.
    pub(super) fn tab_panes(
        &self,
        tab: usize,
        width: usize,
        selected: usize,
    ) -> Vec<(String, Vec<Entry>)> {
        let mut number = 0;
        (self.pages.rows(tab, &self.page_run(tab)).into_iter())
            .map(|(title, rows)| {
                let rows = (rows.into_iter()).filter(|row| fits(row, width, self.last_xbox));
                let entries = rows.map(|row| {
                    let chosen = number == selected && row.open.is_some();
                    number += 1;
                    (draw(&row, width, chosen), row.open)
                });
                (title, entries.collect())
            })
            .collect()
    }
    /// Find's matches, each named as its row reads at 80 columns.
    pub(super) fn find_rows(&self, query: &str) -> Vec<(String, usize, usize)> {
        self.pages
            .find(query, &self.page_run(0), |row| match &row.card {
                Some(card) => card.name.trim().into(),
                None => text(row, 80)[0].trim().into(),
            })
    }
    /// The status pads' lines: the one pressed in the last second is lit.
    pub(super) fn status_lines(&self) -> Vec<String> {
        (self.controls().status_lines().iter())
            .map(|(line, pressed)| pad_line(line, *pressed))
            .collect()
    }
}

/// Below 90 columns the controller map shows only the device used last.
pub(super) fn fits(row: &Row, width: usize, last_xbox: bool) -> bool {
    match row.cells {
        Some((Table::Akai, _)) => width >= 90 || !last_xbox,
        Some((Table::Xbox, _)) => width >= 90 || last_xbox,
        _ => true,
    }
}
fn pad_line(line: &str, pressed: bool) -> String {
    match pressed {
        true => format!("◆ {line}  ← pressed"),
        false => format!("  {line}"),
    }
}
/// Row `row` in `width` columns; `chosen`: the cursor is on it.
pub(super) fn draw(row: &Row, width: usize, chosen: bool) -> Vec<String> {
    let lines = text(row, width);
    if let Some(card) = &row.card {
        return crate::screen::card(&card.name, &lines, width, chosen);
    }
    let map = matches!(row.cells, Some((Table::Akai | Table::Xbox, _)));
    let before = match row.kind {
        Kind::Heading => "── ",
        Kind::Danger => "━━ ",
        Kind::Note | Kind::Gap => "",
        Kind::Detail => "    ",
        Kind::Pressed => return lines.iter().map(|line| pad_line(line, true)).collect(),
        Kind::Plain | Kind::Unavailable if map => "", // each cell has room for its own mark
        Kind::Plain | Kind::Unavailable if chosen => "> ",
        Kind::Plain | Kind::Unavailable => "  ",
    };
    (lines.iter().map(|line| format!("{before}{line}")))
        .map(|line| match row.cut {
            true => fit(&line, width),
            false => line,
        })
        .collect()
}
/// What a row says, its cells and card laid out in `width` columns.
fn text(row: &Row, width: usize) -> Vec<String> {
    if let Some(card) = &row.card {
        let room = width.saturating_sub(4);
        let mut lines = vec![format!("● {}  {}", card.state, card.hour)];
        lines.extend(wrap(&card.place, room));
        lines.extend([card.context.clone(), card.numbers.clone()]);
        if let Some(said) = &card.said {
            lines.extend(wrap(&format!("State {said}"), room));
        }
        lines.extend(card.closes.then(|| CLOSES.into()));
        return lines;
    }
    let Some((table, cells)) = &row.cells else {
        return row.lines.clone();
    };
    vec![columns(*table, cells, width, row.kind == Kind::Heading)]
}
fn columns(table: Table, cells: &[Cell], width: usize, heading: bool) -> String {
    let texts = cells.iter().map(|c| c.text.as_str()).collect::<Vec<_>>();
    match (table, &texts[..]) {
        (Table::Agents, [name, project, folder, kind, state, context, tokens, hour]) => {
            // Below 100 columns LAST HOUR goes, then FOLDER, then PROJECT (v7.7 spec, Sizes).
            let mut line = if heading { "" } else { "● " }.to_owned() + &fit(name, 18);
            if width >= 55 {
                line += &fit(project, 16);
            }
            if width >= 100 {
                line += &fit(&folder_text(folder, kind), 28);
            }
            if width < 75 {
                return line + state;
            }
            line += &(fit(state, 18) + &fit(context, 11));
            match width >= 118 {
                true => line + &fit(tokens, 7) + hour,
                false => line + tokens,
            }
        }
        (Table::Focus, texts) => format!("● {}", texts.join("   ")),
        (Table::Families, [family, share, count]) => {
            let bar = "█".repeat(share.parse::<usize>().unwrap_or(0).div_ceil(10));
            format!("{family:<16}{bar:<11}{share}% · {count}")
        }
        (Table::Themes, [name]) => {
            let mark = cells[0].mark.unwrap_or(' ');
            format!("{mark} {} ■■■■■■", fit(name, 21))
        }
        (Table::Akai | Table::Xbox, [title]) if heading => (*title).into(),
        (Table::Akai, _) => pins(cells, width / cells.len().max(1)),
        (Table::Xbox, [group, buttons @ ..]) => {
            let room = width.saturating_sub(10) / buttons.len().max(1);
            fit(group, 10) + &pins(&cells[1..], room)
        }
        _ => texts.join("  "),
    }
}
/// A folder keeps its end, the part that names it: `…/VibeConsole/docs`.
fn folder_text(folder: &str, kind: &str) -> String {
    let kind = match kind {
        "" => String::new(),
        kind => format!(" {kind}"),
    };
    let (count, room) = (folder.chars().count(), 27 - kind.len());
    if count <= room {
        return format!("{folder}{kind}");
    }
    let end = folder.chars().skip(count + 1 - room).collect::<String>();
    format!("…{end}{kind}")
}
/// The controller map's cells, each `width` wide with its mark in front.
fn pins(cells: &[Cell], width: usize) -> String {
    (cells.iter())
        .map(|cell| {
            let text = format!("{}{}", cell.mark.unwrap_or(' '), cell.text);
            fit(&text, width.saturating_sub(1)) + " "
        })
        .collect()
}
