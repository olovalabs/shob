use super::*;

pub(super) struct Fields {
    show_models: bool,
}

impl Fields {
    pub(super) fn new(_: &mut Window, _: &mut Context<Manage>) -> Self {
        Self { show_models: false }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Panel {
    model: Option<SharedString>,
    reasoning: SharedString,
    fast: Fast,
    limit: Option<SharedString>,
    tokens: Tokens,
    overhead: Option<SharedString>,
    premium: Option<SharedString>,
    cost: SharedString,
    subagents: Option<SharedString>,
    since_fork: Option<SharedString>,
    credits: Option<SharedString>,
    unknown_charges: usize,
    missing: usize,
    models: Vec<Model>,
    accounts: Vec<Account>,
    unavailable: Option<SharedString>,
    #[serde(flatten)]
    pages: Pages,
}

#[derive(Deserialize)]
struct Fast {
    enabled: bool,
    active: bool,
    supported: bool,
    tier: Option<SharedString>,
    multiplier: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tokens {
    total: SharedString,
    input: SharedString,
    output: SharedString,
    read: SharedString,
    write: SharedString,
    cache_share: Option<f32>,
}

#[derive(Deserialize)]
struct Model {
    model: SharedString,
    calls: usize,
    missing: usize,
    tokens: Tokens,
    cost: SharedString,
    reasoning: Option<SharedString>,
}

#[derive(Deserialize)]
struct Account {
    title: SharedString,
    active: bool,
    checked: Option<SharedString>,
    note: Option<SharedString>,
    resets: Option<SharedString>,
    limits: Vec<Limit>,
}

#[derive(Deserialize)]
struct Limit {
    title: SharedString,
    amount: SharedString,
    fraction: Option<f32>,
    warning: bool,
    exhausted: bool,
    reset: Option<SharedString>,
    note: Option<SharedString>,
}

fn meter(fraction: f32, fill: gpui::Hsla, t: ThemeTokens) -> Div {
    div().w_full().h(px(5.)).rounded_full().bg(t.border).child(
        div()
            .h_full()
            .w(gpui::relative(fraction.clamp(0., 1.)))
            .rounded_full()
            .bg(fill),
    )
}

fn metric(label: &'static str, value: SharedString, t: ThemeTokens) -> Div {
    div()
        .flex_1()
        .flex_basis(px(145.))
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(label)
        .child(heading(value, t))
}

impl Tokens {
    fn render(&self, cost: &SharedString, t: ThemeTokens) -> Div {
        column()
            .child(
                row()
                    .child(metric("Tokens", self.total.clone(), t))
                    .child(metric("Estimated cost", cost.clone(), t)),
            )
            .child(
                row()
                    .child(metric("Uncached input", self.input.clone(), t))
                    .child(metric("Output", self.output.clone(), t)),
            )
            .child(
                row()
                    .child(metric("Cache reads", self.read.clone(), t))
                    .child(metric("Cache writes", self.write.clone(), t)),
            )
            .when_some(self.cache_share, |body, share| {
                body.child(format!(
                    "{:.1}% of prompt tokens read from cache",
                    share * 100.
                ))
                .child(meter(share, t.chart_accent, t))
            })
    }
}

impl Panel {
    fn current_model(&self, t: ThemeTokens) -> Div {
        let body = card(t).child(heading("Current model", t)).children(
            self.limit
                .iter()
                .map(|limit| div().text_color(t.block_warning).child(limit.clone())),
        );
        let Some(model) = &self.model else {
            return body.child("No active model. Choose a model in the composer.");
        };
        let fast = &self.fast;
        let state = match (fast.active, fast.enabled) {
            (true, _) => "Active",
            (false, true) => "Selected but not active",
            (false, false) => "Off",
        };
        let mut mode = row()
            .child("Fast mode")
            .child(heading(state, t))
            .child(if fast.supported {
                "· Supported"
            } else {
                "· Not selectable on this model"
            });
        if let Some(tier) = &fast.tier {
            mode = mode.child(format!("· Tier: {tier}"));
        }
        if let Some(multiplier) = fast.multiplier {
            mode = mode.child(format!("· {multiplier}× base price"));
        }
        body.child(model.clone())
            .child(
                row()
                    .child("Reasoning")
                    .child(heading(self.reasoning.clone(), t)),
            )
            .child(mode)
            .child("Change these settings in the composer. Fast service may cost more.")
    }

    fn totals(&self, t: ThemeTokens) -> Div {
        let mut body = card(t)
            .child(heading("Session usage", t))
            .child(self.tokens.render(&self.cost, t));
        for (label, value) in [
            ("Provider orchestration tokens", &self.overhead),
            ("Premium requests", &self.premium),
            ("AI credits reported", &self.credits),
            ("Subagent cost included", &self.subagents),
            ("Cost since fork", &self.since_fork),
        ] {
            if let Some(value) = value {
                body = body.child(row().child(label).child(heading(value.clone(), t)));
            }
        }
        if self.missing > 0 {
            body = body.child(div().text_color(t.block_warning).child(format!(
                "{} calls lack token counts. Tokens and cost may be understated.",
                self.missing
            )));
        }
        if self.unknown_charges > 0 {
            body = body.child(div().text_color(t.block_warning).child(format!(
                "{} calls lack a billing report. Credits are a lower bound.",
                self.unknown_charges
            )));
        }
        body
    }
}

impl Model {
    fn render(&self, t: ThemeTokens) -> Div {
        card(t)
            .child(heading(self.model.clone(), t))
            .child(format!("{} calls", self.calls))
            .child(self.tokens.render(&self.cost, t))
            .when_some(self.reasoning.as_ref(), |body, tokens| {
                body.child(format!("Reported reasoning tokens in output: {tokens}"))
            })
            .when(self.missing > 0, |body| {
                body.child(
                    div()
                        .text_color(t.block_warning)
                        .child(format!("{} calls without token counts", self.missing)),
                )
            })
    }
}

impl Limit {
    fn render(&self, t: ThemeTokens) -> Div {
        let color = if self.exhausted {
            t.block_failure
        } else if self.warning {
            t.block_warning
        } else {
            t.chart_accent
        };
        column()
            .gap(px(4.))
            .mt(px(4.))
            .child(
                row()
                    .child(heading(self.title.clone(), t))
                    .when(self.warning && !self.exhausted, |row| {
                        row.child(div().text_color(color).child("Warning"))
                    }),
            )
            .child(
                div()
                    .when(self.exhausted || self.warning, |label| {
                        label.text_color(color)
                    })
                    .child(self.amount.clone()),
            )
            .when_some(self.fraction, |body, fraction| {
                body.child(meter(fraction, color, t))
            })
            .children(self.reset.clone())
            .children(self.note.clone())
    }
}

impl Account {
    fn render(&self, t: ThemeTokens) -> Div {
        card(t)
            .child(
                row()
                    .child(heading(self.title.clone(), t))
                    .when(self.active, |row| {
                        row.child(div().text_color(t.block_success).child("In use"))
                    }),
            )
            .when_some(self.checked.as_ref(), |body, time| {
                body.child(format!("Reported {time}"))
            })
            .children(self.note.clone())
            .children(self.resets.clone())
            .when(self.limits.is_empty(), |body| {
                body.child("This account reported no limits.")
            })
            .children(self.limits.iter().map(|limit| limit.render(t)))
    }
}

impl Manage {
    pub(super) fn render_usage(&self, data: &Panel, cx: &mut Context<Self>) -> Div {
        let t = *active_tokens(cx);
        let expanded = self.usage.show_models;
        column()
            .child(data.current_model(t))
            .child(data.totals(t))
            .when(!data.models.is_empty(), |page| {
                page.child(
                    row().child(
                        button(
                            "usage-models",
                            if expanded {
                                "Hide model costs"
                            } else {
                                "Show model costs"
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.usage.show_models = !this.usage.show_models;
                            cx.notify();
                        })),
                    ),
                )
                .when(expanded, |page| {
                    page.child("This session’s model calls, including background work. Subagent rollups are excluded.")
                        .children(data.models.iter().map(|model| model.render(t)))
                })
            })
            .child(
                row()
                    .child(heading("Provider quotas", t))
                    .child(div().flex_1())
                    .child(
                        button("usage-refresh", "Refresh quotas")
                            .disabled(self.request.is_some())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.send("usageRefresh", json!({}), cx);
                            })),
                    ),
            )
            .when(data.pages.more || data.pages.page > 1, |page| {
                page.child(self.pagination(&data.pages, "usagePage", cx))
            })
            .when_some(data.unavailable.clone(), |page, message| {
                page.child(card(t).child(message))
            })
            .children(data.accounts.iter().map(|account| account.render(t)))
    }
}
