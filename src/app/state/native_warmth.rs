// Runtime-only optimization: never persist a parked process or assign it
// to a conversation until a prompt for the exact same target is admitted.
struct NativeWarmup {
    pane_id: usize,
    generation: String,
    credentials: u64,
    cwd: PathBuf,
    session: Option<String>,
    model: agent_auth::AgentModel,
    last_input: std::time::Instant,
    bridge: Option<ModelBridge>,
}

impl NativeWarmup {
    const IDLE_LIMIT: std::time::Duration = std::time::Duration::from_secs(120);

    fn matches(
        &self,
        pane_id: usize,
        generation: &str,
        credentials: u64,
        cwd: &Path,
        chat: &PaneChat,
    ) -> bool {
        self.pane_id == pane_id
            && self.generation == generation
            && self.credentials == credentials
            && self.cwd == cwd
            && self.session == chat.shob_session_id
            && chat.selected_model.as_ref() == Some(&self.model)
            && !chat.auth_refresh_pending
            && chat.bridge.is_none()
            && !chat.running
    }

    fn expire(&mut self, now: std::time::Instant) {
        if now.saturating_duration_since(self.last_input) >= Self::IDLE_LIMIT {
            // Keep the key so a quiet window cannot respawn a worker every two minutes.
            self.bridge = None;
        }
    }
}

impl PaneChat {
    /// A rejected first prompt never opened the gate. Don't leave an
    /// unstarted bridge outside the warmup slot's expiry policy.
    fn discard_unstarted_warmup(&mut self) {
        self.bridge = None;
        self.bridge_model = None;
        self.bridge_resume = None;
        self.cwd = None;
    }
}

impl AppState {
    /// Use the existing agent pump. Never warm the restored workspace en masse,
    /// a hidden tab, an ACP CLI or a terminal-only window.
    fn native_warmup_target(&self) -> Option<(&TerminalPane, &agent_auth::AgentModel, &Path)> {
        if !self.startup_loaded
            || self.clear_data_running
            || self.active_view != ActiveView::Workspace
        {
            return None;
        }
        let session = self.active_session()?;
        // A new agent chat has a visible composer and welcome screen but
        // no mounted transcript yet. Only terminal splits need that check.
        let pane = if session.kind == SessionKind::Agent {
            self.focused_conversation_pane()
                .filter(|pane| !self.tool_panel_chat_is_collapsed(pane))
        } else {
            self.one_mode_pane(session).filter(|pane| {
                self.focused_pane_id == Some(pane.id) && pane.chat.view_visible.get()
            })
        }?;
        let chat = &pane.chat;
        if !chat.active
            || chat.running
            || chat.bridge.is_some()
            || chat.auth_refresh_pending
            || chat.auth.is_some()
            || chat.has_inline_worker()
        {
            return None;
        }
        let model = chat.selected_model.as_ref().filter(|model| !model.is_acp())?;
        let cwd = self.agent_working_directory_ref(pane);
        cwd.is_absolute().then_some((pane, model, cwd))
    }

    fn update_native_warmup(&mut self) {
        let mut previous = self.native_warmup.take();
        let Some((pane, model, cwd)) = self.native_warmup_target() else {
            return;
        };
        let chat = &pane.chat;
        // Only the parked worker uses the Linux x64 activation pipe. Never
        // open a saved session speculatively: another worker may hold its lease.
        let fresh = chat.shob_session_id.is_none() && chat.messages.is_empty();
        if !fresh && !cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            return;
        }
        let now = std::time::Instant::now();
        let credentials = self.agent_catalog.credential_generation;
        if let Some(warm) = previous.as_mut()
            && warm.matches(pane.id, &pane.generation, credentials, cwd, chat)
        {
            warm.expire(now);
            self.native_warmup = previous;
            return;
        }
        drop(previous);
        let selector = agent_model_selector(model);
        let bridge = if fresh {
            ModelBridge::spawn_with_permissions(cwd, None, Some(&selector), agent_bridge::PermissionMode::Ask)
        } else {
            ModelBridge::park_native(cwd, chat.shob_session_id.as_deref(), &selector)
        }.ok();
        self.native_warmup = Some(NativeWarmup {
            pane_id: pane.id,
            generation: pane.generation.clone(),
            credentials,
            cwd: cwd.to_owned(),
            session: chat.shob_session_id.clone(),
            model: model.clone(),
            last_input: now,
            bridge,
        });
    }

    fn note_warmup_input(&mut self, pane_id: usize) {
        if let Some(warm) = &mut self.native_warmup
            && warm.pane_id == pane_id
        {
            if warm.bridge.is_some() {
                warm.last_input = std::time::Instant::now();
            } else {
                // Fresh user input re-arms a previously expired slot.
                self.native_warmup = None;
            }
        }
    }

    fn claim_native_warmup(&mut self, pane_id: usize, cwd: &Path) -> Option<ModelBridge> {
        if self.native_warmup.as_ref()?.pane_id != pane_id {
            return None;
        }
        let mut warm = self.native_warmup.take()?;
        let pane = self.pane_ref(pane_id)?;
        if !warm.matches(
            pane_id,
            &pane.generation,
            self.agent_catalog.credential_generation,
            cwd,
            &pane.chat,
        ) {
            return None;
        }
        warm.expire(std::time::Instant::now());
        warm.bridge.filter(ModelBridge::worker_available)
    }
}

#[cfg(test)]
mod native_warmup_tests {
    use super::*;

    #[test]
    fn warmup_follows_the_focused_native_chat_across_projects() {
        use crate::resize_tests::{TestAppContext, open_app};
        use gpui::VisualContext as _;

        let mut app = TestAppContext::new();
        let (mut cx, state) = open_app(&mut app);
        cx.update_window_entity(&state, |state, _, _| {
            state.projects[0].sessions[0].kind = SessionKind::Agent;
            let chat = &mut state.pane_mut(1).unwrap().chat;
            chat.active = true;
            chat.selected_model = Some(agent_auth::AgentModel {
                provider: "bench".into(),
                id: "fixture".into(),
                backend: agent_auth::ModelBackend::Shob,
            });
            for project in ["first", "second"] {
                let cwd = std::env::temp_dir().join(project);
                state.pane_mut(1).unwrap().chat.workspace_override = Some(cwd.clone());
                assert_eq!(state.native_warmup_target().unwrap().2, cwd);
            }
            state.pane_mut(1).unwrap().chat.shob_session_id = Some("saved".into());
            assert!(state.native_warmup_target().is_some());
            state.pane_mut(1).unwrap().chat.selected_model.as_mut().unwrap().backend =
                agent_auth::ModelBackend::Acp;
            assert!(state.native_warmup_target().is_none());
        });
    }

    #[test]
    fn warmup_matches_only_the_original_native_target_and_credential_epoch() {
        let model = agent_auth::AgentModel {
            provider: "bench".into(),
            id: "fixture".into(),
            backend: agent_auth::ModelBackend::Shob,
        };
        let cwd = Path::new("project");
        let mut chat = PaneChat {
            selected_model: Some(model.clone()),
            shob_session_id: Some("saved".into()),
            ..PaneChat::default()
        };
        let warm = NativeWarmup {
            pane_id: 7,
            generation: "one".into(),
            credentials: 11,
            cwd: cwd.to_owned(),
            session: chat.shob_session_id.clone(),
            model,
            last_input: std::time::Instant::now(),
            bridge: None,
        };
        let matches = |chat: &PaneChat| warm.matches(7, "one", 11, cwd, chat);
        assert!(matches(&chat));
        assert!(!warm.matches(8, "one", 11, cwd, &chat));
        assert!(!warm.matches(7, "two", 11, cwd, &chat));
        assert!(!warm.matches(7, "one", 12, cwd, &chat));
        assert!(!warm.matches(7, "one", 11, Path::new("other"), &chat));
        chat.auth_refresh_pending = true;
        assert!(!matches(&chat));
        chat.auth_refresh_pending = false;
        chat.shob_session_id = None;
        assert!(!matches(&chat));
        chat.shob_session_id = warm.session.clone();
        chat.selected_model.as_mut().unwrap().backend = agent_auth::ModelBackend::Acp;
        assert!(!matches(&chat));
        chat.selected_model = None;
        assert!(!matches(&chat));
    }
}
