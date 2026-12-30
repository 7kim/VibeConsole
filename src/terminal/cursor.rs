//! v9 ticket 194: the cursor stays on its agent when 1 Live, Focus or "What needs me?" changes order,
//! and is on it when you come back to 1 Live (v9 ticket 202) or picked it in Find (v9 ticket 203).

use super::{AgentRow, Open, TABS, Terminal, mappings};

/// An agent row by its host, name and folder.
pub(super) type Whose = (Option<mappings::Host>, String, Option<String>);

/// Which agent each row of the page on screen is, as the cursor counts them.
#[derive(Default, PartialEq)]
pub(super) struct Drawn {
    /// The tab, whether it is Focus and whether it is "What needs me?".
    page: Option<(usize, bool, bool)>,
    rows: Vec<Option<Whose>>,
}
/// One of Find's matches: its label, its tab and its row there.
type Match = (String, usize, usize);
type Matched = (usize, Whose);
/// Where Find's highlight is among `agents`, one for each match: on `on`, the agent it was on, else
/// at the same place.
pub(super) fn still_on(agents: &[Option<Matched>], at: usize, on: &Option<Matched>) -> usize {
    let at = at.min(agents.len().saturating_sub(1));
    // As in `stay_on_agent`: also on the second of two that look the same.
    match on.is_none() || agents.get(at) == Some(on) {
        true => at,
        false => agents.iter().position(|agent| agent == on).unwrap_or(at),
    }
}
/// 1 Live's own list, not Focus.
const LIVE: Option<(usize, bool, bool)> = Some((0, false, false));

impl Terminal {
    /// The agent rows behind `Open::Agent` on the page that is open.
    pub(super) fn listed_agents(&self) -> Vec<AgentRow> {
        (self.pages.needs_agents(self.tab)).unwrap_or_else(|| self.agent_rows())
    }
    fn rows_now(&self) -> Drawn {
        self.rows_of(self.tab)
    }
    fn rows_of(&self, tab: usize) -> Drawn {
        let agents = self.listed_agents();
        let rows = self.tab_panes(tab, 80, usize::MAX).into_iter();
        let rows = rows
            .flat_map(|(_, rows)| rows)
            .map(|(_, open)| match open {
                Some(Open::Agent(n)) => agents.get(n),
                _ => None,
            })
            .map(|row| row.map(|r| (r.host, r.name.clone(), r.folder.clone())))
            .collect();
        let needs = self.pages.needs_agents(self.tab).is_some();
        Drawn {
            page: Some((tab, self.pages.focus, needs)),
            rows,
        }
    }
    /// Before a frame: the cursor goes with the agent it was on in the last one, or, back on
    /// 1 Live, when that was left. Gone, or not on an agent: it keeps its row number. "What
    /// moved", which picks a row itself, leaves no last frame.
    pub(super) fn stay_on_agent(&mut self) {
        let now = self.rows_now();
        let before = std::mem::replace(&mut self.drawn_rows, now);
        let now = &self.drawn_rows;
        let on = match before.page {
            page if page == now.page => before.rows.get(self.menu),
            Some(_) if now.page == LIVE => Some(&self.live_agent),
            _ => None,
        };
        // Still on it: also on the second of two rows that look the same, so ↓ gets past them.
        if let Some(on @ Some(_)) = on
            && now.rows.get(self.menu) != Some(on)
            && let Some(at) = now.rows.iter().position(|row| row == on)
        {
            self.menu = at;
        }
    }
    /// The row is settled: on 1 Live, its agent is the one to come back to.
    pub(super) fn keep_live_agent(&mut self) {
        if self.drawn_rows.page == LIVE {
            self.live_agent = self.drawn_rows.rows.get(self.menu).cloned().flatten();
        }
    }
    /// Which agent each of Find's `matches` is, with the match's tab.
    pub(super) fn matched_agents(&self, matches: &[Match]) -> Vec<Option<Matched>> {
        // Only 1 Live lists agents; in Focus every tab shows the same ones.
        let shown = self.rows_of(0).rows;
        (matches.iter())
            .map(|(label, tab, row)| {
                // An old name's line ("/pause → 1 Live") is no agent, whatever row it goes to.
                let old_name = label.ends_with(&format!(" → {}", TABS[*tab].0));
                let agent = shown.get(*row).filter(|_| *tab == 0 || self.pages.focus);
                Some((*tab, agent.filter(|_| !old_name)?.clone()?))
            })
            .collect()
    }
    /// Find's row `row` of `tab` is picked, `agent` as it was drawn: the next frame's cursor goes
    /// with it.
    pub(super) fn go_to_match(&mut self, tab: usize, row: usize, agent: Option<Matched>) {
        (self.tab, self.menu) = (tab, row);
        self.live_start &= tab != 0; // this is the row to be on
        let mut rows = vec![None; row];
        rows.push(agent.map(|(_, agent)| agent));
        let page = Some((tab, self.pages.focus, false));
        self.drawn_rows = Drawn { page, rows };
    }
    /// Whether the rows are still those of the last frame: a click is on what that one showed.
    pub(super) fn rows_as_drawn(&self) -> bool {
        self.rows_now() == self.drawn_rows
    }
}
