use crate::{AppState, agent_auth, agent_model_selector, agent_tasks, theme};
use gpui::{
    AnyView, App, AppContext as _, ClipboardItem, Context, Div, Entity, IntoElement, Render,
    SharedString, Subscription, Task, WeakEntity, Window, div, prelude::*, px, uniform_list,
};
use gpui_component::{
    Disableable as _, Selectable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
};
use std::collections::HashSet;

mod branches;

pub(crate) fn panel(
    owner: WeakEntity<AppState>,
    pane_id: usize,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    cx.new(|cx| {
        let prompt = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Give both models the same prompt…")
                .auto_grow(2, 4)
                .max_bytes(16 * 1024)
        });
        let search = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter by model or provider…")
                .max_bytes(512)
        });
        let subscriptions = [
            cx.subscribe(&search, |_: &mut Compare, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe(&prompt, |this: &mut Compare, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    this.edited = this.responses.iter().any(Option::is_some);
                    if this.selected[0].is_some() {
                        this.error = None;
                    }
                    cx.notify();
                }
            }),
        ];
        cx.defer_in(window, |this: &mut Compare, _, cx| this.catalog(false, cx));
        Compare {
            owner,
            pane_id,
            prompt,
            search,
            _subscriptions: subscriptions,
            catalog_observer: None,
            models: Vec::new(),
            selected: [None, None],
            picker: None,
            error: None,
            responses: [None, None],
            edited: false,
            branches: None,
        }
    })
    .into()
}

enum Response {
    Waiting { _task: Task<()> },
    Answer(SharedString),
    Error(SharedString),
}

struct Compare {
    owner: WeakEntity<AppState>,
    pane_id: usize,
    prompt: Entity<InputState>,
    search: Entity<InputState>,
    _subscriptions: [Subscription; 2],
    catalog_observer: Option<Subscription>,
    models: Vec<SharedString>,
    selected: [Option<SharedString>; 2],
    picker: Option<usize>,
    error: Option<SharedString>,
    responses: [Option<Response>; 2],
    edited: bool,
    branches: Option<branches::Tree>,
}

fn selectors(catalog: &agent_auth::Catalog) -> Vec<SharedString> {
    let ready: HashSet<_> = catalog
        .providers
        .iter()
        .filter(|p| p.ready && crate::acp_agents::by_id(&p.id).is_none())
        .map(|p| p.id.as_str())
        .collect();
    let mut models: Vec<SharedString> = catalog
        .models
        .iter()
        .filter(|m| !m.is_acp() && ready.contains(m.provider.as_str()))
        .map(|m| agent_model_selector(m).into())
        .collect();
    models.sort_unstable();
    models.dedup();
    models
}

impl Compare {
    fn catalog(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        if force || !owner.read(cx).agent_catalog.loaded {
            owner.update(cx, |app, _| app.agent_catalog.refresh());
        }
        self.error = None;
        if owner.read(cx).agent_catalog.pending.is_some() {
            self.catalog_observer = Some(cx.observe(&owner, |this, owner, cx| {
                if owner.read(cx).agent_catalog.pending.is_none() {
                    this.catalog_observer = None;
                    this.load_models(owner.read(cx));
                    cx.notify();
                }
            }));
        } else {
            self.load_models(owner.read(cx));
        }
        cx.notify();
    }

    fn load_models(&mut self, app: &AppState) {
        let catalog = &app.agent_catalog;
        self.models = selectors(&catalog.data);
        if self.models.len() < 2 {
            self.error = Some(catalog.error.as_deref().unwrap_or(
                "Connect a provider with two available models. External agents cannot run without tools."
            ).to_owned().into());
            return;
        }
        let preferred = app
            .pane_ref(self.pane_id)
            .and_then(|pane| pane.chat.selected_model.as_ref())
            .or(app.settings.default_agent_model.as_ref())
            .map(agent_model_selector);
        let left = preferred
            .as_deref()
            .and_then(|s| self.models.iter().position(|m| m.as_str() == s))
            .unwrap_or(0);
        let right = if left == 0 { 1 } else { 0 };
        self.selected = [
            Some(self.models[left].clone()),
            Some(self.models[right].clone()),
        ];
    }

    fn waiting(&self) -> bool {
        self.responses
            .iter()
            .any(|r| matches!(r, Some(Response::Waiting { .. })))
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        if self.waiting() {
            for response in &mut self.responses {
                if matches!(response, Some(Response::Waiting { .. })) {
                    *response = Some(Response::Error("Cancelled".into()));
                }
            }
            cx.notify();
            return;
        }
        let prompt = self.prompt.read(cx).value();
        if prompt.trim().is_empty() {
            self.error = Some("Enter a prompt before comparing.".into());
            cx.notify();
            return;
        }
        self.error = None;
        self.edited = false;
        for (side, model) in self.selected.iter().enumerate() {
            let Some(model) = model else { continue };
            let model = model.to_string();
            let prompt = prompt.clone();
            let job = smol::spawn(async move { agent_tasks::compare(model, &prompt).await });
            self.responses[side] = Some(Response::Waiting {
                _task: cx.spawn(async move |this, cx| {
                    let result = job.await;
                    let _ = this.update(cx, |this, cx| {
                        this.responses[side] = Some(match result {
                            Ok(text) => Response::Answer(text.into()),
                            Err(error) => Response::Error(error.into()),
                        });
                        cx.notify();
                    });
                }),
            });
        }
        cx.notify();
    }

    fn picker(&self, side: usize, cx: &mut Context<Self>) -> Div {
        let t = *theme::active_tokens(cx);
        let filter = self.search.read(cx).value().trim().to_lowercase();
        let models: Vec<_> = self
            .models
            .iter()
            .filter(|m| filter.is_empty() || m.to_lowercase().contains(&filter))
            .cloned()
            .collect();
        let view = cx.weak_entity();
        let selected = self.selected.clone();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(Input::new(&self.search).cleanable(true).flex_1())
                    .child(
                        Button::new("cancel-select")
                            .small()
                            .ghost()
                            .label("Back")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.picker = None;
                                cx.notify();
                            })),
                    ),
            )
            .when(models.is_empty(), |d| d.child("No matching models"))
            .child(
                uniform_list(
                    ("compare-models", side),
                    models.len(),
                    move |range, _, _| {
                        range
                            .map(|index| {
                                let model = models[index].clone();
                                let active = selected[side].as_ref() == Some(&model);
                                let swap = selected[1 - side].as_ref() == Some(&model);
                                let view = view.clone();
                                div()
                                    .id(("compare-choice", index))
                                    .w_full()
                                    .h(px(32.))
                                    .px_2()
                                    .rounded_md()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .cursor_pointer()
                                    .hover(move |d| d.bg(t.card_hover))
                                    .when(active, |d| {
                                        d.bg(t.pill_active_bg).text_color(t.pill_active_fg)
                                    })
                                    .child(div().flex_1().min_w_0().truncate().child(model.clone()))
                                    .when(swap, |d| d.child("Swap"))
                                    .on_click(move |_, _, cx| {
                                        let _ = view.update(cx, |this, cx| {
                                            if swap {
                                                this.selected.swap(0, 1);
                                                this.responses.swap(0, 1);
                                            } else if !active {
                                                this.selected[side] = Some(model.clone());
                                                this.responses[side] = None;
                                            }
                                            this.picker = None;
                                            cx.notify();
                                        });
                                    })
                            })
                            .collect()
                    },
                )
                .flex_1()
                .min_h_0()
                .w_full(),
            )
    }

    fn column(&self, side: usize, cx: &mut Context<Self>) -> Div {
        let t = *theme::active_tokens(cx);
        let model = self.selected[side]
            .clone()
            .unwrap_or_else(|| "Select model".into());
        let (body, color) = match &self.responses[side] {
            None => ("Response will appear here.".into(), t.text_muted),
            Some(Response::Waiting { .. }) => ("Waiting for response…".into(), t.text_secondary),
            Some(Response::Answer(text)) => (text.clone(), t.text_primary),
            Some(Response::Error(error)) => (error.clone(), t.block_failure),
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded_lg()
            .border_1()
            .border_color(t.card_border)
            .bg(t.card_bg)
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_none()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(t.border_subtle)
                    .child(
                        div()
                            .text_color(t.text_muted)
                            .child(if side == 0 { "A" } else { "B" }),
                    )
                    .child(
                        Button::new(("choose-model", side))
                            .small()
                            .ghost()
                            .flex_1()
                            .min_w_0()
                            .disabled(self.waiting() || self.selected[side].is_none())
                            .tooltip(model.clone())
                            .dropdown_caret(true)
                            .child(div().flex_1().min_w_0().truncate().child(model))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.picker = Some(side);
                                this.search.update(cx, |state, cx| {
                                    state.set_value("", window, cx);
                                    state.focus(window, cx);
                                });
                                cx.notify();
                            })),
                    )
                    .when(
                        matches!(self.responses[side], Some(Response::Answer(_))),
                        |d| {
                            let text = body.clone();
                            d.child(
                                Button::new(("copy-response", side))
                                    .small()
                                    .ghost()
                                    .label("Copy")
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            text.to_string(),
                                        ))
                                    }),
                            )
                        },
                    ),
            )
            .child(
                div()
                    .id(("compare-reply", side))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(
                        div()
                            .p_3()
                            .w_full()
                            .text_color(color)
                            .line_height(px(20.))
                            .child(body),
                    ),
            )
    }

    fn comparison(&self, cx: &mut Context<Self>) -> Div {
        let t = *theme::active_tokens(cx);
        let waiting = self.waiting();
        let loading = self.catalog_observer.is_some();
        let unavailable = self.selected.iter().any(Option::is_none);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_2()
            .child(Input::new(&self.prompt).disabled(waiting).w_full())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_none()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(t.text_secondary)
                            .text_size(px(12.))
                            .child(if loading {
                                "Loading connected models…"
                            } else if self.edited {
                                "Replies below are for the previous prompt."
                            } else {
                                "Two separate requests · No tools, files or chat history"
                            }),
                    )
                    .when(unavailable && !loading, |d| {
                        d.child(
                            Button::new("refresh-models")
                                .small()
                                .label("Refresh")
                                .on_click(cx.listener(|this, _, _, cx| this.catalog(true, cx))),
                        )
                    })
                    .child(
                        Button::new("compare-run")
                            .small()
                            .primary()
                            .disabled(unavailable || loading)
                            .label(if waiting { "Stop" } else { "Compare" })
                            .on_click(cx.listener(|this, _, _, cx| this.run(cx))),
                    ),
            )
            .when_some(self.error.clone(), |d, message| {
                d.child(div().text_color(t.block_failure).child(message))
            })
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .children((0..2).map(|side| self.column(side, cx))),
            )
    }
}

impl Render for Compare {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *theme::active_tokens(cx);
        let tree = self.branches.is_some();
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .child(
                Button::new("compare-models-tab")
                    .small()
                    .ghost()
                    .selected(!tree)
                    .label("Model comparison")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.branches = None;
                        this.picker = None;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("compare-tree-tab")
                    .small()
                    .ghost()
                    .selected(tree)
                    .label("Conversation branches")
                    .on_click(cx.listener(|this, _, _, cx| this.show_tree(cx))),
            )
            .when(tree, |d| {
                d.child(div().flex_1()).child(
                    Button::new("refresh-tree")
                        .small()
                        .ghost()
                        .label("Refresh")
                        .on_click(cx.listener(|this, _, _, cx| this.show_tree(cx))),
                )
            });
        let content = if let Some(tree) = &self.branches {
            tree.render(self, cx)
        } else if let Some(side) = self.picker {
            self.picker(side, cx)
        } else {
            self.comparison(cx)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_3()
            .text_size(px(13.))
            .text_color(t.text_primary)
            .child(header)
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn selectors_exclude_disconnected_providers_and_external_agents_and_keep_nested_ids() {
        let mut catalog = agent_auth::Catalog::from_omp_availability(&[
            json!({"provider": "alpha", "id": "family/model"}),
            json!({"provider": "beta", "id": "other"}),
            json!({"provider": "alpha", "id": "agent"}),
        ])
        .unwrap();
        catalog
            .providers
            .iter_mut()
            .find(|p| p.id == "beta")
            .unwrap()
            .ready = false;
        catalog.models[2].backend = agent_auth::ModelBackend::Acp;
        assert_eq!(selectors(&catalog), ["alpha/family/model"]);
    }
}
