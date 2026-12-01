#[derive(Default)]
struct SkillsUi {
    catalog: Arc<skills::Catalog>,
    refresh: Option<smol::channel::Sender<()>>,
    search: Option<(Entity<InputState>, gpui::Subscription)>,
    working: bool,
    revision: u64,
    error: Option<String>,
    scan_error: Option<String>,
    watch_error: Option<String>,
}

impl Drop for SkillsUi {
    fn drop(&mut self) {
        if let Some(refresh) = &self.refresh {
            refresh.close();
        }
    }
}

impl AppState {
    fn watch_skills(&mut self, cx: &mut Context<Self>) {
        use notify::Watcher as _;
        let (tx, rx) = smol::channel::bounded(1);
        self.skills.refresh = Some(tx.clone());
        let _ = tx.try_send(());
        cx.spawn(async move |this, cx| {
            let (root, watch) = cx
                .background_executor()
                .spawn(async move {
                    let root = paths::skills_dir();
                    let watch = (|| -> anyhow::Result<_> {
                        skills::ensure_root(&root)?;
                        let root = std::path::absolute(&root)?;
                        // The shared `~/.agents/skills` dir feeds the catalog too;
                        // watch it when it exists (never created implicitly).
                        let mut watched = vec![root.clone()];
                        if let Some(common) = skills::common_dir()
                            && let Ok(common) = std::path::absolute(common)
                            && common != root
                            && common.is_dir()
                        {
                            watched.push(common);
                        }
                        let relevant_roots = watched.clone();
                        let mut watcher = notify::RecommendedWatcher::new(
                            move |event: notify::Result<notify::Event>| {
                                let relevant = event.map_or(true, |event| {
                                    !event.kind.is_access()
                                        && (event.paths.is_empty()
                                            || event.paths.iter().any(|path| {
                                                relevant_roots.iter().any(|w| path == w)
                                                    || relevant_roots
                                                        .iter()
                                                        .any(|w| path.parent() == Some(w))
                                                    || path.ends_with("SKILL.md")
                                            }))
                                });
                                if relevant {
                                    let _ = tx.try_send(());
                                }
                            },
                            notify::Config::default().with_follow_symlinks(false),
                        )?;
                        for dir in &watched {
                            watcher.watch(dir, notify::RecursiveMode::Recursive)?;
                        }
                        Ok(watcher)
                    })();
                    (root, watch)
                })
                .await;
            if let Err(error) = &watch {
                let _ = this.update(cx, |this, cx| {
                    this.skills.watch_error =
                        Some(format!("Automatic refresh is unavailable: {error}"));
                    cx.notify();
                });
            }
            while rx.recv().await.is_ok() {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(150))
                    .await;
                let _ = rx.try_recv();
                let Ok(request) = this.update(cx, |this, _| {
                    (!this.skills.working)
                        .then(|| (this.skills.revision, Arc::clone(&this.skills.catalog)))
                }) else {
                    break;
                };
                let Some((revision, previous)) = request else {
                    continue;
                };
                let root = root.clone();
                let snapshot = cx
                    .background_executor()
                    .spawn(async move {
                        skills::Catalog::scan_with_common(&root)
                            .map(|catalog| (catalog != *previous).then_some(catalog))
                    })
                    .await;
                if this
                    .update(cx, |this, cx| {
                        if this.skills.working || this.skills.revision != revision {
                            return;
                        }
                        match snapshot {
                            Ok(catalog) => {
                                if this.skills.scan_error.take().is_some() {
                                    cx.notify();
                                }
                                if let Some(catalog) = catalog {
                                    this.set_skill_catalog(catalog, cx);
                                }
                            }
                            Err(error) => {
                                this.skills.scan_error =
                                    Some(format!("Could not read skills: {error:#}"));
                                this.set_skill_catalog(skills::Catalog::default(), cx);
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
            cx.background_executor()
                .spawn(async move {
                    drop(watch);
                })
                .detach();
        })
        .detach();
    }

    fn refresh_skills(&self) {
        if let Some(refresh) = &self.skills.refresh {
            let _ = refresh.try_send(());
        }
    }

    fn set_skill_catalog(&mut self, catalog: skills::Catalog, cx: &mut Context<Self>) {
        self.skills.catalog = Arc::new(catalog);
        if let Some(id) = self.focused_pane_id
            && let Some(pane) = self.pane_ref(id)
            && pane.chat.active
            && let Some(input) = &pane.input_state
        {
            let value = input.read(cx).value();
            if value.starts_with('/') && !value.chars().any(char::is_whitespace) {
                self.update_agent_completions(id, value.to_string(), cx);
            }
        }
        cx.notify();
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
        self.refresh_skills();
    }

    fn change_skills(
        &mut self,
        change: skills::Change,
        draft_creator: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.skills.working {
            return;
        }
        self.skills.working = true;
        self.skills.revision = self.skills.revision.wrapping_add(1);
        self.skills.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let (result, snapshot) = cx
                .background_executor()
                .spawn(async move {
                    let root = paths::skills_dir();
                    (change.apply(&root), skills::Catalog::scan_with_common(&root))
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.skills.working = false;
                this.skills.revision = this.skills.revision.wrapping_add(1);
                if let Ok(catalog) = snapshot {
                    this.set_skill_catalog(catalog, cx);
                }
                match result {
                    Err(error) => this.skills.error = Some(format!("{error:#}")),
                    Ok(())
                        if draft_creator
                            && this.active_view == ActiveView::Settings
                            && this.settings_section == SettingsSection::Skills =>
                    {
                        this.draft_skill_creator(window, cx)
                    }
                    Ok(()) => {}
                }
                this.refresh_skills();
                cx.notify();
            });
        })
        .detach();
    }

    fn import_skill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose a folder containing SKILL.md".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.change_skills(skills::Change::Import(path), false, window, cx)
                });
            }
        })
        .detach();
    }

    fn uninstall_skill(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        // Shared (`~/.agents/skills`) skills live outside Shob's folder, so
        // there is nothing to delete — point at the file instead.
        if self.skills.catalog.shared.contains(&name) {
            let where_ = skills::common_dir()
                .map(|d| d.join(&name).display().to_string())
                .unwrap_or_else(|| "~/.agents/skills".into());
            self.skills.error = Some(format!(
                "{} lives in the shared skills folder ({}). Remove it there.",
                skills::title(&name),
                where_
            ));
            cx.notify();
            return;
        }
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("Uninstall {}?", skills::title(&name)),
            Some("This deletes the copy in Shob’s skills folder, including its supporting files."),
            &["Cancel", "Uninstall"],
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await == Ok(1) {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.change_skills(skills::Change::Uninstall(name), false, window, cx)
                });
            }
        })
        .detach();
    }

    fn open_skills_folder(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async {
                    let root = paths::skills_dir();
                    skills::ensure_root(&root)?;
                    paths::open_in_file_manager(&root)?;
                    Ok::<_, anyhow::Error>(())
                })
                .await;
            if let Err(error) = result {
                let _ = this.update(cx, |this, cx| {
                    this.skills.error =
                        Some(format!("Could not open the skills folder: {error:#}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn add_skill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.skills.catalog.get(skills::CREATOR).is_some() {
            self.draft_skill_creator(window, cx);
        } else {
            self.change_skills(
                skills::Change::InstallSystem(skills::CREATOR.into()),
                true,
                window,
                cx,
            );
        }
    }

    fn draft_skill_creator(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = format!("/skill:{} Help me create a skill.", skills::CREATOR);
        let target = self.focused_pane_id.and_then(|id| {
            let pane = self.pane_ref(id)?;
            let id = if pane.tool_panel {
                pane.preview_owner?
            } else {
                id
            };
            let pane = self.pane_ref(id)?;
            (!pane.tool_panel
                && !pane.chat.plan_mode
                && pane.chat.worker_view.is_none()
                && !pane.files_active
                && pane.chat.auth.is_none()
                && self.pane_uses_agent_layout(id))
            .then_some(id)
        });
        self.close_settings(window, cx);
        if let Some(id) = target {
            self.insert_skill_draft(id, draft, window, cx);
        } else {
            self.create_projectless_session_with_draft(SessionKind::Agent, Some(draft), window, cx);
        }
    }

    fn insert_skill_draft(
        &mut self,
        id: usize,
        mut draft: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .pane_ref(id)
            .is_some_and(|pane| pane.input_state.is_none())
        {
            self.create_pane_input(id, window, cx);
        }
        self.set_chat_mode(id, true, window, cx);
        let Some(input) = self.pane_ref(id).and_then(|pane| pane.input_state.clone()) else {
            return;
        };
        let existing = input.read(cx).value();
        if existing.starts_with("/skill:skill-creator ") {
            input.update(cx, |input, cx| input.focus(window, cx));
            return;
        }
        if !existing.trim().is_empty() {
            draft.push_str("\n\n");
            draft.push_str(&existing);
        }
        set_input_text(&input, draft, window, cx);
        input.update(cx, |input, cx| input.focus(window, cx));
        self.schedule_workspace_save(cx);
        cx.notify();
    }

    fn render_skills_section(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        let tokens = self.tokens(cx);
        let query = self
            .skills
            .search
            .as_ref()
            .map(|(input, _)| input.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let matches = |skill: &&harness::types::Skill| {
            query.is_empty()
                || skill.name.contains(&query)
                || skills::title(&skill.name).to_lowercase().contains(&query)
                || skill.description.to_lowercase().contains(&query)
        };
        let catalog = &self.skills.catalog;
        let installed: Vec<_> = catalog.installed.iter().filter(matches).collect();
        let system: Vec<_> = catalog.system.iter().filter(matches).collect();
        let message = if catalog.installed.is_empty() {
            "No skills installed yet. Install a system skill, import a folder, or create your own."
        } else {
            "No installed skills match your search."
        };
        let locked = self.skills.working;
        div().font_family(cx.theme().font_family.clone()).flex().flex_col().gap(px(20.0))
            .child(div().flex().flex_wrap().items_center().gap(px(8.0))
                .when_some(self.skills.search.as_ref(), |bar, (state, _)| {
                    bar.child(div().flex_grow(1.0).min_w(px(140.0)).child(Input::new(state).small()))
                })
                .child(Button::new("skills-refresh").small().label("Refresh").disabled(locked).on_click(cx.listener(|this, _, _, cx| {
                    this.skills.error = None;
                    this.refresh_skills();
                    cx.notify();
                })))
                .child(Button::new("skills-import").small().label("Import folder").disabled(locked).on_click(cx.listener(|this, _, window, cx| this.import_skill(window, cx))))
                .child(div().debug_selector(|| "skills-add".into()).child(Button::new("skills-add").small().label("Add").primary().disabled(locked).on_click(cx.listener(|this, _, window, cx| this.add_skill(window, cx))))))
            .when(locked, |page| page.child(div().text_size(px(12.0)).text_color(tokens.text_secondary).child("Updating skills…")))
            .when_some(self.skills.error.as_ref().or(self.skills.scan_error.as_ref()).or(self.skills.watch_error.as_ref()), |page, error| {
                page.child(div().p(px(10.0)).rounded(px(8.0)).bg(tokens.card_bg).text_size(px(12.0)).text_color(tokens.block_failure).child(error.clone()))
            })
            .child(self.render_skill_group("Installed", &installed, false, narrow, message, cx))
            .child(self.render_skill_group("System", &system, true, narrow, "No system skills match your search.", cx))
            .when(catalog.skipped != 0 || catalog.limited, |page| {
                page.child(div().text_size(px(12.0)).text_color(tokens.text_muted).child(if catalog.limited {
                    "The skills folder has more entries than Shob can scan. Remove unused folders and refresh.".into()
                } else { format!("Skipped {} incomplete or invalid skill folders.", catalog.skipped) }))
            })
            .child(div().flex().items_center().justify_between().gap(px(8.0)).border_t_1().border_color(tokens.card_border).pt(px(10.0))
                .child(div().min_w_0().text_size(px(12.0)).text_color(tokens.text_secondary).truncate().child(paths::skills_dir().display().to_string()))
                .child(Button::new("skills-folder").small().label("Open folder").on_click(cx.listener(|this, _, _, cx| this.open_skills_folder(cx)))))
    }

    fn render_skill_group(
        &self,
        label: &'static str,
        entries: &[&harness::types::Skill],
        system: bool,
        narrow: bool,
        empty: &'static str,
        cx: &mut Context<Self>,
    ) -> Div {
        let tokens = self.tokens(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .border_b_1()
                    .border_color(tokens.card_border)
                    .pb(px(9.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(label),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(tokens.text_muted)
                            .child(entries.len().to_string()),
                    ),
            )
            .when(entries.is_empty(), |group| {
                group.child(
                    div()
                        .py(px(8.0))
                        .text_size(px(13.0))
                        .text_color(tokens.text_secondary)
                        .child(empty),
                )
            })
            .children(entries.chunks(if narrow { 1 } else { 2 }).map(|row| {
                let mut line = div().flex().items_stretch().gap(px(8.0));
                for skill in row {
                    line = line.child(self.render_skill_card(skill, system, cx));
                }
                if !narrow && row.len() == 1 {
                    line = line.child(div().flex_1().min_w_0().p(px(11.0)));
                }
                line
            }))
    }

    fn render_skill_card(
        &self,
        skill: &harness::types::Skill,
        system: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let tokens = self.tokens(cx);
        let name = skill.name.clone();
        let installed = self.skills.catalog.get(&name).is_some();
        let icon = match name.as_str() {
            skills::CREATOR => "icons/pencil.svg",
            "code-review" => "icons/git-branch.svg",
            "documentation" => "icons/clipboard.svg",
            _ => "icons/sparkle.svg",
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_start()
            .gap(px(10.0))
            .p(px(10.0))
            .rounded(px(9.0))
            .border_1()
            .border_color(tokens.card_border)
            .bg(tokens.card_bg)
            .child(
                div()
                    .size(px(32.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.0))
                    .bg(tokens.sidebar_item_active)
                    .child(
                        svg()
                            .path(icon)
                            .size(px(16.0))
                            .text_color(tokens.text_primary),
                    ),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .truncate()
                            .child(skills::title(&name)),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(tokens.text_secondary)
                            .line_clamp(2)
                            .child(skill.description.clone()),
                    ),
            )
            .child(if system && installed {
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .py(px(6.0))
                    .text_size(px(11.0))
                    .text_color(tokens.text_secondary)
                    .child(
                        svg()
                            .path("icons/status-check.svg")
                            .size(px(13.0))
                            .text_color(tokens.block_success),
                    )
                    .child("Installed")
                    .into_any_element()
            } else if !system && self.skills.catalog.shared.contains(&skill.name) {
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .py(px(6.0))
                    .text_size(px(11.0))
                    .text_color(tokens.text_muted)
                    .child("Shared")
                    .into_any_element()
            } else {
                div()
                    .flex_shrink_0()
                    .child(
                        Button::new(SharedString::from(format!("skill-{system}-{name}")))
                            .small()
                            .label(if system { "Install" } else { "Uninstall" })
                            .disabled(self.skills.working)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if system {
                                    this.change_skills(
                                        skills::Change::InstallSystem(name.clone()),
                                        false,
                                        window,
                                        cx,
                                    );
                                } else {
                                    this.uninstall_skill(name.clone(), window, cx);
                                }
                            })),
                    )
                    .into_any_element()
            })
    }
}
