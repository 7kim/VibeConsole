//! v9 ticket 18: "What do you know about me?": the usage counts as a Markdown report. VibeConsole
//! writes every number, in tables and Mermaid charts; an agent only adds words after them.

use crate::Result;
use crate::usage::{Day, civil, weekday};

/// The part an agent writes: its two headings, in this order.
pub const FINDINGS: [&str; 2] = ["## What stands out", "## Recommendations"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// A name in a Markdown table: one line, with nothing that ends the cell or is read as markup.
fn cell(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        match c {
            '\\' | '|' | '`' | '*' | '_' | '[' | ']' | '~' => out.extend(['\\', c]),
            '<' => out += "&lt;",
            '&' => out += "&amp;",
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}
/// A name in a Mermaid chart's quoted label; `#` and `;` start and end Mermaid's own codes.
fn label(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        match c {
            '#' | ';' | '&' | '<' | '>' | '%' | '\\' | '`' => out += &format!("#{};", c as u32),
            '"' => out.push('\''),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}
fn table(head: [&str; 3], rows: impl IntoIterator<Item = [String; 3]>) -> String {
    let used = head.iter().filter(|h| !h.is_empty()).count();
    let line = |cells: Vec<String>| format!("| {} |\n", cells[..used].join(" | "));
    let mut out = line(head.map(str::to_owned).to_vec());
    out += &line(["---", "---:", "---"].map(str::to_owned).to_vec());
    for row in rows {
        out += &line(row.to_vec());
    }
    out
}
fn pie<'a>(title: &str, parts: impl Iterator<Item = (&'a str, u64)>) -> String {
    let parts = parts
        .filter(|(_, n)| *n > 0)
        .map(|(name, n)| format!("  \"{}\" : {n}\n", label(name)));
    format!(
        "```mermaid\npie showData title {title}\n{}```\n\n",
        parts.collect::<String>()
    )
}
/// Presses per day, or per week or month over a longer time, so that the chart stays readable.
fn activity(days: &[(i64, Day)]) -> (&'static str, Vec<(String, u64)>) {
    let (per, start): (_, fn(i64) -> i64) = match days.len() {
        ..=31 => ("day", |day| day),
        32..=182 => ("week from", |day| day - weekday(day)),
        _ => ("month", |day| day - i64::from(civil(day).2) + 1),
    };
    let mut bars: Vec<(i64, u64)> = Vec::new();
    for (day, counts) in days {
        let (at, n) = (start(*day), counts.total("press"));
        match bars.last_mut() {
            Some((last, sum)) if *last == at => *sum += n,
            _ => bars.push((at, n)),
        }
    }
    let name = |day| {
        let (y, m, d) = civil(day);
        match per {
            "month" => format!("{} {y}", MONTHS[m as usize - 1]),
            _ => format!("{d} {}", MONTHS[m as usize - 1]),
        }
    };
    (per, bars.into_iter().map(|(at, n)| (name(at), n)).collect())
}
fn date(day: i64) -> String {
    let (y, m, d) = civil(day);
    format!("{d} {} {y}", MONTHS[m as usize - 1])
}

/// The report's own part: `days` are the range's, `range` its name.
pub fn tables(days: &[(i64, Day)], range: &str) -> String {
    let mut all = Day::default();
    for (_, day) in days {
        all.merge(day);
    }
    let (first, last) = match days {
        [(first, _), .., (last, _)] => (*first, *last),
        [(only, _)] => (*only, *only),
        [] => (0, 0),
    };
    let mut out = format!(
        "# What VibeConsole knows about you\n\nTime: {range} ({} to {}). VibeConsole counted this on your computer: counts and names only, never the text you type, send or say.\n\n",
        date(first),
        date(last)
    );
    let presses = all.total("press");
    if all.0.is_empty() {
        return out
            + "Nothing was counted in this time. Use VibeConsole for a while, or choose a longer range.\n";
    }
    let none = String::new;
    let number = |name: &str, n: u64| [name.to_owned(), n.to_string(), none()];
    out += "## Summary\n\n";
    out += &table(
        ["What", "Count", ""],
        [
            number("Presses", presses),
            number("Keys typed for you", all.total("keys")),
            number("Prompts sent to agents", all.total("prompt")),
            number("Agents answered", all.total("answered")),
        ],
    );
    let (per, bars) = activity(days);
    let most = bars.iter().map(|(_, n)| *n).max().unwrap_or(0).max(1);
    let names = bars.iter().map(|(name, _)| format!("\"{name}\""));
    let counts = bars.iter().map(|(_, n)| n.to_string());
    out += &format!(
        "\n## Activity\n\n```mermaid\nxychart-beta\n  title \"Presses per {}\"\n  x-axis [{}]\n  y-axis \"Presses\" 0 --> {most}\n  bar [{}]\n```\n\n",
        per.trim_end_matches(" from"),
        names.collect::<Vec<_>>().join(", "),
        counts.collect::<Vec<_>>().join(", ")
    );
    let mut first = per.to_owned();
    first[..1].make_ascii_uppercase();
    let rows = bars.iter().map(|(name, n)| number(name, *n));
    out += &table([&first, "Presses", ""], rows);

    let families = all.families();
    let fired = all.total("family");
    if fired > 0 {
        out += "\n## Actions by family\n\n";
        out += &pie(
            "Actions by family",
            families.iter().map(|(f, n, _)| (*f, *n)),
        );
        let rows = families.iter().map(|(family, n, _)| {
            let share = format!("{}%", n * 100 / fired);
            [cell(family), n.to_string(), share]
        });
        out += &table(["Family", "Count", "Share"], rows);
        for (family, _, rows) in &families {
            out += &format!("\n### {}\n\n", cell(family));
            let rows = rows.iter().map(|(word, n)| number(&cell(word), *n));
            out += &table(["What fired", "Count", ""], rows);
        }
    }
    if presses > 0 {
        out += "\n## Most-used controls\n\n";
        let rows = all.most("press").into_iter().map(|(control, n)| {
            let fired = all.fired_by(control);
            let what = fired.iter().map(|(w, n)| format!("{} ×{n}", cell(w)));
            let what = what.collect::<Vec<_>>().join(", ");
            [cell(control), n.to_string(), what]
        });
        out += &table(["Control", "Presses", "What it fired"], rows);
    }
    let prompts = all.most("prompt");
    if !prompts.is_empty() {
        out += "\n## Prompts\n\n";
        let rows = prompts.iter().map(|(name, n)| number(&cell(name), *n));
        out += &table(["Prompt", "Sent", ""], rows);
    }
    let projects = all.most("project");
    if !projects.is_empty() {
        out += "\n## Projects\n\nPresses while the project was the current one.\n\n";
        out += &pie("Presses by project", projects.iter().copied());
        let rows = projects.iter().map(|(name, n)| {
            let sent = all.of("project-prompt").find(|(p, _)| p == name);
            [
                cell(name),
                n.to_string(),
                sent.map_or(0, |(_, n)| n).to_string(),
            ]
        });
        out += &table(["Project", "Presses", "Prompts sent"], rows);
    }
    out
}

/// The agent's part of its `reply`: from the first heading on, both there and in order.
pub fn findings(reply: &str) -> Result<String> {
    let text = reply
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect::<String>();
    let at = |heading: &str| {
        let mut from = 0;
        for line in text.split_inclusive('\n') {
            if line.trim_end() == heading {
                return Some(from);
            }
            from += line.len();
        }
        None
    };
    let (Some(first), Some(second)) = (at(FINDINGS[0]), at(FINDINGS[1])) else {
        return Err(format!(
            "the reply has no \"{}\" and \"{}\" parts",
            FINDINGS[0], FINDINGS[1]
        )
        .into());
    };
    if second < first || text.len() - first > 64 * 1024 {
        return Err("the reply's parts are out of order or longer than 64 KiB".into());
    }
    let mut part = text[first..].trim_end();
    // A reply wrapped whole in a code block ends with that block's fence.
    if part.lines().filter(|l| l.starts_with("```")).count() % 2 == 1 {
        part = part.trim_end_matches('`').trim_end();
    }
    Ok(format!("{part}\n"))
}

/// What a Plannotator review decided, by its one line of JSON and its exit status, which have to
/// agree (`plannotator annotate --gate --json --require-approval`, 0.29.24). `Ok(None)`: approved;
/// `Ok(Some(why))`: not, with the feedback.
pub fn review(code: Option<i32>, out: &str, err: &str) -> Result<Option<String>> {
    if code == Some(2) || out.trim().is_empty() {
        let why = err.trim().lines().last().unwrap_or("it said nothing");
        return Err(format!("Plannotator review: {why}").into());
    }
    let said: serde_json::Value = serde_json::from_str(out.trim())
        .map_err(|e| format!("Plannotator review: its answer can't be read ({e})"))?;
    let feedback = (said["feedback"].as_str().unwrap_or_default()).trim();
    match (said["decision"].as_str(), code) {
        (Some("approved"), Some(0)) => Ok(None),
        (Some("annotated"), Some(1)) => Ok(Some(format!("Your notes:\n{feedback}"))),
        (Some("dismissed"), Some(1)) => {
            let notes = match feedback {
                "" => String::new(),
                notes => format!(". Your notes:\n{notes}"),
            };
            Ok(Some(format!(
                "The review was closed without approval{notes}"
            )))
        }
        (decision, _) => Err(format!(
            "Plannotator review: its decision ({}) and exit status ({}) don't agree",
            decision.unwrap_or("none"),
            code.map_or("none".into(), |c| c.to_string())
        )
        .into()),
    }
}
