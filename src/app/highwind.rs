//! Highwind: what this fork follows from the desktop. One `highwind-watch` thread polls
//! Omarchy's current theme and Highwind's project registry and hands any change to the
//! UI thread. Polling, not a directory watch: Omarchy swaps its whole theme directory on
//! every switch, and the bar replaces the registry atomically.
use super::workspace::Workspace;
use rex_rune::{
    highwind_projects::{self, Registry},
    omarchy_theme::{self, OmarchyPaths},
};
use rune::{AppHandle, Tx};
use std::time::Duration;

/// How often the files are checked: two `stat`s and a 25-byte read.
const POLL: Duration = Duration::from_millis(750);

pub fn watch(handle: AppHandle<Workspace>) {
    let mut theme = OmarchyPaths::from_env().map(omarchy_theme::Watcher::new);
    let mut projects = highwind_projects::registry_path().map(highwind_projects::Watcher::new);
    if theme.is_none() && projects.is_none() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("highwind-watch".into())
        .spawn(move || {
            loop {
                if let Some(changed) = theme.as_mut().and_then(omarchy_theme::Watcher::poll) {
                    handle.update_if(move |s, tx| s.omarchy_changed(changed, tx));
                }
                if let Some(registry) = projects.as_mut().and_then(highwind_projects::Watcher::poll)
                {
                    handle.update_if(move |s, tx| s.projects_changed(registry, tx));
                }
                std::thread::sleep(POLL);
            }
        });
    if let Err(error) = spawned {
        eprintln!("Could not start following the Omarchy theme and Highwind projects: {error}");
    }
}

impl Workspace {
    /// The registry changed on disk. Returns whether the sidebar has to redraw.
    pub fn projects_changed(&mut self, registry: Registry, _: &mut Tx) -> bool {
        if self.projects == registry {
            return false;
        }
        self.projects = registry;
        true
    }

    /// Projects apply to sessions on this machine only: the registry is the file of the
    /// host that serves it, and this client can read only its own.
    pub fn projects_for(&self, host: usize) -> Option<&Registry> {
        (!self.projects.is_empty() && self.settings.hosts[host].endpoint.starts_with("unix://"))
            .then_some(&self.projects)
    }
}
