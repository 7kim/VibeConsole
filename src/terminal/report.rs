//! v9 ticket 18: "What do you know about me?": the usage report, written in a folder you choose,
//! then read, reviewed, and sent to an agent only when you say Send.

use super::*;
use crate::actions::{Action, Target};
use crate::usage::{RANGES, all_time, load, today};
use vibeconsole_core::report::{FINDINGS, date, findings, review, tables};

/// What a program that may take as long as the person needs said when it ended.
pub(super) struct Ran {
    pub code: Option<i32>,
    pub out: String,
    pub err: String,
}

/// 0 AI and 9 Insights › What do you know about me?
pub(super) fn ask_report(ui: &mut impl Ui, path: &Path) -> Result<()> {
    ui.set_asking(None); // it reads the counts, never a project
    let Some(usage) = ui.usage_dir() else {
        let title = "No usage counted yet: use VibeConsole for a while first.";
        return choose(ui, title, &strings(&["Back"])).map(drop);
    };
    let kept = usage.parent().unwrap_or(&usage).join("last-report.txt");
    let last = (std::fs::read_to_string(&kept).ok())
        .map(|text| PathBuf::from(text.trim_end_matches('\n')))
        .filter(|file| file.is_file());
    if let Some(last) = last {
        let rows = ["New report".into(), format!("Open {}", last.display())];
        match choose(ui, "What do you know about me?", &rows)? {
            Some(0) => {}
            Some(_) => return report_menu(ui, path, &last, ""),
            None => return Ok(()),
        }
    }
    let ranges = RANGES.map(|(name, _)| name);
    let Some(row) = choose_at(
        ui,
        "Which time should the report cover?",
        &strings(&ranges),
        2,
    )?
    else {
        return Ok(());
    };
    let (range, count) = RANGES[row];
    let count = if count == 0 {
        all_time(&usage, today())
    } else {
        count
    };
    let (days, notices) = load(&usage, today(), count);
    let config = mappings::load_config(path)?;
    // v9 ticket 159: the same length just before it; before all time there is nothing.
    let (before, unread) = load(&usage, today() - count, count);
    let counted_for = all_time(&usage, today());
    let why = match (notices.first(), unread.first()) {
        (None, None) if counted_for < 2 * count => Some(format!(
            "VibeConsole began counting on {}",
            date(today() - counted_for + 1)
        )),
        (None, None) => None,
        _ => Some("one of the days can't be read".into()),
    };
    let before = (RANGES[row].1 > 0).then(|| match &why {
        Some(why) => Err(why.as_str()),
        None => Ok(&before[..]),
    });
    let mut text = tables(&days, range, before, &config, ui.program().as_ref());
    if !notices.is_empty() {
        text += "\nSome of this time's counts can't be read, so what was used then may be listed as not used.\n";
    }
    let agent = config.look.default_agent;
    let counted = days.iter().any(|(_, day)| !day.0.is_empty());
    let mut asks = false;
    if counted {
        let title = format!(
            "Who writes the report?\n\nVibeConsole writes the tables and charts itself. {agent} can add what stands out and recommendations. It then gets those tables through your own login: the names of your controls, programs, shortcuts, prompts, sequences, apps, agents and projects, each with its count, now and in the time before. It also gets what is on each control, in the same words. Never prompt text, typed or spoken text, commands, links or folders. Asked every time."
        );
        let rows = [
            "VibeConsole alone: send nothing".into(),
            format!("Also ask {agent}: send it the tables"),
        ];
        match question(ui, &title, &rows)? {
            Some(row) => asks = row == 1,
            None => return Ok(()),
        }
    }
    let Some(folder) = pick_folder(ui, path, &config)? else {
        return Ok(());
    };
    let file = new_file(Path::new(&folder), today())?;
    // Saved before the agent is asked: whatever it does, the tables stay.
    if let Err(error) = crate::actions::write_atomic(&file, &text) {
        let _ = std::fs::remove_file(&file); // the empty one made just now
        return Err(stage(Stage::FileIo)(error));
    }
    let mut said = notices.first().cloned().unwrap_or_default();
    if let Err(error) = crate::actions::write_atomic(&kept, &format!("{}\n", file.display())) {
        said = format!("file I/O: the report is saved, its place isn't remembered: {error}");
    }
    if asks {
        ui.draw("Asking your agent… this can take a minute. The tables are saved already.")?;
        let request = format!(
            "Write the two last parts of this report about how its reader uses VibeConsole, which maps an Akai MPK mini and an Xbox controller to keys, prompts and apps. Reply with only `{}` and then `{}`.\n\n{text}\nWhat is on each control now:\n{}",
            FINDINGS[0],
            FINDINGS[1],
            assignments(&config)
        );
        let part = ask(ui, path, AskKind::Report, &request).and_then(|reply| {
            findings(&reply).map_err(|e| format!("validation: {agent}: {e}").into())
        });
        match part {
            Ok(part) => {
                let text = read(&file)? + &format!("\n{part}"); // with what was edited meanwhile
                crate::actions::write_atomic(&file, &text).map_err(stage(Stage::FileIo))?;
            }
            Err(error) => said = format!("Only the tables are saved: {error}"),
        }
    }
    report_menu(ui, path, &file, &said)
}

/// Every assignment in the words the counts use: its program or profile, control and action.
fn assignments(config: &mappings::Config) -> String {
    let line = |place: &str, m: &Mapping| {
        let word = crate::usage::word(m);
        format!("- {place}: {}: {word}\n", m.control.label())
    };
    let default = (config.mappings.iter()).map(|m| line(&mappings::program_label(m.context), m));
    let own = (config.profiles.iter()).flat_map(|p| {
        p.mappings
            .iter()
            .map(|m| line(&format!("profile {}", p.name), m))
    });
    default.chain(own).collect()
}

/// The folder a report goes to: the current project's, Documents, home, or one typed now.
fn pick_folder(ui: &mut impl Ui, path: &Path, config: &mappings::Config) -> Result<Option<String>> {
    let project = crate::projects::current(path, config).map(|p| p.folder.clone());
    let home = ui.lookup_env().1;
    let mut folders = (project.into_iter())
        .filter_map(|folder| existing_directory(&folder, config).ok())
        .collect::<Vec<_>>();
    for folder in home.iter().flat_map(|h| [h.join("Documents"), h.clone()]) {
        folders.extend(folder.to_str().filter(|_| folder.is_dir()).map(Into::into));
    }
    folders.dedup();
    let rows = [folders.clone(), strings(&["Another folder…"])].concat();
    let Some(row) = choose(ui, "Which folder does the report go to?", &rows)? else {
        return Ok(None);
    };
    if let Some(folder) = folders.get(row) {
        return Ok(Some(folder.clone()));
    }
    let title = "Folder for the report (absolute path or ${NAME})";
    let Some(folder) = text_entry(ui, title, "")? else {
        return Ok(None);
    };
    existing_directory(folder.trim(), config).map(Some)
}

/// A new empty file for today's report: `-2`, `-3`… when there is one, which is never replaced.
fn new_file(folder: &Path, day: i64) -> Result<PathBuf> {
    let (y, m, d) = crate::usage::civil(day);
    for n in 1..1000 {
        let more = if n == 1 {
            String::new()
        } else {
            format!("-{n}")
        };
        let file = folder.join(format!("vibeconsole-report-{y}-{m:02}-{d:02}{more}.md"));
        match std::fs::File::create_new(&file) {
            Ok(_) => return Ok(file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("file I/O: {}: {e}", file.display()).into()),
        }
    }
    Err(format!(
        "file I/O: too many reports of today in {}",
        folder.display()
    )
    .into())
}

/// A saved report: read it, have it reviewed, export it, or send it.
fn report_menu(ui: &mut impl Ui, path: &Path, file: &Path, said: &str) -> Result<()> {
    let name = file
        .to_str()
        .ok_or("file I/O: the report's path isn't UTF-8")?;
    let (mut said, mut at) = (said.to_owned(), 0);
    loop {
        let path_var = ui.lookup_env().0;
        let missing = |tool: &str| match mappings::executable_on_path(&path_var, tool) {
            true => String::new(),
            false => format!(" · unavailable: {tool} is not installed"),
        };
        let rows = [
            "Read it here".into(),
            "Approve and send to an agent…".into(),
            format!("Review with Plannotator{}", missing("plannotator")),
            format!("Save the charts as SVG{}", missing("mmdc")),
            "Ask a Claude Code agent for a private web page of it…".into(),
            "Back".into(),
        ];
        let title = match said.is_empty() {
            true => format!("Report saved: {name}"),
            false => format!("Report saved: {name}\n\n{said}"),
        };
        let Some(row) = choose_at(ui, &title, &rows, at)? else {
            return Ok(());
        };
        at = row;
        let result = match row {
            0 => read_report(ui, file).map(|()| None),
            1 => approve(ui, path, file).map(Some),
            2 => plannotator(ui, path, file, name).map(Some),
            3 => charts(ui, file, name).map(Some),
            4 => {
                let text = format!(
                    "Publish the Markdown report {name} as a web page (an artifact) that only I can open, with its tables and Mermaid charts, and give me its link. If you have no tool that publishes one, say so and publish nothing anywhere else."
                );
                pick_agent(ui, path, true)
                    .and_then(|agent| send(ui, agent, &text))
                    .map(Some)
            }
            _ => return Ok(()),
        };
        said = match result {
            Ok(line) => line.unwrap_or_default(),
            Err(error) => error.to_string(),
        };
    }
}
fn read(file: &Path) -> Result<String> {
    std::fs::read_to_string(file).map_err(|e| format!("file I/O: {}: {e}", file.display()).into())
}
fn read_report(ui: &mut impl Ui, file: &Path) -> Result<()> {
    let width = ui.width().saturating_sub(6);
    let text = read(file)?;
    let lines = (text.lines()).flat_map(|line| match line.trim().is_empty() {
        true => vec![String::new()],
        false => crate::screen::wrap(line, width),
    });
    choose(ui, "The report · Esc: back", &lines.collect::<Vec<_>>()).map(drop)
}

/// Approve: which agent, an extra prompt, then Send. Until Send nothing leaves.
fn approve(ui: &mut impl Ui, path: &Path, file: &Path) -> Result<String> {
    let recommends = read(file)?
        .lines()
        .any(|line| line.trim_end() == FINDINGS[1]);
    let agent = pick_agent(ui, path, false)?;
    if agent.is_none() {
        return send(ui, None, "");
    }
    let title = "Extra prompt for the agent (optional)";
    let Some(extra) = text_entry(ui, title, "")? else {
        return Ok("Nothing sent".into());
    };
    let act = match recommends {
        true => {
            "Read it, then carry out its recommendations. Ask me before anything I could regret."
        }
        false => "Read it, then tell me what I could improve. Change nothing yet.",
    };
    let act = match extra.trim() {
        "" => act.to_owned(),
        extra => format!("{act}\n{extra}"),
    };
    let text = format!(
        "I approved this report about how I use VibeConsole: {}\n{act}",
        file.display()
    );
    send(ui, agent, &text)
}
/// An agent of 3 Agents; `claude`: only Claude Code's.
fn pick_agent(ui: &mut impl Ui, path: &Path, claude: bool) -> Result<Option<String>> {
    let mut config = mappings::load_config(path)?;
    if claude {
        (config.agents).retain(|a| a.launch.split_whitespace().next() == Some("claude"));
    }
    let agents = (prompt_targets(path, &config, None).into_iter())
        .filter_map(|target| match target {
            Target::Agent(name) => config.agents.iter().find(|a| a.name == name),
            _ => None,
        })
        .collect::<Vec<_>>();
    if agents.is_empty() {
        let kind = if claude { "Claude Code agent" } else { "agent" };
        return Err(format!("Nothing sent: 3 Agents has no {kind}; add one there").into());
    }
    let rows = (agents.iter())
        .map(|a| match config.project_of(a) {
            Some(project) => format!("{} · {} · {}", a.name, ui.agent_words(a), project.name),
            None => format!("{} · {}", a.name, ui.agent_words(a)),
        })
        .collect::<Vec<_>>();
    let row = choose(ui, "Which agent gets it?", &rows)?;
    Ok(row.map(|row| agents[row].name.clone()))
}
/// `text` to `agent`, once Send is chosen.
fn send(ui: &mut impl Ui, agent: Option<String>, text: &str) -> Result<String> {
    let Some(agent) = agent else {
        return Ok("Nothing sent".into());
    };
    let title = format!("Send this to {agent}?\n\n{text}");
    if question(ui, &title, &strings(&["Cancel", "Send"]))? != Some(1) {
        return Ok("Nothing sent".into());
    }
    ui.submit(Action::PromptOwn {
        file: crate::actions::REPORT.into(),
        target: Target::Agent(agent.clone()),
        enter: true,
        text: text.into(),
    })?;
    Ok(format!(
        "Sending to {agent}; the status line says how it went"
    ))
}

/// Plannotator's strict review: only its approval opens the agent picker.
fn plannotator(ui: &mut impl Ui, path: &Path, file: &Path, name: &str) -> Result<String> {
    let before = read(file)?;
    let args = [
        "plannotator",
        "annotate",
        name,
        "--gate",
        "--json",
        "--require-approval",
    ];
    let waiting = "Plannotator review · it opens in your browser · waiting for your decision there";
    let Some(ran) = (ui.run_tool(waiting, &args))
        .map_err(|e| format!("Plannotator review: {e}; the report is still here"))?
    else {
        return Ok("Plannotator review stopped: nothing was approved".into());
    };
    match review(ran.code, &ran.out, &ran.err)? {
        Some(why) => Ok(why),
        None if read(file)? != before => Ok(
            "The report changed while it was reviewed: review it again before it is sent".into(),
        ),
        None => approve(ui, path, file),
    }
}
/// The report's charts as SVG files beside it, by Mermaid's own CLI (`<name>-1.svg`, …).
fn charts(ui: &mut impl Ui, file: &Path, name: &str) -> Result<String> {
    if !read(file)?.contains("```mermaid") {
        return Ok("The report has no charts".into());
    }
    let svg = file.with_extension("svg");
    let out = svg.to_str().ok_or("file I/O: the path isn't UTF-8")?;
    let ran = ui
        .run_tool("Drawing the charts…", &["mmdc", "-i", name, "-o", out])
        .map_err(|e| format!("Chart drawing: {e}; the report is still here"))?;
    let base = file.with_extension("");
    match ran {
        None => Ok("Chart drawing stopped".into()),
        Some(ran) if ran.code == Some(0) => {
            Ok(format!("Charts saved: {}-1.svg, …", base.display()))
        }
        Some(ran) => {
            let why = ran
                .err
                .lines()
                .chain(ran.out.lines())
                .find(|l| !l.trim().is_empty());
            let why = why.unwrap_or("mmdc failed");
            Err(format!("Chart drawing: {why}; the report is still here").into())
        }
    }
}

impl Terminal {
    /// Runs `args` for as long as it takes while the session goes on; Esc stops it (None).
    #[cfg_attr(test, allow(dead_code))]
    pub(super) fn wait_for_tool(&mut self, waiting: &str, args: &[&str]) -> Result<Option<Ran>> {
        use std::io::Read;
        use std::process::Stdio;
        use vibeconsole_core::system::process;
        // Its own group: Stop also ends what it started (mmdc's browser).
        let mut child = process::on_its_own(&mut vibeconsole_core::program(args[0]))
            .args(&args[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("{}: {e}", args[0]))?;
        // Read as it comes: a browser it opened may keep a pipe open after it ends.
        let pipe = |from: Option<Box<dyn Read + Send>>| {
            let text = Arc::new(std::sync::Mutex::new(Vec::new()));
            let kept = text.clone();
            let reader = std::thread::spawn(move || {
                let (Some(mut from), mut part) = (from, [0; 4096]) else {
                    return;
                };
                while let Ok(n @ 1..) = from.read(&mut part) {
                    let mut text = kept.lock().unwrap();
                    let room = (1usize << 20).saturating_sub(text.len());
                    text.extend_from_slice(&part[..n.min(room)]);
                }
            });
            (text, reader)
        };
        let out = pipe(child.stdout.take().map(|p| Box::new(p) as _));
        let err = pipe(child.stderr.take().map(|p| Box::new(p) as _));
        let screen = format!("{waiting}\n> Stop (Esc)");
        let ended = (|| -> Result<Option<std::process::ExitStatus>> {
            self.draw(&screen)?;
            loop {
                if let Some(status) = child.try_wait()? {
                    return Ok(Some(status));
                }
                if let Some(Key::Escape | Key::Enter) = self.key()? {
                    return Ok(None);
                }
                self.draw_frame(&screen)?;
            }
        })();
        if !matches!(ended, Ok(Some(_))) {
            process::kill_group(&child);
            let _ = child.wait();
        }
        let Some(status) = ended? else {
            return Ok(None);
        };
        let text =
            |(text, reader): (Arc<std::sync::Mutex<Vec<u8>>>, std::thread::JoinHandle<()>)| {
                let end = Instant::now() + Duration::from_secs(1);
                while !reader.is_finished() && Instant::now() < end {
                    std::thread::sleep(Duration::from_millis(5));
                }
                String::from_utf8_lossy(&text.lock().unwrap()).into_owned()
            };
        Ok(Some(Ran {
            code: status.code(),
            out: text(out),
            err: text(err),
        }))
    }
}
