use super::*;

#[derive(Deserialize)]
struct Access {
    backend: String,
    ax: bool,
    focus: bool,
}

#[derive(Deserialize)]
struct Target {
    key: String,
    label: String,
    focusable: bool,
}

#[derive(Deserialize)]
struct Inspection {
    label: String,
    body: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Panel {
    access: Option<Access>,
    status: String,
    windows: Vec<Target>,
    inspection: Option<Inspection>,
    list_blocked: Option<String>,
    focus_blocked: Option<String>,
    computer_configured: bool,
    computer_active: bool,
    computer_blocked: Option<String>,
    computer_revision: Option<String>,
}

pub(super) struct Fields {
    filter: Entity<InputState>,
    _enter: gpui::Subscription,
}

impl Fields {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Manage>) -> Self {
        let filter = field("Filter by app name", 64, window, cx);
        let enter = cx.subscribe(&filter, |this: &mut Manage, _, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.list_desktop_windows(cx);
            }
        });
        Self {
            filter,
            _enter: enter,
        }
    }
}

fn os_guidance(access: Option<&Access>) -> &'static str {
    match access.map(|access| access.backend.as_str()) {
        Some("wayland" | "x11") if access.is_some_and(|access| !access.focus) => {
            "On Wayland, switch windows yourself. Accessibility depends on the compositor and app."
        }
        Some("x11") => "On X11, button inspection requires AT-SPI and app accessibility support.",
        Some("quartz") => {
            "On macOS, allow Shob in System Settings → Privacy & Security → Accessibility to inspect buttons or focus windows."
        }
        Some("win32") => {
            "On Windows, only windows accessible to this desktop session are available. Secure desktops are not supported."
        }
        _ if cfg!(target_os = "macos") => {
            "Check System Settings → Privacy & Security → Accessibility, then refresh."
        }
        _ if cfg!(target_os = "linux") => {
            "Check that Shob is running in a graphical session and that accessibility is enabled, then refresh."
        }
        _ => {
            "Check that Shob is running in an unlocked, interactive desktop session, then refresh."
        }
    }
}

impl Manage {
    fn list_desktop_windows(&mut self, cx: &mut Context<Self>) {
        if self.tab != Tab::Desktop || self.request.is_some() || self.confirm.is_some() {
            return;
        }
        if !matches!(&self.reply, Some(Reply { data: Data::Desktop(panel), .. }) if panel.list_blocked.is_none())
        {
            return;
        }
        let filter = self.desktop.filter.read(cx).value();
        self.send("desktopWindows", json!({"filter": filter.trim()}), cx);
    }

    pub(super) fn render_desktop(&self, panel: &Panel, cx: &mut Context<Self>) -> Div {
        let t = *active_tokens(cx);
        let busy = self.request.is_some();
        let current = !busy && self.error.is_none();
        let observation_blocked = panel.list_blocked.is_some();
        let mut window_card = card(t)
            .child(heading("Desktop windows", t))
            .child("List windows or inspect named buttons locally. This panel does not capture screenshots, read fields, or send input.")
            .child(os_guidance(panel.access.as_ref()))
            .child(
                row()
                    .child(
                        div().flex_1().min_w(px(130.)).child(
                            Input::new(&self.desktop.filter)
                                .small()
                                .cleanable(true)
                                .disabled(busy || observation_blocked),
                        ),
                    )
                    .child(
                        button("desktop-windows", "List windows")
                            .disabled(busy || observation_blocked)
                            .on_click(cx.listener(|this, _, _, cx| this.list_desktop_windows(cx))),
                    ),
            )
            .when(!panel.status.is_empty() && current, |card| card.child(panel.status.clone()))
            .when_some(panel.focus_blocked.as_ref().filter(|reason| *reason != &panel.status), |card, reason| {
                card.child(reason.clone())
            });

        if current {
            let can_inspect = panel.access.as_ref().is_some_and(|access| access.ax);
            let can_focus = panel.focus_blocked.is_none()
                && panel.access.as_ref().is_some_and(|access| access.focus);
            for (index, target) in panel.windows.iter().enumerate() {
                let inspect_key = target.key.clone();
                let focus_key = target.key.clone();
                let label = target.label.clone();
                window_card = window_card.child(
                    column().gap(px(4.)).child(target.label.clone()).child(
                        row()
                            .child(
                                button(("desktop-inspect", index), "Inspect buttons")
                                    .disabled(!can_inspect)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.send(
                                            "desktopInspect",
                                            json!({"key": inspect_key}),
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                button(("desktop-focus", index), "Focus…")
                                    .disabled(!can_focus || !target.focusable)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.review(
                                            format!("Bring this window forward once?\n\n{label}"),
                                            "Focus window",
                                            "desktopFocus",
                                            json!({"key": focus_key}),
                                            cx,
                                        );
                                    })),
                            )
                            .when(!target.focusable, |row| {
                                row.child("Window label is missing or ambiguous.")
                            }),
                    ),
                );
            }
        }

        let mut computer = card(t)
            .child(heading("Agent computer use", t))
            .child(if panel.computer_active {
                "Enabled in this chat. Tool and OS approvals still apply."
            } else if panel.computer_configured {
                "Configured on, but the computer prelude is unavailable in this chat."
            } else {
                "Off in this chat. Manual window inspection does not enable it."
            })
            .when_some(panel.computer_blocked.as_ref(), |card, reason| {
                card.child(reason.clone())
            });
        if let Some(revision) = panel.computer_revision.clone() {
            let enable = !panel.computer_configured;
            let (label, message, value) = if enable {
                (
                    "Enable computer use",
                    "Enable the computer prelude for this chat only? The agent can request screenshots, accessibility data, and input, subject to tool and OS approvals. Desktop data may be sent to the model provider if you approve a request.",
                    "on",
                )
            } else {
                (
                    "Disable computer use",
                    "Disable the computer prelude for this chat and revoke its desktop control?",
                    "off",
                )
            };
            computer = computer.child(
                button("desktop-computer", label)
                    .disabled(!current)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.review(
                            message.to_owned(),
                            label,
                            "desktopComputer",
                            json!({"revision": revision, "value": value}),
                            cx,
                        );
                    })),
            );
        }

        column()
            .child(window_card)
            .when_some(
                panel.inspection.as_ref().filter(|_| current),
                |page, inspection| {
                    page.child(
                        card(t)
                            .child(heading(inspection.label.clone(), t))
                            .child(inspection.body.clone()),
                    )
                },
            )
            .child(computer)
    }
}
