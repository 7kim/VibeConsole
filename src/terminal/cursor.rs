//! v9 ticket 194: the cursor stays on its agent when 1 Live, Focus or "What needs me?" changes order.

use super::{AgentRow, Open, Terminal, mappings};

/// An agent row by its host, name and folder.
type Whose = (Option<mappings::Host>, String, Option<String>);

/// Which agent each row of the page on screen is, as the cursor counts them.
#[derive(Default, PartialEq)]
pub(super) struct Drawn {
    /// The tab, whether it is Focus and whether it is "What needs me?".
    page: Option<(usize, bool, bool)>,
    rows: Vec<Option<Whose>>,
}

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
    /// Before a frame: the cursor goes with the agent it was on in the last one. Gone, or not on
    /// an agent: it keeps its row number.
    pub(super) fn stay_on_agent(&mut self) {
        let now = self.rows_now();
        let before = std::mem::replace(&mut self.drawn_rows, now);
        let now = &self.drawn_rows;
        // Still on it: also on the second of two rows that look the same, so ↓ gets past them.
        if before.page == now.page
            && let Some(on @ Some(_)) = before.rows.get(self.menu)
            && now.rows.get(self.menu) != Some(on)
            && let Some(at) = now.rows.iter().position(|row| row == on)
        {
            self.menu = at;
        }
    }
    /// Whether the rows are still those of the last frame: a click is on what that one showed.
    pub(super) fn rows_as_drawn(&self) -> bool {
        self.rows_now() == self.drawn_rows
    }
}
