use chrono::{DateTime, Datelike as _, Local, NaiveTime, TimeDelta, TimeZone};
use gpui_component::{
    calendar::Matcher as DateMatcher,
    date_picker::{DatePicker, DatePickerState},
};

#[derive(Clone, Copy)]
enum SidebarSnoozeDeadline {
    After(u64),
    At(u64),
}

impl SidebarSnoozeDeadline {
    fn resolve(self, now: u64) -> Option<u64> {
        match self {
            Self::After(ms) => now.checked_add(ms),
            Self::At(ms) => (ms > now).then_some(ms),
        }
    }
}

struct SidebarSnoozePreset {
    wake_minute: i64,
    label: &'static str,
    detail: String,
    deadline: SidebarSnoozeDeadline,
}

fn sidebar_snooze_presets<Tz: TimeZone>(now: DateTime<Tz>) -> Vec<SidebarSnoozePreset>
where
    Tz::Offset: std::fmt::Display,
{
    let mut presets = Vec::with_capacity(6);
    let today = now.date_naive();
    let tz = now.timezone();
    let mut add = |label, wake: DateTime<Tz>, deadline, named_day| {
        if wake <= now {
            return;
        }
        let format = if named_day || wake.date_naive() == today {
            "%-I:%M %p"
        } else {
            "%a %-I:%M %p"
        };
        presets.push(SidebarSnoozePreset {
            wake_minute: wake.timestamp_millis() / 60_000,
            label,
            detail: wake.format(format).to_string(),
            deadline,
        });
    };
    for (label, hours) in [("In 1 hour", 1), ("In 3 hours", 3)] {
        add(
            label,
            now.clone() + TimeDelta::hours(hours),
            SidebarSnoozeDeadline::After(hours as u64 * 3_600_000),
            false,
        );
    }
    let monday = 7 - u64::from(today.weekday().num_days_from_monday());
    for (label, days, hour, named_day) in [
        ("This evening", 0, 18, true),
        ("Tomorrow", 1, 9, true),
        (
            if monday == 1 { "Tomorrow" } else { "Next week" },
            monday,
            9,
            monday == 1,
        ),
    ] {
        if let Some(time) = today
            .checked_add_days(chrono::Days::new(days))
            .and_then(|date| date.and_hms_opt(hour, 0, 0))
            && let Some(wake) = tz.from_local_datetime(&time).earliest()
            && let Ok(deadline) = u64::try_from(wake.timestamp_millis())
        {
            add(label, wake, SidebarSnoozeDeadline::At(deadline), named_day);
        }
    }
    presets.sort_by_key(|preset| preset.wake_minute);
    presets.dedup_by_key(|preset| preset.wake_minute);
    presets.push(SidebarSnoozePreset {
        wake_minute: i64::MAX,
        label: "Indefinitely",
        detail: String::new(),
        deadline: SidebarSnoozeDeadline::At(u64::MAX),
    });
    presets
}

fn sidebar_snooze_wake_label(until: u64, now: u64) -> String {
    if until == u64::MAX {
        return "∞".into();
    }
    let minutes = (until / 60_000).saturating_sub(now / 60_000).max(1);
    match minutes {
        1..60 => format!("{minutes}m"),
        60..1440 => format!("{}h", minutes.div_ceil(60)),
        _ => format!("{}d", minutes.div_ceil(1440)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SidebarSnoozeUnit {
    Minutes,
    Hours,
    Days,
}

impl SidebarSnoozeUnit {
    fn millis(self) -> u64 {
        match self {
            Self::Minutes => 60_000,
            Self::Hours => 3_600_000,
            Self::Days => 86_400_000,
        }
    }
}

struct SidebarCustomSnooze {
    session_id: usize,
    date: Entity<DatePickerState>,
    input: Entity<InputState>,
    inactive_value: SharedString,
    unit: SidebarSnoozeUnit,
    duration: bool,
    invalid: bool,
    previous_focus: Option<gpui::FocusHandle>,
}

struct SidebarSnoozeUndo {
    threads: Vec<(usize, Option<u64>)>,
    deadline_ms: u64,
    expires_ms: u64,
}

impl AppState {
    fn sidebar_apply_snooze(
        &mut self,
        session_id: usize,
        deadline: SidebarSnoozeDeadline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = sidebar_now_ms();
        let Some(until) = deadline.resolve(now) else {
            return;
        };
        let active = self
            .active_session()
            .filter(|session| {
                self.sidebar_thread_state(&session.uid).section(now)
                    != Some(SidebarSection::Snoozed)
            })
            .map(|session| session.id);
        let mut threads = Vec::new();
        self.sidebar_bulk_action(session_id, cx, |this, p, s, cx| {
            let session = &this.projects[p].sessions[s];
            let id = session.id;
            let previous = this.sidebar_thread_state(&session.uid).snoozed_until_ms;
            if previous != Some(until) {
                this.snooze_sidebar_thread(p, s, until, cx);
                let uid = &this.projects[p].sessions[s].uid;
                if this.sidebar_thread_state(uid).snoozed_until_ms == Some(until) {
                    threads.push((id, previous));
                }
            }
        });
        if threads.is_empty() {
            return;
        }
        self.sidebar_snooze_undo = Some(SidebarSnoozeUndo {
            threads,
            deadline_ms: until,
            expires_ms: now + 5_000,
        });
        let Some(active) = active else { return };
        if !self.active_session().is_some_and(|session| {
            self.sidebar_thread_state(&session.uid).section(now) == Some(SidebarSection::Snoozed)
        }) {
            return;
        }
        let next = {
            let navigation = self.sidebar_navigation.borrow();
            let order = &navigation.order;
            let offset = order
                .iter()
                .position(|key| *key == SidebarNavKey::Thread(active))
                .map_or(0, |i| i + 1);
            order[offset..]
                .iter()
                .chain(&order[..offset])
                .find_map(|key| {
                    let SidebarNavKey::Thread(id) = key else {
                        return None;
                    };
                    let &(p, s) = self.session_index.get(id)?;
                    let uid = &self.projects[p].sessions[s].uid;
                    matches!(
                        self.sidebar_thread_state(uid).section(now),
                        Some(SidebarSection::Active | SidebarSection::Pinned)
                    )
                    .then_some((p, s))
                })
        };
        if let Some((p, s)) = next {
            self.select_session(p, s, window, cx);
        }
    }

    fn undo_sidebar_snooze(&mut self, cx: &mut Context<Self>) {
        let Some(undo) = self.sidebar_snooze_undo.take() else {
            return;
        };
        let now = sidebar_now_ms();
        let mut changed = false;
        if now < undo.expires_ms {
            for (id, previous) in undo.threads {
                if let Some(&(p, s)) = self.session_index.get(&id)
                    && let Some(state) = self
                        .sidebar_threads
                        .get_mut(&self.projects[p].sessions[s].uid)
                    && state.snoozed_until_ms == Some(undo.deadline_ms)
                {
                    state.snoozed_until_ms = previous.filter(|deadline| *deadline > now);
                    changed = true;
                }
            }
        }
        if changed {
            self.schedule_workspace_save(cx);
        }
        cx.notify();
    }

    fn render_sidebar_snooze_undo(
        &self,
        undo: &SidebarSnoozeUndo,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .text_xs()
            .text_color(tokens.sidebar_muted)
            .child(if undo.threads.len() == 1 {
                "Snoozed".into()
            } else {
                format!("{} snoozed", undo.threads.len())
            })
            .child(
                div()
                    .id("sidebar-snooze-undo")
                    .debug_selector(|| "sidebar-snooze-undo".into())
                    .role(gpui::Role::Button)
                    .aria_label("Undo snooze")
                    .tab_index(0)
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(tokens.sidebar_fg)
                    .hover(|button| button.bg(tokens.sidebar_item_hover))
                    .child("Undo")
                    .on_click(cx.listener(|this, _, _, cx| this.undo_sidebar_snooze(cx))),
            )
    }

    fn open_sidebar_custom_snooze(
        &mut self,
        session_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = Local::now();
        let default = now + TimeDelta::hours(1);
        let date = cx.new(|cx| {
            let mut date = DatePickerState::new(window, cx)
                .date_format("%b %-d, %Y")
                .disabled_matcher(DateMatcher::interval(Some(now.date_naive()), None));
            date.set_date(default.date_naive(), window, cx);
            date
        });
        let input = cx.new(|cx| InputState::new(window, cx));
        let previous_focus = window.focused(cx);
        input.update(cx, |state, cx| {
            state.set_value(default.format("%H:%M").to_string(), window, cx);
            state.focus(window, cx);
        });
        self.sidebar_custom_snooze = Some(SidebarCustomSnooze {
            session_id,
            date,
            input,
            inactive_value: "1".into(),
            unit: SidebarSnoozeUnit::Hours,
            duration: false,
            invalid: false,
            previous_focus,
        });
        cx.notify();
    }

    fn finish_sidebar_custom_snooze(
        &mut self,
        submit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.sidebar_custom_snooze.as_mut() else {
            return;
        };
        let schedule = if submit {
            let value = dialog.input.read(cx).value();
            let now = sidebar_now_ms();
            let until = if dialog.duration {
                value
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .map(|amount| (amount * dialog.unit.millis() as f64).round())
                    .filter(|ms| *ms > 0. && *ms < i64::MAX as f64)
                    .and_then(|ms| now.checked_add(ms as u64))
            } else {
                dialog
                    .date
                    .read(cx)
                    .date()
                    .start()
                    .zip(NaiveTime::parse_from_str(value.trim(), "%H:%M").ok())
                    .and_then(|(date, time)| {
                        let local = Local.from_local_datetime(&date.and_time(time));
                        [local.earliest(), local.latest()]
                            .into_iter()
                            .flatten()
                            .filter_map(|date| u64::try_from(date.timestamp_millis()).ok())
                            .find(|until| *until > now)
                    })
            }
            .filter(|until| {
                *until > now
                    && i64::try_from(*until)
                        .ok()
                        .and_then(DateTime::from_timestamp_millis)
                        .is_some()
            });
            let Some(until) = until else {
                dialog.invalid = true;
                cx.notify();
                return;
            };
            Some((dialog.session_id, SidebarSnoozeDeadline::At(until)))
        } else {
            None
        };
        if let Some(focus) = self
            .sidebar_custom_snooze
            .take()
            .and_then(|dialog| dialog.previous_focus)
        {
            window.focus(&focus, cx);
        }
        if let Some((session_id, deadline)) = schedule {
            self.sidebar_apply_snooze(session_id, deadline, window, cx);
        }
        cx.notify();
    }

    fn sidebar_custom_snooze_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = self.sidebar_custom_snooze.as_ref() else {
            return false;
        };
        if !dialog.duration && dialog.date.read(cx).is_open() {
            return true;
        }
        if key == "escape"
            || (key == "enter" && dialog.input.read(cx).focus_handle().is_focused(window))
        {
            self.finish_sidebar_custom_snooze(key == "enter", window, cx);
            cx.stop_propagation();
        }
        true
    }

    fn render_sidebar_custom_snooze(
        &self,
        dialog: &SidebarCustomSnooze,
        tokens: ThemeTokens,
        cx: &mut Context<Self>,
    ) -> Div {
        use gpui_component::button::ButtonVariants as _;

        let duration = dialog.duration;
        let modes = [(false, "Date and time"), (true, "Duration")]
            .into_iter()
            .map(|(use_duration, label)| {
                div()
                    .debug_selector(move || {
                        if use_duration {
                            "sidebar-snooze-duration".into()
                        } else {
                            "sidebar-snooze-date".into()
                        }
                    })
                    .child(
                        Button::new(label)
                            .small()
                            .selected(duration == use_duration)
                            .label(label)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if let Some(dialog) = this.sidebar_custom_snooze.as_mut()
                                    && dialog.duration != use_duration
                                {
                                    dialog.duration = use_duration;
                                    dialog.invalid = false;
                                    let value = dialog.input.read(cx).value();
                                    let next = std::mem::replace(&mut dialog.inactive_value, value);
                                    dialog.input.update(cx, |input, cx| {
                                        input.set_value(next, window, cx);
                                        input.focus(window, cx);
                                    });
                                    cx.notify();
                                }
                            })),
                    )
            });
        div()
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .bg(tokens.window_bg.opacity(0.64))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.finish_sidebar_custom_snooze(false, window, cx)
                }),
            )
            .child(
                div()
                    .id("sidebar-custom-snooze-dialog")
                    .debug_selector(|| "sidebar-custom-snooze-dialog".into())
                    .role(gpui::Role::Dialog)
                    .aria_label("Custom snooze")
                    .tab_group()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(px(370.))
                    .max_w(relative(0.94))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(tokens.border)
                    .bg(tokens.card_bg)
                    .shadow_lg()
                    .themed_shadow(cx)
                    .p(px(18.))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Custom snooze"),
                    )
                    .child(div().flex().gap(px(4.)).children(modes))
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .items_start()
                            .when(!duration, |row| {
                                row.child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .debug_selector(|| "sidebar-snooze-calendar".into())
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(tokens.text_secondary)
                                                .child("Date"),
                                        )
                                        .child(DatePicker::new(&dialog.date).number_of_months(1)),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .child(div().text_sm().text_color(tokens.text_secondary).child(
                                        if duration {
                                            "Snooze for"
                                        } else {
                                            "Time (local)"
                                        },
                                    ))
                                    .child(sidebar_input(&dialog.input, tokens).cleanable(false)),
                            )
                            .when(duration, |row| {
                                row.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(tokens.text_secondary)
                                                .child("Unit"),
                                        )
                                        .child(
                                            div().flex().flex_wrap().gap(px(4.)).children(
                                                [
                                                    (SidebarSnoozeUnit::Minutes, "Minutes"),
                                                    (SidebarSnoozeUnit::Hours, "Hours"),
                                                    (SidebarSnoozeUnit::Days, "Days"),
                                                ]
                                                .into_iter()
                                                .map(|(unit, label)| {
                                                    Button::new(label)
                                                        .small()
                                                        .selected(dialog.unit == unit)
                                                        .label(label)
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                if let Some(dialog) = this
                                                                    .sidebar_custom_snooze
                                                                    .as_mut()
                                                                {
                                                                    dialog.unit = unit;
                                                                    dialog.invalid = false;
                                                                    dialog.input.update(
                                                                        cx,
                                                                        |input, cx| {
                                                                            input.focus(window, cx)
                                                                        },
                                                                    );
                                                                    cx.notify();
                                                                }
                                                            },
                                                        ))
                                                }),
                                            ),
                                        ),
                                )
                            }),
                    )
                    .when(dialog.invalid, |panel| {
                        panel.child(
                            div()
                                .id("sidebar-custom-snooze-error")
                                .debug_selector(|| "sidebar-custom-snooze-error".into())
                                .text_sm()
                                .text_color(tokens.block_failure)
                                .child(if duration {
                                    "Enter a positive duration."
                                } else {
                                    "Choose a future date and enter a time (HH:MM)."
                                }),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("sidebar-custom-snooze-cancel")
                                    .outline()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.finish_sidebar_custom_snooze(false, window, cx)
                                    })),
                            )
                            .child(
                                Button::new("sidebar-custom-snooze-confirm")
                                    .primary()
                                    .label("Snooze")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.finish_sidebar_custom_snooze(true, window, cx)
                                    })),
                            ),
                    ),
            )
    }
}
