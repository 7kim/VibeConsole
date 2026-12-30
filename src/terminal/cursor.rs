//! v9 ticket 194: the cursor stays on its agent when 1 Live, Focus or "What needs me?" changes order,
//! and is on it when you come back to 1 Live (v9 ticket 202).

use super::{AgentRow, Open, Terminal, mappings};

/// An agent row by its host, name and folder.
pub(super) type Whose = (Option<mappings::Host>, String, Option<String>);

/// Which agent each row of the page on screen is, as the cursor counts them.
#[derive(Default, PartialEq)]
pub(super) struct Drawn {
    /// The tab, whether it is Focus and whether it is "What needs me?".
    page: Option<(usize, bool, bool)>,
    rows: Vec<Option<Whose>>,
}
/// 1 Live's own list, not Focus.
const LIVE: Option<(usize, bool, bool)> = Some((0, false, false));

impl Terminal {
    /// The agent rows behind `Open::Agent` on the page that is open.
    pub(super) fn listed_agents(&self) -> Vec<AgentRow> {
        (self.pages.needs_agents(self.tab)).unwrap_or_else(|| self.agent_rows())
    }
    fn rows_now(&self) -> Drawn {
        let agents = self.listed_agents();
        let rows = self.tab_panes(self.tab, 80, usize::MAX).into_iter();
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
            page: Some((self.tab, self.pages.focus, needs)),
            rows,
        }
    }
    /// Before a frame: the cursor goes with the agent it was on in the last one, or, back on
    /// 1 Live, when that was left. Gone, or not on an agent: it keeps its row number. Find and
    /// "What moved", which pick a row themselves, leave no last frame.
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
    /// Whether the rows are still those of the last frame: a click is on what that one showed.
    pub(super) fn rows_as_drawn(&self) -> bool {
        self.rows_now() == self.drawn_rows
    }
}
