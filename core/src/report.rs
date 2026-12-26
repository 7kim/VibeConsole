//! v9 ticket 18: "What do you know about me?": the usage counts as a Markdown report. VibeConsole
//! writes every number, in tables and Mermaid charts; an agent only adds words after them.

use crate::Result;
use crate::mappings::{
    Config, Context, Input, Mapping, note_gesture, physical_name, program_label,
};
use crate::usage::{Day, civil, day_of, fired_key, weekday, word, words};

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
/// The columns that hold a number.
const NUMBERS: [&str; 5] = ["Count", "Presses", "Sent", "Prompts sent", "Before"];
fn table(head: &[&str], rows: impl IntoIterator<Item = Vec<String>>) -> String {
    let line = |cells: Vec<String>| format!("| {} |\n", cells.join(" | "));
    let mut out = line(head.iter().map(|h| (*h).to_owned()).collect());
    let side = |h: &&str| if NUMBERS.contains(h) { "---:" } else { "---" };
    out += &line(head.iter().map(|h| side(h).to_owned()).collect());
    rows.into_iter().for_each(|row| out += &line(row));
    out
}
/// v9 ticket 159: the counts of the range before, when they can be compared.
struct Compared<'a>(Option<&'a Day>);
impl Compared<'_> {
    fn head<'h>(&self, head: &[&'h str]) -> Vec<&'h str> {
        let more: &[&str] = if self.0.is_some() {
            &["Before", "Change"]
        } else {
            &[]
        };
        [head, more].concat()
    }
    /// `cells` with what changed: `n` now, and how many `of` finds in the range before.
    fn row(&self, mut cells: Vec<String>, n: u64, of: impl Fn(&Day) -> u64) -> Vec<String> {
        if let Some(before) = self.0.map(of) {
            cells.extend([before.to_string(), change(n, before)]);
        }
        cells
    }
}
fn change(now: u64, before: u64) -> String {
    let (word, by) = match now.cmp(&before) {
        std::cmp::Ordering::Equal => return "same".into(),
        _ if before == 0 => return "new".into(),
        std::cmp::Ordering::Greater => ("up", now - before),
        std::cmp::Ordering::Less => ("down", before - now),
    };
    match by * 100 / before {
        0 => format!("{word} less than 1%"),
        percent => format!("{word} {percent}%"),
    }
}
/// `now`, then with 0 each name only `before` has.
fn with_gone<T: Clone + PartialEq>(
    now: impl IntoIterator<Item = (T, u64)>,
    before: impl IntoIterator<Item = (T, u64)>,
) -> Vec<(T, u64)> {
    let mut all = now.into_iter().collect::<Vec<_>>();
    for (name, _) in before {
        if !all.iter().any(|(n, _)| *n == name) {
            all.push((name, 0));
        }
    }
    all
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
pub fn date(day: i64) -> String {
    let (y, m, d) = civil(day);
    format!("{d} {} {y}", MONTHS[m as usize - 1])
}

fn sum(days: &[(i64, Day)]) -> Day {
    let mut all = Day::default();
    days.iter().for_each(|(_, day)| all.merge(day));
    all
}
/// What fired in `family`, with its counts.
fn fired_in(day: &Day, family: &str) -> Vec<(String, u64)> {
    (day.families().into_iter().find(|(f, ..)| *f == family)).map_or(Vec::new(), |(.., rows)| rows)
}

/// The report's own part: `days` are the range's, `range` its name; `before`: the days just before
/// it, or why they can't be compared (None: nothing is before all time); `config` and the Akai's
/// verified `program`: what is assigned, for what wasn't used.
pub fn tables(
    days: &[(i64, Day)],
    range: &str,
    before: Option<std::result::Result<&[(i64, Day)], &str>>,
    config: &Config,
    program: Option<&(Context, crate::feedback::Payload)>,
) -> String {
    let all = sum(days);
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
    if all.0.is_empty() {
        // An empty range is when every assignment is unused, so still list them.
        out += "Nothing was counted in this time. Use VibeConsole for a while, or choose a longer range.\n";
        out += &unused(&all, first, config, program);
        return out;
    }
    // Its names have to be known on both sides: a share of them would read as a rise.
    let earlier = before.map(|before| {
        let before = before?;
        match () {
            () if before.iter().all(|(_, day)| day.0.is_empty()) => Err("nothing was counted then"),
            () if before.iter().chain(days).any(|(_, day)| day.unnamed()) => {
                Err("some of it was counted before VibeConsole kept the names of what fired")
            }
            () => Ok((before[0].0, before[before.len() - 1].0, sum(before))),
        }
    });
    match &earlier {
        None => {}
        Some(Err(why)) => {
            out +=
                &format!("This time can't be compared with the same length before it: {why}.\n\n");
        }
        Some(Ok((from, to, _))) => {
            out += &format!(
                "\"Before\" is the same length of time just before it ({} to {}). The last day isn't over yet.\n\n",
                date(*from),
                date(*to)
            );
        }
    }
    let gone = Day::default();
    let earlier = earlier.and_then(|e| e.ok()).map(|(.., day)| day);
    let compared = Compared(earlier.as_ref());
    let earlier = earlier.as_ref().unwrap_or(&gone);
    let number = |name: &str, n: u64| vec![name.to_owned(), n.to_string()];
    out += "## Summary\n\n";
    let rows = [
        ("Presses", "press"),
        ("Keys typed for you", "keys"),
        ("Prompts sent to agents", "prompt"),
        ("Agents answered", "answered"),
    ];
    out += &table(
        &compared.head(&["What", "Count"]),
        rows.map(|(name, kind)| {
            let n = all.total(kind);
            compared.row(number(name, n), n, |day| day.total(kind))
        }),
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
    let mut heading = per.to_owned();
    heading[..1].make_ascii_uppercase();
    let rows = bars.iter().map(|(name, n)| number(name, *n));
    out += &table(&[&heading, "Presses"], rows);

    let families = with_gone(all.most("family"), earlier.most("family"));
    let fired = all.total("family");
    if !families.is_empty() {
        out += "\n## Actions by family\n\n";
        if fired > 0 {
            out += &pie("Actions by family", families.iter().copied());
        }
        let rows = families.iter().map(|(family, n)| {
            let share = format!("{}%", n * 100 / fired.max(1));
            let cells = vec![cell(family), n.to_string(), share];
            compared.row(cells, *n, |day| count(day, "family", family))
        });
        out += &table(&compared.head(&["Family", "Count", "Share"]), rows);
        for (family, _) in &families {
            out += &format!("\n### {}\n\n", cell(family));
            let before = fired_in(earlier, family);
            let rows = with_gone(fired_in(&all, family), before.iter().cloned());
            let rows = rows.iter().map(|(word, n)| {
                let was = before
                    .iter()
                    .find(|(w, _)| w == word)
                    .map_or(0, |(_, n)| *n);
                compared.row(number(&cell(word), *n), *n, |_| was)
            });
            out += &table(&compared.head(&["What fired", "Count"]), rows);
        }
    }
    let controls = with_gone(all.most("press"), earlier.most("press"));
    if !controls.is_empty() {
        out += "\n## Most-used controls\n\n";
        let rows = controls.into_iter().map(|(control, n)| {
            let fired = all.fired_by(control);
            let what = fired.iter().map(|(w, n)| format!("{} ×{n}", cell(w)));
            let what = what.collect::<Vec<_>>().join(", ");
            let cells = vec![cell(control), n.to_string(), what];
            compared.row(cells, n, |day| count(day, "press", control))
        });
        out += &table(
            &compared.head(&["Control", "Presses", "What it fired"]),
            rows,
        );
    }
    out += &unused(&all, first, config, program);
    if days.iter().any(|(_, day)| day.unnamed()) {
        out += "\nPart of this time was counted before VibeConsole kept the names of what fired: use from then can't be seen here.\n";
    }
    let prompts = all.most("prompt");
    if !prompts.is_empty() {
        out += "\n## Prompts\n\n";
        let rows = prompts.iter().map(|(name, n)| number(&cell(name), *n));
        out += &table(&["Prompt", "Sent"], rows);
    }
    let projects = all.most("project");
    if !projects.is_empty() {
        out += "\n## Projects\n\nPresses while the project was the current one.\n\n";
        out += &pie("Presses by project", projects.iter().copied());
        let rows = projects.iter().map(|(name, n)| {
            let sent = count(&all, "project-prompt", name);
            vec![cell(name), n.to_string(), sent.to_string()]
        });
        out += &table(&["Project", "Presses", "Prompts sent"], rows);
    }
    out
}
fn count(day: &Day, kind: &str, key: &str) -> u64 {
    day.of(kind).find(|(k, _)| *k == key).map_or(0, |(_, n)| n)
}

/// v9 ticket 159: an assignment, and how the counts know it.
struct Assigned<'a> {
    place: String,
    mapping: &'a Mapping,
    /// The control's name as shown.
    name: String,
    /// The names a press of it was counted under.
    names: Vec<String>,
    /// Its MIDI identity, counted with the reason in brackets while it had no position.
    raw: Option<String>,
    words: Vec<String>,
    /// A knob or pad whose position isn't known here: which one a count is of can't be told. How
    /// a position starts, how long the rest of it is, and what follows (a direction, a gesture).
    unplaced: Option<(&'static str, usize, &'static str)>,
}
impl<'a> Assigned<'a> {
    fn new(
        place: String,
        mapping: &'a Mapping,
        config: &Config,
        program: Option<&(Context, crate::feedback::Payload)>,
    ) -> Self {
        let at = |program| {
            physical_name(
                mapping.control,
                Some(mapping.input),
                mapping.context,
                program,
            )
        };
        let named = matches!(mapping.input, Input::Joystick { .. } | Input::Pedal)
            || mapping.label.starts_with("Knob ");
        let mut names = Vec::new();
        names.extend(named.then(|| mapping.label.clone()));
        names.extend(mapping.learned_name(program));
        names.extend(at(program).ok());
        let raw = (at(None).err()).and_then(|raw| Some(raw.split_once(" (")?.0.to_owned()));
        let side = match mapping.control.direction {
            1 => " increase",
            -1 => " decrease",
            _ => "",
        };
        let unplaced = match mapping.control.message {
            _ if !names.is_empty() => None,
            crate::Message::Cc => Some(("Knob ", "1".len(), side)),
            crate::Message::Note => Some(("Bank ", "A Pad 1".len(), note_gesture(mapping.control))),
            _ => None,
        };
        let name =
            (names.last().or(raw.as_ref())).map_or_else(|| mapping.name(program), String::clone);
        Self {
            place,
            mapping,
            name,
            names,
            raw,
            words: words(mapping, config),
            unplaced,
        }
    }
    /// Whether count `key` (kind `control`) can be of this one.
    fn fired(&self, key: &str) -> bool {
        self.words.iter().any(|word| {
            let of = |control: &str| fired_key(control, word) == key;
            let split = key.split_once(" → ").filter(|(_, w)| w == word);
            self.names.iter().any(|name| of(name))
                || split.is_some_and(|(control, _)| {
                    let raw = control.split_once(" (").map(|(raw, _)| raw);
                    let program = program_label(self.mapping.context); // the reason names it
                    raw.is_some() && raw == self.raw.as_deref() && control.contains(&program)
                        || self.unplaced.is_some_and(|(start, len, after)| {
                            let place = control.strip_prefix(start);
                            place.and_then(|place| place.get(len..)) == Some(after)
                        })
                })
        })
    }
}
/// v9 ticket 159: what is assigned and wasn't used, from `since` on; and what the counts, which
/// don't keep the program or layer, can't give to one assignment.
fn unused(
    all: &Day,
    since: i64,
    config: &Config,
    program: Option<&(Context, crate::feedback::Payload)>,
) -> String {
    let default = config
        .mappings
        .iter()
        .map(|m| (program_label(m.context), m));
    let own = (config.profiles.iter()).flat_map(|p| {
        let place = move |m: &Mapping| format!("profile {}, {}", p.name, program_label(m.context));
        p.mappings.iter().map(move |m| (place(m), m))
    });
    let assigned = (default.chain(own))
        .map(|(place, m)| Assigned::new(place, m, config, program))
        .collect::<Vec<_>>();
    if assigned.is_empty() {
        return String::new();
    }
    let counts = all.of("control").collect::<Vec<_>>();
    // ponytail: every count against every assignment; index by word if either list gets long.
    let of = |a: &Assigned| {
        (counts.iter().copied())
            .filter(|(key, _)| a.fired(key))
            .collect::<Vec<_>>()
    };
    let mut undated = false;
    let mut never = Vec::new();
    let mut shared: Vec<(&str, u64, Vec<&Assigned>)> = Vec::new();
    for a in &assigned {
        let fired = of(a);
        if fired.is_empty() {
            let saved = a.mapping.saved_at_ms.map(|ms| day_of(ms / 1000));
            undated |= saved.is_none();
            let new = saved.filter(|day| *day >= since);
            let new = new.map_or(String::new(), |day| {
                format!("may be new: saved {}", date(day))
            });
            never.push(
                [&a.place, &a.name, &word(a.mapping), &new]
                    .map(|c| cell(c))
                    .to_vec(),
            );
        }
        for (key, n) in fired {
            match shared.iter_mut().find(|(k, ..)| *k == key) {
                Some((.., who)) => who.push(a),
                None => shared.push((key, n, vec![a])),
            }
        }
    }
    let mut out = "\n## Assigned but not used\n\n".to_owned();
    match never.is_empty() {
        true => out += "Every assignment fired, or shares its count with one that did.\n",
        false => out += &table(&["Where", "Control", "Action", "Note"], never),
    }
    if undated {
        out += "\nAn assignment without a note may still be new: not every one has the day it was made.\n";
    }
    // One whose every count could be another's too: nothing says that it was this one.
    let sure = |a: &Assigned| {
        (shared.iter()).any(
            |(.., who)| matches!(who[..], [only] if std::ptr::eq(only, a) && a.unplaced.is_none()),
        )
    };
    let unsure = (shared.iter())
        .filter(|(.., who)| who.iter().any(|a| !sure(a)))
        .map(|(key, n, who)| {
            let (control, word) = key.split_once(" → ").unwrap_or((key, ""));
            let places = who.iter().map(|a| match a.unplaced {
                None => a.place.clone(),
                Some(_) => format!("{} ({})", a.place, a.name),
            });
            let places = places.collect::<Vec<_>>().join(" or ");
            vec![cell(control), n.to_string(), cell(word), cell(&places)]
        })
        .collect::<Vec<_>>();
    if !unsure.is_empty() {
        out += "\nThese fired, but the counts don't say in which program, layer or profile, so any but one of the places may be unused:\n\n";
        out += &table(
            &["Control", "Count", "Action", "Where it is assigned"],
            unsure,
        );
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
