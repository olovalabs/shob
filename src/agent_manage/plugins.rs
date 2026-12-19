use super::*;

#[derive(Clone, Copy, Deserialize, PartialEq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum View {
    Installed,
    Configure,
    Sources,
    Catalog,
    Package,
    Source,
    Interfaces,
    Discovery,
    Capability,
}

impl View {
    fn parent(self) -> Option<(Self, &'static str)> {
        match self {
            Self::Configure => Some((Self::Installed, "Back to installed plugins")),
            Self::Catalog | Self::Package | Self::Source => {
                Some((Self::Sources, "Back to plugin sources"))
            }
            Self::Capability => Some((Self::Discovery, "Back to discovery")),
            _ => None,
        }
    }

    fn is_source_review(self) -> bool {
        matches!(self, Self::Package | Self::Source)
    }
}

#[derive(Deserialize)]
pub(super) struct Panel {
    view: View,
    target: String,
    filter: String,
    description: String,
    #[serde(flatten)]
    pages: Pages,
    rows: Vec<Entry>,
    #[serde(skip)]
    editor: Option<Editor>,
}

impl Panel {
    fn params(&self, page: usize, filter: &str) -> Value {
        json!({
            "view": self.view, "target": self.target,
            "filter": filter, "page": page.to_string(),
        })
    }
}

#[derive(Deserialize)]
struct Entry {
    name: String,
    info: String,
    #[serde(default)]
    actions: Vec<Action>,
}

#[derive(Deserialize)]
struct Action {
    label: String,
    input: Option<String>,
    #[serde(default)]
    secret: bool,
    #[serde(flatten)]
    operation: Operation,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Operation {
    Navigate {
        view: View,
        target: String,
    },
    Change {
        action: Change,
        ticket: String,
        warning: String,
    },
}

#[derive(Deserialize)]
enum Change {
    #[serde(rename = "pluginsRemove")]
    Remove,
    #[serde(rename = "pluginsSourceRemove")]
    SourceRemove,
    #[serde(rename = "pluginsChange")]
    Apply,
}

impl Change {
    fn confirmation(&self, view: View) -> (&'static str, &'static str) {
        match self {
            Self::Remove => ("Remove plugin", "pluginsRemove"),
            Self::SourceRemove => ("Remove marketplace", "pluginsSourceRemove"),
            Self::Apply => {
                let label = match view {
                    View::Sources => "Update catalog",
                    View::Catalog | View::Package => "Trust and install",
                    View::Source => "Add marketplace",
                    _ => "Apply",
                };
                (label, "pluginsChange")
            }
        }
    }
}

struct Editor {
    index: (usize, usize),
    value: Entity<InputState>,
}

pub(super) struct Fields {
    filter: Entity<InputState>,
    _enter: gpui::Subscription,
}

impl Fields {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Manage>) -> Self {
        let filter = field("Filter by name…", 128, window, cx);
        let enter = cx.subscribe(&filter, |this: &mut Manage, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. })
                && this.tab == Tab::Plugins
                && this.request.is_none()
                && this.confirm.is_none()
            {
                this.filter_plugins(cx);
            }
        });
        Self {
            filter,
            _enter: enter,
        }
    }

    fn clear_filter(&self, window: &mut Window, cx: &mut Context<Manage>) {
        self.filter
            .update(cx, |input, cx| input.set_value("", window, cx));
    }
}

impl Manage {
    fn plugin_panel(&mut self) -> Option<&mut Panel> {
        match self.reply.as_mut().map(|reply| &mut reply.data) {
            Some(Data::Plugins(panel)) => Some(panel),
            _ => None,
        }
    }

    fn show_plugins(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(panel) = self.plugin_panel() {
            panel.editor = None;
        }
        self.plugins.clear_filter(window, cx);
        self.send("plugins", json!({"view": view}), cx);
    }

    fn filter_plugins(&mut self, cx: &mut Context<Self>) {
        let filter = self.plugins.filter.read(cx).value();
        let Some(panel) = self.plugin_panel() else {
            return;
        };
        if !panel.view.is_source_review() {
            let params = panel.params(1, filter.trim());
            panel.editor = None;
            self.send("plugins", params, cx);
        }
    }

    fn plugin_action(
        &mut self,
        index: (usize, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(panel) = self.plugin_panel() else {
            return;
        };
        let Some(action) = panel.rows.get(index.0).and_then(|r| r.actions.get(index.1)) else {
            return;
        };
        let value = if let Some(placeholder) = &action.input {
            if let Some(editor) = panel.editor.as_ref().filter(|e| e.index == index) {
                Some(editor.value.read(cx).value())
            } else {
                // The worker measures UTF-16 code units; allow the equivalent UTF-8 input.
                let max_bytes = match &action.operation {
                    Operation::Navigate { .. } => 3 * 512,
                    Operation::Change { .. } => 3 * 4096,
                };
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder.clone())
                        .masked(action.secret)
                        .max_bytes(max_bytes)
                });
                input.update(cx, |input, cx| input.focus(window, cx));
                panel.editor = Some(Editor {
                    index,
                    value: input,
                });
                self.error = None;
                cx.notify();
                return;
            }
        } else {
            None
        };
        match &action.operation {
            Operation::Navigate { view, target } => {
                let params = json!({
                    "view": view, "target": value.as_deref().map(str::trim).unwrap_or(target),
                });
                if action.input.is_none() {
                    panel.editor = None;
                }
                self.plugins.clear_filter(window, cx);
                self.send("plugins", params, cx);
            }
            Operation::Change {
                action,
                ticket,
                warning,
            } => {
                let (label, command) = action.confirmation(panel.view);
                let warning = warning.clone();
                let mut params = panel.params(panel.pages.page, &panel.filter);
                params["ticket"] = json!(ticket);
                if let Some(value) = value {
                    params["value"] = Value::String(value.to_string());
                }
                panel.editor = None;
                self.review(warning, label, command, params, cx);
            }
        }
    }

    fn plugin_page_button(&self, label: &'static str, page: usize, cx: &Context<Self>) -> Button {
        button(label, label)
            .disabled(self.request.is_some())
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(panel) = this.plugin_panel() {
                    let params = panel.params(page, &panel.filter);
                    panel.editor = None;
                    this.send("plugins", params, cx);
                }
            }))
    }

    pub(super) fn render_plugins(&self, data: &Panel, cx: &mut Context<Self>) -> Div {
        let t = *active_tokens(cx);
        let busy = self.request.is_some();
        let parent = data.view.parent();
        let section = parent.map_or(data.view, |(view, _)| view);
        let mut nav = row();
        for (view, id, label) in [
            (View::Installed, "plugins-installed", "Installed"),
            (View::Sources, "plugins-sources", "Get plugins"),
            (View::Interfaces, "plugins-interfaces", "Live interfaces"),
            (View::Discovery, "plugins-discovery", "Discovery"),
        ] {
            nav = nav.child(
                button(id, label)
                    .selected(section == view)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_plugins(view, window, cx);
                    })),
            );
        }
        if !data.view.is_source_review() {
            nav = nav.child(
                button("plugins-reload", "Reload")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(panel) = this.plugin_panel() {
                            let params = panel.params(panel.pages.page, &panel.filter);
                            panel.editor = None;
                            this.review(
                                "Rediscover enabled skills and commands and rebuild this chat’s prompt? Installed code and project content must be trusted. Extension hooks and tools change in new chats only.".into(),
                                "Reload",
                                "pluginsReload",
                                params,
                                cx,
                            );
                        }
                    })),
            );
        }
        let mut body = column()
            .child(nav)
            .when_some(parent, |body, (view, label)| {
                body.child(
                    row().child(
                        button("plugins-back", label)
                            .ghost()
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.show_plugins(view, window, cx);
                            })),
                    ),
                )
            })
            .child(data.description.clone());
        if matches!(data.view, View::Sources) {
            body = body.child("To update an npm or Git plugin, review and install the newer version. For marketplace plugins, update the catalog, then browse it and review the reinstall.");
        }
        if !data.view.is_source_review() {
            let page = data.pages.page;
            let noun = if matches!(data.view, View::Sources) {
                "marketplaces"
            } else {
                "results"
            };
            body = body.child(
                row()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(160.))
                            .child(Input::new(&self.plugins.filter).small().disabled(busy)),
                    )
                    .child(
                        button("plugins-filter", "Filter")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.filter_plugins(cx))),
                    )
                    .when(!data.filter.is_empty(), |bar| {
                        bar.child(format!("Matching ‘{}’", data.filter)).child(
                            button("plugins-clear", "Clear")
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.plugins.clear_filter(window, cx);
                                    this.filter_plugins(cx);
                                })),
                        )
                    })
                    .child(format!("{} {noun}", data.pages.total))
                    .when(page > 1, |bar| {
                        bar.child(self.plugin_page_button("Previous", page - 1, cx))
                    })
                    .when(page > 1 || data.pages.more, |bar| {
                        bar.child(format!("Page {page}"))
                    })
                    .when(data.pages.more, |bar| {
                        bar.child(self.plugin_page_button("Next", page + 1, cx))
                    }),
            );
        }
        if data.rows.is_empty() {
            body = body.child(match data.view {
                View::Installed if data.pages.total == 0 && data.filter.is_empty() => {
                    "No installed plugins. Choose Get plugins to add one."
                }
                _ if !data.filter.is_empty() => "No matching entries on this page.",
                _ => "No entries on this page.",
            });
        }
        for (i, entry) in data.rows.iter().enumerate() {
            let mut controls = row();
            let mut editor = None;
            for (j, action) in entry.actions.iter().enumerate() {
                let index = (i, j);
                if let Some(input) = data.editor.as_ref().filter(|e| e.index == index) {
                    let label = match &action.operation {
                        Operation::Navigate { .. } => "Review source",
                        Operation::Change { .. } => "Review change",
                    };
                    editor = Some(
                        column()
                            .child(action.label.clone())
                            .child(Input::new(&input.value).small().disabled(busy))
                            .child(
                                row()
                                    .child(
                                        button("plugins-cancel", "Cancel").disabled(busy).on_click(
                                            cx.listener(|this, _, _, cx| {
                                                if let Some(panel) = this.plugin_panel() {
                                                    panel.editor = None;
                                                    this.error = None;
                                                    cx.notify();
                                                }
                                            }),
                                        ),
                                    )
                                    .child(
                                        button("plugins-review", label)
                                            .primary()
                                            .disabled(busy)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.plugin_action(index, window, cx);
                                            })),
                                    ),
                            ),
                    );
                    continue;
                }
                controls = controls.child(
                    Button::new(("plugin-action", j))
                        .small()
                        .label(action.label.clone())
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.plugin_action(index, window, cx);
                        })),
                );
            }
            body = body.child(
                card(t)
                    .id(("plugin-entry", i))
                    .child(heading(entry.name.clone(), t))
                    .when(!entry.info.is_empty(), |card| {
                        card.child(entry.info.clone())
                    })
                    .when(!entry.actions.is_empty(), |card| card.child(controls))
                    .children(editor),
            );
        }
        body
    }
}
