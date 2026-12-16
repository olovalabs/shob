#[derive(Default)]
struct SkillsUi {
    cwd: Option<PathBuf>,
    catalog: skills::Catalog,
    loading: Option<gpui::Task<()>>,
    search: Option<(Entity<InputState>, gpui::Subscription)>,
    error: Option<String>,
}

impl AppState {
    fn load_skills(&mut self, cwd: PathBuf, cx: &mut Context<Self>) {
        self.skills.cwd = Some(cwd.clone());
        self.skills.catalog = skills::Catalog::default();
        self.skills.error = None;
        // Replacing the task cancels discovery for the previous working directory.
        self.skills.loading = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { skills::discover(&cwd).await })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.skills.loading = None;
                match result {
                    Ok(catalog) => this.skills.catalog = catalog,
                    Err(error) => this.skills.error = Some(error),
                }
                if let Some(id) = this.focused_pane_id
                    && let Some(pane) = this.pane_ref(id)
                    && pane.chat.active
                    && Some(this.agent_working_directory_ref(pane)) == this.skills.cwd.as_deref()
                    && let Some(input) = &pane.input_state
                {
                    let value = input.read(cx).value();
                    if value.starts_with('/') && !value.chars().any(char::is_whitespace) {
                        this.update_agent_completions(id, value.to_string(), cx);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn refresh_skills(&mut self, cx: &mut Context<Self>) {
        if let Some(pane) = self.focused_pane_id.and_then(|id| self.pane_ref(id)) {
            let owner = pane.preview_owner.and_then(|id| self.pane_ref(id)).unwrap_or(pane);
            self.load_skills(self.agent_working_directory(owner), cx);
        } else {
            self.skills.loading = None;
            self.skills.cwd = None;
            self.skills.catalog = skills::Catalog::default();
            self.skills.error = None;
        }
    }

    fn enter_skills_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.skills.search.is_none() {
            let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search skills…"));
            let subscription = cx.subscribe(&search, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.skills.search = Some((search, subscription));
        }
        self.refresh_skills(cx);
    }

    #[cfg(test)]
    fn render_skills_section(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        let tokens = self.tokens(cx);
        let query = self.skills.search.as_ref()
            .map(|(input, _)| input.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let entries: Vec<_> = self.skills.catalog.entries.iter().filter(|skill| {
            query.is_empty() || skill.name.to_lowercase().contains(&query)
                || skill.description.to_lowercase().contains(&query)
        }).collect();
        let message = if self.skills.cwd.is_none() {
            Some("Open a project or chat to see its available skills.")
        } else if self.skills.loading.is_some() {
            Some("Loading skills…")
        } else if self.skills.error.is_some() {
            None
        } else if self.skills.catalog.entries.is_empty() {
            Some("Shob found no skills for this folder.")
        } else if entries.is_empty() {
            Some("No skills match your search.")
        } else {
            None
        };
        div().font_family(cx.theme().font_family.clone()).flex().flex_col().gap(px(12.0))
            .child(div().text_size(px(13.0)).text_color(tokens.text_secondary)
                .child("Type /skill:name in native Agent chat. To add a skill, place a SKILL.md under ~/.agents/skills or a trusted project’s .agents/skills. Start a new chat after changes."))
            .when_some(self.skills.cwd.as_ref(), |page, cwd| {
                page.child(div().text_size(px(12.0)).text_color(tokens.text_muted)
                    .truncate().child(cwd.display().to_string()))
            })
            .child(div().flex().flex_wrap().items_center().gap(px(8.0))
                .when_some(self.skills.search.as_ref(), |bar, (state, _)| {
                    bar.child(div().flex_grow(1.0).min_w(px(140.0)).child(Input::new(state).small()))
                })
                .child(Button::new("skills-refresh").small().label("Refresh")
                    .disabled(self.skills.loading.is_some() || self.skills.cwd.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_skills(cx)))))
            .when_some(self.skills.error.as_ref(), |page, error| {
                page.child(div().text_size(px(12.0)).text_color(tokens.block_failure).child(error.clone()))
            })
            .when_some(message, |page, text| {
                page.child(div().text_size(px(13.0)).text_color(tokens.text_secondary).child(text))
            })
            .children(entries.chunks(if narrow { 1 } else { 2 }).map(|row| {
                let mut line = div().flex().items_stretch().gap(px(8.0));
                for skill in row {
                    line = line.child(div().flex_1().min_w_0().flex().flex_col().gap(px(3.0))
                        .p(px(10.0)).rounded(px(9.0)).border_1().border_color(tokens.card_border)
                        .bg(tokens.card_bg)
                        .child(div().text_size(px(13.0)).font_weight(gpui::FontWeight::SEMIBOLD)
                            .truncate().child(format!("/skill:{}", skill.name)))
                        .child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                            .line_clamp(2).child(skill.description.clone())));
                }
                if !narrow && row.len() == 1 {
                    line = line.child(div().flex_1().min_w_0().p(px(11.0)));
                }
                line
            }))
            .when(self.skills.catalog.limited, |page| {
                page.child(div().text_size(px(12.0)).text_color(tokens.text_muted)
                    .child("Only the first skills are listed. Other skills can still be entered by name."))
            })
    }
}
