//! What the core asks this terminal for the pages, and hands it for 1 Live.

use super::*;
use vibeconsole_core::session::gather::{Outside, Places};

impl Outside for Terminal {
    fn run(&mut self, args: &[&str]) -> Result<String> {
        Host::run(self, args)
    }
    fn orca_program() -> Result<String> {
        orca_ui_program()
    }
    fn orca_workspace_probe(&mut self, args: &[&str; 9]) -> OrcaWorkspaceProbe {
        Host::orca_workspace_probe(self, args)
    }
    /// v7.7 ticket 179: asked each time, never a saved copy (ticket 21).
    fn login_on(&mut self) -> Option<bool> {
        self.login(crate::runtime::Login::Enabled).ok()
    }
    fn xbox_link(&self) -> (Option<crate::gamepad::Link>, Option<String>) {
        Devices::xbox_link(self)
    }
    fn mixed_drivers(&self) -> Vec<String> {
        Devices::mixed_drivers(self)
    }
    fn light_rule(&self) -> bool {
        Host::light_rule(self)
    }
    fn hooks_file(&self, tool: crate::status::Tool) -> Result<PathBuf> {
        self.hooks_file(tool)
    }
    fn lights(&self) -> &Lights {
        &self.lights
    }
    fn dictation(&mut self) -> &mut Dictation {
        &mut self.dictation
    }
}

impl Terminal {
    fn places(&self) -> Places {
        let (path_var, home, _) = self.lookup_env();
        Places {
            config: self.path.clone(),
            path_var,
            home,
            reports: self.reports_dir().ok(),
            usage: self.usage_dir.clone(),
            other_desktop: crate::runtime::other_desktop(),
        }
    }
    /// The pages fill themselves with this terminal's answers.
    fn fill<T>(&mut self, read: impl FnOnce(&mut Pages, &Places, &mut Self) -> T) -> T {
        let places = self.places();
        let mut pages = std::mem::take(&mut self.pages);
        let read = read(&mut pages, &places, self);
        self.pages = pages;
        read
    }
    pub(super) fn read_problems(&mut self) {
        self.fill(|pages, places, outside| pages.read_problems(places, outside));
    }
    /// v7.7 ticket 152: what the tabs list, from `config` (or the file). Xbox tuning's rows
    /// read the driver and the light rule, so only while 7 Xbox is open.
    pub(super) fn read_view(&mut self, config: Option<mappings::Config>) {
        let Some(config) = config.or_else(|| mappings::load_config(&self.path).ok()) else {
            return;
        };
        if self.tab == 7 {
            self.read_problems();
        }
        self.read_config_view(config);
    }
    pub(super) fn read_config_view(&mut self, config: mappings::Config) {
        crate::screen::set_theme(&config.look.theme); // v7.7 ticket 154
        let tab = self.tab;
        if let Some(notice) =
            self.fill(|pages, places, outside| pages.gather(tab, config, places, outside))
        {
            self.notice = notice;
        }
        self.tell_causes();
    }
    /// v9 ticket 201: what is wrong with each agent, for its row on 3 Agents.
    pub(super) fn tell_causes(&mut self) {
        let shown = self.tab == 2 && self.pages.needs.is_none();
        let told = shown.then(|| self.refresh.orca_told());
        self.pages.causes = match (told, &self.pages.view) {
            (Some(told), Some(config)) => {
                vibeconsole_core::why::in_rows(&mut self.agents, &self.lights, config, told)
            }
            _ => BTreeMap::new(),
        };
    }
    /// v9 ticket 200: what Orca answered about 3 Agents' folders, before a frame.
    pub(super) fn follow_orca_folders(&mut self) {
        if self.pages.orca_asked.is_some() {
            self.fill(|pages, _, outside| pages.take_orca_folders(outside));
        }
    }
    /// The controls as they are now.
    pub(super) fn controls(&self) -> Controls<'_> {
        Controls {
            akai: &self.run_mappings,
            xbox_status: &self.xbox_status,
            phases: &self.phases,
            probed: &self.probed,
            pressed: self.pressed,
            keyboard: self.output.as_ref().map(|output| &output.keyboard),
            program: self.program(),
            context: self.context,
            profile: self.profile.as_deref(),
            xbox_program: self.xbox_program,
            layer: self.layer,
            held_layer: self.layer_key,
            last_xbox: self.last_xbox,
            now: Instant::now(),
        }
    }
    pub(super) fn name(&self, control: Control) -> String {
        self.controls().name(control)
    }
    /// 1 Live's rows; what only a terminal knows is whether its own window is focused.
    pub(super) fn live(&self) -> Live {
        let unknown = (self.original.is_some() || self.scripted()) && self.own_focus.is_none();
        self.controls().live(&self.pages, unknown)
    }
}
