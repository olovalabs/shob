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
            self.render_provider_credentials(pane_id, auth, selected, cx)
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
                    .child(
                        div()
                            .p(px(14.0))
                            .when(auth.custom_provider.is_none(), |body| {
                                body.min_h(relative(1.0))
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    // Balance the fixed header above the scroll area.
                                    .pb(px(64.0))
                            })
                            .child(form),
                    ),
            )
            .when(auth.custom_provider.is_some(), |panel| {
                panel.child(self.render_compatible_provider_footer(pane_id, auth, cx))
            })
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
            stored: bool,
            custom: bool,
        }
        enum Row {
            Section(&'static str),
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
            .filter_map(|provider| {
                let name = provider.name.as_deref().unwrap_or(&provider.id);
                if !query.is_empty()
                    && !name.to_lowercase().contains(&query)
                    && !provider.id.to_lowercase().contains(&query)
                {
                    return None;
                }
                Some((name, provider))
            })
            .collect();
        providers.sort_unstable_by_key(|(name, provider)| (!provider.ready, *name));

        let mut rows = Vec::with_capacity(providers.len() + 3);
        let mut section = None;
        for (index, (name, provider)) in providers.into_iter().enumerate() {
            let group = if provider.ready { "Connected" } else { "Services" };
            if section != Some(group) {
                rows.push(Row::Section(group));
                section = Some(group);
            }
            rows.push(Row::Provider(
                index,
                ProviderRow {
                    id: provider.id.clone(),
                    name: name.to_owned().into(),
                    icon: integration_icon_path(&provider.id, provider.custom),
                    ready: provider.ready,
                    stored: provider.source.as_deref() == Some("stored"),
                    custom: provider.custom,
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
        if catalog.error.is_some() && !catalog.data.providers.is_empty() {
            rows.insert(0, Row::Retry);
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
                                let label = *section;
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
                                let show_models = ready && item.stored && !item.custom;
                                row()
                                    .id(("auth-provider", index))
                                    .debug_selector(move || format!("auth-provider-{index}"))
                                    .role(gpui::Role::Button)
                                    .tab_index(0)
                                    .group("auth-provider-row")
                                    .cursor_pointer()
                                    .hover(move |row| row.bg(hover))
                                    .focus_visible(move |row| row.bg(hover))
                                    .child(Self::render_provider_icon(
                                        item.icon.clone(), px(16.0), tokens.text_primary,
                                    ))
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
                                    .when(ready && item.stored, |row| {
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
                                        if show_models {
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
                                .debug_selector(|| "auth-retry".into())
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
        let capabilities = auth.custom_capabilities.as_ref();
        let editing = capabilities.is_some_and(|form| form.edit_provider.is_some());
        div().flex().flex_col().gap(px(10.0))
            .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(
                if editing { "Edit model capabilities" } else { "OpenAI-compatible API" }
            ))
            .child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                .child(if editing {
                    "Enter one or more exact model IDs. Saving applies these input and reasoning settings to those models without changing credentials."
                } else {
                    "Enter exact model IDs separated by commas. The selected capabilities apply to all models entered below."
                }))
            .children(["ID", "Name", "Endpoint URL", "API key", "Models"].into_iter().zip(fields)
                .skip(if editing { 4 } else { 0 }).map(|(label, field)| {
                let focused = field.read(cx).focus_handle().is_focused(window);
                div().flex().flex_col().gap(px(4.0))
                    .child(div().text_size(px(12.0)).text_color(tokens.text_secondary).child(label))
                    .child(style_auth_input(Input::new(field), tokens, focused))
            }).collect::<Vec<_>>())
            .when_some(capabilities, |element, form| {
                let toggle = |id, label, checked| {
                    provider_form_action(pane_id, id, label, checked, !saving, tokens)
                };
                let images = cx.listener(move |this, _, _, cx| {
                    if let Some(form) = this.pane_mut(pane_id).and_then(|p| p.chat.auth.as_mut())
                        .filter(|auth| auth.provider_operation.is_none()).and_then(|auth| auth.custom_capabilities.as_mut())
                    { form.images = CompatibleCapabilitiesForm::cycle(form.images, editing); cx.notify(); }
                });
                let reasoning = cx.listener(move |this, _, _, cx| {
                    if let Some(form) = this.pane_mut(pane_id).and_then(|p| p.chat.auth.as_mut())
                        .filter(|auth| auth.provider_operation.is_none()).and_then(|auth| auth.custom_capabilities.as_mut())
                    { form.reasoning = CompatibleCapabilitiesForm::cycle(form.reasoning, editing); cx.notify(); }
                });
                element.child(div().text_size(px(12.0)).text_color(tokens.text_secondary).child("Input types"))
                    .child(div().flex().gap(px(8.0))
                        .child(provider_form_action(pane_id, "compatible-text", "✓ Text", false, false, tokens))
                        .child(toggle("compatible-images", match form.images {
                            Some(true) => "✓ Image", Some(false) if editing => "Image: Off",
                            Some(false) => "Image", None => "Image: Keep current",
                        }, form.images == Some(true)).on_click(images)))
                    .child(toggle("compatible-reasoning", match form.reasoning {
                        Some(true) => "✓ Reasoning levels", Some(false) if editing => "Reasoning: Off",
                        Some(false) => "Reasoning levels", None => "Reasoning: Keep current",
                    }, form.reasoning == Some(true)).on_click(reasoning))
                    .when(form.reasoning == Some(true), |element| {
                        element.child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                                .child("Select only the levels your API accepts. The API value can differ from Shob’s label."))
                            .children(agent_auth::EFFORT_LEVELS.iter().enumerate().map(|(index, level)| {
                                let enabled = form.enabled[index];
                                let field = &form.values[index];
                                div().flex().items_center().gap(px(8.0))
                                    .child(toggle(level, level, enabled).on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(form) = this.pane_mut(pane_id).and_then(|p| p.chat.auth.as_mut())
                                            .filter(|auth| auth.provider_operation.is_none()).and_then(|auth| auth.custom_capabilities.as_mut())
                                        { form.enabled[index] = !form.enabled[index]; cx.notify(); }
                                    })))
                                    .when(enabled, |row| row.child(div().flex_1().child(style_auth_input(
                                        Input::new(field), tokens, field.read(cx).focus_handle().is_focused(window)
                                    ))))
                            }).collect::<Vec<_>>())
                            .child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                                .child("Thinking format: openai, openrouter, zai, kimi, qwen, qwen-chat-template, chat-template"))
                            .child(style_auth_input(Input::new(&form.format), tokens, form.format.read(cx).focus_handle().is_focused(window)))
                    })
            })
            .when_some(auth.error.clone(), |form, error| form.child(div().text_color(tokens.block_failure).child(error)))
    }

    fn render_compatible_provider_footer(
        &self, pane_id: usize, auth: &AuthModal, cx: &mut Context<Self>,
    ) -> gpui::Div {
        let tokens = self.tokens(cx);
        let saving = auth.provider_operation.is_some();
        let editing = auth.custom_capabilities.as_ref().is_some_and(|form| form.edit_provider.is_some());
        div().flex().flex_shrink_0().justify_end().gap(px(8.0)).p(px(14.0))
            .border_t_1().border_color(tokens.border_subtle)
            .child(provider_form_action(pane_id, "cancel-compatible-provider", "Cancel", false, !saving, tokens)
                .when(!saving, |button| button.on_click(cx.listener(move |this, _, window, cx| {
                    this.back_to_provider_list(pane_id, window, cx);
                }))))
            .child(provider_form_action(pane_id, "save-compatible-provider", if saving { "Saving…" } else if editing { "Save capabilities" } else { "Save & Connect" }, true, !saving, tokens)
                .when(!saving, |button| button.on_click(cx.listener(move |this, _, _, cx| {
                    this.save_custom_provider(pane_id, cx);
                }))))
    }

    fn render_provider_credentials(
        &self,
        pane_id: usize,
        auth: &AuthModal,
        selected: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let tokens = self.tokens(cx);
        let catalog = &self.agent_catalog;
        let name = catalog.provider_name(selected);
        let methods = agent_auth::auth_methods(selected);
        let provider = catalog.data.providers.iter().find(|p| p.id == selected);
        let connected = provider.is_some_and(|p| p.ready);
        let stored = provider.is_some_and(|p| p.source.as_deref() == Some("stored"));
        let icon = integration_icon_path(selected, provider.is_some_and(|p| p.custom));
        let input = || {
            Input::new(&auth.input)
                .cleanable(true)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .colors(gpui_component::input::InputColors {
                    foreground: tokens.text_primary,
                    placeholder: tokens.text_secondary,
                    caret: tokens.text_primary,
                    selection: tokens.selection,
                })
                .w_full()
                .h(px(38.0))
                .rounded(px(8.0))
                .bg(tokens.pane_bg)
                .text_size(px(13.0))
        };
        div()
            .w_full()
            .max_w(px(360.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(16.0))
            .child(Self::render_provider_icon(icon, px(36.0), tokens.text_primary))
            .child(
                div()
                    .w_full()
                    .text_center()
                    .child(
                        div()
                            .text_size(px(18.0))
                            .line_height(px(24.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .debug_selector(|| "auth-credential-title".into())
                            .child(name),
                    )
                    .when(!connected && !stored && auth.login.is_none(), |header| {
                        let description = match (methods.oauth, methods.api_key) {
                            (true, true) => "Sign in with OAuth or enter your API key.",
                            (true, false) => "Authorize Shob to use your account.",
                            (false, true) => "Enter your API key or leave it blank for guided setup.",
                            (false, false) => "Set credentials in your environment or Shob settings.",
                        };
                        header.child(
                            div()
                                .mt(px(6.0))
                                .text_size(px(13.0))
                                .line_height(px(19.0))
                                .text_color(tokens.text_secondary)
                                .child(description),
                        )
                    }),
            )
            .when_some(
                auth.error.as_ref().or(catalog.error.as_ref()).cloned(),
                |form, error| form.child(div().text_center().text_color(tokens.block_failure).child(error)),
            )
            .when(connected && !stored, |form| {
                form.child(div().text_center().text_size(px(12.0)).text_color(tokens.text_secondary)
                    .child("Connected through the environment or models.yml. Remove that setting to disconnect."))
            })
            .when(stored, |form| {
                let id = selected.to_owned();
                form.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(tokens.text_secondary)
                                .child(if connected { "Connected" } else { "Stored credential unavailable" }),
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
                let edit = id.clone();
                form.child(provider_form_action(pane_id, "edit-model-capabilities", "Edit model capabilities", false, auth.provider_operation.is_none(), tokens)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_compatible_form(pane_id, Some(edit.clone()), window, cx);
                    })))
                .child(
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
                form.child(input()).child(
                    provider_form_action(
                        pane_id,
                        "save-api-key-btn",
                        "Continue",
                        !methods.oauth,
                        true,
                        tokens,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.submit_agent_auth(pane_id, window, cx)
                    })),
                )
            })
            .when(auth.login.is_some(), |form| {
                form.when(!auth.output.is_empty(), |form| {
                    form.child(
                        div()
                            .id(("auth-output", pane_id))
                            .w_full()
                            .max_h(px(120.0))
                            .overflow_y_scrollbar()
                            .text_size(px(11.0))
                            .font_family(MONO_FONT)
                            .child(auth.output.clone()),
                    )
                })
                .child(input())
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
            tokens.text_primary,
            tokens.card_bg,
            tokens.text_primary.blend(tokens.card_bg.opacity(0.12)),
            tokens.text_primary.opacity(0.0),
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
        .h(px(36.0))
        .px(px(16.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_color(fg)
        .text_size(px(13.0))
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
