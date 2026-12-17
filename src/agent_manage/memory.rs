use super::*;

#[derive(Deserialize)]
pub(super) struct Memory {
    backend: String,
    active: bool,
    writable: bool,
    searchable: bool,
    stats: bool,
    queue: bool,
    detail: String,
    body: String,
}

fn clear_message(backend: &str) -> &'static str {
    match backend {
        "hindsight" => {
            "Clear this session’s local recall cache? This does not delete the remote Hindsight bank."
        }
        "mnemopi" => {
            "Permanently delete all databases in the configured Mnemopi scope? This can include shared memories from other projects. This cannot be undone."
        }
        "sharpshooter" => {
            "Permanently delete this project’s decision files and pending changes? This cannot be undone."
        }
        _ => {
            "Permanently delete this project’s learned lessons, generated summaries and local memory data? This cannot be undone."
        }
    }
}

impl Manage {
    pub(super) fn memory(&self, memory: &Memory, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let busy = self.request.is_some();
        let active = memory.active;
        let off = memory.backend == "off";
        let mut modes = row();
        for (mode, label, description) in [
            (
                "off",
                "Off",
                "Turn off memory. Existing stored information won’t be deleted.",
            ),
            (
                "local",
                "Local summaries",
                "Summarize sessions and save learned lessons by project. Summarization can send chat content to your model provider and use tokens.",
            ),
            (
                "mnemopi",
                "Mnemopi",
                "Enable searchable SQLite memory. Extraction and embedding may use model providers, and configured banks may be shared across projects.",
            ),
        ] {
            let current = mode == memory.backend;
            let backend = memory.backend.clone();
            modes = modes.child(button(mode, label).selected(current).disabled(current || busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.review(format!("Change the user-wide memory preference to {label}? {description} Project overrides still apply."), "Apply preference", "memorySet", json!({"backend":backend, "mode":mode}), cx);
                })));
        }
        let title = if off {
            "Memory is off".to_owned()
        } else {
            format!(
                "{}  ·  {}",
                memory.backend,
                if active { "Active" } else { "Not connected" }
            )
        };
        let detail = if off {
            "Choose how the bundled agent should remember information across chats."
        } else {
            &memory.detail
        };
        let mut page = column().child(
            card(t)
                .child(heading(title, t))
                .when(!detail.is_empty(), |card| card.child(detail.to_owned()))
                .child(modes),
        );
        if off {
            return page;
        }
        if memory.writable || memory.searchable {
            let mut input = row().child(
                div()
                    .min_w(px(160.))
                    .flex_1()
                    .child(Input::new(&self.lesson).small().disabled(busy)),
            );
            if memory.searchable {
                let backend = memory.backend.clone();
                input = input.child(button("memory-search", "Search").disabled(busy).on_click(
                    cx.listener(move |this, _, _, cx| {
                        let value = this.lesson.read(cx).value();
                        this.send(
                            "memorySearch",
                            json!({"backend":backend,"value":value.as_ref()}),
                            cx,
                        );
                    }),
                ));
            }
            if memory.writable {
                let backend = memory.backend.clone();
                input = input.child(button("memory-save", "Remember").primary().disabled(busy).on_click(cx.listener(move |this, _, _, cx| {
                    let value = this.lesson.read(cx).value();
                    if value.trim().is_empty() {
                        this.error = Some("Enter a lesson before saving.".into());
                        cx.notify();
                        return;
                    }
                    this.review(format!("Save this lesson to {backend}? Future chats may include it in the model’s context. Do not save secrets."), "Remember", "memorySave", json!({"backend":backend, "value":value.as_ref()}), cx);
                })));
            }
            page = page.child(input);
        }
        let mut tools = row();
        for (action, label, available) in [
            ("memory", "Overview", true),
            ("memoryStats", "Statistics", memory.stats),
            ("memoryQueue", "Queue", memory.queue),
        ] {
            if !available {
                continue;
            }
            let backend = memory.backend.clone();
            tools = tools.child(button(action, label).disabled(busy).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.send(action, json!({"backend":backend}), cx);
                },
            )));
        }
        let backend = memory.backend.clone();
        tools = tools.child(button("memory-sync", "Consolidate").disabled(busy || !active).on_click(cx.listener(move |this, _, _, cx| {
            this.review("Request memory consolidation now? This can send session content to the configured provider and use tokens.".into(), "Consolidate", "memorySync", json!({"backend":backend}), cx);
        })));
        let backend = memory.backend.clone();
        tools = tools.child(
            button(
                "memory-clear",
                if backend == "hindsight" {
                    "Clear cache"
                } else {
                    "Clear memory"
                },
            )
            .ghost()
            .disabled(busy || !active)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.review(
                    clear_message(&backend).to_owned(),
                    "Clear",
                    "memoryClear",
                    json!({"backend":backend}),
                    cx,
                );
            })),
        );
        let body = if memory.body.is_empty() {
            "No memory context to display."
        } else {
            &memory.body
        };
        page.child(tools).child(card(t).child(body.to_owned()))
    }
}
