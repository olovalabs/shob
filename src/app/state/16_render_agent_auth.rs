#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ProviderSection {
    Connected,
    Popular,
    Services,
}

impl ProviderSection {
    fn label(self) -> &'static str {
        match self {
            Self::Connected => "Connected",
            Self::Popular => "Popular",
            Self::Services => "Services",
        }
    }
}

fn popular_provider_rank(id: &str) -> usize {
    match id {
        "opencode-go" => 0,
        "openai" => 1,
        "github-copilot" | "copilot" => 2,
        "anthropic" => 3,
        "google" => 4,
        _ => usize::MAX,
    }
}

impl AppState {
    fn render_agent_auth(
        &self,
        pane_id: usize,
        auth: &AuthModal,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = self.tokens(cx);
        let panel = div()
            .id(("agent-auth-content", pane_id))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .tab_group();
        if auth.custom_provider.is_none() && auth.selected.is_none() {
            let search = Input::new(&auth.filter)
                .colors(gpui_component::input::InputColors {
                    foreground: tokens.text_primary,
                    placeholder: tokens.text_secondary,
                    caret: tokens.ring,
                    selection: tokens.ring.opacity(0.25),
                })
                .w_full()
                .px_0()
                .text_size(px(13.0))
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .prefix(
                    svg()
                        .path("ui_icons/search.svg")
                        .size(px(15.0))
                        .text_color(tokens.text_secondary),
                );
            return panel
                .child(
                    div()
                        .id(("auth-filter", pane_id))
                        .debug_selector(|| "agent-dialog-filter".into())
                        .flex_shrink_0()
                        .h(px(44.0))
                        .px(px(14.0))
                        .flex()
                        .items_center()
                        .border_b_1()
                        .border_color(tokens.border_subtle)
                        .child(search),
                )
                .child(self.render_provider_list(pane_id, auth, cx))
                .into_any_element();
        }

        let form = if let Some(fields) = &auth.custom_provider {
            self.render_custom_provider_form(pane_id, auth, fields, window, cx)
        } else if let Some(selected) = &auth.selected {
            self.render_provider_credentials(pane_id, auth, selected, window, cx)
        } else {
            unreachable!()
        };
        panel
            .on_action(
                cx.listener(move |this, _: &gpui_component::input::Enter, window, cx| {
                    cx.stop_propagation();
                    this.submit_agent_auth(pane_id, window, cx);
                }),
            )
            .child(
                div()
                    .id(("auth-provider-body", pane_id))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(div().p(px(14.0)).child(form)),
            )
            .into_any_element()
    }

    fn render_provider_list(
        &self,
        pane_id: usize,
        auth: &AuthModal,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        struct ProviderRow {
            id: String,
            name: SharedString,
            icon: SharedString,
            ready: bool,
        }
        enum Row {
            Section(ProviderSection),
            Provider(usize, ProviderRow),
            Message(SharedString),
            Retry,
            Add,
        }
        let tokens = self.tokens(cx);
        let catalog = &self.agent_catalog;
        let query = auth.filter.read(cx).value().trim().to_lowercase();
        let mut providers: Vec<_> = catalog
            .data
            .providers
            .iter()
            .filter(|provider| {
                agent_auth::provider_visible_in_chat_ui(&provider.id)
                    && provider.source.as_deref() != Some("anonymous")
            })
            .filter_map(|provider| {
                let (title, description) = provider_metadata(&provider.id);
                let name = provider.name.as_deref().unwrap_or(if title.is_empty() {
                    &provider.id
                } else {
                    title
                });
                if !query.is_empty()
                    && !name.to_lowercase().contains(&query)
                    && !provider.id.to_lowercase().contains(&query)
                    && !title.to_lowercase().contains(&query)
                    && !description.to_lowercase().contains(&query)
                {
                    return None;
                }
                let rank = popular_provider_rank(&provider.id);
                let section = if provider.ready {
                    ProviderSection::Connected
                } else if rank < usize::MAX {
                    ProviderSection::Popular
                } else {
                    ProviderSection::Services
                };
                Some((section, rank, name, provider))
            })
            .collect();
        providers.sort_by_key(|(section, rank, _, provider)| {
            (
                *section,
                if *section == ProviderSection::Popular {
                    *rank
                } else {
                    0
                },
                provider.id.as_str(),
            )
        });

        let mut rows = Vec::with_capacity(providers.len() + 4);
        let mut section = None;
        for (index, (group, _, name, provider)) in providers.into_iter().enumerate() {
            if section != Some(group) {
                rows.push(Row::Section(group));
                section = Some(group);
            }
            rows.push(Row::Provider(
                index,
                ProviderRow {
                    id: provider.id.clone(),
                    name: name.to_owned().into(),
                    icon: provider_icon_path_for(&provider.id, provider.custom),
                    ready: provider.ready,
                },
            ));
        }
        if rows.is_empty() {
            rows.push(if catalog.data.providers.is_empty() {
                if catalog.pending.is_some() {
                    Row::Message("Checking providers…".into())
                } else {
                    Row::Retry
                }
            } else if query.is_empty() {
                Row::Message("No providers available.".into())
            } else {
                Row::Message("No matching providers.".into())
            });
        }
        rows.push(Row::Add);

        let sizes = Rc::new(
            rows.iter()
                .map(|row| {
                    size(
                        px(0.0),
                        px(match row {
                            Row::Section(_) => 32.0,
                            Row::Provider(..) => 34.0,
                            Row::Add => 44.0,
                            _ => 34.0,
                        }),
                    )
                })
                .collect(),
        );
        let hover = tokens.card_hover;
        let list = v_virtual_list(
            cx.entity(),
            ("auth-provider-list", pane_id),
            sizes,
            move |_, range, _, cx| {
                range
                    .map(|index| {
                        let row = || {
                            div()
                                .w_full()
                                .h(px(32.0))
                                .px(px(8.0))
                                .rounded(px(6.0))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .text_size(px(13.0))
                        };
                        match &rows[index] {
                            Row::Section(section) => {
                                let label = section.label();
                                row()
                                    .debug_selector(move || format!("auth-section-{label}"))
                                    .items_end()
                                    .pb(px(4.0))
                                    .text_size(px(12.0))
                                    .text_color(tokens.text_secondary)
                                    .child(label)
                                    .into_any_element()
                            }
                            Row::Provider(index, item) => {
                                let index = *index;
                                let id = item.id.clone();
                                let ready = item.ready;
                                row()
                                    .id(("auth-provider", index))
                                    .debug_selector(move || format!("auth-provider-{index}"))
                                    .role(gpui::Role::Button)
                                    .tab_index(0)
                                    .group("auth-provider-row")
                                    .cursor_pointer()
                                    .hover(move |row| row.bg(hover))
                                    .focus_visible(move |row| row.bg(hover))
                                    .child(
                                        svg()
                                            .path(item.icon.clone())
                                            .size(px(16.0))
                                            .flex_shrink_0()
                                            .text_color(tokens.text_secondary),
                                    )
                                    .child(
                                        div().min_w_0().truncate().child(item.name.clone()).when(
                                            ready,
                                            |name| {
                                                name.debug_selector(move || {
                                                    format!("auth-provider-connected-{index}")
                                                })
                                            },
                                        ),
                                    )
                                    .when(ready, |row| {
                                        let disconnect_id = id.clone();
                                        row.child(div().flex_1()).child(
                                            div()
                                                .id(("auth-disconnect", index))
                                                .debug_selector(move || {
                                                    format!("auth-disconnect-{index}")
                                                })
                                                .role(gpui::Role::Button)
                                                .tab_index(0)
                                                .size(px(24.0))
                                                .rounded(px(5.0))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .opacity(0.0)
                                                .group_hover("auth-provider-row", |button| {
                                                    button.opacity(1.0)
                                                })
                                                .focus_visible(move |button| {
                                                    button.opacity(1.0).bg(hover)
                                                })
                                                .hover(move |button| {
                                                    button.bg(tokens.block_failure.opacity(0.16))
                                                })
                                                .tooltip(|window, cx| {
                                                    gpui_component::tooltip::Tooltip::new(
                                                        "Disconnect provider",
                                                    )
                                                    .build(window, cx)
                                                })
                                                .child(
                                                    svg()
                                                        .path("icons/x.svg")
                                                        .size(px(12.0))
                                                        .text_color(tokens.text_secondary),
                                                )
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        cx.stop_propagation();
                                                        this.disconnect_agent_provider(
                                                            pane_id,
                                                            disconnect_id.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                        )
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        if ready {
                                            this.set_agent_dialog_page(
                                                pane_id,
                                                AgentDialogPage::Models,
                                                window,
                                                cx,
                                            );
                                        } else {
                                            this.select_provider_for_auth(
                                                pane_id,
                                                id.clone(),
                                                window,
                                                cx,
                                            );
                                        }
                                    }))
                                    .into_any_element()
                            }
                            Row::Message(message) => row()
                                .text_color(tokens.text_secondary)
                                .child(message.clone())
                                .into_any_element(),
                            Row::Retry => row()
                                .id(("auth-retry", pane_id))
                                .tab_index(0)
                                .role(gpui::Role::Button)
                                .cursor_pointer()
                                .hover(move |row| row.bg(hover))
                                .focus_visible(move |row| row.bg(hover))
                                .child("Retry provider discovery")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(auth) = this
                                        .pane_mut(pane_id)
                                        .and_then(|pane| pane.chat.auth.as_mut())
                                    {
                                        auth.error = None;
                                        auth.discover_auth_methods();
                                        this.agent_catalog.refresh();
                                        cx.notify();
                                    }
                                }))
                                .into_any_element(),
                            Row::Add => row()
                                .id(("add-compatible-provider", pane_id))
                                .debug_selector(|| "add-compatible-provider".into())
                                .mt(px(6.0))
                                .role(gpui::Role::Button)
                                .tab_index(0)
                                .cursor_pointer()
                                .justify_center()
                                .text_color(tokens.text_secondary)
                                .hover(move |row| row.bg(hover))
                                .focus_visible(move |row| row.bg(hover))
                                .child(svg().path("icons/plus.svg").size(px(14.0)))
                                .child("Add OpenAI-compatible provider")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_custom_provider(pane_id, window, cx);
                                }))
                                .into_any_element(),
                        }
                    })
                    .collect()
            },
        )
        .track_scroll(&auth.provider_scroll)
        .px(px(6.0));

        div()
            .id(("auth-providers", pane_id))
            .pb(px(10.0))
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .when_some(
                auth.error.as_ref().or(catalog.error.as_ref()),
                |view, error| {
                    view.child(
                        div()
                            .px(px(14.0))
                            .py(px(4.0))
                            .text_size(px(12.0))
                            .text_color(tokens.block_failure)
                            .child(error.clone()),
                    )
                },
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(list)
                    .child(
                        KitScrollbar::vertical(&auth.provider_scroll).styles(|style| {
                            style
                                .track(|track| {
                                    track
                                        .bg(tokens.card_bg.opacity(0.0))
                                        .border_color(tokens.card_border.opacity(0.0))
                                })
                                .track_hover(|track| {
                                    track.bg(tokens.card_bg).border_color(tokens.card_border)
                                })
                                .track_active(|track| {
                                    track.bg(tokens.card_bg).border_color(tokens.card_border)
                                })
                                .thumb(|thumb| thumb.bg(tokens.text_secondary.opacity(0.35)))
                                .thumb_hover(|thumb| thumb.bg(tokens.text_secondary.opacity(0.65)))
                                .thumb_active(|thumb| thumb.bg(tokens.ring))
                        }),
                    ),
            )
            .into_any_element()
    }

    fn render_custom_provider_form(
        &self,
        pane_id: usize,
        auth: &AuthModal,
        fields: &[Entity<InputState>; 5],
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let tokens = self.tokens(cx);
        let saving = auth.provider_operation.is_some();
        div().flex().flex_col().gap(px(10.0))
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child("OpenAI-compatible API"))
            .child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                .child("Use a Chat Completions base URL, including /v1 when required. Enter exact model IDs separated by commas."))
            .children(["ID", "Name", "Endpoint URL", "API key", "Models"].into_iter().zip(fields).map(|(label, field)| {
                let focused = field.read(cx).focus_handle().is_focused(window);
                div().flex().flex_col().gap(px(4.0))
                    .child(div().text_size(px(12.0)).text_color(tokens.text_secondary).child(label))
                    .child(style_auth_input(Input::new(field), tokens, focused))
            }).collect::<Vec<_>>())
            .when_some(auth.error.clone(), |form, error| form.child(div().text_color(tokens.block_failure).child(error)))
            .child(div().flex().justify_end().gap(px(8.0))
                .child(provider_form_action(pane_id, "cancel-compatible-provider", "Cancel", false, !saving, tokens)
                    .when(!saving, |button| button.on_click(cx.listener(move |this, _, window, cx| {
                        this.back_to_provider_list(pane_id, window, cx);
                    }))))
                .child(provider_form_action(pane_id, "save-compatible-provider", if saving { "Saving…" } else { "Save & Connect" }, true, !saving, tokens)
                    .when(!saving, |button| button.on_click(cx.listener(move |this, _, _, cx| {
                        this.save_custom_provider(pane_id, cx);
                    })))))
    }

    fn render_provider_credentials(
        &self,
        pane_id: usize,
        auth: &AuthModal,
        selected: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let tokens = self.tokens(cx);
        let catalog = &self.agent_catalog;
        let name = catalog.provider_name(selected);
        let methods = agent_auth::auth_methods(selected, &auth.cwd);
        let provider = catalog.data.providers.iter().find(|p| p.id == selected);
        let connected = provider.is_some_and(|p| p.ready);
        let focused = auth.input.read(cx).focus_handle().is_focused(window);
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .debug_selector(|| "auth-credential-title".into())
                    .child(format!("Configure {name}")),
            )
            .when_some(
                auth.error.as_ref().or(catalog.error.as_ref()).cloned(),
                |form, error| form.child(div().text_color(tokens.block_failure).child(error)),
            )
            .when(connected, |form| {
                let id = selected.to_owned();
                form.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(tokens.text_secondary)
                                .child("Connected"),
                        )
                        .child(
                            provider_form_action(
                                pane_id,
                                "card-disconnect-btn",
                                "Disconnect",
                                false,
                                true,
                                tokens,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.disconnect_agent_provider(pane_id, id.clone(), window, cx);
                                },
                            )),
                        ),
                )
            })
            .when(provider.is_some_and(|p| p.custom), |form| {
                let id = selected.to_owned();
                form.child(
                    provider_form_action(
                        pane_id,
                        "remove-custom-provider",
                        "Remove provider and models",
                        false,
                        true,
                        tokens,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.remove_custom_provider(pane_id, id.clone(), cx)
                    })),
                )
            })
            .when(methods.oauth && auth.login.is_none(), |form| {
                let id = selected.to_owned();
                form.child(
                    provider_form_action(
                        pane_id,
                        "start-oauth-btn",
                        if connected {
                            "Re-authenticate with OAuth"
                        } else {
                            "Connect with OAuth"
                        },
                        true,
                        true,
                        tokens,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_agent_oauth(pane_id, id.clone(), window, cx)
                    })),
                )
            })
            .when(methods.api_key && auth.login.is_none(), |form| {
                form.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .when(methods.oauth, |section| {
                            section
                                .border_t_1()
                                .border_color(tokens.border_subtle)
                                .pt(px(8.0))
                        })
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(tokens.text_secondary)
                                .child(format!("API Key ({}):", agent_auth::key_label(selected))),
                        )
                        .child(style_auth_input(
                            Input::new(&auth.input).cleanable(true),
                            tokens,
                            focused,
                        ))
                        .child(
                            div().flex().justify_end().child(
                                provider_form_action(
                                    pane_id,
                                    "save-api-key-btn",
                                    if connected {
                                        "Update API Key"
                                    } else {
                                        "Save Key & Connect"
                                    },
                                    !methods.oauth,
                                    true,
                                    tokens,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.submit_agent_auth(pane_id, window, cx)
                                    },
                                )),
                            ),
                        ),
                )
            })
            .when(auth.login.is_some(), |form| {
                form.when(!auth.output.is_empty(), |form| {
                    form.child(
                        div()
                            .id(("auth-output", pane_id))
                            .max_h(px(120.0))
                            .overflow_y_scrollbar()
                            .text_size(px(11.0))
                            .font_family(MONO_FONT)
                            .child(auth.output.clone()),
                    )
                })
                .child(style_auth_input(
                    Input::new(&auth.input).cleanable(true),
                    tokens,
                    focused,
                ))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(tokens.text_secondary)
                        .child("Enter code or response if prompted, then press Enter."),
                )
            })
    }
}

fn provider_form_action(
    pane_id: usize,
    id: &'static str,
    label: &'static str,
    primary: bool,
    enabled: bool,
    tokens: ThemeTokens,
) -> gpui::Stateful<gpui::Div> {
    let (bg, fg, hover, border) = if primary {
        (
            tokens.primary_btn_bg,
            tokens.primary_btn_fg,
            tokens.primary_btn_hover,
            tokens.primary_btn_bg,
        )
    } else {
        (
            tokens.secondary_btn_bg,
            tokens.secondary_btn_fg,
            tokens.secondary_btn_hover,
            tokens.card_border,
        )
    };
    div()
        .id((id, pane_id))
        .debug_selector(move || id.into())
        .role(gpui::Role::Button)
        .h(px(34.0))
        .px(px(12.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(px(12.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .flex()
        .items_center()
        .justify_center()
        .when(enabled, |button| {
            button
                .tab_index(0)
                .cursor_pointer()
                .hover(move |button| button.bg(hover))
                .focus_visible(move |button| button.border_color(tokens.ring))
        })
        .when(!enabled, |button| button.opacity(0.65))
        .child(label)
}
