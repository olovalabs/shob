use super::*;
use agent_history::TravelFiles;
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Redo {
    session: String,
    child: String,
    since: u64,
    fingerprint: [u8; 32],
    last_request: Option<u64>,
}

pub(crate) enum Action {
    Undo,
    Revert(std::sync::Weak<ChatMessage>),
    Fork(std::sync::Weak<ChatMessage>),
    Redo,
}

struct Travel {
    pane: usize,
    binding: ManageBinding,
    parent: Option<usize>,
    redo: Option<Redo>,
    params: Value,
    fork: bool,
}

fn last_request(chat: &PaneChat) -> Option<u64> {
    chat.messages
        .iter()
        .rev()
        .find(|m| m.role == ChatRole::User)?
        .source_timestamp
}

fn idle(chat: &PaneChat) -> Result<(), String> {
    if chat.running
        || chat.plan_transition
        || chat.pending_plan.is_some()
        || chat.deferred_delegation.is_some()
        || !chat.follow_ups.is_empty()
        || chat.native_follow_up.is_some()
        || chat.bridge.as_ref().is_some_and(ModelBridge::is_compacting)
    {
        return Err("Finish or stop pending work before changing history.".into());
    }
    Ok(())
}

impl PaneChat {
    pub(crate) fn can_travel(&self, redo: bool) -> bool {
        !self.traveling
            && self.shob_session_id.is_some()
            && !self
                .selected_model
                .as_ref()
                .is_some_and(agent_auth::AgentModel::is_acp)
            && idle(self).is_ok()
            && if redo {
                self.redo.is_some()
            } else {
                self.messages.iter().rev().any(|m| m.role == ChatRole::User)
            }
    }
}

impl Travel {
    fn start(
        app: &mut AppState,
        pane: usize,
        action: Action,
        cx: &mut Context<AppState>,
    ) -> Result<Self, String> {
        let (mut binding, ready) = app.management_binding(pane)?;
        let chat = &app.pane_ref(pane).unwrap().chat;
        idle(chat)?;
        if chat.traveling {
            return Err("Already reviewing history.".into());
        }
        let session = binding
            .session
            .as_deref()
            .ok_or("No saved agent session to restore.")?;
        let mut parent = None;
        let mut redo = None;
        let mut params = Value::Null;
        if matches!(action, Action::Redo) {
            let saved = chat.redo.clone().ok_or("No pending undo in this thread.")?;
            let origin = chat
                .thread_origin
                .as_ref()
                .ok_or("Original thread unavailable.")?;
            let original = app
                .thread_targets(pane)
                .find(|p| p.uid == origin.parent)
                .ok_or("Reopen the original thread before using Redo.")?;
            if original.chat.traveling {
                return Err("The original thread is changing history.".into());
            }
            parent = Some(original.id);
            redo = Some(saved);
        } else {
            let (offset, message) = chat
                .messages
                .iter()
                .rev()
                .filter(|m| m.role == ChatRole::User)
                .enumerate()
                .find(|(_, m)| match &action {
                    Action::Revert(target) | Action::Fork(target) => {
                        std::ptr::eq(target.as_ptr(), Arc::as_ptr(m))
                    }
                    _ => true,
                })
                .ok_or("No matching prompt to revert.")?;
            if message.text.len() > 64 * 1024 {
                return Err("This prompt exceeds the 64 KiB rewind limit.".into());
            }
            params = json!({"source":session,"prompt":message.text,"offset":offset.to_string(),"preview":"true"});
            if !ready {
                app.connect_management(pane, binding, cx)?;
                binding = app.management_binding(pane)?.0;
            }
        }
        let travel = Self {
            pane,
            binding,
            parent,
            redo,
            params,
            fork: matches!(action, Action::Fork(_)),
        };
        travel.validate(app)?;
        travel.lock(app, true);
        Ok(travel)
    }

    fn lock(&self, app: &mut AppState, value: bool) {
        for id in [Some(self.pane), self.parent].into_iter().flatten() {
            if let Some(pane) = app.pane_mut(id) {
                pane.chat.traveling = value;
            }
        }
    }

    fn validate(&self, app: &AppState) -> Result<(), String> {
        if app.focused_pane_id != Some(self.pane)
            || app.management_binding(self.pane)?.0 != self.binding
        {
            return Err("The active chat changed. Try again.".into());
        }
        let chat = &app.pane_ref(self.pane).unwrap().chat;
        idle(chat)?;
        if let (Some(id), Some(redo)) = (self.parent, &self.redo) {
            let (original, _) = app.management_binding(id)?;
            let parent = &app.pane_ref(id).unwrap().chat;
            idle(parent)?;
            if original.cwd != self.binding.cwd
                || original.session.as_ref() != Some(&redo.session)
                || self.binding.session.as_ref() != Some(&redo.child)
                || chat.redo.as_ref() != Some(redo)
                || last_request(parent) != redo.last_request
            {
                return Err("The original chat or working folder changed. Cannot redo.".into());
            }
        }
        Ok(())
    }

    async fn query(
        &self,
        owner: &gpui::WeakEntity<AppState>,
        cx: &mut gpui::AsyncApp,
    ) -> Result<Value, String> {
        let rx = owner
            .update(cx, |app, _| {
                self.validate(app)?;
                app.agent_query(
                    self.pane,
                    json!({"type":"shob_manage","action":"historyTravel","params":self.params}),
                )
            })
            .map_err(|e| e.to_string())??;
        let raw = smol::future::race(
            async { rx.recv().await.map_err(|_| "The agent disconnected.")? },
            async {
                smol::Timer::after(std::time::Duration::from_secs(60)).await;
                Err("The agent did not respond to the history request.".into())
            },
        )
        .await?;
        if let Some(fault) = raw["fault"].as_str() {
            return Err(fault.to_owned());
        }
        Ok(raw)
    }

    async fn branch(
        &self,
        since: u64,
        owner: &gpui::WeakEntity<AppState>,
        cx: &mut gpui::AsyncApp,
    ) -> Result<HistoryBranch, String> {
        let raw = self.query(owner, cx).await?;
        if raw["since"].as_u64() != Some(since) {
            return Err("The selected prompt changed.".into());
        }
        let cwd = self.binding.cwd.clone();
        let source = self.binding.session.clone().unwrap();
        cx.background_executor()
            .spawn(async move { agent_manage::travel_branch(raw, &source, &cwd) })
            .await
    }

    async fn run(
        &mut self,
        owner: &gpui::WeakEntity<AppState>,
        window: gpui::AnyWindowHandle,
        cx: &mut gpui::AsyncApp,
    ) -> Result<(), String> {
        let cwd = self.binding.cwd.clone();
        let (since, mut files) = if let Some(redo) = self.redo.clone() {
            let since = redo.since;
            let files = cx
                .background_executor()
                .spawn(async move { TravelFiles::prepare_redo(&cwd, &redo.session, since) })
                .await
                .map_err(|e| e.to_string())?;
            if files.fingerprint() != redo.fingerprint {
                return Err("The original edit journal changed. Cannot redo.".into());
            }
            (since, files)
        } else {
            let preview = self.query(owner, cx).await?;
            let since = preview["since"]
                .as_u64()
                .ok_or("Missing prompt timestamp.")?;
            self.params.as_object_mut().unwrap().remove("preview");
            self.params["revision"] = json!(
                preview["revision"]
                    .as_str()
                    .ok_or("Missing history revision.")?
            );
            if self.fork {
                let branch = self.branch(since, owner, cx).await?;
                return window
                    .update(cx, |_, window, cx| {
                        owner
                            .update(cx, |app, cx| {
                                self.validate(app)?;
                                let binding = app.management_binding(self.pane)?.0;
                                let original = app.pane_ref(self.pane).unwrap();
                                let title = original
                                    .chat
                                    .conversation_title()
                                    .unwrap_or(&original.title);
                                let title = format!("Fork: {}", thread_tools::clip(title, 154));
                                let id = app
                                    .adopt_history_branch(self.pane, binding, branch, window, cx)?;
                                app.pane_mut(id).unwrap().chat.set_agent_title(title);
                                app.schedule_workspace_save(cx);
                                Ok(())
                            })
                            .map_err(|e| e.to_string())?
                    })
                    .map_err(|e| e.to_string())?;
            }
            let session = self.binding.session.clone().unwrap();
            let files = cx
                .background_executor()
                .spawn(async move { TravelFiles::prepare(&cwd, &session, since) })
                .await
                .map_err(|e| e.to_string())?;
            (since, files)
        };
        owner
            .update(cx, |app, _| self.validate(app))
            .map_err(|e| e.to_string())??;
        if files.len() != 0 {
            let (label, description) = if self.parent.is_some() {
                (
                    "Redo",
                    "Return to the original thread and restore its journaled edits.",
                )
            } else {
                (
                    "Revert",
                    "Open a linked thread before this prompt with the prompt ready to edit. The original chat stays intact. Use Redo before sending to return.",
                )
            };
            let mut detail = format!(
                "{description}\n\n{} file(s) in the shared working folder will change. Shell effects, Git operations and unjournaled changes are not restored.",
                files.len()
            );
            for path in files.paths().take(10) {
                detail.push_str(&format!("\n{}", path.display()));
            }
            if files.len() > 10 {
                detail.push_str("\n…");
            }
            let answer = window
                .update(cx, |_, window, cx| {
                    window.prompt(
                        gpui::PromptLevel::Warning,
                        &format!("{label} conversation and files?"),
                        Some(&detail),
                        &[
                            gpui::PromptButton::Cancel("Cancel".into()),
                            gpui::PromptButton::Ok(label.into()),
                        ],
                        cx,
                    )
                })
                .map_err(|e| e.to_string())?;
            if answer.await != Ok(1) {
                return Ok(());
            }
        }
        let branch = if self.parent.is_none() {
            Some(self.branch(since, owner, cx).await?)
        } else {
            None
        };
        owner
            .update(cx, |app, _| self.validate(app))
            .map_err(|e| e.to_string())??;
        let fingerprint = files.fingerprint();
        let mut applied = cx
            .background_executor()
            .spawn(async move { files.apply().map(|_| files) })
            .await
            .map_err(|e| e.to_string())?;
        let result = window
            .update(cx, |_, window, cx| {
                owner
                    .update(cx, |app, cx| {
                        self.validate(app)?;
                        if let Some(branch) = branch {
                            let redo = Redo {
                                session: self.binding.session.clone().unwrap(),
                                child: branch.session.clone(),
                                since,
                                fingerprint,
                                last_request: last_request(&app.pane_ref(self.pane).unwrap().chat),
                            };
                            let id = app.adopt_history_branch(
                                self.pane,
                                app.management_binding(self.pane)?.0,
                                branch,
                                window,
                                cx,
                            )?;
                            app.pane_mut(id).unwrap().chat.redo = Some(redo);
                            offer_undo(id, window, cx);
                        } else if let Some(id) = self.parent {
                            app.pane_mut(self.pane).unwrap().chat.redo = None;
                            app.open_thread_pane(id, window, cx);
                        }
                        app.schedule_workspace_save(cx);
                        cx.notify();
                        Ok::<_, String>(())
                    })
                    .unwrap_or_else(|e| Err(e.to_string()))
            })
            .unwrap_or_else(|e| Err(e.to_string()));
        if let Err(error) = result {
            // File application and opening a GPUI thread cannot share one transaction.
            cx.background_executor()
                .spawn(async move { applied.apply() })
                .await
                .map_err(|e| format!("{error} Could not restore previous files: {e}"))?;
            return Err(error);
        }
        Ok(())
    }
}

fn offer_undo(id: usize, window: &mut Window, cx: &mut Context<AppState>) {
    let owner = cx.weak_entity();
    window.push_notification(
        Notification::new()
            .message("Rewound")
            .action(move |_, _, cx| {
                let owner = owner.clone();
                Button::new("undo-rewind")
                    .label("Undo")
                    .small()
                    .on_click(cx.listener(move |toast, _, window, cx| {
                        toast.dismiss(window, cx);
                        let _ = owner.update(cx, |app, cx| {
                            if app.pane_ref(id).is_some_and(|p| p.chat.can_travel(true)) {
                                app.open_thread_pane(id, window, cx);
                                app.time_travel(id, Action::Redo, window, cx);
                            }
                        });
                    }))
            }),
        cx,
    );
}

impl AppState {
    pub(crate) fn time_travel(
        &mut self,
        pane: usize,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut travel = match Travel::start(self, pane, action, cx) {
            Ok(travel) => travel,
            Err(error) => {
                window.push_notification(
                    Notification::new()
                        .message(error)
                        .with_type(NotificationType::Error),
                    cx,
                );
                return;
            }
        };
        let handle = window.window_handle();
        cx.spawn(async move |owner, cx| {
            let result = travel.run(&owner, handle, cx).await;
            let _ = owner.update(cx, |app, cx| {
                travel.lock(app, false);
                cx.notify();
            });
            if let Err(error) = result {
                let _ = handle.update(cx, |_, window, cx| {
                    window.push_notification(
                        Notification::new()
                            .message(error)
                            .with_type(NotificationType::Error),
                        cx,
                    );
                });
            }
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resize_tests::{DrawFrame, TestAppContext, open_app};
    use gpui::VisualContext as _;

    #[test]
    fn redo_requires_unchanged_original_and_survives_workspace_save() {
        let mut app = TestAppContext::new();
        let (mut cx, state) = open_app(&mut app);
        cx.update_window_entity(&state, |app, window, cx| {
            app.settings.restore.agent_history = true;
            app.projects[0].sessions[0].kind = SessionKind::Agent;
            let source = app.pane_mut(1).unwrap();
            source.one_mode = true;
            source.chat.active = true;
            source.chat.shob_session_id = Some("original".into());
            let mut prompt = ChatMessage::new(ChatRole::User, "Edit me".into());
            prompt.source_timestamp = Some(1000);
            source.chat.messages.push(Arc::new(prompt));
            let (binding, _) = app.management_binding(1).unwrap();
            let branch = HistoryBranch {
                session: "branch".into(),
                draft: Some("Edit me".into()),
                attachments: vec![],
                rows: vec![],
                clipped: false,
            };
            let id = app
                .adopt_history_branch(1, binding, branch, window, cx)
                .unwrap();
            let redo = Redo {
                session: "original".into(),
                child: "branch".into(),
                since: 1001,
                fingerprint: [42; 32],
                last_request: Some(1000),
            };
            app.pane_mut(id).unwrap().chat.redo = Some(redo.clone());
            offer_undo(id, window, cx);
            let saved = serde_json::to_vec(&app.saved_workspace(cx)).unwrap();
            let restored: workspace_state::SavedWorkspace = serde_json::from_slice(&saved).unwrap();
            assert!(
                restored
                    .projects
                    .iter()
                    .flat_map(|p| &p.sessions)
                    .flat_map(|s| &s.panes)
                    .any(|p| p.chat.redo.as_ref() == Some(&redo) && p.agent_draft == "Edit me")
            );
            let travel = Travel::start(app, id, Action::Redo, cx).unwrap();
            assert!(app.pane_ref(1).unwrap().chat.traveling);
            let mut later = ChatMessage::new(ChatRole::User, "New work".into());
            later.source_timestamp = Some(2000);
            app.pane_mut(1).unwrap().chat.messages.push(Arc::new(later));
            assert!(travel.validate(app).is_err());
            travel.lock(app, false);
            assert!(Travel::start(app, id, Action::Redo, cx).is_err());
            cx.notify();
        });
        cx.draw_frame().unwrap();
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(300));
        cx.run_until_parked();
        cx.draw_frame().unwrap();
        assert!(cx.debug_bounds("travel-redo").is_some());
        if let Some(dir) = std::env::var_os("SHOB_CHAT_CAPTURE_DIR") {
            std::fs::create_dir_all(&dir).unwrap();
            cx.update(|window, _| {
                window
                    .render_to_image()
                    .unwrap()
                    .save(PathBuf::from(dir).join("rewound.png"))
                    .unwrap();
            });
        }
    }
}
