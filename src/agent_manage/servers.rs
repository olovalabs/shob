use super::*;

#[derive(Deserialize, PartialEq)]
struct Server {
    name: String,
    revision: String,
    scope: String,
    status: String,
    transport: String,
    enabled: bool,
    failed: bool,
    tools: usize,
    resources: usize,
    prompts: usize,
}

#[derive(Deserialize, PartialEq)]
pub(super) struct Servers {
    pub(super) pages: Pages,
    project: bool,
    rows: Vec<Server>,
}

pub(super) struct Form {
    project_allowed: bool,
    scope: &'static str,
    transport: &'static str,
    name: Entity<InputState>,
    endpoint: Entity<InputState>,
    extra: Entity<InputState>,
}

impl Form {
    fn new(project_allowed: bool, window: &mut Window, cx: &mut Context<Manage>) -> Self {
        Self {
            project_allowed,
            scope: "user",
            transport: "http",
            name: field("Server name", 100, window, cx),
            endpoint: field("https://example.org/mcp", 2048, window, cx),
            extra: field(
                "Authorization environment variable (optional)",
                128,
                window,
                cx,
            ),
        }
    }

    fn select_transport(
        &mut self,
        transport: &'static str,
        window: &mut Window,
        cx: &mut Context<Manage>,
    ) {
        if (transport == "stdio") != (self.transport == "stdio") {
            (self.endpoint, self.extra) = if transport == "stdio" {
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
            };
        }
        self.transport = transport;
    }
}

impl Manage {
    pub(super) fn server_form(&self, form: &Form, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let busy = self.request.is_some();
        let mut choices = row();
        for (transport, label) in [("http", "HTTP"), ("sse", "SSE"), ("stdio", "Standard I/O")] {
            choices = choices.child(
                button(transport, label)
                    .selected(form.transport == transport)
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(form) = &mut this.server {
                            form.select_transport(transport, window, cx);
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
                    .disabled(busy || (scope == "project" && !form.project_allowed))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(form) = &mut this.server {
                            form.scope = scope;
                        }
                        cx.notify();
                    })),
            );
        }
        let help = if form.transport == "stdio" {
            "Use a trusted executable and separate JSON arguments. No shell expansion. Keep secrets out of arguments."
        } else {
            "Use HTTPS or local HTTP. Enter only the variable name holding the full Authorization header (including Bearer, if needed). Never paste a token."
        };
        let actions = row().child(button("server-cancel","Cancel").disabled(busy).on_click(cx.listener(|this, _, _, cx| {
            this.server = None;
            this.error = None;
            this.schedule_monitor(cx);
            cx.notify();
        }))).child(button("server-save","Review server").primary().disabled(busy).on_click(cx.listener(|this, _, _, cx| {
            let Some(form) = &this.server else { return; };
            let id = form.name.read(cx).value();
            let endpoint = form.endpoint.read(cx).value();
            let extra = form.extra.read(cx).value();
            if id.trim().is_empty() || endpoint.trim().is_empty() {
                this.error = Some("Enter a name and a server address or executable.".into());
                cx.notify();
                return;
            }
            let message = format!("Add {} ({}) to {} MCP configuration? Future chats can start this server automatically. Only proceed if you trust it and its tools.", id.trim(), form.transport, form.scope);
            let params = json!({"scope":form.scope, "transport":form.transport,"id":id.trim(),"endpoint":endpoint.trim(),"extra":extra.trim()});
            this.review(message,"Save server","mcpAdd",params,cx);
        })));
        card(t)
            .child(heading("New MCP server", t))
            .child(choices)
            .child(Input::new(&form.name).small().disabled(busy))
            .child(Input::new(&form.endpoint).small().disabled(busy))
            .child(Input::new(&form.extra).small().disabled(busy))
            .child(help)
            .child(scopes)
            .when(!form.project_allowed, |card| {
                card.child("Project configuration is disabled in agent settings.")
            })
            .child(actions)
    }

    pub(super) fn servers(&self, servers: &Servers, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let busy = self.request.is_some();
        let project = servers.project;
        let actions = row().child(heading(format!("{} servers", servers.pages.total), t))
            .child(div().flex_1()).child(button("mcp-reload", "Reload all").disabled(busy).on_click(cx.listener(|this, _, _, cx| {
                this.review("Disconnect current servers and reload enabled configurations? This can launch local commands and connect to remote servers.".into(), "Reload", "mcpReload", json!({}), cx);
            }))).child(button("mcp-add", "Add server").primary().disabled(busy).on_click(cx.listener(move |this, _, window, cx| {
                this.monitor = None;
                this.error = None;
                this.server = Some(Form::new(project, window, cx));
                cx.notify();
            })));
        let mut page = column().child(actions).child("Live status refreshes every 6 seconds. Disconnect affects this chat; disabling also changes future chats.");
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
                button((key, i), label).disabled(busy).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let params = json!({"id":id,"revision":revision});
                        if message.is_empty() {
                            this.send(key, params, cx);
                        } else {
                            this.review(
                                format!("{label} {id} ({scope})? {message}"),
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
                    "mcpConnect",
                    if connected { "Reconnect" } else { "Connect" },
                    "This can launch a command or contact a remote server and load its tools.",
                ));
            }
            if server.status != "disconnected" {
                controls = controls.child(action("mcpDisconnect", "Disconnect", ""));
            }
            if matches!(server.scope.as_str(), "project" | "user") {
                controls = controls.child(if server.enabled {
                    action("mcpDisable","Disable","This also disconnects the live server.")
                } else {
                    action("mcpEnable","Enable","Future chats may start this server automatically.")
                }).child(action("mcpRemove","Remove","Delete this configuration and disconnect the live server. This cannot be undone.").ghost());
            }
            page = page.child(
                card(t)
                    .child(title)
                    .when(connected, |card| {
                        card.child(format!(
                            "{} tools  ·  {} resources  ·  {} prompts",
                            server.tools, server.resources, server.prompts
                        ))
                    })
                    .child(controls),
            );
        }
        page.child(self.pagination(&servers.pages, "mcp", cx))
    }
}
