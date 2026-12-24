use super::*;

const SEARCH_BYTES: usize = 256;
const VALUE_BYTES: usize = 8192;

#[derive(Deserialize)]
struct Choice {
    value: String,
    label: String,
    description: Option<String>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Boolean,
    Enum,
    Number,
    String,
    Array,
    Record,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Self::Boolean => "Boolean",
            Self::Enum => "Choice",
            Self::Number => "Number",
            Self::String => "Text",
            Self::Array => "List",
            Self::Record => "Map",
        }
    }
}

#[derive(Deserialize)]
struct Setting {
    id: String,
    #[serde(rename = "type")]
    kind: Kind,
    section: String,
    label: Option<String>,
    description: Option<String>,
    warning: Option<String>,
    source: String,
    saved: bool,
    effective: Option<String>,
    global: Option<String>,
    fallback: Option<String>,
    blocked: Option<String>,
    revision: Option<String>,
    #[serde(default)]
    initial: String,
    #[serde(default)]
    choices: Vec<Choice>,
    #[serde(default)]
    ordered: bool,
}

impl Setting {
    fn title(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.id)
    }

    fn valid_choices(&self, values: &[String]) -> bool {
        values.iter().enumerate().all(|(i, value)| {
            self.choices.iter().any(|choice| choice.value == *value) && !values[..i].contains(value)
        })
    }
}

#[derive(Deserialize)]
pub(super) struct Panel {
    #[serde(flatten)]
    pages: Pages,
    query: String,
    #[serde(rename = "savedOnly")]
    saved_only: bool,
    rows: Vec<Setting>,
    #[serde(skip)]
    edit: Option<Edit>,
}

fn params(query: &str, saved_only: bool, page: usize) -> Value {
    json!({
        "query": query,
        "filter": if saved_only { "saved" } else { "all" },
        "page": page.to_string(),
    })
}

impl Panel {
    fn params(&self, page: usize) -> Value {
        params(&self.query, self.saved_only, page)
    }
}

pub(super) struct Fields {
    pub(super) query: Entity<InputState>,
    _enter: gpui::Subscription,
}

struct Edit {
    index: usize,
    input: Editor,
}

enum Editor {
    Text(Entity<InputState>),
    Choice(Option<usize>),
    List(Vec<String>),
}

impl Editor {
    fn value(&self, setting: &Setting, cx: &App) -> Result<(String, Option<String>), &'static str> {
        let (value, label) = match self {
            Self::Choice(Some(i)) => {
                let choice = &setting.choices[*i];
                (choice.value.clone(), Some(choice.label.clone()))
            }
            Self::Choice(None) => return Err("Choose a value before reviewing the change."),
            Self::List(values) => {
                if !setting.valid_choices(values) {
                    return Err("Remove unavailable or duplicate items before saving.");
                }
                (json!(values).to_string(), None)
            }
            Self::Text(input) => {
                let value = input.read(cx).value();
                match setting.kind {
                    Kind::Number if value.trim().is_empty() => return Err("Enter a number."),
                    Kind::Array if !setting.choices.is_empty() => {
                        let values = serde_json::from_str::<Vec<String>>(&value)
                            .map_err(|_| "Enter a JSON array of strings.")?;
                        if !setting.valid_choices(&values) {
                            return Err("Use only the listed values, without duplicates.");
                        }
                    }
                    Kind::Array => {
                        serde_json::from_str::<Vec<Value>>(&value)
                            .map_err(|_| "Enter a JSON array, such as [].")?;
                    }
                    Kind::Record => {
                        serde_json::from_str::<serde_json::Map<String, Value>>(&value)
                            .map_err(|_| "Enter a JSON object, such as {}.")?;
                    }
                    _ => {}
                }
                (value.to_string(), None)
            }
        };
        if value.len() > VALUE_BYTES {
            return Err("Settings values cannot exceed 8 KiB.");
        }
        Ok((value, label))
    }
}

impl Fields {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Manage>) -> Self {
        let query = field(
            "Search keys, descriptions, groups or choices",
            SEARCH_BYTES,
            window,
            cx,
        );
        let enter = cx.subscribe(&query, |this: &mut Manage, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. })
                && this.tab == Tab::Settings
                && this.request.is_none()
                && this.confirm.is_none()
                && this.settings_page().is_some_and(|page| page.edit.is_none())
            {
                this.find_settings(cx);
            }
        });
        Self {
            query,
            _enter: enter,
        }
    }
}

impl Manage {
    fn settings_page(&self) -> Option<&Panel> {
        match &self.reply.as_ref()?.data {
            Data::Settings(page) => Some(page),
            _ => None,
        }
    }

    fn settings_page_mut(&mut self) -> Option<&mut Panel> {
        match &mut self.reply.as_mut()?.data {
            Data::Settings(page) => Some(page),
            _ => None,
        }
    }

    pub(super) fn refresh_settings(&mut self, cx: &mut Context<Self>) {
        let params = match self.settings_page() {
            Some(page) => page.params(page.pages.page),
            None => params(self.settings.query.read(cx).value().trim(), false, 1),
        };
        self.send("settings", params, cx);
    }

    fn find_settings(&mut self, cx: &mut Context<Self>) {
        let query = self.settings.query.read(cx).value();
        let saved_only = self.settings_page().is_some_and(|page| page.saved_only);
        self.send("settings", params(query.trim(), saved_only, 1), cx);
    }

    fn edit_setting(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.settings_page_mut() else {
            return;
        };
        let setting = &page.rows[index];
        let mut text = || {
            Editor::Text(cx.new(|cx| {
                let input = InputState::new(window, cx).max_bytes(VALUE_BYTES);
                let input = if matches!(setting.kind, Kind::Number) {
                    input
                } else {
                    input.auto_grow(1, 8)
                };
                input.default_value(setting.initial.clone())
            }))
        };
        let input = match setting.kind {
            Kind::Boolean | Kind::Enum => Editor::Choice(
                setting
                    .choices
                    .iter()
                    .position(|choice| choice.value == setting.initial),
            ),
            Kind::Array if !setting.choices.is_empty() => {
                serde_json::from_str(&setting.initial).map_or_else(|_| text(), Editor::List)
            }
            _ => text(),
        };
        if let Editor::Text(input) = &input {
            input.update(cx, |input, cx| input.focus(window, cx));
        }
        page.edit = Some(Edit { index, input });
        self.scroll.set_offset(Default::default());
        self.error = None;
        cx.notify();
    }

    fn review_setting(&mut self, index: usize, reset: bool, cx: &mut Context<Self>) {
        let Some(page) = self.settings_page() else {
            return;
        };
        let setting = &page.rows[index];
        let Some(revision) = &setting.revision else {
            return;
        };
        let mut params = page.params(page.pages.page);
        params["id"] = json!(setting.id);
        params["revision"] = json!(revision);
        let (mut message, label, action) = if reset {
            (
                format!(
                    "Remove the global value for {} and use the inherited value?",
                    setting.id
                ),
                "Remove global value",
                "settingsReset",
            )
        } else {
            let Some(edit) = page.edit.as_ref().filter(|edit| edit.index == index) else {
                return;
            };
            let (value, choice) = match edit.input.value(setting, cx) {
                Ok(value) => value,
                Err(error) => {
                    self.error = Some(error.into());
                    cx.notify();
                    return;
                }
            };
            params["value"] = Value::String(value);
            let message = match choice {
                Some(choice) => format!("Set {} to {choice} globally?", setting.id),
                None => format!("Save a global value for {}?", setting.id),
            };
            (message, "Save globally", "settingsSet")
        };
        message.push_str(" This changes the runtime configuration for all chats that use it. Higher-priority settings still apply.");
        if !reset && let Some(warning) = &setting.warning {
            message.push_str("\n\n");
            message.push_str(warning);
        }
        self.scroll.set_offset(Default::default());
        self.review(message, label, action, params, cx);
    }

    fn pick_setting_choice(&mut self, choice: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self.settings_page_mut() else {
            return;
        };
        let Some(edit) = &mut page.edit else {
            return;
        };
        let value = &page.rows[edit.index].choices[choice].value;
        match &mut edit.input {
            Editor::Text(input) => input.update(cx, |input, cx| {
                input.set_value(value.clone(), window, cx);
            }),
            Editor::Choice(current) => *current = Some(choice),
            Editor::List(values) => values.push(value.clone()),
        }
        self.error = None;
        cx.notify();
    }

    fn change_setting_list(
        &mut self,
        position: usize,
        target: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if let Some(Edit {
            input: Editor::List(values),
            ..
        }) = self.settings_page_mut().and_then(|page| page.edit.as_mut())
        {
            if let Some(target) = target {
                values.swap(position, target);
            } else {
                values.remove(position);
            }
            self.error = None;
            cx.notify();
        }
    }

    fn setting_list(&self, setting: &Setting, values: &[String], cx: &Context<Self>) -> Div {
        let busy = self.request.is_some();
        let mut list = column().when(values.is_empty(), |list| list.child("No items selected."));
        for (position, value) in values.iter().enumerate() {
            let name = match setting.choices.iter().find(|choice| &choice.value == value) {
                Some(choice) => choice.label.clone(),
                None => format!("{value} (unavailable)"),
            };
            let mut item = row().child(if setting.ordered {
                format!("{}. {name}", position + 1)
            } else {
                name
            });
            if setting.ordered {
                for (id, label, target) in [
                    ("setting-up", "Move up", position.checked_sub(1)),
                    (
                        "setting-down",
                        "Move down",
                        (position + 1 < values.len()).then_some(position + 1),
                    ),
                ] {
                    if let Some(target) = target {
                        item = item.child(button((id, position), label).disabled(busy).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.change_setting_list(position, Some(target), cx);
                            }),
                        ));
                    }
                }
            }
            list = list.child(
                item.child(
                    button(("setting-remove", position), "Remove")
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change_setting_list(position, None, cx);
                        })),
                ),
            );
        }
        list
    }

    fn setting_editor(&self, setting: &Setting, edit: &Edit, cx: &Context<Self>) -> Div {
        let busy = self.request.is_some();
        let mut editor = column().child("Global value");
        let raw_options =
            matches!(&edit.input, Editor::Text(_)) && matches!(setting.kind, Kind::Array);
        match &edit.input {
            Editor::Text(input) => {
                let hint = match setting.kind {
                    Kind::Array => "Enter a JSON array. Use [] for an empty list.",
                    Kind::Record => "Enter a JSON object. Use {} for an empty map.",
                    Kind::Number if setting.choices.is_empty() => "Enter a number.",
                    Kind::Number => "Enter a number or choose a preset.",
                    _ => "Enter plain text. An empty string is a value, not an inherited setting.",
                };
                editor = editor
                    .child(hint)
                    .child(Input::new(input).small().disabled(busy));
            }
            Editor::Choice(None) => {
                editor = editor.child("Choose a value to replace the current setting.");
            }
            Editor::Choice(Some(_)) => {}
            Editor::List(values) => {
                editor = editor
                    .child(self.setting_list(setting, values, cx))
                    .child("Available choices");
            }
        }
        for (i, choice) in setting.choices.iter().enumerate() {
            let mut option = row();
            if raw_options {
                option = option.child(format!("{} ({})", choice.label, choice.value));
            } else {
                let in_list =
                    matches!(&edit.input, Editor::List(values) if values.contains(&choice.value));
                let selected = in_list
                    || matches!(&edit.input, Editor::Choice(Some(current)) if *current == i);
                option = option.child(
                    Button::new(("setting-choice", i))
                        .small()
                        .label(choice.label.clone())
                        .selected(selected)
                        .disabled(busy || in_list)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.pick_setting_choice(i, window, cx);
                        })),
                );
            }
            editor = editor.child(
                option.when_some(choice.description.as_ref(), |option, text| {
                    option.child(text.clone())
                }),
            );
        }
        let index = edit.index;
        editor.child(
            row()
                .child(
                    button("setting-cancel", "Cancel")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(page) = this.settings_page_mut() {
                                page.edit = None;
                            }
                            this.error = None;
                            cx.notify();
                        })),
                )
                .child(
                    button("setting-save", "Review change")
                        .primary()
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.review_setting(index, false, cx);
                        })),
                ),
        )
    }

    fn setting_card(&self, setting: &Setting, t: ThemeTokens) -> Div {
        let mut body = card(t)
            .child(
                row()
                    .child(heading(setting.title().to_owned(), t))
                    .child(setting.section.clone()),
            )
            .child(format!(
                "{}  ·  {}  ·  Source: {}",
                setting.id,
                setting.kind.label(),
                setting.source
            ))
            .when_some(setting.description.as_ref(), |body, text| {
                body.child(text.clone())
            })
            .when_some(setting.warning.as_ref(), |body, text| {
                body.child(div().text_color(t.block_warning).child(text.clone()))
            })
            .when_some(setting.effective.as_ref(), |body, value| {
                body.child(format!("Effective: {value}"))
            });
        body = match &setting.global {
            Some(value) => body.child(format!("Global: {value}")),
            None if setting.saved => body.child("Global: Saved (value not shown)"),
            None => body.child("Global: Inherited (no value saved)"),
        };
        body.when_some(setting.fallback.as_ref(), |body, value| {
            body.child(format!("Default: {value}"))
        })
        .when_some(setting.blocked.as_ref(), |body, reason| {
            body.child(div().text_color(t.text_muted).child(reason.clone()))
        })
    }

    fn settings_pagination(&self, page: &Panel, cx: &Context<Self>) -> Div {
        let current = page.pages.page;
        let go = |label: &'static str, next| {
            button(label, label)
                .disabled(self.request.is_some())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(page) = this.settings_page() {
                        this.send("settings", page.params(next), cx);
                    }
                }))
        };
        row()
            .when(current > 1, |bar| bar.child(go("Previous", current - 1)))
            .child(format!("Page {current}"))
            .when(page.pages.more, |bar| bar.child(go("Next", current + 1)))
    }

    pub(super) fn render_settings(&self, data: &Panel, cx: &mut Context<Self>) -> Div {
        let t = *active_tokens(cx);
        let busy = self.request.is_some();
        if let Some(edit) = &data.edit {
            let setting = &data.rows[edit.index];
            return self
                .setting_card(setting, t)
                .child(self.setting_editor(setting, edit, cx));
        }
        let saved_only = data.saved_only;
        let mut page = column()
            .child(
                row()
                    .child(
                        div().flex_1().min_w(px(160.)).child(
                            Input::new(&self.settings.query)
                                .small()
                                .cleanable(true)
                                .disabled(busy),
                        ),
                    )
                    .child(
                        button("settings-find", "Search")
                            .primary()
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.find_settings(cx))),
                    )
                    .child(
                        button("settings-saved", "Saved only")
                            .selected(saved_only)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(page) = this.settings_page() {
                                    this.send(
                                        "settings",
                                        params(&page.query, !page.saved_only, 1),
                                        cx,
                                    );
                                }
                            })),
                    ),
            )
            .child(
                row()
                    .child(heading(format!("{} runtime settings", data.pages.total), t))
                    .when(!data.query.is_empty(), |row| {
                        row.child(format!("Matching ‘{}’", data.query))
                    }),
            )
            .when(data.pages.page > 1 || data.pages.more, |page| {
                page.child(self.settings_pagination(data, cx))
            })
            .child("Changes are global. Some apply only to new chats. Runtime appearance settings do not change Shob’s desktop theme. Never enter credentials here.")
            .when(data.rows.is_empty(), |page| page.child(if saved_only {
                "No saved settings match this search. Turn off Saved only to search all settings."
            } else {
                "No settings match this search. Try a different search term."
            }));
        for (index, setting) in data.rows.iter().enumerate() {
            let mut body = self.setting_card(setting, t);
            if setting.revision.is_some() {
                body = body.child(
                    row()
                        .child(
                            button(("setting-edit", index), "Edit")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.edit_setting(index, window, cx);
                                })),
                        )
                        .when(setting.saved, |actions| {
                            actions.child(
                                button(("setting-reset", index), "Use inherited value")
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.review_setting(index, true, cx);
                                    })),
                            )
                        }),
                );
            }
            page = page.child(body);
        }
        page
    }
}
