use crate::{AppState, MONO_FONT, ThemeTokens, agent_appearance::work_duration, chat_copy_button};
use gpui::{
    AnyView, App, AppContext as _, AsyncApp, Context, Div, Hsla, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, WeakEntity, Window, div,
    prelude::FluentBuilder as _, px, relative,
};
use gpui_component::{
    Disableable as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Deserialize, PartialEq)]
struct Snapshot {
    running: usize,
    offset: usize,
    total: usize,
    rows: Vec<Job>,
    detail: Option<Detail>,
}

#[derive(Deserialize, PartialEq)]
struct Job {
    key: SharedString,
    id: SharedString,
    label: SharedString,
    owner: Option<SharedString>,
    #[serde(rename = "type")]
    kind: SharedString,
    status: SharedString,
    elapsed: u64,
}

impl Job {
    fn can_stop(&self) -> bool {
        matches!(self.status.as_str(), "running" | "queued")
    }

    fn color(&self, tokens: ThemeTokens) -> Hsla {
        match self.status.as_str() {
            "running" => tokens.link,
            "completed" => tokens.block_success,
            "failed" => tokens.block_failure,
            "stopping" | "queued" => tokens.block_warning,
            _ => tokens.text_muted,
        }
    }
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Detail {
    key: SharedString,
    command: Option<SharedString>,
    cwd: Option<SharedString>,
    pids: Vec<u32>,
    exit_code: Option<i32>,
    source: SharedString,
    log: SharedString,
    truncated: bool,
    warning: Option<SharedString>,
}

struct Jobs {
    owner: WeakEntity<AppState>,
    pane_id: usize,
    snapshot: Option<Snapshot>,
    error: Option<SharedString>,
    loading: bool,
    confirming: bool,
    output: ScrollHandle,
    list: ScrollHandle,
    poll: Option<Task<()>>,
}

pub(crate) fn panel(
    owner: WeakEntity<AppState>,
    pane_id: usize,
    _: &mut Window,
    cx: &mut App,
) -> AnyView {
    cx.new(|cx| {
        let mut jobs = Jobs {
            owner,
            pane_id,
            snapshot: None,
            error: None,
            loading: true,
            confirming: false,
            output: ScrollHandle::new(),
            list: ScrollHandle::new(),
            poll: None,
        };
        jobs.load(None, 0, false, cx);
        jobs
    })
    .into()
}

async fn query(
    owner: &WeakEntity<AppState>,
    pane_id: usize,
    command: Value,
    cx: &mut AsyncApp,
) -> Result<Value, String> {
    let rx = owner
        .read_with(cx, |app, _| app.agent_query(pane_id, command))
        .map_err(|_| "The workspace has closed".to_string())??;
    smol::future::race(
        async {
            rx.recv()
                .await
                .map_err(|_| "The agent disconnected".to_string())?
        },
        async {
            smol::Timer::after(Duration::from_secs(10)).await;
            Err("The agent did not respond. Refresh to check the current job state.".to_string())
        },
    )
    .await
}

impl Jobs {
    fn selected(&self) -> Option<&Detail> {
        self.snapshot.as_ref()?.detail.as_ref()
    }

    fn refresh(&mut self, stop: bool, cx: &mut Context<Self>) {
        let key = self.selected().map(|detail| detail.key.clone());
        let offset = self.snapshot.as_ref().map_or(0, |snapshot| snapshot.offset);
        self.load(key, offset, stop, cx);
    }

    // Replacing or closing the view drops the task and its pending reply receiver.
    fn load(
        &mut self,
        key: Option<SharedString>,
        offset: usize,
        stop: bool,
        cx: &mut Context<Self>,
    ) {
        self.loading = true;
        self.error = None;
        self.confirming = false;
        let owner = self.owner.clone();
        let pane_id = self.pane_id;
        self.poll = Some(cx.spawn(async move |this, cx| {
            let mut key = key;
            let mut offset = offset;
            let mut stop = stop;
            loop {
                let result = async {
                    if std::mem::take(&mut stop) {
                        let reply = query(&owner, pane_id, json!({"type":"stop_job", "key":key}), cx).await?;
                        if reply["cancelled"] != true {
                            return Err("That job is no longer running in this session. Refresh to see current jobs.".to_owned());
                        }
                    }
                    let mut command = json!({"type":"get_jobs", "offset":offset});
                    if let Some(key) = &key {
                        command["key"] = json!(key);
                    }
                    let value = query(&owner, pane_id, command, cx).await?;
                    cx.background_executor().spawn(async move {
                        serde_json::from_value::<Snapshot>(value).map_err(|error| format!("Invalid job snapshot: {error}"))
                    }).await
                }.await;
                let Ok(Some(delay)) = this.update(cx, |view, cx| {
                    let loading = std::mem::take(&mut view.loading);
                    let snapshot = match result {
                        Ok(snapshot) => snapshot,
                        Err(error) => {
                            view.error = Some(error.into());
                            view.confirming = false;
                            cx.notify();
                            return None;
                        }
                    };
                    let active = snapshot.running > 0 || snapshot.rows.iter().any(|row| row.status == "stopping");
                    if loading || view.snapshot.as_ref() != Some(&snapshot) {
                        let previous = view.selected();
                        let next = snapshot.detail.as_ref();
                        let changed = previous.map(|item| &item.key) != next.map(|item| &item.key);
                        if changed || (previous.map(|item| &item.log) != next.map(|item| &item.log)
                            && view.output.max_offset().y + view.output.offset().y <= px(2.)) {
                            view.output.scroll_to_bottom();
                        }
                        if view.snapshot.as_ref().is_some_and(|s| s.offset != snapshot.offset) {
                            view.list.scroll_to_item(0);
                        }
                        key = next.map(|detail| detail.key.clone());
                        offset = snapshot.offset;
                        if changed { view.confirming = false; }
                        view.snapshot = Some(snapshot);
                        cx.notify();
                    }
                    Some(Duration::from_secs(if active { 1 } else { 3 }))
                }) else { break };
                cx.background_executor().timer(delay).await;
            }
        }));
        cx.notify();
    }

    fn row(
        &self,
        job: &Job,
        offset: usize,
        t: ThemeTokens,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let selected = self.selected().is_some_and(|d| d.key == job.key);
        let key = job.key.clone();
        let choose = move |this: &mut Self, cx: &mut Context<Self>| {
            if !this.loading && !selected {
                this.load(Some(key.clone()), offset, false, cx);
            }
        };
        let keyboard = choose.clone();
        div()
            .id(job.key.clone())
            .w_full()
            .h_flex()
            .flex_none()
            .gap(px(8.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(6.))
            .cursor_pointer()
            .tab_index(0)
            .role(gpui::Role::Button)
            .when(selected, |row| row.bg(t.sidebar_item_active))
            .when(!selected, |row| {
                row.hover(move |style| style.bg(t.card_hover))
            })
            .focus_visible(move |style| style.bg(t.sidebar_item_hover))
            .on_click(cx.listener(move |view, _, _, cx| choose(view, cx)))
            .on_key_down(cx.listener(move |view, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    keyboard(view, cx);
                }
            }))
            .child(
                div()
                    .w(px(74.))
                    .flex_none()
                    .text_color(job.color(t))
                    .child(job.status.clone()),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_color(t.text_primary)
                    .child(job.label.clone()),
            )
            .child(
                div()
                    .max_w(relative(0.23))
                    .truncate()
                    .text_color(t.text_muted)
                    .child(job.owner.clone().unwrap_or_else(|| job.kind.clone())),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(t.text_secondary)
                    .child(work_duration(job.elapsed)),
            )
    }

    fn inspector(&self, detail: &Detail, job: &Job, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let mut header = div()
            .h_flex()
            .flex_none()
            .gap(px(6.))
            .flex_wrap()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(format!("{}  /  {}", job.kind, job.id)),
            )
            .child(div().text_color(job.color(t)).child(job.status.clone()));
        if job.can_stop() && self.error.is_none() {
            if self.confirming {
                header = header.child(
                    Button::new("jobs-cancel")
                        .small()
                        .ghost()
                        .label("Cancel")
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.confirming = false;
                            cx.notify();
                        })),
                );
            }
            let key = detail.key.clone();
            let confirmed = self.confirming;
            header = header.child(
                Button::new("jobs-stop")
                    .small()
                    .danger()
                    .when(!confirmed, |button| button.outline())
                    .label(if confirmed { "Confirm stop" } else { "Stop" })
                    .disabled(self.loading)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if view.loading || view.selected().is_none_or(|item| item.key != key) {
                            return;
                        }
                        if confirmed && view.confirming {
                            view.refresh(true, cx);
                        } else {
                            view.confirming = true;
                            cx.notify();
                        }
                    })),
            );
        }
        let mut meta = div()
            .id("job-process")
            .flex_none()
            .max_h(px(82.))
            .overflow_y_scroll()
            .text_color(t.text_secondary)
            .font_family(MONO_FONT)
            .line_height(px(17.));
        if let Some(command) = &detail.command {
            meta = meta.child(div().child(command.clone()));
        }
        if let Some(cwd) = &detail.cwd {
            meta = meta.child(div().text_color(t.text_muted).child(cwd.clone()));
        }
        if !detail.pids.is_empty() {
            let pids = detail
                .pids
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            meta = meta.child(div().child(format!("PID  {pids}")));
        }
        if let Some(code) = detail.exit_code {
            meta = meta.child(div().child(format!("Exit code  {code}")));
        }
        if let Some(warning) = &detail.warning {
            meta = meta.child(div().text_color(t.block_warning).child(warning.clone()));
        }
        let log_header = div()
            .h_flex()
            .gap(px(6.))
            .px(px(8.))
            .flex_none()
            .bg(t.pane_header_bg)
            .text_color(t.text_secondary)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(detail.source.clone()),
            )
            .when(detail.truncated, |header| header.child("Latest output"))
            .when(!detail.log.is_empty(), |header| {
                header
                    .child(
                        Button::new("jobs-end")
                            .xsmall()
                            .ghost()
                            .label("Jump to end")
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.output.scroll_to_bottom();
                                cx.notify();
                            })),
                    )
                    .child(chat_copy_button(
                        "jobs-copy".into(),
                        detail.log.clone(),
                        "Copy visible log".into(),
                        t,
                    ))
            });
        let log = div()
            .id("job-log")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.output)
            .p(px(10.))
            .bg(t.block_bg)
            .font_family(MONO_FONT)
            .line_height(px(18.))
            .when(!detail.log.is_empty(), |log| log.child(detail.log.clone()))
            .when(detail.log.is_empty(), |log| {
                log.text_color(t.text_muted).child(if job.can_stop() {
                    "Waiting for output…"
                } else {
                    "No output captured."
                })
            });
        div()
            .flex_1()
            .min_h(px(186.))
            .v_flex()
            .gap(px(6.))
            .child(header)
            .child(meta)
            .child(
                div()
                    .v_flex()
                    .flex_1()
                    .min_h_0()
                    .rounded(px(8.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(t.border_subtle)
                    .child(log_header)
                    .child(log),
            )
    }
}

impl Render for Jobs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *crate::theme::active_tokens(cx);
        let mut header = div().h_flex().gap(px(6.)).flex_none().flex_wrap();
        if let Some(snapshot) = &self.snapshot {
            let end = snapshot.offset + snapshot.rows.len();
            header = header
                .child(
                    div()
                        .text_color(t.link)
                        .child(format!("{} active", snapshot.running)),
                )
                .child(div().text_color(t.text_muted).child(format!(
                    "{} recent",
                    snapshot.total.saturating_sub(snapshot.running)
                )));
            if snapshot.offset > 0 || end < snapshot.total {
                let previous = snapshot.offset.saturating_sub(1);
                header = header
                    .child(
                        Button::new("jobs-prev")
                            .xsmall()
                            .label("Previous")
                            .disabled(self.loading || snapshot.offset == 0)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.load(None, previous, false, cx)
                            })),
                    )
                    .child(
                        Button::new("jobs-next")
                            .xsmall()
                            .label("Next")
                            .disabled(self.loading || end == snapshot.total)
                            .on_click(
                                cx.listener(move |view, _, _, cx| view.load(None, end, false, cx)),
                            ),
                    );
            }
        }
        header = header.child(div().flex_1()).child(
            Button::new("jobs-refresh")
                .small()
                .outline()
                .label(if self.loading {
                    "Loading…"
                } else {
                    "Refresh"
                })
                .disabled(self.loading)
                .on_click(cx.listener(|view, _, _, cx| view.refresh(false, cx))),
        );
        let mut body = div()
            .id("jobs-body")
            .size_full()
            .v_flex()
            .min_h_0()
            .min_w_0()
            .p(px(12.))
            .gap(px(8.))
            .overflow_y_scroll()
            .text_size(px(12.5))
            .text_color(t.text_primary)
            .child(header);
        if let Some(error) = &self.error {
            body = body.child(
                div()
                    .id("jobs-error")
                    .max_h(px(80.))
                    .overflow_y_scroll()
                    .text_color(t.block_failure)
                    .child(error.clone()),
            );
        }
        if let Some(snapshot) = &self.snapshot {
            if snapshot.rows.is_empty() {
                body = body.child(
                    div()
                        .flex_1()
                        .v_flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .child("No background jobs")
                        .child(div().text_color(t.text_muted).child(
                            "Running and recently finished jobs for this agent appear here.",
                        )),
                );
            } else {
                body = body.child(
                    div()
                        .id("jobs-list")
                        .v_flex()
                        .gap(px(2.))
                        .flex_none()
                        .max_h(relative(0.36))
                        .overflow_y_scroll()
                        .track_scroll(&self.list)
                        .children(
                            snapshot
                                .rows
                                .iter()
                                .map(|job| self.row(job, snapshot.offset, t, cx)),
                        ),
                );
                if let Some(detail) = &snapshot.detail
                    && let Some(job) = snapshot.rows.iter().find(|row| row.key == detail.key)
                {
                    body = body.child(self.inspector(detail, job, t, cx));
                }
            }
        }
        body
    }
}
