const MODEL_PICKER_SHORTCUTS: usize = 5;
const MODEL_PICKER_CHROME: f32 = 72.0;
const MODEL_PICKER_EFFORT_HEIGHT: f32 = 72.0;

impl AppState {
    /// Window-level host for the provider/model dialog. Rendering it at the
    /// root (instead of inside a pane) lets its backdrop cover the sidebar and
    /// title bar, so nothing behind it receives clicks, hover or scroll.
    fn render_agent_auth_layer(&self, window: &Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(pane_id) = self.open_agent_auth_pane() else {
            return div().into_any_element();
        };
        let Some(auth) = self
            .pane_ref(pane_id)
            .and_then(|pane| pane.chat.auth.as_ref())
        else {
            return div().into_any_element();
        };
        let tokens = self.tokens(cx);
        let backdrop = cx.theme().overlay;
        let page = auth.page;
        let browsing = auth.selected.is_none() && auth.custom_provider.is_none();
        let pane = self.pane_ref(pane_id).unwrap();
        let trigger = pane.model_picker_bounds.get();
        let viewport = window.viewport_size();
        let anchored = self.bot_form.is_none()
            && page == AgentDialogPage::Models
            && pane.chat.active
            && trigger.size.width > px(0.0);
        let picker_width = px(296.0)
            .min(viewport.width * 0.92)
            .min((viewport.width - px(16.0)).max(px(0.0)));
        let preferred_height = px(346.0);
        let above = trigger.top() - px(12.0);
        let below = viewport.height - trigger.bottom() - px(12.0);
        let open_above = above >= below;
        let available_height = if anchored {
            if open_above { above } else { below }
        } else {
            viewport.height - px(16.0)
        };
        let (content, picker_height) = match page {
            AgentDialogPage::Models => self.render_agent_models(
                pane_id,
                auth,
                preferred_height.min(available_height.max(px(0.0))),
                viewport.height,
                cx,
            ),
            AgentDialogPage::Auth => (self.render_agent_auth(pane_id, auth, window, cx), px(0.0)),
        };
        let gap = px(4.0);
        let picker_top = if open_above {
            trigger.top() - picker_height - gap
        } else {
            trigger.bottom() + gap
        };
        let max_left = (viewport.width - picker_width - px(8.0)).max(px(8.0));
        let picker_left = (trigger.right() - picker_width).clamp(px(8.0), max_left);
        deferred(
            div()
                .id(("auth-layer", pane_id))
                .debug_selector(|| "agent-auth-layer".into())
                .absolute()
                .size_full()
                .top_0()
                .left_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .when(!anchored, |layer| layer.bg(backdrop))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_agent_auth(pane_id, window, cx);
                    }),
                )
                .child(
                    div()
                        .id(("auth-panel", pane_id))
                        .debug_selector(move || {
                            if page == AgentDialogPage::Models {
                                "agent-model-panel".into()
                            } else {
                                "agent-provider-panel".into()
                            }
                        })
                        .track_focus(&auth.focus)
                        .when(anchored, |panel| {
                            panel
                                .absolute()
                                .left(picker_left)
                                .top(picker_top)
                                .shadow_lg()
                                .themed_shadow(cx)
                        })
                        .when(page == AgentDialogPage::Models, |panel| {
                            panel.w(picker_width).h(picker_height)
                        })
                        .when(page == AgentDialogPage::Auth, |panel| {
                            panel
                                .w(px(640.0).min((viewport.width - px(32.0)).max(px(0.0))))
                                .h(px(512.0).min((viewport.height - px(32.0)).max(px(0.0))))
                                .border_1()
                                .border_color(tokens.card_border)
                                .shadow_lg()
                                .themed_shadow(cx)
                        })
                        .max_w(relative(0.97))
                        .max_h(relative(0.98))
                        .rounded(px(if page == AgentDialogPage::Auth {
                            12.0
                        } else {
                            14.0
                        }))
                        .when(page == AgentDialogPage::Models, |panel| {
                            panel.border_1().border_color(tokens.text_primary.opacity(0.08))
                        })
                        .bg(if page == AgentDialogPage::Models {
                            tokens.model_picker_bg
                        } else {
                            tokens.card_bg
                        })
                        .text_color(tokens.text_primary)
                        .text_size(px(14.0))
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _, _, cx| cx.stop_propagation()),
                        )
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                cx.stop_propagation();
                                this.close_agent_auth(pane_id, window, cx);
                            }
                        }))
                        .when(page == AgentDialogPage::Auth, |panel| {
                            panel.child(
                                div()
                                    .h(px(50.0))
                                    .flex_shrink_0()
                                    .pl(px(14.0))
                                    .pr(px(8.0))
                                    .pt(px(8.0))
                                    .flex()
                                    .items_start()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_1()
                                            .min_w_0()
                                            .items_start()
                                            .gap(px(4.0))
                                            .when(browsing, |header| {
                                                header.flex_row_reverse().justify_between()
                                            })
                                            .child(
                                                div()
                                                    .id(("models-tab", pane_id))
                                                    .debug_selector(|| "agent-model-back".into())
                                                    .role(gpui::Role::Button)
                                                    .aria_label(if browsing { "Back to models" } else { "Back to integrations" })
                                                    .h(px(26.0))
                                                    .px(px(9.0))
                                                    .flex_shrink_0()
                                                    .rounded_full()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .bg(tokens.text_primary.opacity(0.06))
                                                    .text_color(tokens.text_primary)
                                                    .text_size(px(12.0))
                                                    .cursor(CursorStyle::PointingHand)
                                                    .hover(move |view| view.bg(tokens.text_primary.opacity(0.12)))
                                                    .tooltip(move |window, cx| {
                                                        gpui_component::tooltip::Tooltip::new(
                                                            if browsing { "Back to models" } else { "Back to integrations" },
                                                        )
                                                        .build(window, cx)
                                                    })
                                                    .child(
                                                        svg()
                                                            .path("icons/arrow-left.svg")
                                                            .size(px(14.0))
                                                            .flex_shrink_0()
                                                            .text_color(tokens.text_primary),
                                                    )
                                                    .child(if browsing { "Models" } else { "Integrations" })
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        cx.listener(move |this, _, window, cx| {
                                                            cx.stop_propagation();
                                                            if browsing {
                                                                this.set_agent_dialog_page(
                                                                    pane_id,
                                                                    AgentDialogPage::Models,
                                                                    window,
                                                                    cx,
                                                                );
                                                            } else {
                                                                this.back_to_provider_list(pane_id, window, cx);
                                                            }
                                                        }),
                                                    ),
                                            )
                                            .when(browsing, |header| {
                                                header.child(
                                                    div()
                                                        .min_w_0()
                                                        .pt(px(3.0))
                                                        .text_size(px(13.0))
                                                        .line_height(px(18.0))
                                                        .child("Integrations")
                                                        .child(
                                                            div()
                                                                .truncate()
                                                                .mt(px(4.0))
                                                                .text_size(px(12.0))
                                                                .text_color(tokens.text_secondary)
                                                                .child("Connect services so Shob can use them."),
                                                        ),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id(("auth-close", pane_id))
                                            .debug_selector(|| "agent-dialog-close".into())
                                            .size(px(28.0))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor(CursorStyle::PointingHand)
                                            .hover(move |view| view.bg(tokens.card_hover))
                                            .tooltip(|window, cx| {
                                                gpui_component::tooltip::Tooltip::new("Close")
                                                    .build(window, cx)
                                            })
                                            .child(
                                                svg()
                                                    .path("icons/x.svg")
                                                    .size(px(14.0))
                                                    .text_color(tokens.text_secondary),
                                            )
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.close_agent_auth(pane_id, window, cx);
                                                }),
                                            ),
                                    ),
                            )
                        })
                        .child(content),
                ),
        )
        .priority(210)
        .into_any_element()
    }

    fn valid_live_model_catalog<'a>(
        &self,
        pane: &TerminalPane,
        auth: &'a AuthModal,
    ) -> Option<&'a AgentCatalogData> {
        let (generation, models) = auth.live_models.as_ref()?;
        if *generation == self.agent_catalog.credential_generation
            && !pane.chat.auth_refresh_pending
            && pane.chat.bridge.as_ref().is_some_and(|bridge| {
                bridge.owns_model_availability(self.agent_working_directory_ref(pane), models)
            })
        {
            Some(&models.catalog)
        } else {
            None
        }
    }

    fn render_agent_models(
        &self,
        pane_id: usize,
        auth: &AuthModal,
        available_height: Pixels,
        viewport_height: Pixels,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Pixels) {
        let tokens = self.tokens(cx);
        let query = auth.filter.read(cx).value().trim().to_lowercase();
        let accent = tokens.model_picker_accent;
        let surface = tokens.model_picker_bg;
        let row_hover = tokens.card_hover;
        let active_row = accent.opacity(0.14);
        let border = tokens.card_border;
        let row_height = px(27.0);
        let pane = self.pane_ref(pane_id).unwrap();
        let chat = &pane.chat;
        let selected = chat.selected_model.as_ref();
        let catalog = &self.agent_catalog;
        let live = self.valid_live_model_catalog(pane, auth);
        let native = live.unwrap_or(&catalog.data);
        let catalog_error = live.is_none().then_some(catalog.error.as_ref()).flatten();
        let mut providers: Vec<_> = native
            .providers
            .iter()
            .filter(|p| !crate::acp_instances::reserved(&p.id))
            .chain(&catalog.acp_data.providers)
            .filter(|p| p.ready)
            .collect();
        providers.sort_unstable_by_key(|p| p.id.as_str());
        let provider_ids: std::collections::HashSet<_> =
            providers.iter().map(|p| p.id.as_str()).collect();
        let default_filter = selected
            .filter(|_| query.is_empty())
            .filter(|model| provider_ids.contains(model.provider.as_str()))
            .map(|model| ModelPickerFilter::Provider(model.provider.clone()))
            .unwrap_or(ModelPickerFilter::All);
        let filter = match &auth.model_filter {
            ModelPickerFilter::All => &default_filter,
            ModelPickerFilter::Provider(provider) if !provider_ids.contains(provider.as_str()) => {
                &default_filter
            }
            filter => filter,
        };
        let favorites = &self.settings.favorite_agent_models;
        let has_connected_providers = !providers.is_empty();
        let mut models: Vec<_> = native
            .models
            .iter()
            .filter(|model| !crate::acp_instances::reserved(&model.provider))
            .chain(&catalog.acp_data.models)
            .filter(|model| {
                provider_ids.contains(model.provider.as_str())
                    && match filter {
                        ModelPickerFilter::All => true,
                        ModelPickerFilter::Favorites => favorites.iter().any(|favorite| favorite.same_selector(model)),
                        ModelPickerFilter::Provider(provider) => provider == &model.provider,
                    }
                    && (query.is_empty()
                        || query.split_once('/').is_some_and(|(provider, id)| {
                            model.provider.eq_ignore_ascii_case(provider) && model.id.eq_ignore_ascii_case(id)
                        })
                        || model.id.to_lowercase().contains(&query)
                        || model_label(model, &catalog.acp_model_names).to_lowercase().contains(&query)
                        || model.provider.to_lowercase().contains(&query)
                        || catalog
                            .provider_name(&model.provider)
                            .to_lowercase()
                            .contains(&query))
            })
            .cloned()
            .collect();
        if *filter == ModelPickerFilter::Favorites {
            models.sort_by_key(|model| favorites.iter().position(|favorite| favorite.same_selector(model)));
        }
        let empty = models.is_empty();
        let loading = auth.live_models_pending.is_some()
            || (live.is_none() && !catalog.loaded && catalog.pending.is_some())
            || catalog.acp_pending.is_some();
        let selected_model = selected.cloned();
        let models = Rc::new(models);
        let shortcuts = models.clone();
        let model_count = models.len();
        let reasoning_model = selected.filter(|model| match filter {
            ModelPickerFilter::Provider(provider) => provider == &model.provider,
            _ => true,
        });
        let reasoning = reasoning_model.and_then(|model| {
            self.render_picker_effort(pane_id, chat, model, auth, cx)
        });
        let service = reasoning_model.filter(|model| !model.is_acp() && self.bot_form.is_none())
            .map(|model| self.render_picker_fast(pane_id, chat, model, cx));
        let list_height = (row_height * model_count as f32 + px(8.0))
            .max(px(80.0))
            .min(px(200.0).min(viewport_height * 0.4));
        let height = (px(MODEL_PICKER_CHROME)
            + list_height
            + if service.is_some() { px(31.0) } else { px(0.0) }
            + if reasoning.is_some() {
                px(MODEL_PICKER_EFFORT_HEIGHT)
            } else {
                px(0.0)
            }
            + if catalog_error.is_some() {
                px(20.0)
            } else {
                px(0.0)
            })
        .min(available_height);
        let keyboard_row = auth.model_cursor.get().filter(|index| *index < model_count);
        let show_provider_icons = !matches!(filter, ModelPickerFilter::Provider(_));
        let shortcut_modifier = if cfg!(target_os = "macos") {
            "⌘"
        } else {
            "Ctrl "
        };
        let item_sizes = Rc::new(models.iter().map(|_| size(px(0.0), row_height)).collect());
        let provider_icons: std::collections::HashMap<_, _> = providers
            .iter()
            .map(|p| (p.id.clone(), picker_provider_icon(&p.id, p.custom || agent_auth::is_custom_provider(&p.id))))
            .collect();
        let row_icons = provider_icons.clone();
        let favorites = favorites.clone();
        let acp_model_names = catalog.acp_model_names.clone();
        let list = v_virtual_list(
            cx.entity(),
            ("agent-model-list", pane_id),
            item_sizes,
            move |this, range, _, cx| {
                let pane = this.pane_ref(pane_id);
                range
                    .map(|index| {
                        let model = &models[index];
                        let choice = model.clone();
                        let is_selected = selected_model.as_ref().is_some_and(|selected| selected.same_selector(model));
                        let favorite = favorites.iter().any(|favorite| favorite.same_selector(model));
                        let star_color = if favorite {
                            accent
                        } else {
                            tokens.text_muted
                        };
                        let favorite_model = choice.clone();
                        let keyboard_favorite_model = choice.clone();
                        div()
                            .id(("agent-model", index))
                            .debug_selector(move || format!("agent-model-{index}"))
                            .w_full()
                            .h(row_height)
                            .px(px(8.0))
                            .text_size(px(13.0))
                            .rounded(px(5.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .cursor(CursorStyle::PointingHand)
                            .when(is_selected, |row| row.bg(active_row))
                            .when(keyboard_row == Some(index), |row| row.bg(row_hover))
                            .hover(move |row| {
                                row.bg(if is_selected { active_row } else { row_hover })
                            })
                            .when_some(
                                row_icons
                                    .get(&model.provider)
                                    .filter(|_| show_provider_icons || model.is_acp()),
                                |row, icon| {
                                    row.child(Self::render_picker_provider_icon(
                                        &model.provider, icon.clone(), px(14.0), tokens.text_primary,
                                    ))
                                },
                            )
                            .child(div().flex_1().min_w_0().truncate().child(model_label(model, &acp_model_names).to_owned()))
                            .when(pane.is_some_and(|pane| this.model_has_effort(pane, model)), |row| {
                                row.child(div()
                                    .id(("model-effort-indicator", index))
                                    .debug_selector(move || format!("model-effort-indicator-{index}"))
                                    .flex_shrink_0().w(px(18.0)).h(px(14.0))
                                    .flex().items_center()
                                    .aria_label("Adjustable reasoning")
                                    .tooltip(|window, cx| gpui_component::tooltip::Tooltip::new("Adjustable reasoning").build(window, cx))
                                    .child(div().w_full().h(px(6.0)).rounded_full()
                                        .bg(tokens.model_picker_accent).flex().items_center().justify_center()
                                        .child(div().size(px(8.0)).rounded_full().bg(tokens.model_picker_bg))))
                            })
                            .when(index < MODEL_PICKER_SHORTCUTS, |row| {
                                row.child(
                                    div()
                                        .id(("model-shortcut", index))
                                        .debug_selector(move || format!("model-shortcut-{index}"))
                                        .h(px(16.0))
                                        .px(px(8.0))
                                        .rounded_full()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .text_size(px(10.0))
                                        .bg(tokens.text_primary.opacity(0.13))
                                        .child(format!("{shortcut_modifier}{}", index + 1)),
                                )
                            })
                            .child(
                                div()
                                    .id(("favorite-model", index))
                                    .debug_selector(move || format!("favorite-model-{index}"))
                                    .size(px(20.0))
                                    .role(gpui::Role::Button)
                                    .aria_label(if favorite {
                                        "Remove from favorites"
                                    } else {
                                        "Add to favorites"
                                    })
                                    .tab_index(0)
                                    .cursor_pointer()
                                    .focus_visible(move |button| button.bg(row_hover))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.0))
                                    .hover(move |button| button.bg(tokens.pane_header_btn_hover))
                                    .tooltip(move |window, cx| {
                                        gpui_component::tooltip::Tooltip::new(if favorite {
                                            "Remove from favorites"
                                        } else {
                                            "Add to favorites"
                                        })
                                        .build(window, cx)
                                    })
                                    .child(svg().size(px(14.0)).text_color(star_color).path(
                                        if favorite {
                                            "icons/picker-star-filled.svg"
                                        } else {
                                            "icons/picker-star.svg"
                                        },
                                    ))
                                    .on_key_down(cx.listener(
                                        move |this, event: &KeyDownEvent, _, cx| {
                                            if matches!(
                                                event.keystroke.key.as_str(),
                                                "enter" | "space"
                                            ) {
                                                cx.stop_propagation();
                                                this.toggle_favorite_model(
                                                    &keyboard_favorite_model,
                                                    cx,
                                                );
                                            }
                                        },
                                    ))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.toggle_favorite_model(&favorite_model, cx);
                                        }),
                                    ),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.select_agent_model(
                                        pane_id,
                                        Some(choice.clone()),
                                        window,
                                        cx,
                                    );
                                }),
                            )
                            .into_any_element()
                    })
                    .collect::<Vec<_>>()
            },
        )
        .track_scroll(&auth.model_scroll)
        .px(px(4.0));
        let filter_tab = |active| {
            div()
                .relative()
                .size(px(28.0))
                .flex_shrink_0()
                .rounded(px(8.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |tab| tab.bg(row_hover))
                .when(active, |tab| {
                    tab.child(
                        div()
                            .absolute()
                            .left(px(6.0))
                            .right(px(6.0))
                            .bottom(px(-4.0))
                            .h(px(2.0))
                            .rounded_full()
                            .bg(accent),
                    )
                })
        };
        let favorites_active = *filter == ModelPickerFilter::Favorites;
        let favorite_tab = filter_tab(favorites_active)
            .id(("model-picker-favorites", pane_id))
            .debug_selector(|| "model-picker-favorites".into())
            .tooltip(|window, cx| {
                gpui_component::tooltip::Tooltip::new("Starred").build(window, cx)
            })
            .child(
                svg()
                    .path("icons/picker-star-filled.svg")
                    .size(px(14.0))
                    .text_color(if favorites_active {
                        tokens.text_primary
                    } else {
                        tokens.text_muted
                    }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.set_model_picker_filter(pane_id, ModelPickerFilter::Favorites, window, cx);
                }),
            );
        let provider_tabs = providers.iter().filter_map(|provider| {
            let choice = provider.id.clone();
            let icon = provider_icons.get(&choice)?;
            let active = matches!(filter, ModelPickerFilter::Provider(id) if id == &choice);
            let name = catalog.provider_name(&choice);
            let selector = format!("model-provider-filter-{choice}");
            Some(
                filter_tab(active)
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .tooltip(move |window, cx| {
                        gpui_component::tooltip::Tooltip::new(name.clone()).build(window, cx)
                    })
                    .child(Self::render_picker_provider_icon(
                        &choice,
                        icon.clone(),
                        px(16.0),
                        tokens.text_primary,
                    ))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.set_model_picker_filter(
                                pane_id,
                                ModelPickerFilter::Provider(choice.clone()),
                                window,
                                cx,
                            );
                        }),
                    ),
            )
        });
        let rail = div()
            .id(("model-provider-rail", pane_id))
            .debug_selector(|| "model-provider-rail".into())
            .h(px(41.0))
            .flex_shrink_0()
            .px(px(6.0))
            .flex()
            .items_center()
            .gap(px(2.0))
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .id(("picker-provider-tabs", pane_id))
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .overflow_x_scroll()
                    .child(favorite_tab)
                    .children(provider_tabs),
            )
            .child(
                filter_tab(false)
                    .id(("models-open-providers", pane_id))
                    .debug_selector(|| "agent-more-providers".into())
                    .text_color(tokens.text_secondary)
                    .role(gpui::Role::Button)
                    .aria_label("Add providers")
                    .tooltip(|window, cx| {
                        gpui_component::tooltip::Tooltip::new("Add providers").build(window, cx)
                    })
                    .child(
                        svg()
                            .path("icons/plus.svg")
                            .size(px(14.0))
                            .text_color(tokens.text_muted),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.set_agent_dialog_page(pane_id, AgentDialogPage::Auth, window, cx);
                        }),
                    ),
            );
        let tabs: Vec<_> = std::iter::once(ModelPickerFilter::Favorites)
            .chain(
                providers
                    .iter()
                    .map(|provider| ModelPickerFilter::Provider(provider.id.clone())),
            )
            .collect();
        let current_tab = tabs.iter().position(|tab| tab == filter);
        let panel = div()
            .relative()
            .flex()
            .flex_col()
            .tab_group()
            .size_full()
            .min_h_0()
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                let shortcut = if cfg!(target_os = "macos") {
                    key.modifiers.platform
                } else {
                    key.modifiers.control
                };
                let index = if shortcut && !key.modifiers.alt && !key.modifiers.shift {
                    key.key
                        .parse::<usize>()
                        .ok()
                        .and_then(|number| number.checked_sub(1))
                        .filter(|index| *index < MODEL_PICKER_SHORTCUTS)
                } else if key.key == "enter"
                    && this
                        .pane_ref(pane_id)
                        .and_then(|pane| pane.chat.auth.as_ref())
                        .is_some_and(|auth| auth.filter.read(cx).focus_handle().is_focused(window))
                {
                    Some(keyboard_row.unwrap_or(0))
                } else {
                    None
                };
                if let Some(model) = index.and_then(|index| shortcuts.get(index)) {
                    cx.stop_propagation();
                    this.select_agent_model(pane_id, Some(model.clone()), window, cx);
                } else if key.key == "tab" && !shortcut && !key.modifiers.alt {
                    let next = if key.modifiers.shift {
                        current_tab
                            .unwrap_or(0)
                            .checked_sub(1)
                            .unwrap_or(tabs.len() - 1)
                    } else {
                        current_tab.map_or(0, |index| (index + 1) % tabs.len())
                    };
                    cx.stop_propagation();
                    this.set_model_picker_filter(pane_id, tabs[next].clone(), window, cx);
                } else if matches!(key.key.as_str(), "up" | "down")
                    && model_count > 0
                    && let Some(auth) = this
                        .pane_ref(pane_id)
                        .and_then(|pane| pane.chat.auth.as_ref())
                    && auth.filter.read(cx).focus_handle().is_focused(window)
                {
                    let next = if key.key == "up" {
                        keyboard_row
                            .and_then(|index| index.checked_sub(1))
                            .unwrap_or(model_count - 1)
                    } else {
                        keyboard_row.map_or(0, |index| (index + 1) % model_count)
                    };
                    cx.stop_propagation();
                    auth.model_cursor.set(Some(next));
                    auth.model_scroll
                        .scroll_to_item(next, gpui::ScrollStrategy::Nearest);
                    cx.notify();
                }
            }))
            .child(rail)
            .child(
                div()
                    .id(("model-filter", pane_id))
                    .when(auth.temporary_model, |bar| bar.child(div().flex_none().pr(px(6.0)).text_size(px(11.0)).text_color(accent).child("This chat only")))
                    .debug_selector(|| "agent-model-filter".into())
                    .px(px(12.0))
                    .h(px(29.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Input::new(&auth.filter)
                            .colors(gpui_component::input::InputColors {
                                foreground: tokens.text_primary,
                                placeholder: tokens.text_secondary,
                                caret: tokens.text_primary,
                                selection: accent.opacity(0.25),
                            })
                            .w_full()
                            .h_full()
                            .px_0()
                            .text_size(px(13.0))
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .prefix(
                                svg()
                                    .path("ui_icons/search.svg")
                                    .size(px(14.0))
                                    .text_color(tokens.text_secondary),
                            ),
                    ),
            )
            .child(
                div()
                    .id(("agent-models", pane_id))
                    .relative()
                    .py(px(4.0))
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(!empty, |v| {
                        v.child(list)
                            .child(KitScrollbar::vertical(&auth.model_scroll).styles(|style| {
                                style
                                    .track(|track| {
                                        track
                                            .bg(surface.opacity(0.0))
                                            .border_color(surface.opacity(0.0))
                                    })
                                    .thumb(|thumb| thumb.bg(tokens.text_primary.opacity(0.22)))
                            }))
                    })
                    .when(empty, |v| {
                        v.child(
                            div()
                                .px(px(12.0))
                                .py(px(8.0))
                                .text_size(px(13.0))
                                .text_color(tokens.text_secondary)
                                .child(if loading {
                                    "Loading models…"
                                } else if !query.is_empty() {
                                    "No models match your search."
                                } else if !has_connected_providers {
                                    "No providers connected. Use + to connect one."
                                } else if *filter == ModelPickerFilter::Favorites {
                                    "No starred models yet."
                                } else {
                                    "No models available."
                                }),
                        )
                    }),
            )
            .when_some(catalog_error, |v, error| {
                let detail = error.clone();
                v.child(
                    div()
                        .id(("model-catalog-error", pane_id))
                        .px(px(12.0))
                        .h(px(20.0))
                        .truncate()
                        .text_color(tokens.block_failure)
                        .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(detail.clone()).build(window, cx))
                        .child(error.clone()),
                )
            })
            .children(service)
            .children(reasoning)
            .into_any_element();
        (panel, height)
    }

    fn render_picker_fast(
        &self,
        pane_id: usize,
        chat: &PaneChat,
        model: &agent_auth::AgentModel,
        cx: &Context<Self>,
    ) -> Div {
        let selector = agent_model_selector(model);
        let state = chat.bridge.as_ref()
            .and_then(|bridge| bridge.native_fast_mode(&selector));
        let (label, action) = match state {
            Some(state) if state.active && !state.supported && !state.enabled => ("Provider-managed priority", None),
            Some(state) if state.active && !state.supported => ("Current model controls priority", Some(false)),
            Some(state) if state.active => ("Priority service active", Some(false)),
            Some(state) if state.enabled => ("Fast saved, not active", Some(false)),
            Some(state) if state.supported => ("Standard service", Some(true)),
            Some(_) => ("Fast unavailable", None),
            None => ("Connect chat to check", None),
        };
        div().h(px(31.)).px(px(10.)).flex().items_center().gap(px(6.)).flex_shrink_0()
            .border_t_1().border_color(self.tokens(cx).card_border)
            .child(div().text_sm().text_color(self.tokens(cx).text_secondary).child(label))
            .when_some(action, |el, enable| el.child(
                Button::new(("picker-service-tier", pane_id)).small().outline()
                    .label(if enable { "Enable Fast" } else { "Disable Fast" })
                    .disabled(chat.running || chat.auth_refresh_pending)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_picker_fast(pane_id, selector.clone(), enable, window, cx);
                    })),
            ))
    }

    fn set_picker_fast(
        &mut self,
        pane_id: usize,
        selector: String,
        enable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let choice = enable.then(|| window.prompt(
            gpui::PromptLevel::Warning,
            "Enable priority service?",
            Some("Priority service can increase provider charges. Quick reasoning is a separate setting."),
            &[gpui::PromptButton::Cancel("Cancel".into()), gpui::PromptButton::Ok("Enable Fast".into())],
            cx,
        ));
        cx.spawn_in(window, async move |owner, cx| {
            if let Some(choice) = choice && choice.await.ok() != Some(1) {
                return;
            }
            let request = owner.update(cx, |state, _| {
                let pane = state.pane_ref(pane_id)?;
                if pane.chat.running || pane.chat.auth_refresh_pending
                    || pane.chat.selected_model.as_ref().map(agent_model_selector).as_deref() != Some(&selector)
                {
                    return None;
                }
                let bridge = pane.chat.bridge.as_ref()?;
                let fast = bridge.native_fast_mode(&selector)?;
                if fast.enabled == enable || (enable && !fast.supported) {
                    return None;
                }
                Some(bridge.agent_query(serde_json::json!({
                    "type":"set_fast_mode", "enabled":enable, "modelSelector":selector,
                })))
            }).ok().flatten();
            let Some(request) = request else { return; };
            let result = match request {
                Ok(reply) => smol::future::race(
                    async { reply.recv().await.unwrap_or_else(|_| Err("The agent disconnected.".into())) },
                    async {
                        smol::Timer::after(std::time::Duration::from_secs(10)).await;
                        Err("The agent did not confirm the service tier.".into())
                    },
                ).await,
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                let _ = cx.update(|window, cx| window.push_notification(
                    Notification::new().message(error).with_type(NotificationType::Error), cx,
                ));
            }
        }).detach();
    }

    fn render_picker_provider_icon(
        provider: &str,
        path: SharedString,
        size: Pixels,
        color: Hsla,
    ) -> AnyElement {
        let path = if provider == "google-antigravity" {
            "icons/provider/antigravity.png".into()
        } else {
            path
        };
        Self::render_provider_icon(path, size, color)
    }

    fn render_provider_icon(path: SharedString, size: Pixels, color: Hsla) -> AnyElement {
        if path.ends_with(".png") {
            gpui::img(path)
                .size(size)
                .flex_shrink_0()
                .into_any_element()
        } else {
            svg()
                .path(path)
                .size(size)
                .flex_shrink_0()
                .text_color(color)
                .into_any_element()
        }
    }

    fn render_picker_effort(
        &self,
        pane_id: usize,
        chat: &PaneChat,
        model: &agent_auth::AgentModel,
        auth: &AuthModal,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let provider = self.agent_catalog.provider_name(&model.provider);
        let acp = model.is_acp();
        let (levels, current, label, can_reset) = if acp {
            let pane = self.pane_ref(pane_id)?;
            let effort = chat.acp_effort(&self.agent_catalog, Some(self.agent_working_directory_ref(pane)))?;
            if effort.choices.len() < 2 { return None; }
            let preferred = chat.preferred_acp_effort();
            let choice = effort.selected(preferred).or_else(|| effort.choices.first())?;
            (effort.choices.iter().map(|choice| choice.id.clone()).collect::<Arc<[_]>>(), choice.id.clone(), acp_effort_label(choice).to_owned(), preferred.is_some())
        } else {
            let levels = chat.native_thinking_levels(model);
            if levels.is_empty() { return None; }
            let current = chat.mode_thinking_level();
            let label = picker_effort_label(current).to_owned();
            let can_reset = chat.fast_mode || current != "inherit";
            let current = current.to_owned();
            (levels, current, label, can_reset)
        };
        let tokens = self.tokens(cx);
        let accent = tokens.model_picker_accent;
        let track_color = tokens.model_picker_bg.blend(tokens.text_primary.opacity(0.12));
        let selected = levels.iter().position(|level| level == &current);
        let active = selected.unwrap_or(0);
        let last = levels.len() - 1;
        let fraction = |index| {
            if last == 0 {
                0.5
            } else {
                index as f32 / last as f32
            }
        };
        let dragging = auth.effort_drag.clone();
        let stop = dragging.get().unwrap_or_else(|| fraction(active));
        let slider_bounds = Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
        let capture_bounds = slider_bounds.clone();
        let pointer_levels = levels.clone();
        let pointer = move |this: &mut Self, x: Pixels, cx: &mut Context<Self>| {
            let bounds = slider_bounds.get();
            let range = bounds.size.width - px(28.0);
            if range <= px(0.0) { return; }
            let position = if last == 0 { 0.5 } else {
                ((x - bounds.left() - px(14.0)) / range).clamp(0.0, 1.0)
            };
            let previous = dragging.replace(Some(position));
            if previous == Some(position) { return; }
            let index = |pos: f32| (pos * last as f32).round() as usize;
            let next = index(position);
            if previous.map(index).or(selected) != Some(next) {
                this.set_reasoning_effort(pane_id, &pointer_levels[next], cx);
            }
            cx.notify();
        };
        let drag_pointer = pointer.clone();
        let moving = auth.effort_drag.clone();
        let on_move = cx.listener(move |this, event: &gpui::MouseMoveEvent, _, cx| {
            if moving.get().is_none() { return; }
            if event.dragging() {
                cx.stop_propagation();
                drag_pointer(this, event.position.x, cx);
            } else {
                moving.set(None);
                cx.notify();
            }
        });
        let released = auth.effort_drag.clone();
        let release_pointer = pointer.clone();
        let on_release = cx.listener(move |this, event: &gpui::MouseUpEvent, _, cx| {
            if event.button == MouseButton::Left && released.get().is_some() {
                cx.stop_propagation();
                release_pointer(this, event.position.x, cx);
                released.set(None);
                cx.notify();
            }
        });
        let button = |path, color| {
            div()
                .size(px(24.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .child(svg().path(path).size(px(14.0)).text_color(color))
        };
        let slider = div()
            .id(("picker-reasoning-levels", pane_id))
            .debug_selector(|| "model-effort-slider".into())
            .relative()
            .h(px(31.0))
            .w_full()
            .flex_shrink_0()
            .cursor(CursorStyle::PointingHand)
            .role(gpui::Role::Slider)
            .aria_label(format!(
                "Reasoning effort: {}",
                label
            ))
            .tab_index(0)
            .focus_visible(move |slider| slider.rounded_full().border_1().border_color(accent))
            .child(
                canvas(
                    move |bounds, _, _| capture_bounds.set(bounds),
                    move |bounds, _, window, _| {
                        let radius = px(13.0);
                        let width = bounds.size.width;
                        let track = Bounds::new(
                            gpui::point(bounds.left(), bounds.top() + px(2.5)),
                            size(width, radius * 2.0),
                        );
                        window.paint_quad(
                            gpui::fill(track, track_color)
                                .corner_radii(radius),
                        );
                        if stop > 0.0 && (last != 0 || selected.is_some()) {
                            let thumb_center = px(14.0) + (width - px(28.0)) * stop;
                            // Extend the rounded end under the thumb so there's no seam.
                            let fill_width = (thumb_center + radius).min(width);
                            let fill =
                                Bounds::new(track.origin, size(fill_width, track.size.height));
                            window.paint_quad(gpui::fill(fill, accent).corner_radii(radius));
                        }
                        // Capture movement outside the slider without starting a window-wide drag-and-drop.
                        window.on_mouse_event(
                            move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                                if phase == gpui::DispatchPhase::Capture {
                                    on_move(event, window, cx);
                                }
                            },
                        );
                        window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, window, cx| {
                            if phase == gpui::DispatchPhase::Capture {
                                on_release(event, window, cx);
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(
                div()
                    .absolute()
                    .left(px(14.0))
                    .right(px(14.0))
                    .h_full()
                    .children(levels.iter().enumerate().map(|(index, level)| {
                        let selector = format!("model-reasoning-{level}");
                        div()
                            .id(SharedString::from(selector.clone()))
                            .debug_selector(move || selector.clone())
                            .absolute()
                            .left(relative(fraction(index)))
                            .top_0()
                            .h_full()
                            .w(px(20.0))
                            .ml(px(-10.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(div().size(px(4.0)).rounded_full().bg(if fraction(index) < stop {
                                tokens.model_picker_bg.opacity(0.65)
                            } else {
                                tokens.text_primary.opacity(0.35)
                            }))
                    }))
                    .child(
                        div()
                            .debug_selector(|| "model-effort-thumb".into())
                            .absolute()
                            .left(relative(stop))
                            .ml(px(-15.5))
                            .top_0()
                            .size(px(31.0))
                            .rounded_full()
                            .border_1()
                            .border_color(tokens.text_primary.opacity(0.22))
                            .bg(tokens.control_thumb),
                    ),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    pointer(this, event.position.x, cx);
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                let index = match event.keystroke.key.as_str() {
                    "left" | "down" => active.saturating_sub(1),
                    "right" | "up" => selected.map_or(0, |i| (i + 1).min(last)),
                    "home" => 0,
                    "end" => last,
                    _ => return,
                };
                cx.stop_propagation();
                if Some(index) != selected {
                    this.set_reasoning_effort(pane_id, &levels[index], cx);
                }
            }));
        Some(div()
            .id(("picker-reasoning", pane_id))
            .flex_shrink_0()
            .px(px(13.0))
            .h(px(MODEL_PICKER_EFFORT_HEIGHT))
            .bg(tokens.model_picker_bg)
            .pt(px(6.0))
            .gap(px(5.0))
            .border_t_1()
            .border_color(tokens.card_border)
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(24.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .when(acp, |row| row.child(div().size(px(24.0))))
                    .when(!acp, |row| row.child(
                        button(
                            "icons/effort-bolt.svg",
                            if chat.fast_mode { accent } else { tokens.text_secondary },
                        )
                        .id(("picker-fast-mode", pane_id))
                        .cursor_pointer()
                        .opacity(if chat.fast_mode { 1.0 } else { 0.55 })
                        .tooltip(|window, cx| {
                            gpui_component::tooltip::Tooltip::new("Quick: reduce reasoning effort")
                                .build(window, cx)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_fast_mode(pane_id, cx);
                            }),
                        ),
                    ))
                    .child(
                        div()
                            .id(("picker-reasoning-name", pane_id))
                            .debug_selector(move || format!("picker-reasoning-provider-{provider}"))
                            .flex_1()
                            .min_w_0()
                            .text_center()
                            .truncate()
                            .text_size(px(15.0))
                            .text_color(accent)
                            .child(label),
                    )
                    .child(
                        button("icons/effort-reset.svg", tokens.text_secondary)
                            .id(("picker-effort-reset", pane_id))
                            .debug_selector(|| "model-effort-reset".into())
                            .opacity(if can_reset { 1.0 } else { 0.55 })
                            .tooltip(|window, cx| {
                                gpui_component::tooltip::Tooltip::new("Reset reasoning effort")
                                    .build(window, cx)
                            })
                            .when(can_reset, |reset| {
                                reset.cursor_pointer().on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.reset_picker_effort(pane_id, cx);
                                    }),
                                )
                            }),
                    ),
            )
            .child(slider)
            .into_any_element())
    }
}
