use super::*;
use crate::{HistoryBranch, ManageBinding, attachments, shob_storage};

#[derive(Deserialize)]
pub(super) struct Panel {
    #[serde(flatten)]
    pages: Pages,
    source: String,
    revision: String,
    rows: Vec<Point>,
    busy: bool,
    recovery: Option<String>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Request,
    Answer,
    Checkpoint,
    Agent,
}

#[derive(Deserialize)]
struct Point {
    id: String,
    #[serde(rename = "type")]
    kind: Kind,
    time: String,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Image {
    Png,
    Jpg,
}

#[derive(Deserialize)]
struct BranchRow {
    user: bool,
    text: String,
}

#[derive(Deserialize)]
struct BranchReply {
    source: String,
    session: String,
    draft: Option<String>,
    attachments: Vec<Image>,
    rows: Vec<BranchRow>,
    clipped: bool,
}

pub(super) struct Fields {
    name: Entity<InputState>,
    window: gpui::AnyWindowHandle,
    connect: Option<ManageBinding>,
}

impl Fields {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Manage>) -> Self {
        Self {
            name: field("Checkpoint name", 120, window, cx),
            window: window.window_handle(),
            connect: None,
        }
    }
}

impl Manage {
    pub(super) fn connect_and_refresh(&mut self, cx: &mut Context<Self>) {
        let target = self
            .owner
            .upgrade()
            .ok_or_else(|| "This pane has closed.".to_owned())
            .and_then(|owner| owner.read(cx).management_binding(self.pane_id));
        match target {
            Ok((_, true)) => self.refresh(cx),
            Ok((target, false)) => {
                self.history.connect = Some(target);
                self.review(
                    "Connect the bundled agent here? It loads this project's agent settings and enabled extensions. Only connect if you trust this project.".into(),
                    "Connect",
                    "connectAgent",
                    json!({}),
                    cx,
                );
            }
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    pub(super) fn connect_agent(&mut self, _params: Value, cx: &mut Context<Self>) {
        let result = self
            .history
            .connect
            .take()
            .ok_or_else(|| "Refresh and review the connection first.".to_owned())
            .and_then(|target| {
                let owner = self.owner.upgrade().ok_or("This pane has closed.")?;
                owner.update(cx, |app, cx| {
                    app.connect_management(self.pane_id, target, cx)
                })
            });
        match result {
            Ok(()) => self.refresh(cx),
            Err(error) => {
                self.error = Some(error);
                cx.notify();
            }
        }
    }

    pub(super) fn render_history(&self, panel: &Panel, cx: &mut Context<Self>) -> Div {
        let t = *active_tokens(cx);
        let busy = panel.busy || self.request.is_some();
        let source = &panel.source;
        let revision = &panel.revision;
        let params = json!({"source": source, "revision": revision});
        let mut page = column().child(
            card(t)
                .child(heading("Chat history", t))
                .child("Fork a point into a linked chat or rewind a request into a new draft. Neither action changes the original chat or restores files in your working directory.")
                .when(panel.busy, |card| {
                    card.child("Finish or stop the current turn and refresh before changing history.")
                }),
        );
        if panel.pages.total == 0 {
            return page.child(card(t).child("No checkpoints or messages yet."));
        }
        let checkpoint = params.clone();
        let mut actions = row()
            .child(Input::new(&self.history.name).small().disabled(busy))
            .child(
                button("history-save", "Save checkpoint")
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let name = this.history.name.read(cx).value().trim().to_owned();
                        if name.is_empty() {
                            this.error = Some("Enter a checkpoint name.".into());
                            cx.notify();
                            return;
                        }
                        let mut params = checkpoint.clone();
                        params["name"] = json!(name);
                        this.review(
                            format!("Save “{name}” at the current point in this chat?"),
                            "Save checkpoint",
                            "historyCheckpoint",
                            params,
                            cx,
                        );
                    })),
            );
        let mut latest = params.clone();
        latest["id"] = json!("");
        actions = actions.child(
            button("history-latest", "Fork latest")
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.review(
                        "Open a linked chat with this conversation's current context?".into(),
                        "Open fork",
                        "historyFork",
                        latest.clone(),
                        cx,
                    );
                })),
        );
        if let Some(id) = &panel.recovery {
            let mut recovery = params.clone();
            recovery["id"] = json!(id);
            actions = actions.child(
                button("history-recover", "Recover interrupted request")
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.review("Open a linked chat before the interrupted request and restore it as an unsent draft?".into(), "Open recovered draft", "historyRewind", recovery.clone(), cx);
                    })),
            );
        }
        page = page.child(actions);
        for point in &panel.rows {
            let mut target = params.clone();
            target["id"] = json!(point.id);
            let label = match point.kind {
                Kind::Request => "Request",
                Kind::Answer => "Reply",
                Kind::Checkpoint => "Checkpoint",
                Kind::Agent => "Agent checkpoint",
            };
            let rewind = matches!(point.kind, Kind::Request);
            let summary = if point.text.is_empty() {
                label.to_owned()
            } else {
                point.text.clone()
            };
            let description = if rewind {
                format!(
                    "Open a linked chat before this request and restore it as an unsent draft?\n\n{summary}"
                )
            } else {
                format!("Open a linked chat with the conversation through this point?\n\n{summary}")
            };
            let branch = target.clone();
            let mut actions = row().child(
                button(
                    format!("history-branch-{}", point.id),
                    if rewind { "Rewind" } else { "Fork" },
                )
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let (action, label) = if rewind {
                        ("historyRewind", "Open rewind")
                    } else {
                        ("historyFork", "Open fork")
                    };
                    this.review(description.clone(), label, action, branch.clone(), cx);
                })),
            );
            if matches!(point.kind, Kind::Checkpoint) {
                actions = actions.child(
                    button(format!("history-forget-{}", point.id), "Remove")
                        .ghost()
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.review(
                                format!(
                                    "Remove checkpoint “{summary}”? The conversation stays intact."
                                ),
                                "Remove checkpoint",
                                "historyForget",
                                target.clone(),
                                cx,
                            );
                        })),
                );
            }
            page = page.child(
                card(t)
                    .child(heading(label, t))
                    .when(!point.text.is_empty(), |card| {
                        card.child(point.text.clone())
                    })
                    .child(point.time.clone())
                    .child(actions),
            );
        }
        page.child(self.pagination(&panel.pages, "history", cx))
    }

    pub(super) fn open_history_branch(
        &mut self,
        action: &'static str,
        mut params: Value,
        cx: &mut Context<Self>,
    ) {
        let pane_id = self.pane_id;
        let prepared = (|| -> Result<_, String> {
            let reply = self.reply.as_ref().ok_or("Refresh history first.")?;
            let Data::History(panel) = &reply.data else {
                return Err("Refresh history first.".into());
            };
            if params["source"].as_str() != Some(panel.source.as_str())
                || params["revision"].as_str() != Some(panel.revision.as_str())
            {
                return Err("This chat changed. Refresh and review the point again.".into());
            }
            let owner = self.owner.upgrade().ok_or("This pane has closed.")?;
            let app = owner.read(cx);
            let (binding, ready) = app.management_binding(pane_id)?;
            if !ready {
                return Err("The chat disconnected. Refresh to reconnect.".into());
            }
            params["context"] = json!(reply.context);
            let rx = app.agent_query(
                pane_id,
                json!({"type":"shob_manage", "action":action, "params":params}),
            )?;
            Ok((binding, panel.source.clone(), rx))
        })();
        let (binding, source, rx) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                self.error = Some(error);
                cx.notify();
                return;
            }
        };
        self.error = None;
        let cwd = binding.cwd.clone();
        let window = self.history.window;
        let owner = self.owner.clone();
        self.request = Some(cx.spawn(async move |this, cx| {
            let response = cx
                .background_executor()
                .spawn(async move {
                    let raw = smol::future::race(
                        async {
                            rx.recv().await.map_err(|_| {
                                "The chat disconnected. Refresh to reconnect.".to_owned()
                            })?
                        },
                        async {
                            smol::Timer::after(Duration::from_secs(60)).await;
                            Err("No response yet. Refresh history before retrying.".into())
                        },
                    )
                    .await?;
                    if let Some(fault) = raw["fault"].as_str() {
                        return Err(fault.to_owned());
                    }
                    let reply: BranchReply = serde_json::from_value(raw)
                        .map_err(|_| "Unexpected worker response. Update the bundled agent.")?;
                    load_branch(reply, &source, &cwd)
                })
                .await;
            let result = response.and_then(|branch| {
                window
                    .update(cx, |_, window, cx| {
                        let owner = owner.upgrade().ok_or("This pane has closed.")?;
                        owner.update(cx, |app, cx| {
                            app.adopt_history_branch(pane_id, binding, branch, window, cx)
                                .map(|_| ())
                        })
                    })
                    .map_err(|_| "This window has closed.")?
            });
            let _ = this.update(cx, |this, cx| {
                this.request = None;
                match result {
                    Err(error) => this.error = Some(error),
                    Ok(()) => {
                        if let Some(reply) = &mut this.reply {
                            reply.note = Some("Opened a linked chat.".into());
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

pub(crate) fn travel_branch(
    raw: Value,
    source: &str,
    cwd: &std::path::Path,
) -> Result<HistoryBranch, String> {
    let reply: BranchReply = serde_json::from_value(raw)
        .map_err(|_| "Unexpected rewind response from the bundled agent.")?;
    load_branch(reply, source, cwd)
}

fn load_branch(
    reply: BranchReply,
    source: &str,
    cwd: &std::path::Path,
) -> Result<HistoryBranch, String> {
    if reply.source != source || reply.session == source {
        return Err("The worker returned a branch for a different chat.".into());
    }
    if reply.attachments.len() > attachments::MAX_RPC_IMAGES
        || reply.rows.len() > 32
        || reply
            .draft
            .as_ref()
            .is_some_and(|draft| draft.len() > 64 * 1024)
    {
        return Err("The worker returned an oversized branch preview.".into());
    }
    let (_, file) = shob_storage::parked_rpc_session(cwd, Some(&reply.session))
        .map_err(|_| "Could not find the new agent journal in this project.")?;
    let folder = file
        .ok_or("Could not find the new agent journal in this project.")?
        .with_extension("");
    let attachments = reply
        .attachments
        .into_iter()
        .enumerate()
        .map(|(index, image)| {
            let (ext, mime) = match image {
                Image::Png => ("png", "image/png"),
                Image::Jpg => ("jpg", "image/jpeg"),
            };
            attachments::from_path(&folder.join(format!("shob-rewind-{index}.{ext}")))
                .filter(|file| file.rpc_mime == Some(mime))
                .ok_or("Could not read an image from the recovered draft.")
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(HistoryBranch {
        session: reply.session,
        draft: reply.draft,
        attachments,
        rows: reply
            .rows
            .into_iter()
            .map(|row| (row.user, row.text))
            .collect(),
        clipped: reply.clipped,
    })
}
