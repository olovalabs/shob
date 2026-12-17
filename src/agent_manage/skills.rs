use super::*;

#[derive(Deserialize)]
struct Package {
    id: String,
    version: String,
    scope: String,
    stored: bool,
}

#[derive(Deserialize)]
struct Skill {
    name: String,
    description: String,
    source: String,
}

#[derive(Deserialize)]
pub(super) struct Catalog {
    #[serde(flatten)]
    pages: Pages,
    installed: Vec<Package>,
    available: usize,
    live: Vec<Skill>,
}

#[derive(Deserialize)]
struct Hit {
    id: String,
    version: String,
    description: String,
    weekly: usize,
}

#[derive(Deserialize)]
pub(super) struct Search {
    #[serde(flatten)]
    pages: Pages,
    registry: String,
    hits: Vec<Hit>,
}

#[derive(Deserialize)]
pub(super) struct Review {
    registry: String,
    review: String,
    project: bool,
    id: String,
    version: String,
    publisher: String,
    description: String,
    files: usize,
    scripts: Vec<String>,
    warning: String,
}

impl Manage {
    pub(super) fn discover(&mut self, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value();
        let query = query.trim();
        if query.starts_with('@') && query.contains('/') {
            self.send("skillReview", json!({"id":query}), cx);
        } else {
            self.search = Some(query.to_owned());
            self.send("skillSearch", json!({"value":query}), cx);
        }
    }

    fn search_bar(&self, cx: &Context<Self>) -> Div {
        let busy = self.request.is_some();
        row()
            .child(
                div().flex_1().min_w(px(160.)).child(
                    Input::new(&self.query)
                        .small()
                        .cleanable(true)
                        .disabled(busy),
                ),
            )
            .child(
                button("skill-search", "Discover")
                    .primary()
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.discover(cx))),
            )
            .child(
                button("skill-installed", "Installed")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
    }

    pub(super) fn skills(&self, catalog: &Catalog, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let busy = self.request.is_some();
        let mut page = column().child(self.search_bar(cx))
            .child("Discover popular packages with an empty search, or search by keyword. Review scripts and publishers before installing.")
            .child(row().child(heading(format!("{} packages  ·  {} live skills", catalog.pages.total, catalog.available), t))
                .child(div().flex_1()).child(button("skill-reload", "Reload commands").disabled(busy).on_click(cx.listener(|this, _, _, cx| {
                    this.send("skillReload", json!({}), cx);
                }))));
        for (i, package) in catalog.installed.iter().enumerate() {
            let id = package.id.clone();
            let scope = package.scope.clone();
            let version = package.version.clone();
            let latest = button(("skill-latest", i), "Review latest")
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send("skillReview", json!({"id":id}), cx);
                }));
            let id = package.id.clone();
            let remove = button(("skill-remove", i), "Remove")
                .ghost()
                .disabled(busy)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.review(
                        format!("Uninstall {id} from the {scope} manifest and lock file?"),
                        "Uninstall",
                        "skillRemove",
                        json!({"id":id, "scope":scope, "version":version}),
                        cx,
                    );
                }));
            let mut actions = row().child(latest);
            if !package.stored && !package.version.is_empty() {
                let spec = format!("{}@{}", package.id, package.version);
                actions = actions.child(
                    button(("skill-repair", i), "Review locked version")
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send("skillReview", json!({"id":spec}), cx);
                        })),
                );
            }
            page = page.child(
                card(t)
                    .child(
                        row()
                            .child(heading(package.id.clone(), t))
                            .child(format!("{}  ·  {}", package.version, package.scope))
                            .when(!package.stored, |row| {
                                row.child(
                                    div()
                                        .text_color(t.block_warning)
                                        .child("Missing package files"),
                                )
                            }),
                    )
                    .child(actions.child(remove)),
            );
        }
        if !catalog.live.is_empty() {
            page = page.child(heading("Available in this chat", t));
        }
        for skill in &catalog.live {
            page = page.child(
                card(t)
                    .child(
                        row()
                            .child(heading(format!("/skill:{}", skill.name), t))
                            .child(skill.source.clone()),
                    )
                    .when(!skill.description.is_empty(), |row| {
                        row.child(skill.description.clone())
                    }),
            );
        }
        page.child(self.pagination(&catalog.pages, "skills", cx))
    }

    pub(super) fn results(&self, results: &Search, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let mut page = column().child(self.search_bar(cx)).child(heading(
            format!("{} results  ·  {}", results.pages.total, results.registry),
            t,
        ));
        for (i, hit) in results.hits.iter().enumerate() {
            let spec = format!("{}@{}", hit.id, hit.version);
            page = page.child(
                card(t)
                    .child(
                        row()
                            .child(heading(hit.id.clone(), t))
                            .child(hit.version.clone())
                            .child(div().flex_1())
                            .child(
                                button(("skill-review", i), "Review")
                                    .disabled(self.request.is_some())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.send("skillReview", json!({"id":spec}), cx);
                                    })),
                            ),
                    )
                    .child(hit.description.clone())
                    .child(
                        div()
                            .text_color(t.text_muted)
                            .child(format!("{} weekly downloads", hit.weekly)),
                    ),
            );
        }
        page.child(self.pagination(&results.pages, "skillSearch", cx))
    }

    pub(super) fn skill_review(&self, skill: &Review, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let mut install = row();
        for (scope, label) in [
            ("project", "Install in project"),
            ("user", "Install for user"),
        ] {
            if scope == "project" && !skill.project {
                continue;
            }
            let spec = format!("{}@{}", skill.id, skill.version);
            let review = skill.review.clone();
            let script_count = skill.scripts.len();
            install = install.child(button(scope, label).disabled(self.request.is_some()).on_click(cx.listener(move |this, _, _, cx| {
                this.review(format!("Trust {spec} and pin it in the {scope} manifest? This replaces any previous version or range. The package includes {script_count} scripts or executables. Its instructions may cause the agent to run code."), "Trust and install", "skillInstall", json!({"scope":scope,"id":spec,"review":review}), cx);
            })));
        }
        let mut page = column().child(self.search_bar(cx)).child(
            card(t)
                .child(heading(format!("{}  ·  {}", skill.id, skill.version), t))
                .child(format!(
                    "{}  ·  Published by {}  ·  {} files",
                    skill.registry, skill.publisher, skill.files
                ))
                .child(skill.description.clone())
                .when(!skill.warning.is_empty(), |card| {
                    card.child(
                        div()
                            .text_color(t.block_warning)
                            .child(skill.warning.clone()),
                    )
                }),
        );
        if !skill.scripts.is_empty() {
            page = page.child(
                card(t)
                    .child(heading("Scripts and executables", t))
                    .child(skill.scripts.join("\n")),
            );
        }
        page.child("Only install skills from publishers you trust. The agent can act on their instructions.").child(install)
    }
}
