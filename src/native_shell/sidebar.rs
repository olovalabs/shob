use super::color;
use crate::AppState;
use nsh_core::prelude::{view as panel, *};

#[derive(Clone, PartialEq)]
pub(crate) struct Presentation {
    background: gpui::Hsla,
    foreground: gpui::Hsla,
    muted: gpui::Hsla,
    border: gpui::Hsla,
    hover: gpui::Hsla,
    active: gpui::Hsla,
    update_pending: bool,
    has_projects: bool,
    undo: Option<(usize, u64)>,
    integrations: Option<Integrations>,
    monitor: Option<Monitor>,
}

#[derive(Clone, PartialEq)]
struct Integrations {
    feedback: gpui::SharedString,
    background: gpui::Hsla,
    hover: gpui::Hsla,
}

#[derive(Clone, Copy, PartialEq)]
struct Monitor {
    snapshot: crate::system_detection::Snapshot,
    #[cfg(target_os = "linux")]
    volume: u8,
    primary: gpui::Hsla,
    secondary: gpui::Hsla,
    muted: gpui::Hsla,
    border: gpui::Hsla,
    background: gpui::Hsla,
    shadow: gpui::Hsla,
}

impl AppState {
    pub(crate) fn sidebar_presentation_layout(&self, tokens: crate::ThemeTokens) -> Presentation {
        Presentation {
            background: tokens.sidebar_bg,
            foreground: tokens.sidebar_fg,
            muted: tokens.sidebar_muted,
            border: tokens.sidebar_border,
            hover: tokens.sidebar_item_hover,
            active: tokens.sidebar_item_active,
            update_pending: self.update_state.needs_attention(),
            has_projects: !self.projects.is_empty(),
            undo: self
                .sidebar_snooze_undo
                .as_ref()
                .map(|undo| (undo.threads.len(), undo.expires_ms)),
            integrations: self.integration_panel_visible.then(|| Integrations {
                feedback: self.integration_feedback.clone(),
                background: tokens.card_bg,
                hover: tokens.card_hover,
            }),
            monitor: self.system_monitor_open.then_some(Monitor {
                snapshot: self.system_snapshot,
                #[cfg(target_os = "linux")]
                volume: self.settings.app_volume,
                primary: tokens.text_primary,
                secondary: tokens.text_secondary,
                muted: tokens.text_muted,
                border: tokens.border,
                background: tokens.card_bg,
                shadow: tokens.shadow,
            }),
        }
    }
}

pub(super) enum Action {
    UndoSnooze(u64),
    EnableIntegrations,
}

impl Action {
    pub(super) fn apply(
        self,
        state: &mut AppState,
        _: &mut gpui::Window,
        cx: &mut gpui::Context<AppState>,
    ) {
        match self {
            Self::UndoSnooze(expires) => {
                if state
                    .sidebar_snooze_undo
                    .as_ref()
                    .is_some_and(|undo| undo.expires_ms == expires)
                {
                    state.undo_sidebar_snooze(cx);
                }
            }
            Self::EnableIntegrations => {
                if state.integration_panel_visible {
                    state.enable_agent_integrations(cx);
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Slot {
    DrawerBackdrop,
    Toggle,
    History,
    Search,
    Filter,
    NewThread,
    Threads,
    Settings,
    DrawerUndo,
    Monitor,
    MonitorBackdrop,
    #[cfg(target_os = "linux")]
    Volume,
    DrawerEnable,
    Resize,
}

impl Slot {
    pub(super) const ALL: [Self; 13 + cfg!(target_os = "linux") as usize] = [
        Self::DrawerBackdrop,
        Self::Toggle,
        Self::History,
        Self::Search,
        Self::Filter,
        Self::NewThread,
        Self::Threads,
        Self::Settings,
        Self::DrawerUndo,
        Self::Monitor,
        Self::MonitorBackdrop,
        #[cfg(target_os = "linux")]
        Self::Volume,
        Self::DrawerEnable,
        Self::Resize,
    ];

    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::DrawerBackdrop => "shob.sidebar.drawer-backdrop",
            Self::Toggle => "shob.sidebar.toggle",
            Self::History => "shob.sidebar.history",
            Self::Search => "shob.sidebar.search",
            Self::Filter => "shob.sidebar.filter",
            Self::NewThread => "shob.sidebar.new-thread",
            Self::Threads => "shob.sidebar.threads",
            Self::Settings => "shob.sidebar.settings",
            Self::DrawerUndo => "shob.sidebar.drawer-undo",
            Self::Monitor => "shob.sidebar.monitor",
            Self::MonitorBackdrop => "shob.sidebar.monitor-backdrop",
            #[cfg(target_os = "linux")]
            Self::Volume => "shob.sidebar.volume",
            Self::DrawerEnable => "shob.sidebar.drawer-enable",
            Self::Resize => "shob.sidebar.resize",
        }
    }

    fn widget(self) -> NativeView {
        native(self.name()).key(self.name())
    }

    fn icon(self) -> NativeView {
        self.widget().size(px(28.)).flex_shrink_0()
    }

    pub(super) fn render(
        self,
        state: &mut AppState,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<AppState>,
    ) -> gpui::AnyElement {
        use gpui::{InteractiveElement, IntoElement, ParentElement, Styled, div};
        let tokens = state.tokens(cx);
        let content = match self {
            Self::DrawerBackdrop => return div().size_full().occlude().into_any_element(),
            Self::MonitorBackdrop => {
                return div()
                    .debug_selector(|| "system-monitor-panel".into())
                    .size_full()
                    .occlude()
                    .into_any_element();
            }
            Self::Resize => return state.render_sidebar_resize_handle(tokens, cx),
            Self::Toggle => state.render_sidebar_toggle(true, tokens, cx),
            Self::History => state
                .render_navigation_buttons(tokens, cx)
                .into_any_element(),
            Self::Search => state
                .render_sidebar_search(tokens, cx)
                .w_full()
                .into_any_element(),
            Self::Filter => state.render_sidebar_project_filter(tokens, cx),
            Self::NewThread => state.render_new_thread_button(
                "sidebar-new-thread",
                crate::SidebarTooltipSide::Top,
                tokens,
                cx,
            ),
            // Focus, drag/reorder, animated row bounds and scroll-to-selection share a viewport.
            Self::Threads => {
                return state
                    .render_sidebar_thread_list(tokens, window.is_a11y_active(), cx)
                    .id("sidebar-root")
                    .debug_selector(|| "sidebar".into())
                    .track_focus(&state.sidebar_focus)
                    .tab_stop(false)
                    .h_full()
                    .text_color(tokens.sidebar_fg)
                    .into_any_element();
            }
            Self::Settings => state.render_sidebar_settings_button(false, tokens, cx),
            Self::DrawerUndo => div()
                .w_full()
                .flex()
                .justify_end()
                .children(
                    state
                        .sidebar_snooze_undo
                        .as_ref()
                        .map(|undo| state.render_sidebar_snooze_undo(undo, tokens, cx)),
                )
                .into_any_element(),
            Self::Monitor => state.render_sidebar_monitor_button(false, tokens, cx),
            #[cfg(target_os = "linux")]
            Self::Volume => state.render_volume_controls(tokens, cx).into_any_element(),
            Self::DrawerEnable => state
                .render_enable_integrations_button(tokens, cx)
                .into_any_element(),
        };
        let focus = state
            .sidebar_presentation
            .control_focus
            .entry(self.name())
            .or_insert_with(|| cx.focus_handle().tab_stop(false));
        div()
            .id(self.name())
            .track_focus(focus)
            .size_full()
            .flex()
            .flex_col()
            .justify_center()
            .text_color(tokens.sidebar_fg)
            .child(content)
            .into_any_element()
    }
}

pub(super) fn view(layout: &super::Layout) -> impl IntoElement + use<> {
    let sidebar = &layout.sidebar;
    let drawer = layout.drawer_width > 0.;
    let title = panel()
        .w_full()
        .h(px(f32::from(crate::SIDEBAR_CHROME_HEIGHT)))
        .flex_row()
        .items_center()
        .pl(px(9.))
        .pr(px(12.))
        .gap(px(4.))
        .child(Slot::Toggle.icon())
        .child(text("Shob").text_sm().font_weight(FontWeight::MEDIUM))
        .child(Slot::History.widget().w(px(56.)).h(px(28.)));
    let header = panel()
        .test_id("sidebar-header")
        .w_full()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .p(px(8.))
        .gap(px(4.))
        .child(Slot::Search.widget().flex_1().min_w(px(0.)).h(px(32.)))
        .child(
            panel()
                .flex_row()
                .flex_shrink_0()
                .child(sidebar.has_projects.then(|| Slot::Filter.icon()))
                .child(Slot::NewThread.icon()),
        );
    let indicator = |slot: Slot, active| {
        slot.icon().when(active, |icon| {
            icon.rounded(px(6.)).bg(color(sidebar.active))
        })
    };
    let footer = panel()
        .test_id("sidebar-footer")
        .w_full()
        .h(px(44.))
        .flex_row()
        .items_center()
        .gap(px(4.))
        .px(px(8.))
        .child(indicator(Slot::Settings, sidebar.update_pending))
        .child(sidebar.snooze_area(drawer))
        .child(indicator(Slot::Monitor, sidebar.monitor.is_some()));
    panel()
        .test_id("sidebar")
        .role(AccessibilityRole::Navigation)
        .label("Threads")
        .relative()
        .size_full()
        .flex_col()
        .bg(color(sidebar.background))
        .text_color(color(sidebar.foreground))
        .border_r_1()
        .border_color(color(sidebar.border))
        // A native pane below a drawer otherwise receives presses through its gaps.
        .child(drawer.then(|| Slot::DrawerBackdrop.widget().absolute().inset(px(0.))))
        .child(
            panel()
                .test_id("sidebar-actions")
                .relative()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .child(title)
                .child(header)
                .child(Slot::Threads.widget().w_full().min_h(px(0.)).flex_1())
                .child(footer)
                .child(sidebar.monitor.map(Monitor::view)),
        )
        .child(
            sidebar
                .integrations
                .as_ref()
                .map(|info| sidebar.integration_panel(info, drawer)),
        )
        .child((!drawer).then(|| {
            Slot::Resize
                .widget()
                .absolute()
                .top(px(0.))
                .right(px(-1.))
                .h_full()
                .w(px(f32::from(crate::SIDEBAR_RESIZE_HANDLE_WIDTH)))
        }))
}

impl Presentation {
    fn snooze_area(&self, drawer: bool) -> View {
        let space = panel()
            .flex_row()
            .flex_1()
            .min_w(px(0.))
            .items_center()
            .justify_end();
        let Some((count, expires)) = self.undo else {
            return space;
        };
        // The drawer's pointer shield also blocks NSH presses, so its actions use GPUI hitboxes.
        if drawer {
            return space.child(Slot::DrawerUndo.widget().w_full().h(px(28.)));
        }
        let label = if count == 1 {
            text("Snoozed")
        } else {
            text(format!("{count} snoozed"))
        };
        space
            .gap(px(4.))
            .text_xs()
            .child(label.min_w(px(0.)).truncate().text_color(color(self.muted)))
            .child(
                panel()
                    .test_id("sidebar-snooze-undo")
                    .role(AccessibilityRole::Button)
                    .label("Undo snooze")
                    .focusable(true)
                    .cursor_pointer()
                    .flex_shrink_0()
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(4.))
                    .hover(|s| s.bg(color(self.hover)))
                    .on_press(move || {
                        super::dispatch(super::Action::Sidebar(Action::UndoSnooze(expires)))
                    })
                    .child(text("Undo")),
            )
    }

    fn integration_panel(&self, info: &Integrations, drawer: bool) -> View {
        panel()
            .w_full()
            .flex_col()
            .px(px(12.))
            .py(px(10.))
            .border_t_1()
            .border_color(color(self.border))
            .gap(px(7.))
            .text_size(px(10.))
            .text_color(color(self.muted))
            .child(
                text("Agent integrations")
                    .text_size(px(12.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(color(self.foreground)),
            )
            .child(
                text("Claude Code · Codex · OpenCode · Pi · Oh My Pi · Command Code")
                    .text_size(px(10.5)),
            )
            .child(text("Versions and hook trust: shob integration doctor"))
            .child(
                text(info.feedback.to_string())
                    .accessibility_live_region(|| nsh_core::LiveRegion::Polite),
            )
            .when(drawer, |p| {
                p.child(Slot::DrawerEnable.widget().h(px(29.)).w_full())
            })
            .when(!drawer, |p| {
                p.child(
                    panel()
                        .test_id("enable-agent-integrations")
                        .role(AccessibilityRole::Button)
                        .focusable(true)
                        .cursor_pointer()
                        .w_full()
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(color(info.background))
                        .hover(|s| s.bg(color(info.hover)))
                        .items_center()
                        .on_press(|| {
                            super::dispatch(super::Action::Sidebar(Action::EnableIntegrations))
                        })
                        .child(
                            text("Enable local integrations")
                                .text_size(px(11.))
                                .text_color(color(self.foreground)),
                        ),
                )
            })
    }
}

impl Monitor {
    fn row(&self, label: &'static str, value: String, detail: Option<String>) -> View {
        panel()
            .w_full()
            .flex_col()
            .gap(px(5.))
            .child(
                panel()
                    .flex_row()
                    .items_center()
                    .text_size(px(12.))
                    .child(text(label).flex_1().text_color(color(self.secondary)))
                    .child(text(value).font_weight(FontWeight::MEDIUM)),
            )
            .child(detail.map(|line| text(line).text_size(px(10.)).text_color(color(self.muted))))
    }

    fn view(self) -> View {
        let monitor = panel()
            .key("system-monitor-panel")
            .absolute()
            .bottom(px(46.))
            .right(px(8.))
            .w(px(230.))
            .max_w(relative(0.95))
            .p(px(14.))
            .rounded(px(10.))
            .border_1()
            .border_color(color(self.border))
            .bg(color(self.background))
            .shadow_md()
            .shadow_color(color(self.shadow))
            .text_color(color(self.primary))
            .flex_col()
            .gap(px(12.))
            .child(Slot::MonitorBackdrop.widget().absolute().inset(px(0.)))
            .child(
                panel()
                    .flex_row()
                    .items_center()
                    .child(
                        text("System monitor")
                            .flex_1()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        text("LIVE")
                            .text_size(px(10.))
                            .text_color(color(self.muted)),
                    ),
            )
            .child(
                crate::sidebar_monitor_rows(self.snapshot)
                    .map(|(k, v, detail)| self.row(k, v, detail)),
            );
        #[cfg(target_os = "linux")]
        let monitor = monitor.child(
            panel()
                .flex_col()
                .w_full()
                .gap(px(4.))
                .border_t_1()
                .border_color(color(self.border))
                .pt(px(10.))
                .child(self.row(
                    "Shob volume",
                    crate::sidebar_monitor_percent(Some(self.volume)),
                    None,
                ))
                .child(Slot::Volume.widget().w_full().h(px(24.))),
        );
        monitor
    }
}
