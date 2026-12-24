use crate::agent_protocol::task_list::{TaskList, TaskStatus};
use crate::{AppState, ChatMessage, ChatRole, PaneChat, ThemeTokens, ToolState, WorkerRowSnapshot};
use gpui::{
    AnyElement, AnyView, App, Context, Div, EntityId, FontWeight, Hsla, KeyDownEvent, Render,
    ScrollStrategy, SharedString, Subscription, UniformListScrollHandle, WeakEntity, Window, div,
    prelude::*, px, relative, uniform_list,
};
use gpui_component::{WindowExt as _, tooltip::Tooltip};
use std::{borrow::Cow, ops::Range};

const PAGE: usize = 32;
const REASONING_WINDOW: usize = 128;
const TASK_COUNT_LIMIT: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Timeline,
    Tasks,
    Agents,
    Tree,
    Thinking,
}

struct Progress {
    owner: WeakEntity<AppState>,
    pane_id: usize,
    section: Section,
    page: Option<usize>,
    timeline: UniformListScrollHandle,
    steps: usize,
    _owner_subscription: Option<Subscription>,
    stream: Option<(EntityId, Subscription)>,
}

pub(crate) fn panel(
    owner: WeakEntity<AppState>,
    pane_id: usize,
    _: &mut Window,
    cx: &mut App,
) -> AnyView {
    cx.new(|cx| Progress {
        _owner_subscription: owner
            .upgrade()
            .map(|app| cx.observe(&app, |_, _, cx| cx.notify())),
        owner,
        pane_id,
        section: Section::Timeline,
        page: None,
        timeline: UniformListScrollHandle::new(),
        steps: 0,
        stream: None,
    })
    .into()
}

fn row() -> Div {
    div().flex().items_center().min_w_0().gap(px(8.))
}

fn column() -> Div {
    div().flex().flex_col().min_w_0().min_h_0().gap(px(8.))
}

fn note(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .text_size(px(12.))
        .text_color(color)
        .child(text.into())
}

fn empty(text: &'static str, t: ThemeTokens) -> Div {
    note(text, t.text_secondary).text_center().p(px(24.))
}

fn badge(label: &'static str, color: Hsla) -> Div {
    note(label, color)
        .flex_none()
        .rounded_md()
        .px(px(7.))
        .py(px(2.))
        .bg(color.opacity(0.1))
}

fn meter(done: usize, total: usize, t: ThemeTokens) -> Div {
    div()
        .w_full()
        .h(px(5.))
        .flex_none()
        .rounded_full()
        .bg(t.border)
        .child(
            div()
                .h_full()
                .rounded_full()
                .bg(t.block_success)
                .w(relative(done as f32 / total as f32)),
        )
}

fn button(
    label: &'static str,
    selected: bool,
    t: ThemeTokens,
    cx: &Context<Progress>,
    run: impl Fn(&mut Progress, &mut Context<Progress>) + Copy + 'static,
) -> impl IntoElement {
    div()
        .id(label)
        .role(gpui::Role::Button)
        .tab_index(0)
        .cursor_pointer()
        .text_size(px(12.))
        .font_weight(FontWeight::MEDIUM)
        .px(px(9.))
        .py(px(5.))
        .rounded_md()
        .when(selected, |d| {
            d.bg(t.pill_active_bg).text_color(t.pill_active_fg)
        })
        .when(!selected, |d| {
            d.text_color(t.text_secondary)
                .hover(move |s| s.bg(t.card_hover))
        })
        .focus_visible(move |s| s.bg(t.sidebar_item_active))
        .child(label)
        .on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
            if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                run(this, cx);
            }
        }))
        .on_click(cx.listener(move |this, _, _, cx| run(this, cx)))
}

fn excerpt(text: &str) -> String {
    let line = crate::first_line(&text[..text.floor_char_boundary(1024)]);
    crate::clip_tool_text(line, 180).0
}

// Prefer the agent's own section titles. Otherwise extract the opening sentence,
// or the current paragraph while the thought is still streaming.
fn summary(text: &str, live: bool) -> String {
    let sample = if live {
        &text[text.ceil_char_boundary(text.len().saturating_sub(2048))..]
    } else {
        &text[..text.floor_char_boundary(2048)]
    };
    let sample = sample.trim();
    if live {
        let paragraph = sample.rsplit("\n\n").next().unwrap_or(sample);
        let tail = &paragraph[paragraph.ceil_char_boundary(paragraph.len().saturating_sub(160))..];
        return excerpt(tail.trim_start_matches(['#', '*', ' ']));
    }
    let mut headings = sample
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('#') || (line.starts_with("**") && line.ends_with("**")))
        .map(|line| line.trim_start_matches('#').trim().trim_matches('*').trim())
        .filter(|s| !s.is_empty());
    if let Some(first) = headings.next() {
        let mut result = crate::clip_tool_text(first, 90).0;
        if let Some(last) = headings.next_back().filter(|last| *last != first) {
            result.push_str(" · ");
            result.push_str(&crate::clip_tool_text(last, 90).0);
        }
        return result;
    }
    let sentence = sample.find(". ").map_or(sample, |end| &sample[..=end]);
    excerpt(sentence)
}

fn clock(message: &ChatMessage) -> Option<String> {
    let ms = message.source_timestamp?.try_into().ok()?;
    Some(
        chrono::DateTime::from_timestamp_millis(ms)?
            .format("%H:%M:%S")
            .to_string(),
    )
}

fn timeline_row(index: usize, message: &ChatMessage, t: ThemeTokens) -> Div {
    let (title, detail, state, color) = if let Some(tool) = message.tool.as_deref() {
        let view = &tool.display.view;
        let (state, color) = match tool.state {
            ToolState::Running => ("Running", t.link),
            ToolState::Completed => ("Complete", t.block_success),
            ToolState::Failed => ("Failed", t.block_failure),
            ToolState::Unknown => ("Interrupted", t.block_warning),
        };
        let detail = if let Some(report) = &tool.codemode_report {
            report
                .calls
                .iter()
                .take(crate::agent_protocol::MAX_CODEMODE_CALLS)
                .map(|call| call.name.as_str())
                .collect::<Vec<_>>()
                .join(" · ")
        } else if crate::chat_batch::is_batch(&tool.name) {
            crate::chat_batch::counts(tool).to_string()
        } else if let Some(query) = &view.query {
            if view.subtitle.is_empty() {
                excerpt(query)
            } else {
                format!("{} · {}", excerpt(query), excerpt(&view.subtitle))
            }
        } else if !view.subtitle.is_empty() {
            excerpt(&view.subtitle)
        } else {
            excerpt(&tool.preview)
        };
        (excerpt(&view.title), detail, state, color)
    } else {
        let (label, color) = match message.role {
            ChatRole::User => ("You", t.link),
            ChatRole::Thinking => ("Thinking", t.chart_accent),
            ChatRole::Assistant => ("Assistant", t.text_primary),
            ChatRole::Tool => ("Tool", t.text_secondary),
            ChatRole::Error => ("Error", t.block_failure),
            ChatRole::Status => message.notice.map_or(("Status", t.text_secondary), |kind| {
                (kind.label(), kind.color(t))
            }),
            ChatRole::Plan => ("Plan", t.chart_accent),
        };
        let detail = if message.role == ChatRole::Thinking {
            summary(&message.text, message.streaming)
        } else {
            excerpt(&message.text)
        };
        (
            label.into(),
            detail,
            if message.streaming { "Live" } else { "" },
            color,
        )
    };
    let elapsed = message
        .tool
        .as_deref()
        .and_then(|tool| tool.shell?.duration_ms)
        .or_else(|| {
            message
                .tool
                .as_deref()?
                .codemode_report
                .as_ref()?
                .elapsed_ms
        });
    let mut heading = row().child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .font_weight(FontWeight::MEDIUM)
            .child(title),
    );
    if let Some(ms) = elapsed {
        let duration = if ms < 1000 {
            format!("{ms} ms")
        } else {
            crate::agent_appearance::work_duration(ms)
        };
        heading = heading.child(note(duration, t.text_secondary));
    }
    if !state.is_empty() {
        heading = heading.child(badge(state, color));
    }
    row()
        .h(px(58.))
        .w_full()
        .pr(px(8.))
        .gap(px(12.))
        .child(
            column()
                .w(px(64.))
                .flex_none()
                .gap(px(1.))
                .text_right()
                .child(note(format!("#{}", index + 1), t.text_secondary))
                .when_some(clock(message), |d, time| d.child(note(time, t.text_muted))),
        )
        .child(
            column()
                .w(px(8.))
                .h_full()
                .items_center()
                .gap(px(0.))
                .child(div().w(px(1.)).flex_1().bg(t.border))
                .child(div().size(px(8.)).rounded_full().bg(color))
                .child(div().w(px(1.)).flex_1().bg(t.border)),
        )
        .child(
            column()
                .flex_1()
                .gap(px(2.))
                .child(heading)
                .when(!detail.is_empty(), |d| {
                    d.child(note(detail, t.text_secondary).truncate())
                }),
        )
}

impl Progress {
    fn timeline(&mut self, count: usize, t: ThemeTokens, cx: &Context<Self>) -> AnyElement {
        if count == 0 {
            return empty("Send a prompt to see the execution timeline.", t).into_any_element();
        }
        let at_end = {
            let scroll = self.timeline.0.borrow();
            let base = &scroll.base_handle;
            base.max_offset().y + base.offset().y <= px(1.)
        };
        if self.steps == 0 || count < self.steps || (count > self.steps && at_end) {
            self.timeline
                .scroll_to_item(count - 1, ScrollStrategy::Bottom);
        }
        self.steps = count;
        let owner = self.owner.clone();
        let pane_id = self.pane_id;
        column()
            .flex_1()
            .child(
                row()
                    .justify_between()
                    .child(note(format!("{count} steps · UTC"), t.text_secondary))
                    .child(button("Latest", false, t, cx, move |this, cx| {
                        this.timeline
                            .scroll_to_item(count - 1, ScrollStrategy::Bottom);
                        cx.notify();
                    })),
            )
            .child(
                uniform_list("execution-timeline", count, move |range, _, cx| {
                    let Some(owner) = owner.upgrade() else {
                        return Vec::new();
                    };
                    let Some(pane) = owner.read(cx).pane_ref(pane_id) else {
                        return Vec::new();
                    };
                    let messages = pane.chat.visible_messages();
                    range
                        .filter_map(|i| messages.get(i).map(|message| timeline_row(i, message, t)))
                        .collect()
                })
                .track_scroll(&self.timeline)
                .min_h_0()
                .flex_1()
                .w_full(),
            )
            .into_any_element()
    }

    fn page(
        &self,
        len: usize,
        size: usize,
        initial: usize,
        t: ThemeTokens,
        cx: &Context<Self>,
    ) -> (Range<usize>, Div) {
        let last = (len - 1) / size;
        let page = self.page.unwrap_or(initial / size).min(last);
        let range = page * size..((page + 1) * size).min(len);
        let mut nav = row().flex_none();
        if last > 0 {
            nav = nav.child(note(
                format!("{}–{} of {len}", range.start + 1, range.end),
                t.text_secondary,
            ));
            if page > 0 {
                nav = nav.child(button("Previous", false, t, cx, move |this, cx| {
                    this.page = Some(page - 1);
                    cx.notify();
                }));
            }
            if page < last {
                nav = nav.child(button("Next", false, t, cx, move |this, cx| {
                    this.page = if page + 1 == initial / size {
                        None
                    } else {
                        Some(page + 1)
                    };
                    cx.notify();
                }));
            }
        }
        (range, nav)
    }

    fn tasks(&self, list: Option<&TaskList>, t: ThemeTokens, cx: &Context<Self>) -> AnyElement {
        let Some(list) = list.filter(|list| !list.tasks.is_empty()) else {
            return empty("No task list has been reported for this turn.", t).into_any_element();
        };
        let total = list.tasks.len();
        let current = list
            .tasks
            .iter()
            .take(TASK_COUNT_LIMIT)
            .position(|task| task.status == TaskStatus::InProgress);
        let (range, nav) = self.page(total, PAGE, current.unwrap_or(0), t, cx);
        let (counted, label) = if total > TASK_COUNT_LIMIT {
            (&list.tasks[range.clone()], "on this page")
        } else {
            (list.tasks.as_slice(), "complete")
        };
        let done = counted
            .iter()
            .filter(|task| task.status == TaskStatus::Completed)
            .count();
        let mut body = column()
            .flex_1()
            .child(
                row()
                    .justify_between()
                    .child(format!("{done} of {} {label}", counted.len()))
                    .child(nav),
            )
            .child(meter(done, counted.len(), t));
        if let Some(index) = current {
            body = body.child(
                row()
                    .rounded_md()
                    .bg(t.link.opacity(0.08))
                    .p(px(10.))
                    .child(badge("Current", t.link))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(excerpt(&list.tasks[index].text)),
                    )
                    .when(!range.contains(&index), |d| {
                        d.child(button("Show", false, t, cx, |this, cx| {
                            this.page = None;
                            cx.notify();
                        }))
                    }),
            );
        }
        let mut steps = column()
            .id(("task-steps", range.start))
            .overflow_y_scroll()
            .flex_1()
            .pr(px(6.));
        for index in range.clone() {
            let task = &list.tasks[index];
            let phase = list.phases.partition_point(|phase| phase.start <= index);
            if let Some(group) = phase.checked_sub(1).and_then(|p| list.phases.get(p))
                && (index == range.start || index == group.start)
            {
                let name = excerpt(&group.name);
                steps = steps.child(
                    note(format!("Phase {phase}  {name}"), t.text_secondary)
                        .font_weight(FontWeight::SEMIBOLD)
                        .pt(px(8.)),
                );
            }
            let (label, color) = match task.status {
                TaskStatus::Pending => ("Pending", t.text_secondary),
                TaskStatus::InProgress => ("In progress", t.link),
                TaskStatus::Completed => ("Complete", t.block_success),
            };
            steps = steps.child(
                row()
                    .flex_none()
                    .p(px(9.))
                    .bg(t.card_bg)
                    .rounded_md()
                    .child(note(format!("{:02}", index + 1), t.text_muted))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(crate::clip_tool_text(&task.text, 512).0),
                    )
                    .child(badge(label, color)),
            );
        }
        body.child(steps).into_any_element()
    }

    fn thinking(&self, chat: &PaneChat, t: ThemeTokens, cx: &Context<Self>) -> AnyElement {
        let messages = chat.visible_messages();
        if messages.is_empty() {
            return empty("No thinking has been shared.", t).into_any_element();
        }
        let (range, nav) = self.page(messages.len(), REASONING_WINDOW, messages.len() - 1, t, cx);
        let mut items = column()
            .id(("thinking-window", range.start))
            .flex_1()
            .overflow_y_scroll()
            .pr(px(6.));
        let mut count = 0;
        for index in range
            .rev()
            .filter(|&i| messages[i].role == ChatRole::Thinking)
        {
            let message = &messages[index];
            let text = summary(&message.text, message.streaming);
            if text.is_empty() {
                continue;
            }
            count += 1;
            items = items.child(
                column()
                    .flex_none()
                    .p(px(12.))
                    .rounded_lg()
                    .bg(t.card_bg)
                    .child(
                        row()
                            .child(note(format!("Step {}", index + 1), t.text_secondary))
                            .when_some(clock(message), |d, time| {
                                d.child(note(format!("{time} UTC"), t.text_muted))
                            })
                            .when(message.streaming, |d| d.child(badge("Live", t.link))),
                    )
                    .child(text),
            );
        }
        if count == 0 {
            items = items.child(empty("No thinking was shared in these steps.", t));
        }
        column()
            .flex_1()
            .child(
                row()
                    .justify_between()
                    .child(note("Thinking summaries · newest first", t.text_secondary))
                    .child(nav),
            )
            .child(items)
            .into_any_element()
    }

    fn workers(&self, chat: &PaneChat, t: ThemeTokens, cx: &Context<Self>) -> AnyElement {
        let cache = chat.row_cache.borrow();
        let mut recent_only = false;
        let workers = if cache.workers_dirty
            || cache.conversation.as_deref() != Some(&chat.conversation_key)
        {
            // Inline worker views can leave the parent transcript cache cold.
            let messages = chat.visible_messages();
            let mut start = messages.len();
            let mut remaining = 256;
            for message in messages.iter().rev().take(1024) {
                let count = message.tool.as_ref().map_or(0, |tool| tool.workers.len());
                if count > remaining {
                    break;
                }
                remaining -= count;
                start -= 1;
            }
            recent_only = start != 0;
            let mut rows = crate::subagent_chat::rows(&messages[start..]);
            for worker in &mut rows {
                worker.index += start;
            }
            Cow::Owned(AppState::worker_row_snapshots(&rows))
        } else {
            Cow::Borrowed(cache.workers.as_slice())
        };
        if workers.is_empty() {
            let text = if recent_only {
                "No workers in the recent activity window."
            } else {
                "No workers have been launched in this chat."
            };
            return empty(text, t).into_any_element();
        }
        let tree = self.section == Section::Tree;
        let (range, nav) = self.page(workers.len(), PAGE, workers.len() - 1, t, cx);
        let rows = &workers[range.clone()];
        let running = rows.iter().filter(|w| w.is_active()).count();
        let done = rows.iter().filter(|w| w.status == "finished").count();
        let scope = if recent_only {
            "Recent · "
        } else if !chat.running && running > 0 {
            "Last report · "
        } else {
            ""
        };
        let mut body = column()
            .flex_1()
            .child(
                row()
                    .justify_between()
                    .child(note(
                        format!(
                            "{scope}{running} active · {done} of {} complete",
                            rows.len()
                        ),
                        t.text_secondary,
                    ))
                    .child(nav),
            )
            .child(meter(done, rows.len(), t));
        let mut cards = div()
            .id((
                if tree { "worker-tree" } else { "worker-cards" },
                range.start,
            ))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pr(px(6.))
            .flex()
            .gap(px(8.));
        if tree {
            body = body.child(row().child(badge("Parent", t.link)).child("Main agent"));
            cards = cards.flex_col();
        } else {
            cards = cards.flex_wrap().content_start();
        }
        let mut ordered: Vec<_> = rows.iter().collect();
        if tree {
            ordered.sort_by(|a, b| {
                a.index
                    .cmp(&b.index)
                    .then_with(|| a.id.split('.').cmp(b.id.split('.')))
            });
        } else {
            ordered.sort_by_key(|row| !row.is_active());
        }
        for (i, worker) in ordered.into_iter().enumerate() {
            cards = cards.child(self.worker_card(i, worker, chat, t));
        }
        body.child(cards).into_any_element()
    }

    fn worker_card(
        &self,
        i: usize,
        worker: &WorkerRowSnapshot,
        chat: &PaneChat,
        t: ThemeTokens,
    ) -> impl IntoElement + use<> {
        let tree = self.section == Section::Tree;
        let color = match worker.status {
            "finished" => t.block_success,
            "failed" => t.block_failure,
            "was cancelled" | "was interrupted" => t.block_warning,
            _ if worker.is_active() => t.link,
            _ => t.text_secondary,
        };
        let index = worker.index;
        let tool = chat
            .visible_messages()
            .get(index)
            .and_then(|message| message.tool.as_deref());
        let detail = if worker.is_active() {
            tool.and_then(|tool| tool.workers.iter().take(128).find(|w| w.id == worker.id))
                .and_then(|w| w.activity.as_deref())
                .map(SharedString::from)
                .or_else(|| {
                    tool.filter(|tool| tool.name == crate::agent_protocol::subagent_tool::NAME)
                        .and_then(crate::worker_progress)
                })
        } else {
            None
        }
        .or_else(|| worker.detail.clone())
        .or_else(|| tool.and_then(|tool| crate::worker_detail(&tool.display.view.subtitle)));
        let path = worker
            .id
            .rsplit_once('.')
            .filter(|_| !worker.id.contains(':'));
        let parent = path.map_or("Main", |(parent, _)| parent);
        let depth = if path.is_some() {
            worker.id.matches('.').take(6).count()
        } else {
            0
        };
        let owner = self.owner.clone();
        let pane_id = self.pane_id;
        let id = worker.id.clone();
        let open = move |window: &mut Window, cx: &mut App| {
            let _ = owner.update(cx, |app, cx| {
                if !app
                    .active_session()
                    .is_some_and(|session| session.kind == crate::SessionKind::Agent)
                {
                    window.close_dialog(cx);
                }
                app.open_worker_view(pane_id, index, &id, window, cx)
            });
        };
        let mut card = column()
            .id(("open-worker", i))
            .gap(px(5.))
            .p(px(11.))
            .bg(t.card_bg)
            .border_1()
            .border_color(t.card_border)
            .rounded_lg()
            .role(gpui::Role::Button)
            .tab_index(0)
            .cursor_pointer()
            .hover(move |s| s.bg(t.card_hover))
            .focus_visible(move |s| s.border_color(t.ring))
            .on_key_down({
                let open = open.clone();
                move |event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        open(window, cx);
                    }
                }
            })
            .on_click(move |_, window, cx| open(window, cx));
        if tree {
            card = card.flex_none().ml(px(14. + 18. * depth as f32)).child(
                note(
                    format!("└─ {} → {}", excerpt(parent), excerpt(&worker.id)),
                    t.text_secondary,
                )
                .truncate(),
            );
        } else {
            card = card
                .flex_basis(px(234.))
                .flex_grow(1.)
                .max_w(relative(1.))
                .child(
                    note(
                        format!("Step {} · {}", index + 1, excerpt(&worker.id)),
                        t.text_muted,
                    )
                    .truncate(),
                );
        }
        card = card.child(
            row()
                .child(AppState::worker_avatar(worker.avatar, 15., t.is_dark))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .child(excerpt(&worker.title)),
                )
                .child(badge(worker.status, color)),
        );
        if let Some(detail) = detail {
            card = card
                .child(note(detail.clone(), t.text_secondary).truncate())
                .tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx));
        }
        card
    }
}

impl Render for Progress {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *crate::theme::active_tokens(cx);
        let Some(owner) = self.owner.upgrade() else {
            return empty("Chat closed.", t);
        };
        let Some(pane) = owner.read(cx).pane_ref(self.pane_id) else {
            return empty("Chat closed.", t);
        };
        let chat = &pane.chat;
        let view = chat.view.borrow().clone();
        let mut tabs = row().flex_none().flex_wrap().gap(px(3.));
        for (section, name) in [
            (Section::Timeline, "Timeline"),
            (Section::Tasks, "Tasks"),
            (Section::Agents, "Agents"),
            (Section::Tree, "Dependencies"),
            (Section::Thinking, "Thinking"),
        ] {
            tabs = tabs.child(button(
                name,
                self.section == section,
                t,
                cx,
                move |this, cx| {
                    this.section = section;
                    this.page = None;
                    cx.notify();
                },
            ));
        }
        let body = match self.section {
            Section::Timeline => self.timeline(chat.visible_messages().len(), t, cx),
            Section::Tasks => self.tasks(chat.checklist.list.as_ref(), t, cx),
            Section::Agents | Section::Tree => self.workers(chat, t, cx),
            Section::Thinking => self.thinking(chat, t, cx),
        };
        if let Some(view) = view
            && self.stream.as_ref().map(|(id, _)| *id) != Some(view.entity_id())
        {
            self.stream = Some((
                view.entity_id(),
                cx.observe(&view, |this, _, cx| {
                    if this.section != Section::Tasks {
                        cx.notify();
                    }
                }),
            ));
        }
        column()
            .size_full()
            .text_size(px(13.))
            .line_height(px(18.))
            .text_color(t.text_primary)
            .child(tabs)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_use_headings_and_follow_the_current_thought_without_splitting_utf8() {
        let text = format!(
            "**Inspect inputs**\n\n{}\n\n## Verify output",
            "世界".repeat(120)
        );
        assert_eq!(summary(&text, false), "Inspect inputs · Verify output");
        let live = format!("{}\n\nChecking output", "世界".repeat(1200));
        assert_eq!(summary(&live, true), "Checking output");
        assert_eq!(
            summary("Inputs disagree. Inspect the logs.", false),
            "Inputs disagree."
        );
    }
}
