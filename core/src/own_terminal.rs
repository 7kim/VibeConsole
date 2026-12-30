//! v9 ticket 191: which terminal of tmux, herdr or Rex this agent session runs in, and by what
//! name VibeConsole finds that same terminal again. A variable only says where to look: a tmux
//! started in there hands its own to every pane. The first process of the terminal proves it.
//! Everything here is only read.
use crate::Result;
use crate::actions::strings;
use crate::mappings::{Agent, Host};
use serde_json::Value;

/// Where a session runs, as an agent is saved.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub host: Host,
    /// Its tmux window, its name in herdr or its session in Rex.
    pub window: String,
    /// What to say before it is added: its window can lose the name it is found by.
    pub warning: Option<String>,
}
/// One call of a program, by its name; an answer that failed or came late is an error.
pub(crate) type Run<'a> = &'a mut dyn FnMut(&str, &[String]) -> Result<String>;
pub(crate) struct Here<'a> {
    /// The first process of this session's terminal.
    pub leader: u32,
    pub agents: &'a [Agent],
    pub var: &'a dyn Fn(&str) -> Option<String>,
    /// What a process was started with, as `NAME=value`.
    pub started_with: &'a dyn Fn(u32) -> Vec<Vec<u8>>,
}
pub(crate) const VARIABLES: [&str; 4] =
    ["TMUX_PANE", "HC_TERMINAL_ID", "HERDR_PANE_ID", "REX_BLOCK"];

impl Here<'_> {
    /// None: nothing says it runs in one of them. The error: its stage, and why it can't be added.
    pub(crate) fn place(&self, run: Run) -> Option<std::result::Result<Place, String>> {
        let mut unanswered = false;
        let place = self.look(&mut |program, args| {
            let said = run(program, args);
            let json = |said: &String| serde_json::from_str::<Value>(said).is_ok();
            unanswered |= !(said.as_ref()).is_ok_and(|said| program == "tmux" || json(said));
            said
        })?;
        Some(place.map_err(|why| {
            let stage = match unanswered && why.to_string() != OTHER_TMUX {
                true => "process",
                false => "validation",
            };
            let why = crate::status::one_line(&why.to_string());
            format!("{stage}: this session can't be added: {why}. Nothing changed")
        }))
    }
    fn look(&self, run: Run) -> Option<Result<Place>> {
        let [tmux, core, herdr, rex] = VARIABLES.map(|name| (self.var)(name));
        let on = |is: fn(Host) -> bool, window: String| {
            let host = Host::ALL.into_iter().find(|host| is(*host));
            let host = host.ok_or("no such place for an agent")?;
            Ok(Place {
                host,
                window,
                warning: None,
            })
        };
        let named = |host: Host| host.backend().named;
        let mut refused = None;
        // Whatever terminal this tmux was started in. One not found there may still be another's:
        // a server started from a tmux pane hands on that pane's variable, too.
        if tmux.is_some() {
            match in_tmux(self.leader, run) {
                Ok((window, warning)) => {
                    let place = on(|host| host.backend().windows, window);
                    return Some(place.map(|place| Place { warning, ..place }));
                }
                Err(why) => refused = Some(why),
            }
        }
        for (is, found) in [
            (
                named as fn(Host) -> bool,
                core.map(|at| self.in_core(&at, run)),
            ),
            (named, herdr.map(|pane| in_herdr(&pane, self.leader, run))),
            (
                crate::rex::is,
                rex.map(|block| {
                    let run = &mut |args: &[String]| run("rex", args);
                    crate::rex::own(&block, self.leader, self.started_with, run)
                }),
            ),
        ] {
            match found {
                Some(Ok(Some(window))) => return Some(on(is, window)),
                Some(Err(why)) => drop(refused.get_or_insert(why)),
                Some(Ok(None)) => {
                    refused.get_or_insert_with(|| {
                        "it doesn't run in a terminal of its own there".into()
                    });
                }
                None => {}
            }
        }
        refused.map(Err)
    }
    fn in_core(&self, at: &str, run: Run) -> Result<Option<String>> {
        // Its terminals keep these, and the login service doesn't have them.
        let set = |name| (self.var)(name).filter(|v| !v.is_empty() && v != "default");
        if let Some(name) = ["HC_SESSION", "HC_SOCKET"]
            .into_iter()
            .find(|n| set(n).is_some())
        {
            return Err(
                format!("it runs in a herdr of its own ({name}), not the usual one").into(),
            );
        }
        let known = (self.agents.iter()).filter(|a| a.host.backend().named);
        let known = known.map(|a| a.window.as_str()).collect::<Vec<_>>();
        crate::herdr::own(at, self.leader, &known, &mut |args| run("herdr-core", args))
    }
}

const OTHER_TMUX: &str =
    "it runs in tmux outside session vibe, and VibeConsole reaches only its own session vibe";
/// The window of session `vibe` a terminal is a pane of.
struct Window {
    id: String,
    name: String,
    panes: usize,
    /// v9 ticket 199: tmux, and the program in it, can rename it; false when tmux doesn't say.
    renamed_by: [bool; 2],
}
fn vibe_pane(leader: u32, run: Run) -> Result<Window> {
    let panes = "#{window_id}\t#{pane_pid}\t#{window_name}\t#{automatic-rename}\t#{allow-rename}";
    let args = strings(&["list-panes", "-s", "-t", "=vibe", "-F", panes]);
    let listed = run("tmux", &args).map_err(|e| {
        // tmux's own words for no such session, and for no server where VibeConsole looks.
        let none = ["can't find", "no server running", "error connecting to"];
        match none.iter().any(|none| e.to_string().contains(none)) {
            true => OTHER_TMUX.into(),
            false => format!("tmux gave no usable answer: {e}"),
        }
    })?;
    let panes = (listed.lines())
        .filter_map(|line| {
            // A window's name has no tab: tmux takes none.
            let mut parts = line.split('\t');
            let pane = (parts.next()?, parts.next()?, parts.next()?);
            Some((pane, [(); 2].map(|()| parts.next() == Some("1"))))
        })
        .collect::<Vec<_>>();
    let own = (panes.iter()).find(|((_, pid, _), _)| *pid == leader.to_string());
    let ((id, _, name), renamed_by) = own.ok_or(OTHER_TMUX)?;
    Ok(Window {
        id: (*id).to_owned(),
        name: (*name).to_owned(),
        panes: (panes.iter())
            .filter(|((window, ..), _)| window == id)
            .count(),
        renamed_by: *renamed_by,
    })
}
/// The name of the window of session `vibe` this terminal is in, also when it was split since:
/// whose hook this is.
pub(crate) fn vibe_window_of(leader: u32, run: Run) -> Option<String> {
    Some(vibe_pane(leader, run).ok()?.name)
}
/// v9 ticket 199: what to say of a window that can lose its name.
fn rename_warning(name: &str, renamed_by: [bool; 2]) -> Option<String> {
    let (who, fix) = match renamed_by {
        [false, false] => return None,
        [true, false] => ("tmux", "name the window yourself"),
        [false, true] => ("its program", "turn allow-rename off"),
        [true, true] => (
            "tmux or its program",
            "name the window yourself and turn allow-rename off",
        ),
    };
    Some(format!(
        "Warning: {who} can rename its tmux window {name}, and VibeConsole then no longer finds this agent. To keep the name, in tmux: {fix}. To call the window something else, do that before you add it."
    ))
}
/// The window of session `vibe` whose only pane this is, by the name that finds it, and what to
/// say of it.
fn in_tmux(leader: u32, run: Run) -> Result<(String, Option<String>)> {
    let Window {
        id,
        name,
        panes,
        renamed_by,
    } = vibe_pane(leader, run)?;
    if panes > 1 {
        return Err(format!(
            "its tmux window {name} is split, and a prompt goes to the pane in front there"
        )
        .into());
    }
    let tmux = &mut |args: &[&str]| Ok((true, run("tmux", &strings(args))?));
    match crate::actions::vibe_window(&name, tmux)? == Some(id) {
        true => {
            let warning = rename_warning(&name, renamed_by);
            Ok((name, warning))
        }
        false => {
            Err(format!("two windows in tmux session vibe are called {name}; rename one").into())
        }
    }
}

/// The agent's name in the older herdr, which finds it by that alone. None: another's terminal.
fn in_herdr(pane: &str, leader: u32, run: Run) -> Result<Option<String>> {
    if crate::herdr::core() {
        return Err("it runs in the older herdr, and VibeConsole uses herdr-core here".into());
    }
    if !crate::t3::valid_thread(pane) {
        return Err("herdr gave its pane no usable ID".into());
    }
    let mut ask = |args: &[&str]| -> Result<Value> {
        Ok(serde_json::from_str(&run("herdr", &strings(args))?)
            .map_err(|e| format!("herdr: not JSON: {e}"))?)
    };
    let process = ask(&["pane", "process-info", "--pane", pane])?;
    if process["result"]["process_info"]["shell_pid"] != leader {
        return Ok(None);
    }
    let listed = ask(&["agent", "list"])?;
    // Its `agent` is only the program's name, which herdr takes for no agent.
    let agents = listed["result"]["agents"]
        .as_array()
        .ok_or("herdr agent list: no agents")?;
    let name = (agents.iter().find(|a| a["pane_id"] == pane)).and_then(|a| a["name"].as_str());
    let name = name.ok_or("it has no name in herdr; name it there first (herdr agent rename)")?;
    let named = crate::status::herdr_agents(&listed.to_string());
    match named.iter().filter(|(agent, ..)| agent == name).count() {
        1 => Ok(Some(name.to_owned())),
        0 => Err(format!("herdr tells no status of {name}").into()),
        _ => Err(format!("another agent in herdr goes by the name {name}").into()),
    }
}

/// The real programs, asked as VibeConsole asks them from outside: not the server of the
/// terminal this runs in.
pub(crate) fn ask(program: &str, args: &[String]) -> Result<String> {
    let never = || false;
    match program {
        "herdr-core" => crate::herdr::run(args, &never),
        "rex" => crate::rex::run(args, &never),
        program => {
            let mut command = crate::program(program);
            for name in ["TMUX", "TMUX_PANE", "HERDR_SOCKET_PATH", "HERDR_SESSION"] {
                command.env_remove(name);
            }
            let limit = std::time::Duration::from_secs(5);
            let said = crate::actions::dispatch_bytes(command, args, &never, 1 << 20, limit)?;
            Ok(String::from_utf8_lossy(&said).trim_end().to_owned())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    type Check<'a> = &'a dyn Fn(&[(&str, &str)]);
    type Told = Option<std::result::Result<Place, String>>;
    const LEADER: u32 = 4242;
    const PANE: &str = "w1:p1";
    const NO_VIBE: &str = "NO_VIBE";

    /// Answers by program and command, with every variable a nested terminal may pass on.
    fn place(vars: &[(&str, &str)], answers: &[(&str, &str)]) -> (Told, Vec<String>) {
        let mut asked = Vec::new();
        let here = Here {
            leader: LEADER,
            agents: &[],
            var: &|name| Some(vars.iter().find(|(n, _)| *n == name)?.1.to_owned()),
            started_with: &|_| Vec::new(),
        };
        let place = here.place(&mut |program, args| {
            let line = format!("{program} {}", args.join(" "));
            asked.push(line.clone());
            let said = answers.iter().find(|(part, _)| line.starts_with(part));
            match said.ok_or("timed out")?.1 {
                NO_VIBE => Err("tmux: exit status 1: can't find window: vibe".into()),
                said => Ok(said.to_owned()),
            }
        });
        (place, asked)
    }
    fn refused(vars: &[(&str, &str)], answers: &[(&str, &str)], why: &str) -> Vec<String> {
        let (place, asked) = place(vars, answers);
        let error = place.unwrap().unwrap_err();
        assert!(error.contains(why), "{why}: {error}");
        asked
    }

    #[test]
    fn a_window_of_vibe_is_found_by_its_process_and_nothing_else() {
        // As tmux 3.8 lists them.
        let panes = "@1\t11\tclaude\n@2\t4242\tapi\n@3\t33\tcodex";
        let windows = "@1\tclaude\n@2\tapi\n@3\tcodex";
        let tmux = [("TMUX_PANE", "%9")];
        let answers = [("tmux list-panes", panes), ("tmux list-windows", windows)];
        let api = || {
            Some(Ok(Place {
                host: Host::Tmux,
                window: "api".into(),
                warning: None,
            }))
        };
        assert_eq!(place(&tmux, &answers).0, api());
        // v9 ticket 199: whether tmux (automatic-rename) or a program (allow-rename) can rename
        // it, as tmux 3.8 tells: 1 or 0, and nothing for a setting it doesn't know.
        for (settings, said) in [
            ("0\t0", [false; 2]),
            ("1\t0", [true, false]),
            ("0\t1", [false, true]),
            ("1\t1", [true, true]),
            ("\t", [false; 2]),
            ("yes\t", [false; 2]),
        ] {
            let panes = format!("@1\t11\tclaude\t1\t1\n@2\t4242\tapi\t{settings}");
            let answers = [("tmux list-panes", &*panes), ("tmux list-windows", windows)];
            let (found, asked) = place(&tmux, &answers);
            assert_eq!(asked.len(), 2, "no question more: {asked:?}");
            assert!(asked.iter().all(|a| a.starts_with("tmux list-")));
            let found = found.unwrap().unwrap();
            assert_eq!((found.host, &*found.window), (Host::Tmux, "api"));
            let warning = found.warning.unwrap_or_default();
            assert_eq!(warning.is_empty(), said == [false; 2], "{warning}");
            assert!(warning.is_empty() || warning.contains("window api"));
            let fixes = ["name the window yourself", "turn allow-rename off"];
            assert_eq!(fixes.map(|fix| warning.contains(fix)), said, "{warning}");
        }
        // Box 4: started inside an Orca, herdr or Rex terminal, whose variables it passes on.
        let nested = [
            ("TMUX_PANE", "%9"),
            ("ORCA_AGENT_PANE", "tab:leaf"),
            ("HC_TERMINAL_ID", "t9"),
            ("HERDR_PANE_ID", PANE),
            ("REX_BLOCK", "block:1"),
        ];
        let (found, asked) = place(&nested, &answers);
        assert_eq!(found, api());
        assert!(
            asked.iter().all(|a| a.starts_with("tmux list-")),
            "{asked:?}"
        );
        let elsewhere = [
            ("tmux", "@1\t11\tclaude"),
            (
                "herdr-core get",
                r#"{"address":"t9","name":"api","state":"live","pid":7}"#,
            ),
            (
                "herdr pane",
                r#"{"result":{"process_info":{"shell_pid":7}}}"#,
            ),
            ("rex block", r#"{"child":{"pid":7}}"#),
        ];
        refused(&nested, &elsewhere, "only its own session vibe");

        refused(
            &tmux,
            &[("tmux", NO_VIBE)],
            "validation: this session can't be added: it runs in tmux outside session vibe",
        );
        // A late answer isn't told as another session.
        refused(
            &tmux,
            &[],
            "process: this session can't be added: tmux gave no usable answer: timed out",
        );
        refused(&tmux, &answers[..1], "timed out");
        let split = "@2\t4242\tapi\n@2\t5\tapi";
        refused(&tmux, &[("tmux list-panes", split)], "is split");
        // Its reports still count for its agent.
        let window = vibe_window_of(LEADER, &mut |_, _| Ok(split.into()));
        assert_eq!(window.as_deref(), Some("api"));
        assert_eq!(vibe_window_of(7, &mut |_, _| Ok(split.into())), None);
        // The other way round: a herdr whose server was started from a tmux pane.
        let info = r#"{"result":{"process_info":{"shell_pid":4242}}}"#;
        let list =
            r#"{"result":{"agents":[{"name":"docs","pane_id":"w1:p1","agent_status":"idle"}]}}"#;
        let answers = [
            ("tmux", NO_VIBE),
            ("herdr pane", info),
            ("herdr agent", list),
        ];
        let docs = Place {
            host: Host::Herdr,
            window: "docs".into(),
            warning: None,
        };
        let passed_on = [("TMUX_PANE", "%9"), ("HERDR_PANE_ID", PANE)];
        assert_eq!(place(&passed_on, &answers).0, Some(Ok(docs)));
        let twins = [
            ("tmux list-panes", panes),
            ("tmux list-windows", "@2\tapi\n@7\tapi"),
        ];
        refused(
            &tmux,
            &twins,
            "two windows in tmux session vibe are called api",
        );
    }

    /// The older herdr's replies as its schema gives them (`src/api/schema` in herdrdev/herdr):
    /// it isn't on this computer to record.
    #[test]
    fn the_older_herdr_tells_an_agent_by_its_own_name() {
        let info = r#"{"id":"1","result":{"type":"pane_process_info","process_info":{"pane_id":"w1:p1","shell_pid":4242,"foreground_processes":[]}}}"#;
        let list = |agents: &str| {
            format!(r#"{{"id":"1","result":{{"type":"agent_list","agents":[{agents}]}}}}"#)
        };
        let api = r#"{"name":"api","agent":"claude","pane_id":"w1:p1","agent_status":"idle","cwd":"/work/api"}"#;
        let vars = [("HERDR_PANE_ID", PANE)];
        let with = |agents: &str, info: &str, check: Check| {
            check(&[
                ("herdr pane process-info --pane w1:p1", info),
                ("herdr agent list", &list(agents)),
            ]);
        };
        with(api, info, &|answers| {
            let found = Place {
                host: Host::Herdr,
                window: "api".into(),
                warning: None,
            };
            assert_eq!(place(&vars, answers).0, Some(Ok(found)));
        });
        for (agents, info, why) in [
            (api, info.replace("4242", "7"), "a terminal of its own"),
            (
                r#"{"agent":"claude","pane_id":"w1:p1","agent_status":"idle"}"#,
                info.into(),
                "no name in herdr",
            ),
            (
                r#"{"name":"api","pane_id":"w1:p1"}"#,
                info.into(),
                "no status of api",
            ),
            (
                &format!("{api},{}", api.replace("w1:p1", "w1:p2")),
                info.into(),
                "another agent in herdr",
            ),
            (api, "late".into(), "not JSON"),
        ] {
            with(agents, &info, &|answers| drop(refused(&vars, answers, why)));
        }
        refused(&vars, &[], "timed out");
        refused(&[("HERDR_PANE_ID", "--all")], &[], "no usable ID");
        let _core = crate::FakeInstalled::set(&["herdr-core"]);
        assert!(refused(&vars, &[], "uses herdr-core here").is_empty());
    }

    #[test]
    fn a_herdr_of_its_own_and_no_terminal_at_all_are_told_apart() {
        let own = [("HC_TERMINAL_ID", "t1"), ("HC_SESSION", "test")];
        assert!(refused(&own, &[], "a herdr of its own (HC_SESSION)").is_empty());
        assert_eq!(place(&[("ORCA_AGENT_PANE", "tab:leaf")], &[]).0, None);
    }
}
