use super::*;

pub(super) struct Fields {
    objective: Entity<InputState>,
    budget: Entity<InputState>,
    new_budget: Entity<InputState>,
}

impl Fields {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Manage>) -> Self {
        Self {
            objective: field("What should the agent accomplish?", 4096, window, cx),
            budget: field("Token budget (optional)", 16, window, cx),
            new_budget: field("New token budget (blank removes it)", 16, window, cx),
        }
    }
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Panel {
    revision: SharedString,
    busy: bool,
    unavailable: Option<SharedString>,
    tracking: bool,
    goal: Option<Goal>,
    continuation: Option<Continuation>,
    continuation_limit: u32,
    pub(super) monitor: bool,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Goal {
    objective: SharedString,
    status: Status,
    tokens_used: u64,
    token_budget: Option<u64>,
    time_used_seconds: u64,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum Status {
    Active,
    Paused,
    BudgetLimited,
    Complete,
    Dropped,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::Paused => "Paused",
            Self::BudgetLimited => "Budget reached",
            Self::Complete => "Complete",
            Self::Dropped => "Dropped",
        }
    }

    fn finished(self) -> bool {
        matches!(self, Self::Complete | Self::Dropped)
    }
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Continuation {
    armed: bool,
    turns_left: u32,
}

impl Manage {
    pub(super) fn render_goals(&self, panel: &Panel, cx: &mut Context<Self>) -> Div {
        let t = *active_tokens(cx);
        let requesting = self.request.is_some();
        let busy = requesting || panel.busy;
        let revision = &panel.revision;
        let mut page = column().child(
            card(t)
                .child(heading("Session goal", t))
                .child("Give this chat an objective and track its token use. Creating or resuming a goal never sends a message.")
                .when_some(panel.unavailable.clone(), |card, reason| card.child(reason)),
        );

        if let Some(goal) = &panel.goal {
            let seconds = goal.time_used_seconds;
            let mut current = card(t)
                .child(row().child(heading(goal.status.label(), t)).child(format!(
                    "{}h {:02}m {:02}s tracked",
                    seconds / 3600,
                    seconds / 60 % 60,
                    seconds % 60,
                )))
                .child(div().w_full().child(goal.objective.clone()));
            if let Some(budget) = goal.token_budget.filter(|&budget| budget > 0) {
                let fraction = (goal.tokens_used as f64 / budget as f64).min(1.) as f32;
                current = current
                    .child(format!(
                        "{} / {budget} tokens · {} remaining",
                        goal.tokens_used,
                        budget.saturating_sub(goal.tokens_used),
                    ))
                    .child(
                        div().w_full().h(px(5.)).rounded_full().bg(t.border).child(
                            div()
                                .h_full()
                                .w(gpui::relative(fraction))
                                .rounded_full()
                                .bg(if fraction < 1. {
                                    t.chart_accent
                                } else {
                                    t.block_failure
                                }),
                        ),
                    );
            } else {
                current = current.child(format!("{} tokens · No budget", goal.tokens_used));
            }
            if !goal.status.finished() {
                let mut controls = row();
                if panel.tracking {
                    let revision = revision.clone();
                    controls = controls.child(button("goal-pause", "Pause goal").disabled(busy).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.review(
                                "Pause goal tracking and automatic continuation? The objective and usage are kept.".into(),
                                "Pause goal", "goalsPause", json!({"revision":revision}), cx,
                            );
                        }),
                    ));
                } else if goal.status == Status::Paused {
                    let revision = revision.clone();
                    controls = controls.child(button("goal-resume", "Resume goal")
                        .disabled(busy || panel.unavailable.is_some()).on_click(cx.listener(move |this, _, _, cx| {
                            this.review(
                                "Resume this goal? No message will be sent and automatic continuation stays off.".into(),
                                "Resume goal", "goalsResume", json!({"revision":revision}), cx,
                            );
                        })));
                }
                let drop_revision = revision.clone();
                controls = controls.child(
                    button("goal-drop", "Drop goal")
                        .danger()
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.review(
                                "Drop this goal and its progress? The chat history is kept.".into(),
                                "Drop goal",
                                "goalsDrop",
                                json!({"revision":drop_revision}),
                                cx,
                            );
                        })),
                );
                let budget_revision = revision.clone();
                current = current.child(controls).child(
                    row()
                        .child(div().flex_1().min_w(px(185.)).child(Input::new(&self.goals.new_budget).small().disabled(busy)))
                        .child(button("goal-budget", "Review budget change").disabled(busy).on_click(cx.listener(
                            move |this, _, _, cx| {
                                let value = this.goals.new_budget.read(cx).value();
                                let budget = value.trim();
                                let message = if budget.is_empty() {
                                    "Remove this goal’s token budget? Automatic continuation will be turned off.".into()
                                } else {
                                    format!("Set this goal’s budget to {budget} tokens? Automatic continuation will be turned off.")
                                };
                                this.review(message, "Change budget", "goalsBudget", json!({"revision":budget_revision,"budget":budget}), cx);
                            },
                        ))),
                );
            }
            page = page.child(current);
        }

        if panel
            .goal
            .as_ref()
            .is_none_or(|goal| goal.status.finished())
            && panel.unavailable.is_none()
        {
            let revision = revision.clone();
            page = page.child(
                card(t)
                    .child(heading("New goal", t))
                    .child(Input::new(&self.goals.objective).small().disabled(busy))
                    .child(Input::new(&self.goals.budget).small().disabled(busy))
                    .child(button("goal-create", "Review new goal").primary().disabled(busy).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let objective = this.goals.objective.read(cx).value();
                            let objective = objective.trim();
                            if objective.is_empty() {
                                this.error = Some("Enter an objective first.".into());
                                cx.notify();
                                return;
                            }
                            let budget = this.goals.budget.read(cx).value();
                            let budget = budget.trim();
                            let limit = if budget.is_empty() { "No token budget".into() } else { format!("Token budget: {budget}") };
                            this.review(
                                format!("Create this goal?\n\n{objective}\n\n{limit}. No message will be sent."),
                                "Create goal", "goalsCreate", json!({"revision":revision,"objective":objective,"budget":budget}), cx,
                            );
                        },
                    ))),
            );
        } else if let Some(goal) = &panel.goal
            && !goal.status.finished()
        {
            page = page.child(self.goal_continuation(panel, goal, t, cx));
        }
        page
    }

    fn goal_continuation(
        &self,
        panel: &Panel,
        goal: &Goal,
        t: ThemeTokens,
        cx: &Context<Self>,
    ) -> Div {
        let revision = panel.revision.clone();
        let requesting = self.request.is_some();
        let card = card(t).child(heading("Automatic continuation", t));
        if let Some(continuation) = &panel.continuation {
            return card
                .child(if continuation.armed {
                    "Allowed for the next message you send in the composer."
                } else {
                    "Allowed for this chain of work."
                })
                .child(format!("Up to {} more automatic turns", continuation.turns_left))
                .child(button("goal-stop", "Stop auto-continuation").disabled(requesting).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.review(
                            "Stop starting automatic turns? An in-progress turn keeps running unless you stop it in the composer.".into(),
                            "Stop auto-continuation", "goalsStop", json!({"revision":revision}), cx,
                        );
                    },
                )));
        }
        let limit = panel.continuation_limit;
        let remaining = goal
            .token_budget
            .unwrap_or(0)
            .saturating_sub(goal.tokens_used);
        card.child("Off. You can allow a bounded chain of automatic turns after your next chat message.")
            .when(remaining == 0, |card| card.child("Set a token budget with tokens remaining to enable this option."))
            .child(button("goal-continue", "Review auto-continuation").disabled(
                requesting || panel.busy || panel.unavailable.is_some() || goal.status != Status::Active || remaining == 0,
            ).on_click(cx.listener(move |this, _, _, cx| {
                this.review(
                    format!("After your next chat message, allow up to {limit} automatic turns for this goal, with {remaining} tokens currently remaining? This uses your model and existing tool permissions. Usage is checked between turns, so an in-flight turn can exceed the token budget."),
                    "Allow auto-continuation", "goalsContinue", json!({"revision":revision}), cx,
                );
            })))
    }
}
