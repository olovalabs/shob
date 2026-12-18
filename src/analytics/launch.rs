use crate::{theme::ThemePreference, workspace_state::SavedWorkspace};
use std::time::Duration;

#[derive(serde::Serialize)]
pub struct Launch {
    os: &'static str,
    arch: &'static str,
    version: &'static str,
    theme: &'static str,
    restore: bool,
    startup: u8,
    projects: u8,
    tabs: u8,
    panes: u8,
    split: bool,
    modes: u8,
}

impl Launch {
    pub fn snapshot(
        workspace: &SavedWorkspace,
        theme: ThemePreference,
        restore: bool,
        elapsed: Duration,
    ) -> Self {
        let mut tabs = 0;
        let mut panes = 0;
        let mut modes = 0;
        let mut split = false;
        for session in workspace
            .projects
            .iter()
            .flat_map(|project| &project.sessions)
        {
            tabs += 1;
            panes += session.panes.len();
            split |= session.panes.len() > 1;
            for pane in &session.panes {
                modes |= if pane.chat_active { 2 } else { 1 };
            }
        }
        let bucket = |n: usize| match n {
            0 => 0,
            1 => 1,
            2..=4 => 2,
            5..=9 => 3,
            _ => 4,
        };
        Self {
            os: std::env::consts::OS,
            arch: match std::env::consts::ARCH {
                arch @ ("aarch64" | "x86_64") => arch,
                _ => "other",
            },
            version: env!("CARGO_PKG_VERSION"),
            theme: match theme {
                ThemePreference::Dark => "dark",
                ThemePreference::Light => "light",
                ThemePreference::System => "system",
            },
            restore,
            startup: match elapsed.as_millis() {
                0..=249 => 0,
                250..=499 => 1,
                500..=999 => 2,
                _ => 3,
            },
            projects: bucket(workspace.projects.len()),
            tabs: bucket(tabs),
            panes: bucket(panes),
            split,
            modes,
        }
    }
}
