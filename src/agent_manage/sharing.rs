use super::*;
use crate::{ManageBinding, command_argument};

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Intent {
    Open,
    Snapshot,
    View,
    Interactive,
    Stop,
    Usage,
}

impl Intent {
    pub(super) fn command(command: &str) -> Option<Self> {
        if let Some(args) = command_argument(command, "/share") {
            return Some(if args.is_empty() {
                Self::Snapshot
            } else {
                Self::Usage
            });
        }
        Some(match command_argument(command, "/collab")? {
            "" | "status" => Self::Open,
            "view" => Self::View,
            "interactive" => Self::Interactive,
            "stop" => Self::Stop,
            _ => Self::Usage,
        })
    }
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Panel {
    server_url: Option<String>,
    store: String,
    redaction: bool,
    relay_url: Option<String>,
    web_url: Option<String>,
    name: String,
    uploading: bool,
    failure: Option<SharedString>,
    snapshot: Option<Snapshot>,
    room: Option<Room>,
    approved: Option<Request>,
}

#[derive(Deserialize, PartialEq)]
struct Snapshot {
    link: SharedString,
    method: String,
    truncated: bool,
}

#[derive(Deserialize, PartialEq)]
struct Room {
    interactive: bool,
    link: Option<SharedString>,
    guests: usize,
    requests: Vec<Request>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Request {
    id: SharedString,
    name: SharedString,
    text: String,
    follow_up: bool,
}

impl Panel {
    pub(super) fn monitor(&self) -> bool {
        self.room.is_some() || self.uploading
    }

    fn consent(&self, intent: Intent) -> Result<Confirm, &'static str> {
        let (action, label, message) = match intent {
            Intent::Snapshot => {
                let url = self
                    .server_url
                    .as_ref()
                    .ok_or("Set a valid HTTPS share server in runtime settings first.")?;
                if self.uploading {
                    return Err("A snapshot is already uploading.");
                }
                let destination = if self.store == "gist" {
                    format!("a secret GitHub gist (fallback and viewer: {url})")
                } else {
                    url.clone()
                };
                let redaction = if self.redaction {
                    "Configured secrets will be masked, but images and other sensitive data may remain."
                } else {
                    "No configured secret masking is active."
                };
                (
                    "sharingSnapshot",
                    "Upload snapshot",
                    format!(
                        "Upload an encrypted snapshot to {destination}? It includes session history, tool output, images and system instructions. {redaction} Anyone with the link can read it. Stopping a live room does not revoke a snapshot."
                    ),
                )
            }
            Intent::View | Intent::Interactive => {
                if self.room.is_some() {
                    return Err("Stop the active room before starting another.");
                }
                let relay = self
                    .relay_url
                    .as_ref()
                    .ok_or("Check the collaboration relay in runtime settings.")?;
                let web = self
                    .web_url
                    .as_ref()
                    .ok_or("Check the collaboration viewer in runtime settings.")?;
                let (action, label, access) = if intent == Intent::Interactive {
                    (
                        "sharingInteractive",
                        "Start interactive room",
                        "Guests can submit prompts for your review. Only you can send them and approve tools.",
                    )
                } else {
                    (
                        "sharingView",
                        "Start view-only room",
                        "Guests cannot send prompts or approve tools.",
                    )
                };
                (
                    action,
                    label,
                    format!(
                        "Share live as {} through {relay} (viewer: {web})? Anyone with the encrypted link can see unredacted history, paths, images, tool output and future activity. {access} Closing this panel does not stop sharing. Use /collab stop or wait for the one-hour limit.",
                        self.name
                    ),
                )
            }
            _ => return Err("Usage: /share or /collab [view | interactive | stop | status]"),
        };
        Ok(Confirm {
            message,
            label,
            action,
            params: json!({"confirm":action}),
        })
    }
}

impl Manage {
    pub(super) fn sharing_received(
        &mut self,
        binding: Option<ManageBinding>,
        cx: &mut Context<Self>,
    ) {
        let Tab::Sharing(intent) = self.tab else {
            return;
        };
        self.tab = Tab::Sharing(Intent::Open);
        let Some(Reply {
            data: Data::Sharing(panel),
            note,
            ..
        }) = &mut self.reply
        else {
            return;
        };
        if let Some(binding) = binding {
            let Some(request) = panel.approved.take() else {
                self.error = Some("The guest request expired. Refresh to review the room.".into());
                return;
            };
            let id = self.pane_id;
            let result = self.owner.update(cx, move |app, cx| {
                if app.management_binding(id)? != (binding, true) {
                    return Err("The chat changed. The guest prompt was not sent.".to_owned());
                }
                app.thread_send(id, request.text, !request.follow_up, cx)
            });
            match result {
                Ok(Ok(state)) => *note = Some(format!("Guest prompt {state}.")),
                Ok(Err(error)) => self.error = Some(error),
                Err(_) => self.error = Some("The chat closed before the prompt was sent.".into()),
            }
        } else if intent == Intent::Stop {
            if panel.room.is_some() {
                self.send("sharingStop", json!({}), cx);
            } else {
                *note = Some("No active room.".into());
            }
        } else if intent != Intent::Open {
            self.review_sharing(intent, cx);
        }
    }

    fn review_sharing(&mut self, intent: Intent, cx: &mut Context<Self>) {
        let Some(Reply {
            data: Data::Sharing(panel),
            ..
        }) = &self.reply
        else {
            return;
        };
        match panel.consent(intent) {
            Ok(review) => self.review(
                review.message,
                review.label,
                review.action,
                review.params,
                cx,
            ),
            Err(message) => {
                self.error = Some(message.to_owned());
                cx.notify();
            }
        }
    }

    fn copy_link(
        &self,
        id: &'static str,
        label: &'static str,
        link: SharedString,
        cx: &Context<Self>,
    ) -> Button {
        button(id, label)
            .disabled(self.request.is_some())
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(link.to_string()));
                if let Some(reply) = &mut this.reply {
                    reply.note =
                        Some("Copied the private link, including its decryption key.".into());
                }
                cx.notify();
            }))
    }

    pub(super) fn render_sharing(&self, panel: &Panel, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let busy = self.request.is_some();
        let start = |id, label, intent, disabled| {
            button(id, label)
                .disabled(busy || disabled)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.review_sharing(intent, cx);
                }))
        };
        let mut live = card(t).child(heading("Live collaboration", t));
        if let Some(room) = &panel.room {
            let mode = if room.interactive {
                "Interactive"
            } else {
                "View-only"
            };
            let status = if room.link.is_some() {
                "Live"
            } else {
                "Connecting…"
            };
            let mut controls = row().child(
                button("sharing-stop", "Stop sharing")
                    .danger()
                    .disabled(busy)
                    .on_click(
                        cx.listener(|this, _, _, cx| this.send("sharingStop", json!({}), cx)),
                    ),
            );
            if let Some(link) = &room.link {
                controls = controls.child(self.copy_link(
                    "sharing-copy",
                    "Copy live link",
                    link.clone(),
                    cx,
                ));
            }
            live = live.child(format!("{status} · {mode} · {} guests", room.guests))
                .child("Sharing continues when you close this panel. Use /collab stop to revoke the live link.")
                .child(controls);
            for (index, request) in room.requests.iter().enumerate() {
                let id = request.id.clone();
                let reject = id.clone();
                let label = if request.follow_up {
                    "Send follow-up"
                } else {
                    "Send or steer"
                };
                let text = request.text.clone();
                live = live.child(card(t)
                    .child(heading(format!("Prompt from {} (guest)", request.name), t))
                    .child(text.clone())
                    .child(row().child(button(("sharing-review", index), "Review prompt").disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.review(format!("Send this guest prompt using the chat’s current permissions?\n\n{text}"), label,
                                "sharingAccept", json!({"id":id}), cx);
                        })))
                        .child(button(("sharing-decline", index), "Decline").disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.send("sharingDecline", json!({"id":reject}), cx))))));
            }
        } else {
            live = live.child("Share this chat for up to an hour. Interactive guests can submit prompts for your approval.")
                .child(row().child(start("sharing-view", "View only", Intent::View, false))
                    .child(start("sharing-interactive", "Interactive", Intent::Interactive, false)));
        }
        let mut snapshot = card(t)
            .child(heading("Encrypted snapshot", t))
            .child("Create a private link to the current history without sharing future activity.")
            .child(row().child(start(
                "sharing-snapshot",
                if panel.uploading {
                    "Uploading…"
                } else {
                    "Review upload"
                },
                Intent::Snapshot,
                panel.uploading,
            )));
        if let Some(result) = &panel.snapshot {
            snapshot = snapshot
                .child(
                    row()
                        .child(format!("Uploaded via {}", result.method))
                        .child(self.copy_link(
                            "sharing-copy-snapshot",
                            "Copy snapshot link",
                            result.link.clone(),
                            cx,
                        )),
                )
                .when(result.truncated, |card| {
                    card.child("Large content was trimmed to fit the upload limit.")
                });
        }
        column()
            .when_some(panel.failure.clone(), |page, message| {
                page.child(div().text_color(t.block_failure).child(message))
            })
            .child(live)
            .child(snapshot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharing_commands_do_not_treat_unknown_modes_as_permission() {
        assert!(Tab::command("/shareable").is_none());
        assert!(Tab::command("/collaboration").is_none());
        for command in [
            "/share now",
            "/collab interactive now",
            "/collab stop\n/send",
        ] {
            assert!(matches!(
                Tab::command(command),
                Some(Tab::Sharing(Intent::Usage))
            ));
        }
        assert!(matches!(
            Tab::command("/collab:view"),
            Some(Tab::Sharing(Intent::View))
        ));
        assert!(matches!(
            Tab::command("/collab stop"),
            Some(Tab::Sharing(Intent::Stop))
        ));
    }

    #[test]
    fn sharing_consent_identifies_recipient_access_and_redaction() {
        let mut panel: Panel = serde_json::from_value(json!({
            "serverUrl":"https://share.example/s", "store":"gist", "redaction":false,
            "relayUrl":"wss://relay.example", "webUrl":"https://viewer.example", "name":"Host", "uploading":false
        })).unwrap();
        let snapshot = panel.consent(Intent::Snapshot).unwrap();
        assert!(
            snapshot.message.contains("gist")
                && snapshot.message.contains("share.example")
                && snapshot.message.contains("No configured secret masking")
        );
        let control = panel.consent(Intent::Interactive).unwrap();
        assert!(
            control.message.contains("relay.example")
                && control.message.contains("viewer.example")
                && control.message.contains("submit prompts")
        );
        assert_ne!(control.params, panel.consent(Intent::View).unwrap().params);
        panel.web_url = None;
        assert!(panel.consent(Intent::Interactive).is_err());
        panel.uploading = true;
        assert!(panel.consent(Intent::Snapshot).is_err());
    }
}
