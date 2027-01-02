use super::*;

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Server {
    name: String,
    revision: String,
    scope: String,
    status: String,
    transport: String,
    target: String,
    auth: String,
    signed_in: bool,
    instructions: bool,
    request_ids: String,
    timeout: u64,
    enabled: bool,
    failed: bool,
    tools: usize,
    resources: usize,
    prompts: usize,
}

#[derive(Deserialize, PartialEq)]
struct Login {
    id: String,
    name: String,
    message: String,
    finished: bool,
    failed: bool,
    reopen: bool,
    cancel: bool,
}

#[derive(Deserialize, PartialEq)]
struct Item {
    name: String,
    description: String,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Section {
    Tools,
    Prompts,
    Resources,
}

impl Section {
    fn key(self) -> &'static str {
        match self {
            Self::Tools => "tools",
            Self::Prompts => "prompts",
            Self::Resources => "resources",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Tools => "Tools",
            Self::Prompts => "Prompts",
            Self::Resources => "Resources",
        }
    }
}

#[derive(Deserialize, PartialEq)]
struct Catalog {
    name: String,
    revision: String,
    section: Section,
    #[serde(flatten)]
    pages: Pages,
    items: Vec<Item>,
}

fn page_params(page: usize) -> Value {
    json!({"page": page.to_string()})
}

fn catalog_params(
    page: usize,
    id: &str,
    revision: &str,
    section: Section,
    catalog_page: usize,
) -> Value {
    json!({
        "page": page.to_string(),
        "id": id,
        "revision": revision,
        "section": section.key(),
        "catalogPage": catalog_page.to_string(),
    })
}

impl Catalog {
    fn params(&self, page: usize, catalog_page: usize) -> Value {
        catalog_params(page, &self.name, &self.revision, self.section, catalog_page)
    }
}

#[derive(Deserialize, PartialEq)]
pub(super) struct Servers {
    #[serde(flatten)]
    pub(super) pages: Pages,
    project: bool,
    #[serde(default = "managed_oauth_default")]
    managed_oauth: bool,
    rows: Vec<Server>,
    login: Option<Login>,
    catalog: Option<Catalog>,
    browser_url: Option<String>,
}

fn managed_oauth_default() -> bool {
    true
}

impl Servers {
    pub(super) fn take_browser_url(&mut self) -> Option<String> {
        let raw = self.browser_url.take()?;
        let url = url::Url::parse(&raw).ok()?;
        (raw.len() <= 8192
            && url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none())
        .then_some(raw)
    }

    pub(super) fn monitor_params(&self) -> Value {
        self.page_params(self.pages.page)
    }

    fn page_params(&self, page: usize) -> Value {
        match &self.catalog {
            Some(catalog) => catalog.params(page, catalog.pages.page),
            None => page_params(page),
        }
    }
}

struct Edit {
    name: String,
    revision: String,
    transport: &'static str,
}

pub(super) struct Form {
    project_allowed: bool,
    scope: &'static str,
    transport: &'static str,
    editing: Option<Edit>,
    page: usize,
    name: Entity<InputState>,
    endpoint: Entity<InputState>,
    extra: Entity<InputState>,
    client_id: Entity<InputState>,
    scopes: Entity<InputState>,
    timeout: Entity<InputState>,
    current_timeout: u64,
    instructions: bool,
    string_ids: bool,
    clear_auth: bool,
}

impl Form {
    fn new(
        project_allowed: bool,
        page: usize,
        server: Option<&Server>,
        window: &mut Window,
        cx: &mut Context<Manage>,
    ) -> Self {
        let transport = match server.map(|server| server.transport.as_str()) {
            Some("stdio") => "stdio",
            Some("sse") => "sse",
            _ => "http",
        };
        let (endpoint, extra) = Self::connection_fields(transport, window, cx);
        Self {
            project_allowed,
            scope: if server.is_some_and(|server| server.scope == "project") {
                "project"
            } else {
                "user"
            },
            transport,
            page,
            editing: server.map(|server| Edit {
                name: server.name.clone(),
                revision: server.revision.clone(),
                transport,
            }),
            name: field("Server name", 100, window, cx),
            endpoint,
            extra,
            client_id: field("Public OAuth client ID (optional)", 256, window, cx),
            scopes: field(
                "OAuth scopes, separated by spaces (optional)",
                512,
                window,
                cx,
            ),
            timeout: field(
                "Request timeout in milliseconds (0 disables)",
                7,
                window,
                cx,
            ),
            current_timeout: server.map_or(30_000, |server| server.timeout),
            instructions: server.is_none_or(|server| server.instructions),
            string_ids: server.is_some_and(|server| server.request_ids == "string"),
            clear_auth: false,
        }
    }

    fn connection_fields(
        transport: &str,
        window: &mut Window,
        cx: &mut Context<Manage>,
    ) -> (Entity<InputState>, Entity<InputState>) {
        if transport == "stdio" {
            (
                field("Executable name or path", 2048, window, cx),
                field("JSON arguments, e.g. [\"server.js\"]", 4096, window, cx),
            )
        } else {
            (
                field("https://example.org/mcp", 2048, window, cx),
                field(
                    "Authorization environment variable (optional)",
                    128,
                    window,
                    cx,
                ),
            )
        }
    }
}

impl Manage {
    fn review_server(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &self.server else { return };
        let name = form.name.read(cx).value();
        let endpoint = form.endpoint.read(cx).value();
        let endpoint = endpoint.trim();
        let extra = form.extra.read(cx).value();
        let (id, action) = match &form.editing {
            Some(edit) => (edit.name.as_str(), "mcpEdit"),
            None => (name.trim(), "mcpAdd"),
        };
        let needs_endpoint = form
            .editing
            .as_ref()
            .is_none_or(|edit| edit.transport != form.transport);
        if id.is_empty() || (needs_endpoint && endpoint.is_empty()) {
            self.error = Some("Enter a name and a server address or executable.".into());
            cx.notify();
            return;
        }

        let mut params = json!({
            "scope": form.scope,
            "transport": form.transport,
            "id": id,
            "endpoint": endpoint,
            "extra": extra.trim(),
            "page": form.page.to_string(),
            "timeout": form.timeout.read(cx).value().trim(),
            "instructions": form.instructions.to_string(),
            "requestIds": if form.string_ids { "string" } else { "number" },
        });
        if let Some(edit) = &form.editing {
            params["revision"] = json!(edit.revision);
        }
        let changes_auth = if form.transport != "stdio" {
            let client_id = form.client_id.read(cx).value();
            let scopes = form.scopes.read(cx).value();
            params["clientId"] = json!(client_id.trim());
            params["scopes"] = json!(scopes.trim());
            params["clearAuth"] = json!(form.clear_auth.to_string());
            form.clear_auth
                || !extra.trim().is_empty()
                || !client_id.trim().is_empty()
                || !scopes.trim().is_empty()
        } else {
            false
        };
        let change = match (&form.editing, endpoint.is_empty()) {
            (Some(_), false) => {
                "This disconnects the live server and replaces the destination. Previous arguments, environment, headers and OAuth settings are not carried over. Reload to apply the new configuration to this chat."
            }
            (Some(_), true) => {
                "This disconnects the live server. Reload to apply the edits to this chat."
            }
            (None, _) => "Only proceed if you trust this server and its tools.",
        };
        let mut message = format!(
            "Save {id} ({}) to {} MCP configuration? {change} Future chats may start this server automatically.",
            form.transport, form.scope
        );
        if form.transport != "stdio"
            && !endpoint.is_empty()
            && let Ok(url) = url::Url::parse(endpoint)
            && url.host().is_some()
        {
            message.push_str("\nRemote origin: ");
            message.push_str(&url.origin().ascii_serialization());
        }
        if changes_auth {
            message.push_str(
                "\nThis changes authorization settings. Saved profile logins are not removed.",
            );
        }
        self.review(message, "Save server", action, params, cx);
    }

    pub(super) fn server_form(&self, form: &Form, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let busy = self.request.is_some();
        let editing = form.editing.is_some();
        let mut choices = row();
        for (transport, label) in [("http", "HTTP"), ("sse", "SSE"), ("stdio", "Standard I/O")] {
            choices = choices.child(
                button(transport, label)
                    .selected(form.transport == transport)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(form) = &mut this.server {
                            if (transport == "stdio") != (form.transport == "stdio") {
                                (form.endpoint, form.extra) =
                                    Form::connection_fields(transport, window, cx);
                            }
                            form.transport = transport;
                        }
                        cx.notify();
                    })),
            );
        }
        let mut scopes = row().child("Save to");
        for (scope, label) in [("user", "User"), ("project", "Project")] {
            scopes = scopes.child(
                button(scope, label)
                    .selected(form.scope == scope)
                    .disabled(busy || editing || (scope == "project" && !form.project_allowed))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = &mut this.server {
                            form.scope = scope;
                        }
                        cx.notify();
                    })),
            );
        }
        let toggle =
            |id: &'static str, label: &'static str, selected: bool, flip: fn(&mut Form)| {
                button(id, label)
                    .selected(selected)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = &mut this.server {
                            flip(form);
                            cx.notify();
                        }
                    }))
            };
        let mut body = match &form.editing {
            Some(edit) => card(t)
                .child(heading(format!("Edit {}", edit.name), t))
                .child("Private settings are hidden. With the same transport, leave the endpoint and optional fields blank to keep them. Entering a replacement endpoint resets arguments, environment, headers and OAuth settings."),
            None => card(t)
                .child(heading("New MCP server", t))
                .child(Input::new(&form.name).small().disabled(busy)),
        };
        body = body
            .child(choices)
            .child(Input::new(&form.endpoint).small().disabled(busy))
            .child(Input::new(&form.extra).small().disabled(busy));
        if form.transport == "stdio" {
            body = body.child("Use a trusted executable and separate JSON arguments. No shell expansion. Keep secrets out of arguments. Use [] to clear arguments.");
        } else {
            body = body
                .child("HTTPS or local HTTP only. Enter the name of an existing environment variable to replace configured authorization with its full header value. Leave it blank to keep existing authorization when editing in place. Never paste a token or client secret.")
                .child(Input::new(&form.client_id).small().disabled(busy))
                .child(Input::new(&form.scopes).small().disabled(busy))
                .when(editing, |body| body.child(row().child(toggle(
                    "mcp-clear-auth", "Reset auth settings", form.clear_auth, |form| form.clear_auth = !form.clear_auth,
                ))).child("Reset removes configured authorization and OAuth options, not saved logins. Use Sign out to remove a login."));
        }
        body.child(format!("Request timeout: {} ms", form.current_timeout))
            .child(Input::new(&form.timeout).small().disabled(busy))
            .child(
                row()
                    .child(toggle(
                        "mcp-instructions",
                        "Include server instructions",
                        form.instructions,
                        |form| form.instructions = !form.instructions,
                    ))
                    .child(toggle(
                        "mcp-string-ids",
                        "String request IDs",
                        form.string_ids,
                        |form| form.string_ids = !form.string_ids,
                    )),
            )
            .child(scopes)
            .when(!form.project_allowed, |card| {
                card.child("Project configuration is disabled in agent settings.")
            })
            .child(
                row()
                    .child(
                        button("server-cancel", "Cancel")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.server = None;
                                this.error = None;
                                this.schedule_monitor(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        button("server-save", "Review server")
                            .primary()
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.review_server(cx);
                            })),
                    ),
            )
    }

    fn mcp_catalog(
        &self,
        catalog: &Catalog,
        page: usize,
        busy: bool,
        t: ThemeTokens,
        cx: &Context<Self>,
    ) -> Div {
        let control = |label: &'static str, params: Value| {
            button(label, label)
                .disabled(self.request.is_some())
                .on_click(cx.listener(move |this, _, _, cx| this.send("mcp", params.clone(), cx)))
        };
        let refresh = catalog.params(page, 1);
        let name = catalog.name.clone();
        let section = catalog.section;
        let mut body = card(t).child(
            row()
                .child(heading(
                    format!(
                        "{} · {} {}",
                        catalog.name,
                        catalog.pages.total,
                        section.key()
                    ),
                    t,
                ))
                .child(div().flex_1())
                .child(
                    button("mcp-discover", "Refresh catalog")
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let effect = match section {
                                Section::Tools => {
                                    "This can change the tools available to the agent in this chat."
                                }
                                _ => "This requests updated listings from the connected server.",
                            };
                            this.review(
                                format!("Refresh {} from {name}? {effect}", section.key()),
                                "Refresh catalog",
                                "mcpDiscover",
                                refresh.clone(),
                                cx,
                            );
                        })),
                )
                .child(control("Close catalog", page_params(page))),
        );
        let index = catalog.pages.page;
        let pager = row()
            .when(index > 1, |row| {
                row.child(control("Previous results", catalog.params(page, index - 1)))
            })
            .when(index > 1 || catalog.pages.more, |row| {
                row.child(format!("Page {index}"))
            })
            .when(catalog.pages.more, |row| {
                row.child(control("Next results", catalog.params(page, index + 1)))
            });
        if catalog.items.is_empty() {
            body = body.child("No entries on this page.");
        }
        for item in &catalog.items {
            body = body.child(
                column()
                    .gap(px(2.))
                    .child(heading(item.name.clone(), t))
                    .when(!item.description.is_empty(), |row| {
                        row.child(item.description.clone())
                    }),
            );
        }
        body.child(pager)
    }

    pub(super) fn servers(&self, servers: &Servers, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let busy =
            self.request.is_some() || servers.login.as_ref().is_some_and(|login| !login.finished);
        let project = servers.project;
        let index = servers.pages.page;
        let actions = row()
            .child(heading(format!("{} servers", servers.pages.total), t))
            .child(div().flex_1())
            .child(
                button("mcp-reload", "Reload all")
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.review(
                            "Disconnect current servers and reload enabled configurations? This can launch local commands and connect to remote servers.".into(),
                            "Reload",
                            "mcpReload",
                            page_params(index),
                            cx,
                        );
                    })),
            )
            .child(
                button("mcp-add", "Add server")
                    .primary()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.monitor = None;
                        this.error = None;
                        this.server = Some(Form::new(project, index, None, window, cx));
                        cx.notify();
                    })),
            );
        let mut page = column().child(actions);
        if let Some(login) = &servers.login {
            let control = |action: &'static str, label: &'static str| {
                let mut params = servers.monitor_params();
                params["login"] = json!(login.id);
                button(action, label)
                    .disabled(self.request.is_some())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send(action, params.clone(), cx);
                    }))
            };
            page = page.child(
                card(t)
                    .child(heading(format!("OAuth · {}", login.name), t))
                    .child(
                        div()
                            .when(login.failed, |body| body.text_color(t.block_failure))
                            .child(login.message.clone()),
                    )
                    .when(login.reopen || login.cancel, |body| {
                        body.child(
                            row()
                                .when(login.reopen, |row| {
                                    row.child(control("mcpReopen", "Open browser again"))
                                })
                                .when(login.cancel, |row| {
                                    row.child(control("mcpCancel", "Cancel sign-in"))
                                }),
                        )
                    }),
            );
        }
        if let Some(catalog) = &servers.catalog {
            page = page.child(self.mcp_catalog(catalog, index, busy, t, cx));
        }
        page = page.child("Live status refreshes every 6 seconds. Disconnect affects this chat; disabling also changes future chats.");
        for (i, server) in servers.rows.iter().enumerate() {
            let connected = server.status == "connected";
            let status = if !server.enabled {
                "disabled"
            } else if server.failed {
                "connection failed"
            } else {
                &server.status
            };
            let color = if !server.enabled {
                t.text_muted
            } else if server.failed {
                t.block_failure
            } else if connected {
                t.block_success
            } else {
                t.block_warning
            };
            let title = row()
                .child(heading(server.name.clone(), t))
                .child(format!("{}  ·  {}", server.transport, server.scope))
                .child(div().flex_1())
                .child(
                    div()
                        .rounded(px(5.))
                        .bg(color.opacity(0.12))
                        .px(px(7.))
                        .py(px(3.))
                        .text_color(color)
                        .child(status.to_owned()),
                );
            let action = |key: &'static str, label: &'static str, message: &'static str| {
                let id = server.name.clone();
                let revision = server.revision.clone();
                let scope = server.scope.clone();
                let target = server.target.clone();
                button((key, i), label).disabled(busy).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let params = json!({"id":id,"revision":revision,"page":index.to_string()});
                        if message.is_empty() {
                            this.send(key, params, cx);
                        } else {
                            this.review(
                                format!("{label} {id} ({scope})? {target}\n{message}"),
                                label,
                                key,
                                params,
                                cx,
                            );
                        }
                    },
                ))
            };
            let mut controls = row();
            if server.enabled && server.status != "connecting" {
                controls = controls.child(action(
                    "mcpConnect", if connected { "Reconnect" } else { "Connect" },
                    "This can launch a command or contact a remote server and load its tools. An already loaded server can use its live configuration; reload first if you edited its settings.",
                )).child(action("mcpTest", "Test", "Open a temporary connection using this configuration and its credentials."));
                if servers.managed_oauth && matches!(server.transport.as_str(), "http" | "sse") {
                    controls = controls.child(action(
                        "mcpAuth", if server.signed_in { "Reauthorize" } else { "Sign in" },
                        "Open the server’s OAuth page in your browser. Check the site and permissions before granting access. This saves a profile login for the URL and may remove configured authorization before reconnecting.",
                    ));
                }
            }
            if server.signed_in {
                controls = controls.child(action("mcpLogout", "Sign out", "Remove this profile’s saved login for this URL and disconnect this server. Other chats may need to sign in again. To revoke access, use the provider’s account settings."));
            }
            if server.status != "disconnected" {
                controls = controls.child(action("mcpDisconnect", "Disconnect", ""));
            }
            if server.scope != "mounted" {
                controls = controls.child(if server.enabled {
                    action(
                        "mcpDisable",
                        "Disable",
                        "This also disconnects the live server.",
                    )
                } else {
                    action(
                        "mcpEnable",
                        "Enable",
                        "Connect it to make its tools available in this chat.",
                    )
                });
            }
            if matches!(server.scope.as_str(), "project" | "user") {
                let revision = server.revision.clone();
                controls = controls
                    .child(
                        button(("mcp-edit", i), "Edit")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let Some(Data::Mcp(data)) =
                                    this.reply.as_ref().map(|reply| &reply.data)
                                else {
                                    return;
                                };
                                let Some(server) = data
                                    .rows
                                    .iter()
                                    .find(|server| server.revision == revision)
                                else {
                                    this.error = Some("Server changed. Review its current settings and try again.".into());
                                    cx.notify();
                                    return;
                                };
                                this.monitor = None;
                                this.error = None;
                                this.server = Some(Form::new(
                                    data.project,
                                    data.pages.page,
                                    Some(server),
                                    window,
                                    cx,
                                ));
                                cx.notify();
                            })),
                    )
                    .child(
                        action(
                            "mcpRemove",
                            "Remove",
                            "Delete this configuration and disconnect the live server. This cannot be undone. Sign out first to also remove the saved login.",
                        )
                        .ghost(),
                    );
            }
            let mut body = card(t)
                .child(title)
                .when(!server.target.is_empty(), |body| {
                    body.child(server.target.clone())
                })
                .when(!server.auth.is_empty(), |body| {
                    body.child(server.auth.clone())
                });
            if connected {
                let mut catalogs = row();
                for (section, count) in [
                    (Section::Tools, server.tools),
                    (Section::Prompts, server.prompts),
                    (Section::Resources, server.resources),
                ] {
                    let selected = servers.catalog.as_ref().is_some_and(|catalog| {
                        catalog.revision == server.revision && catalog.section == section
                    });
                    let id = server.name.clone();
                    let revision = server.revision.clone();
                    catalogs = catalogs.child(
                        Button::new((section.key(), i))
                            .small()
                            .label(format!("{} · {count}", section.label()))
                            .selected(selected)
                            .disabled(self.request.is_some())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.send(
                                    "mcp",
                                    catalog_params(index, &id, &revision, section, 1),
                                    cx,
                                );
                            })),
                    );
                }
                body = body.child(catalogs);
            }
            page = page.child(body.child(controls));
        }
        let page_button = |label, page| {
            let params = servers.page_params(page);
            button(label, label)
                .disabled(self.request.is_some())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.send("mcp", params.clone(), cx);
                }))
        };
        page.child(
            row()
                .when(index > 1, |row| {
                    row.child(page_button("Previous", index - 1))
                })
                .when(index > 1 || servers.pages.more, |row| {
                    row.child(format!("Page {index}"))
                })
                .when(servers.pages.more, |row| {
                    row.child(page_button("Next", index + 1))
                }),
        )
    }
}
