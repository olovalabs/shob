#[derive(Default)]
struct LocalStorageUi {
    report: Option<crate::local_storage::Report>,
    busy: bool,
    expanded: Option<crate::local_storage::Category>,
    confirm: Option<(crate::local_storage::Category, usize)>,
    feedback: Option<(String, bool)>,
}

impl AppState {
    fn update_local_storage(
        &mut self,
        remove: Option<(crate::local_storage::Category, usize)>,
        cx: &mut Context<Self>,
    ) {
        use crate::local_storage::Report;
        let storage = &mut self.local_storage;
        if storage.busy || self.clear_data_running {
            return;
        }
        let file = if let Some((category, index)) = remove {
            if storage.confirm != remove {
                return;
            }
            let Some(file) = storage.report.as_ref()
                .and_then(|report| report.usage.iter().find(|row| row.category == category))
                .and_then(|row| row.files.get(index))
                .cloned()
            else {
                return;
            };
            Some(file)
        } else {
            None
        };
        storage.confirm = None;
        storage.feedback = None;
        storage.busy = true;
        cx.spawn(async move |this, cx| {
            let (report, feedback) = cx.background_executor().spawn(async move {
                let feedback = file.map(|file| {
                    let name = file.name();
                    match file.remove() {
                        Ok(()) => (format!("Removed {name}."), false),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            (format!("{name} is no longer on disk."), false)
                        }
                        Err(error) => (format!("Could not remove {name}: {error}"), true),
                    }
                });
                (Report::scan(), feedback)
            }).await;
            let _ = this.update(cx, |this, cx| {
                this.local_storage.report = Some(report);
                this.local_storage.feedback = feedback;
                this.local_storage.busy = false;
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn render_local_storage_usage(&self, cx: &mut Context<Self>) -> gpui::Div {
        use crate::local_storage::{Category, format_bytes};
        use gpui_component::button::Button;
        let tokens = self.tokens(cx);
        let storage = &self.local_storage;
        let busy = storage.busy || self.clear_data_running;
        let color = |category| match category {
            Category::Scrollback => tokens.block_success,
            Category::AgentHistory => tokens.chart_accent,
            Category::Voice => tokens.chart_contrast,
            Category::Worktrees => tokens.block_warning,
            Category::Scratch => tokens.block_warning.blend(tokens.text_primary.opacity(0.4)),
            Category::Logs => tokens.block_failure,
            Category::Backups => tokens.block_failure.blend(tokens.text_primary.opacity(0.4)),
            Category::Workspace => tokens.text_secondary,
            Category::Settings => tokens.text_primary,
            Category::Skills => tokens.block_success.blend(tokens.text_primary.opacity(0.4)),
            Category::Other => tokens.ring,
        };
        div()
            .debug_selector(|| "local-storage-usage".into())
            .flex().flex_col().gap(px(12.0)).p(px(14.0))
            .rounded(px(8.0)).border_1().border_color(tokens.card_border).bg(tokens.card_bg)
            .child(div().flex().flex_wrap().justify_between().items_center().gap(px(8.0))
                .child(div().flex().flex_col().gap(px(3.0))
                    .child(div().text_size(px(12.0)).text_color(tokens.text_secondary).child("Storage used by Shob"))
                    .child(div().text_size(px(23.0)).font_weight(gpui::FontWeight::SEMIBOLD).text_color(tokens.text_primary)
                        .child(storage.report.as_ref().map_or_else(|| "Scanning…".into(), |report| format_bytes(report.total())))))
                .child(div().debug_selector(|| "storage-refresh".into()).child(
                    Button::new("storage-refresh").small().label(if busy { "Updating…" } else { "Refresh" })
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, _, cx| this.update_local_storage(None, cx))),
                )))
            .when_some(storage.feedback.as_ref(), |card, (message, error)| card.child(
                div().text_size(px(12.0)).text_color(if *error { tokens.block_failure } else { tokens.text_secondary })
                    .child(message.clone()),
            ))
            .when_some(storage.report.as_ref(), |card, report| {
                let total = report.total();
                card.child(
                    div().debug_selector(|| "storage-chart".into())
                        .flex().w_full().h(px(8.0)).overflow_hidden().rounded_full().bg(tokens.meter_track())
                        .children(report.usage.iter().filter(|row| row.bytes > 0).map(|row| {
                            div().h_full().min_w(px(2.0)).w(relative((row.bytes as f64 / total as f64) as f32))
                                .bg(color(row.category))
                        })),
                )
                .when(report.incomplete, |card| card.child(
                    div().text_size(px(12.0)).text_color(tokens.block_warning)
                        .child("Some folders could not be scanned. The total may be incomplete."),
                ))
                .when(total == 0, |card| card.child(
                    div().text_size(px(12.0)).text_color(tokens.text_secondary)
                        .child("No local files are using space."),
                ))
                .children(report.usage.iter().filter(|row| row.bytes > 0 || !row.files.is_empty()).map(|row| {
                    let category = row.category;
                    let expanded = storage.expanded == Some(category);
                    let share = if total > 0 { row.bytes as f64 * 100.0 / total as f64 } else { 0.0 };
                    let share = if share > 0.0 && share < 0.1 { "<0.1%".into() } else { format!("{share:.1}%") };
                    div().flex().flex_col().gap(px(6.0))
                        .child(div().flex().flex_wrap().items_center().gap(px(8.0))
                            .child(div().size(px(8.0)).rounded_full().bg(color(category)))
                            .child(div().flex_1().min_w_0().text_size(px(13.0)).text_color(tokens.text_primary).child(category.label()))
                            .child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                                .child(format!("{}  ·  {share}", format_bytes(row.bytes))))
                            .when(!row.files.is_empty(), |line| line.child(
                                div().debug_selector(move || format!("storage-files-{}", category.label())).child(
                                    Button::new(("storage-files", category as usize)).small()
                                        .label(if expanded { "Hide files" } else { "View files" })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.local_storage.expanded = if expanded { None } else { Some(category) };
                                            this.local_storage.confirm = None;
                                            cx.notify();
                                        })),
                                ),
                            ))
                            .when(category == Category::Voice, |line| line.child(
                                Button::new("storage-manage-voice").small().label("Manage voice models")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.select_settings_section(SettingsSection::Voice, window, cx);
                                    })),
                            )))
                        .when(expanded && !row.files.is_empty(), |section| {
                            section.child(self.render_local_storage_files(row, busy, &tokens, cx))
                        })
                }))
            })
    }

    fn render_local_storage_files(
        &self,
        row: &crate::local_storage::Usage,
        busy: bool,
        tokens: &ThemeTokens,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use crate::local_storage::{Category, format_bytes};
        use gpui_component::button::{Button, ButtonVariants as _};
        let category = row.category;
        let muted = tokens.text_secondary;
        let danger = tokens.block_failure;
        div().flex().flex_col().gap(px(5.0)).p(px(8.0))
            .rounded(px(6.0)).border_1().border_color(tokens.card_border)
            .when(category == Category::Scrollback, |files| files.child(
                div().text_size(px(11.0)).text_color(muted)
                    .child("Removes the saved copy, not the open pane. Active panes can save it again."),
            ))
            .when(row.removable_count > row.files.len(), |files| files.child(
                div().text_size(px(11.0)).text_color(muted)
                    .child(format!("Showing the {} largest of {} removable files.", row.files.len(), row.removable_count)),
            ))
            .children(row.files.iter().enumerate().map(|(index, file)| {
                let confirm = self.local_storage.confirm == Some((category, index));
                let name = SharedString::from(file.name());
                div().flex().flex_col().gap(px(3.0))
                    .child(div().flex().items_center().gap(px(8.0))
                        .child(div().id(("storage-filename", index)).flex_1().min_w_0().truncate()
                            .text_size(px(12.0)).text_color(tokens.text_primary)
                            .tooltip({
                                let name = name.clone();
                                move |window, cx| gpui_component::tooltip::Tooltip::new(name.clone()).build(window, cx)
                            })
                            .child(name))
                        .child(div().flex_shrink_0().text_size(px(12.0)).text_color(muted).child(format_bytes(file.bytes)))
                        .child(div().flex_shrink_0().debug_selector(move || format!("storage-remove-{index}")).child(
                            Button::new(("storage-remove", index)).small().label("Remove…")
                                .disabled(busy || confirm)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.clear_data_confirm = false;
                                    this.local_storage.confirm = Some((category, index));
                                    cx.notify();
                                })),
                        )))
                    .when(confirm, |file| file.child(
                        div().flex().flex_wrap().items_center().gap(px(6.0))
                            .child(div().text_size(px(12.0)).text_color(danger).child("Permanently remove this file?"))
                            .child(Button::new("cancel-storage-remove").small().label("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.local_storage.confirm = None;
                                    this.settings_focus.focus(window, cx);
                                    cx.notify();
                                })))
                            .child(div().debug_selector(|| "confirm-storage-remove".into()).child(
                                Button::new("confirm-storage-remove").small().danger().label("Remove file")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.settings_focus.focus(window, cx);
                                        this.update_local_storage(Some((category, index)), cx);
                                    })),
                            )),
                    ))
            }))
    }
}
