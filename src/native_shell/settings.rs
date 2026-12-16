use std::sync::Arc;

use gpui::{App, Context, Window};
use nsh_core::element::{ImageSrc, view as panel};
use nsh_core::prelude::*;

use super::color;
use crate::local_storage::{Category, format_bytes};
use crate::{
    AcpTab, AppState, BrowserInstallState, PaletteScheme, SettingsSection as Section, SettingsSize,
    SettingsUpdate, Shortcut, ThemePreference, ThemeTokens,
};

#[derive(Clone, Copy, Debug)]
pub(super) enum Slot {
    Titlebar,
    Search,
    Filter,
    AgentManager,
    VoiceManager,
}

impl Slot {
    pub(super) const ALL: [Self; 5] = [
        Self::Titlebar,
        Self::Search,
        Self::Filter,
        Self::AgentManager,
        Self::VoiceManager,
    ];

    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Titlebar => "shob.settings.titlebar",
            Self::Search => "shob.settings.search",
            Self::Filter => "shob.settings.filter",
            Self::AgentManager => "shob.settings.agent-manager",
            Self::VoiceManager => "shob.settings.voice-manager",
        }
    }

    fn element(self) -> NativeView {
        native(self.name()).key(self.name())
    }

    pub(super) fn render(
        self,
        state: &mut AppState,
        window: &mut Window,
        cx: &mut Context<AppState>,
    ) -> gpui::AnyElement {
        use gpui::{
            IntoElement as _, ParentElement as _, Styled as _, prelude::FluentBuilder as _,
        };
        let size = SettingsSize::new(window);
        match self {
            Self::Titlebar => state
                .render_settings_titlebar(size.compact, cx)
                .into_any_element(),
            Self::Search => state
                .render_settings_search(cx)
                .when(state.settings_matches(cx) == 0, |search| {
                    search
                        .gap(gpui::px(if size.compact { 6.0 } else { 15.0 }))
                        .child(state.render_settings_empty(cx))
                })
                .into_any_element(),
            Self::Filter => state.render_settings_filter(),
            Self::AgentManager | Self::VoiceManager => state.render_settings_widget(size, cx),
        }
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct Snapshot(Arc<Settings>);

#[derive(PartialEq)]
struct Settings {
    size: SettingsSize,
    tokens: ThemeTokens,
    section: Section,
    matches: u16,
    update_available: bool,
    content: Content,
}

#[derive(PartialEq)]
enum Content {
    Appearance(ThemePreference, [Preview; 2]),
    Themes(PaletteScheme, [Preview; 2]),
    Restore([(&'static str, &'static str, &'static str, bool); 4]),
    Archive(Vec<(usize, usize, usize, String)>),
    Storage(Storage),
    Browser(Option<String>, Option<(&'static str, Action)>),
    Updates(SettingsUpdate),
    Skills(Skills),
    Shortcuts(Shortcuts),
    Acp(AcpTab),
    Voice,
}

#[derive(PartialEq)]
struct Preview {
    pane: gpui::Hsla,
    sidebar: gpui::Hsla,
    line: gpui::Hsla,
    accent: gpui::Hsla,
    primary: gpui::Hsla,
}

const MODES: [gpui_component::ThemeMode; 2] = [
    gpui_component::ThemeMode::Light,
    gpui_component::ThemeMode::Dark,
];

impl Snapshot {
    pub(crate) fn new(state: &AppState, window: &Window, cx: &App, tokens: ThemeTokens) -> Self {
        let previews = || {
            MODES.map(|mode| {
                let t = state
                    .settings
                    .theme_colors
                    .tokens(mode, state.palette_scheme);
                Preview {
                    pane: t.pane_bg,
                    sidebar: t.sidebar_bg,
                    line: t.text_primary.opacity(0.12),
                    accent: t.model_picker_accent,
                    primary: t.primary_btn_bg,
                }
            })
        };
        let section = state.settings_section;
        let content = match section {
            Section::Appearance => Content::Appearance(state.theme_preference, previews()),
            Section::Themes => Content::Themes(state.palette_scheme, previews()),
            Section::Restore => Content::Restore(state.restore_options()),
            Section::Archive => Content::Archive(
                state
                    .sidebar_archived_thread_refs()
                    .into_iter()
                    .map(|(project, session, title)| {
                        let id = state.projects[project].sessions[session].id;
                        (project, session, id, title)
                    })
                    .collect(),
            ),
            Section::Storage => Content::Storage(Storage::new(state)),
            Section::Browser => {
                use BrowserInstallState::*;
                let native = crate::browser_automation::SUPPORTED;
                let message = (!native
                    || matches!(state.browser_install, Installed(..) | Removing))
                .then(|| state.browser_message());
                let action = match state.browser_install {
                    Installed(..) => Some(("Remove helper", Action::RemoveBrowser)),
                    NotInstalled if !native => Some(("Install browser", Action::InstallBrowser)),
                    Failed(_) if !native => Some(("Try again", Action::InstallBrowser)),
                    _ => None,
                };
                Content::Browser(message, action)
            }
            Section::Updates => Content::Updates(state.settings_update(&tokens)),
            Section::Skills => Content::Skills(Skills::new(state, cx)),
            Section::Shortcuts => Content::Shortcuts(Shortcuts::new(state, cx)),
            Section::Acp => Content::Acp(state.acp_tab),
            Section::Voice => Content::Voice,
        };
        Self(Arc::new(Settings {
            size: SettingsSize::new(window),
            tokens,
            section,
            matches: state.settings_matches(cx),
            update_available: state.update_state.needs_attention(),
            content,
        }))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Action {
    Select(Section),
    Acp(AcpTab),
    Appearance(ThemePreference),
    Palette(PaletteScheme),
    OpenTheme,
    ReloadTheme,
    ToggleRestore(&'static str),
    RestoreThread(usize, usize, usize),
    InstallBrowser,
    RemoveBrowser,
    Update(&'static str),
    Releases,
    RefreshSkills,
    ReloadShortcuts,
    ResetShortcuts,
    Record(Shortcut, bool),
    Unbind(Shortcut),
    Reset(Shortcut),
    OpenFolder,
    RefreshStorage,
    Expand(Category),
    Clear(bool),
    CancelClear,
    RemoveFile(Category, usize, u64, bool),
    CancelRemove,
}

impl Action {
    fn send(self) {
        super::dispatch(super::Action::Settings(self));
    }

    pub(super) fn apply(self, s: &mut AppState, window: &mut Window, cx: &mut Context<AppState>) {
        if s.active_view != crate::ActiveView::Settings {
            return;
        }
        match self {
            Self::Select(section) => s.select_settings_section(section, window, cx),
            Self::Acp(tab) => {
                s.acp_tab = tab;
                cx.notify();
            }
            Self::Appearance(pref) => s.set_theme_preference(pref, Some(window), cx),
            Self::Palette(scheme) => s.set_palette_scheme(scheme, Some(window), cx),
            Self::OpenTheme => AppState::open_theme_settings(),
            Self::ReloadTheme => s.reload_theme_settings(window, cx),
            Self::ToggleRestore(id) => s.toggle_restore_option(id, cx),
            Self::RestoreThread(project, session, id) => {
                if s.projects
                    .get(project)
                    .and_then(|p| p.sessions.get(session))
                    .is_some_and(|t| t.id == id)
                {
                    s.restore_sidebar_thread(project, session, cx);
                }
            }
            Self::InstallBrowser => s.install_browser(cx),
            Self::RemoveBrowser => s.remove_browser(cx),
            Self::Update(label) => {
                if s.settings_update(&s.tokens(cx)).action == Some(label) {
                    s.activate_update(window, cx);
                }
            }
            Self::Releases => cx.open_url(crate::updater::RELEASES),
            Self::RefreshSkills => s.refresh_skills(cx),
            Self::ReloadShortcuts => s.reload_shortcut_settings(cx),
            Self::ResetShortcuts => {
                s.settings.keybinds.clear();
                s.apply_shortcut_edits(cx);
            }
            Self::Record(command, extend) => {
                let recording = s
                    .shortcuts_ui
                    .recording
                    .as_ref()
                    .is_some_and(|(target, _)| *target == command);
                s.stop_shortcut_recording();
                if !recording {
                    s.settings_focus.focus(window, cx);
                    s.shortcut_map.cancel();
                    let prefix = if extend {
                        s.shortcut_map.display(command)
                    } else {
                        String::new()
                    };
                    s.shortcuts_ui.recording = Some((command, prefix));
                }
                cx.notify();
            }
            Self::Unbind(command) => s.edit_shortcut(command, Some("none".into()), cx),
            Self::Reset(command) => s.edit_shortcut(command, None, cx),
            Self::OpenFolder => s.open_data_folder(cx),
            Self::RefreshStorage => s.update_local_storage(None, cx),
            Self::Expand(category) => {
                let storage = &mut s.local_storage;
                storage.expanded = (storage.expanded != Some(category)).then_some(category);
                storage.confirm = None;
                cx.notify();
            }
            Self::CancelClear => {
                s.clear_data_confirm = false;
                s.settings_focus.focus(window, cx);
                cx.notify();
            }
            Self::Clear(confirm) => {
                // A second press on a stale frame must never count as confirmation.
                if s.settings_section == Section::Storage && s.clear_data_confirm == confirm {
                    s.settings_focus.focus(window, cx);
                    s.clear_saved_data(cx);
                }
            }
            Self::CancelRemove => {
                s.local_storage.confirm = None;
                s.settings_focus.focus(window, cx);
                cx.notify();
            }
            Self::RemoveFile(category, index, revision, confirm) => {
                let storage = &mut s.local_storage;
                if s.settings_section != Section::Storage
                    || storage.revision != revision
                    || storage.expanded != Some(category)
                    || storage.busy
                    || s.clear_data_running
                {
                    return;
                }
                if confirm {
                    s.settings_focus.focus(window, cx);
                    s.update_local_storage(Some((category, index)), cx);
                } else {
                    s.clear_data_confirm = false;
                    storage.confirm = Some((category, index));
                    cx.notify();
                }
            }
        }
    }
}

pub(super) fn view(layout: &super::Layout) -> impl IntoElement + use<> {
    let settings = &layout.settings.as_ref().expect("settings page").0;
    let body = if settings.size.compact {
        panel().flex_col()
    } else {
        panel().flex_row()
    };
    panel()
        .size_full()
        .flex_col()
        .text_color(color(settings.tokens.text_primary))
        .child(
            Slot::Titlebar
                .element()
                .w_full()
                .h(px(42.0))
                .flex_shrink_0(),
        )
        .child(
            body.flex_1()
                .min_h(px(0.0))
                .child(settings.navigation())
                .child(settings.page()),
        )
}

impl Settings {
    fn navigation(&self) -> View {
        let t = &self.tokens;
        let compact = self.size.compact;
        let padding = if compact { 6.0 } else { 15.0 };
        let mut rail = panel()
            .test_id("settings-navigation")
            .role(AccessibilityRole::Navigation)
            .label("Settings")
            .flex_shrink_0()
            .bg(color(t.sidebar_bg))
            .border_color(color(t.sidebar_border))
            .child(
                panel()
                    .flex_none()
                    .gap(px(10.0))
                    .px(px(10.0))
                    .py(px(padding))
                    .when(!compact, |header| {
                        header.child(
                            text("Settings")
                                .pl(px(8.0))
                                .text_size(px(17.0))
                                .line_height(px(22.0))
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                    })
                    .child(Slot::Search.element().w_full().h(px(if self.matches == 0 {
                        64.0 + padding
                    } else {
                        32.0
                    }))),
            );
        let groups = Section::GROUPS.into_iter().filter_map(|(group, sections)| {
            let mut links = sections
                .iter()
                .copied()
                .filter(|s| self.matches & (1 << *s as u8) != 0)
                .peekable();
            links.peek()?;
            Some((group, links))
        });
        if compact {
            rail = rail.w_full().border_b_1();
            if self.matches != 0 {
                rail = rail.child(
                    panel()
                        .grid()
                        .grid_cols(3u16)
                        .gap(px(3.0))
                        .px(px(10.0))
                        .pb(px(8.0))
                        .children(
                            groups
                                .flat_map(|(_, sections)| sections)
                                .map(|section| self.link(section)),
                        ),
                );
            }
            rail
        } else {
            rail.w(px(f32::from(crate::SETTINGS_NAV_WIDTH)))
                .h_full()
                .border_r_1()
                .child(
                    scroll().flex_1().min_h(px(0.0)).child(
                        panel()
                            .gap(px(16.0))
                            .px(px(10.0))
                            .pb(px(14.0))
                            .children(groups.map(|(label, sections)| {
                                panel()
                                    .key(label)
                                    .gap(px(1.0))
                                    .flex_none()
                                    .child(
                                        text(label)
                                            .pl(px(9.0))
                                            .pb(px(5.0))
                                            .text_size(px(12.0))
                                            .line_height(px(18.0))
                                            .text_color(color(t.sidebar_section_header)),
                                    )
                                    .children(sections.map(|section| self.link(section)))
                            })),
                    ),
                )
        }
    }

    fn link(&self, section: Section) -> View {
        let t = &self.tokens;
        let compact = self.size.compact;
        let page = section.page();
        let selected = self.section == section;
        let foreground = if selected {
            t.sidebar_item_active_fg
        } else {
            t.sidebar_fg
        };
        let icon = if selected {
            foreground
        } else {
            t.text_secondary
        };
        panel()
            .key(page.id)
            .test_id(page.id)
            .role(AccessibilityRole::Button)
            .label(page.title)
            .accessibility_state(AccessibilityState {
                selected,
                ..Default::default()
            })
            .flex_row()
            .items_center()
            .min_w(px(0.0))
            .h(px(if compact { 30.0 } else { 32.0 }))
            .gap(px(if compact { 7.0 } else { 9.0 }))
            .px(px(8.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(transparent_black())
            .cursor_pointer()
            .when(selected, |link| link.bg(color(t.sidebar_item_active)))
            .when(!selected, |link| {
                link.hover(|style| style.bg(color(t.sidebar_item_hover)))
            })
            .focus_visible(|style| style.border_color(color(t.ring)))
            .child(
                svg(ImageSrc::svg_markup(page.icon.markup))
                    .size(px(16.0))
                    .flex_shrink_0()
                    .text_color(color(icon)),
            )
            .child(
                text(section.label(compact))
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .line_height(px(18.0))
                    .text_size(px(if compact { 12.0 } else { 13.0 }))
                    .text_color(color(foreground)),
            )
            .when(
                section == Section::Updates && self.update_available,
                |link| {
                    link.child(
                        panel()
                            .size(px(6.0))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(color(t.ring)),
                    )
                },
            )
            .on_press(move || Action::Select(section).send())
    }

    fn page(&self) -> View {
        let page = self.section.page();
        let t = &self.tokens;
        let (x, y) = if self.size.compact {
            (16.0, 20.0)
        } else {
            (28.0, 30.0)
        };
        let column = || panel().w_full().max_w(px(800.0)).px(px(x));
        let header = panel()
            .gap(px(5.0))
            .child(
                text(page.title)
                    .role(AccessibilityRole::Header)
                    .text_size(px(25.0))
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .when(!page.description.is_empty(), |header| {
                header.child(muted(t, page.description, 13.0))
            });
        let root = panel()
            .key(page.id)
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden();
        let content = match &self.content {
            Content::Appearance(preference, previews) => self.appearance(*preference, previews),
            Content::Themes(scheme, previews) => self.themes(*scheme, previews),
            Content::Restore(options) => {
                card(t).children(options.iter().map(|&(id, title, description, on)| {
                    panel()
                        .key(id)
                        .test_id(id)
                        .role(AccessibilityRole::Switch)
                        .label(title)
                        .accessibility_description(description)
                        .accessibility_state(AccessibilityState {
                            checked: Some(if on {
                                nsh_core::Checked::True
                            } else {
                                nsh_core::Checked::False
                            }),
                            ..Default::default()
                        })
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .px(px(14.0))
                        .py(px(10.0))
                        .border_b_1()
                        .border_color(color(t.card_border))
                        .cursor_pointer()
                        .focus_visible(|style| style.bg(color(t.card_hover)))
                        .child(
                            panel()
                                .flex_1()
                                .min_w(px(0.0))
                                .gap(px(2.0))
                                .child(
                                    text(title)
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(muted(t, description, 11.0)),
                        )
                        .child(
                            panel()
                                .w(px(34.0))
                                .h(px(20.0))
                                .flex_shrink_0()
                                .flex_row()
                                .items_center()
                                .when(on, |switch| switch.justify_end())
                                .p(px(2.0))
                                .rounded_full()
                                .bg(color(if on { t.ring } else { t.pill_inactive_bg }))
                                .child(
                                    panel()
                                        .size(px(16.0))
                                        .rounded_full()
                                        .bg(color(t.text_primary)),
                                ),
                        )
                        .on_press(move || Action::ToggleRestore(id).send())
                }))
            }
            Content::Archive(threads) => card(t)
                .test_id("archived-threads")
                .when(threads.is_empty(), |list| {
                    list.child(muted(t, "No archived threads yet.", 13.0).p(px(16.0)))
                })
                .children(threads.iter().map(|&(project, session, id, ref title)| {
                    panel()
                        .key(id.to_string())
                        .test_id("archived-thread")
                        .flex_row()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(12.0))
                        .py(px(7.0))
                        .border_t_1()
                        .border_color(color(t.card_border))
                        .child(
                            text(title.clone())
                                .flex_1()
                                .min_w(px(0.0))
                                .truncate()
                                .text_size(px(12.0)),
                        )
                        .child(
                            button(t, "Restore", Action::RestoreThread(project, session, id))
                                .text_size(px(11.0)),
                        )
                })),
            Content::Updates(update) => updates(t, update),
            Content::Browser(message, action) => browser(t, message.as_ref(), *action),
            Content::Storage(storage) => storage.view(t),
            Content::Skills(skills) => skills.view(t, self.size.narrow),
            Content::Shortcuts(shortcuts) => shortcuts.view(t, self.size.narrow),
            Content::Acp(_) | Content::Voice => {
                let slot = if self.section == Section::Acp {
                    Slot::AgentManager
                } else {
                    Slot::VoiceManager
                };
                let mut head = panel()
                    .pt(px(y))
                    .flex_shrink_0()
                    .gap(px(16.0))
                    .child(header);
                if let Content::Acp(tab) = &self.content {
                    head = head.child(acp_tabs(t, *tab));
                }
                return root.items_center().child(
                    column()
                        .flex_1()
                        .min_h(px(0.0))
                        .child(head)
                        .child(slot.element().w_full().flex_1().min_h(px(0.0))),
                );
            }
        };
        root.child(
            scroll().size_full().child(
                panel().w_full().items_center().child(
                    column()
                        .py(px(y))
                        .gap(px(22.0))
                        .child(header)
                        .child(content),
                ),
            ),
        )
    }
}

fn acp_tabs(t: &ThemeTokens, current: AcpTab) -> View {
    panel()
        .test_id("acp-tabs")
        .role(AccessibilityRole::Tablist)
        .label("ACP settings")
        .flex_row()
        .items_center()
        .gap(px(18.0))
        .border_b_1()
        .border_color(color(t.card_border))
        .children(
            [
                (AcpTab::Agents, "ACP", "acp-tab-agents"),
                (AcpTab::Usage, "Usage", "acp-tab-usage"),
                (AcpTab::Updates, "Updates", "acp-tab-updates"),
            ]
            .map(|(tab, label, id)| {
                let selected = current == tab;
                panel()
                    .key(id)
                    .test_id(id)
                    .role(AccessibilityRole::Tab)
                    .label(label)
                    .accessibility_state(AccessibilityState {
                        selected,
                        ..Default::default()
                    })
                    .relative()
                    .px(px(2.0))
                    .pb(px(9.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color(if selected {
                        t.text_primary
                    } else {
                        t.text_secondary
                    }))
                    .hover(|tab| tab.text_color(color(t.text_primary)))
                    .focus_visible(|tab| tab.bg(color(t.card_hover)))
                    .when(selected, |tab| {
                        tab.child(
                            panel()
                                .absolute()
                                .left(px(0.0))
                                .right(px(0.0))
                                .bottom(px(-1.0))
                                .h(px(2.0))
                                .rounded_full()
                                .bg(color(t.ring)),
                        )
                    })
                    .child(text(label))
                    .on_press(move || Action::Acp(tab).send())
            }),
        )
}

fn muted(t: &ThemeTokens, label: impl IntoReactive<SharedString>, size: f32) -> Text {
    text(label)
        .text_size(px(size))
        .text_color(color(t.text_secondary))
}

fn card(t: &ThemeTokens) -> View {
    panel()
        .rounded(px(8.0))
        .border_1()
        .border_color(color(t.card_border))
        .bg(color(t.card_bg))
        .overflow_hidden()
}

fn button(t: &ThemeTokens, label: impl Into<SharedString>, action: Action) -> View {
    let label = label.into();
    panel()
        .role(AccessibilityRole::Button)
        .label(label.clone())
        .cursor_pointer()
        .items_center()
        .justify_center()
        .px(px(10.0))
        .py(px(5.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(color(t.card_border))
        .text_size(px(12.0))
        .hover(|style| style.bg(color(t.card_hover)))
        .focus_visible(|style| style.border_color(color(t.ring)))
        .disabled_style(|style| style.opacity(0.5))
        .child(text(label))
        .on_press(move || action.send())
}

fn primary(t: &ThemeTokens, label: &'static str, action: Action) -> View {
    button(t, label, action)
        .bg(color(t.primary_btn_bg))
        .text_color(color(t.primary_btn_fg))
        .hover(|style| style.bg(color(t.primary_btn_hover)))
}

impl Settings {
    fn choice(&self, selected: bool, label: &'static str, action: Action) -> View {
        let t = &self.tokens;
        card(t)
            .key(label)
            .role(AccessibilityRole::Button)
            .label(label)
            .accessibility_state(AccessibilityState {
                selected,
                ..Default::default()
            })
            .min_w(px(0.0))
            .rounded(px(10.0))
            .when(selected, |card| card.border_color(color(t.ring)))
            .cursor_pointer()
            .hover(|style| style.bg(color(t.card_hover)))
            .focus_visible(|style| style.border_color(color(t.ring)))
            .on_press(move || action.send())
    }

    fn appearance(&self, current: ThemePreference, previews: &[Preview; 2]) -> View {
        use ThemePreference::*;
        let t = &self.tokens;
        let narrow = self.size.narrow;
        let half = |p: &Preview| {
            let line = color(p.line);
            panel()
                .flex_1()
                .h_full()
                .flex_row()
                .bg(color(p.pane))
                .overflow_hidden()
                .child(
                    panel()
                        .w(px(if narrow { 18.0 } else { 37.0 }))
                        .h_full()
                        .p(px(7.0))
                        .bg(color(p.sidebar))
                        .gap(px(5.0))
                        .children(
                            (0..4).map(|_| panel().h(px(7.0)).w_full().rounded_full().bg(line)),
                        ),
                )
                .child(
                    panel()
                        .flex_1()
                        .min_w(px(0.0))
                        .h_full()
                        .p(px(10.0))
                        .gap(px(6.0))
                        .child(panel().w_full().h(px(8.0)).rounded_full().bg(line))
                        .child(panel().w(relative(0.72)).h(px(6.0)).rounded_full().bg(line))
                        .child(panel().flex_1())
                        .child(
                            panel()
                                .w_full()
                                .h(px(15.0))
                                .rounded(px(4.0))
                                .border_1()
                                .border_color(line)
                                .flex_row()
                                .items_center()
                                .justify_end()
                                .pr(px(3.0))
                                .child(panel().size(px(8.0)).rounded_full().bg(color(p.accent))),
                        ),
                )
        };
        panel().flex_row().gap(px(10.0)).children(
            [
                (System, "theme-option-system", "System"),
                (Light, "theme-option-light", "Light"),
                (Dark, "theme-option-dark", "Dark"),
            ]
            .map(|(pref, id, label)| {
                let selected = current == pref;
                self.choice(selected, label, Action::Appearance(pref))
                    .test_id(id)
                    .flex_1()
                    .p(px(7.0))
                    .child(
                        panel()
                            .w_full()
                            .h(px(if narrow { 72.0 } else { 112.0 }))
                            .flex_row()
                            .rounded(px(6.0))
                            .overflow_hidden()
                            .when(pref != Dark, |card| card.child(half(&previews[0])))
                            .when(pref != Light, |card| card.child(half(&previews[1]))),
                    )
                    .child(
                        text(label)
                            .w_full()
                            .pt(px(5.0))
                            .text_center()
                            .text_size(px(12.0))
                            .text_color(color(if selected {
                                t.text_primary
                            } else {
                                t.text_secondary
                            })),
                    )
            }),
        )
    }

    fn themes(&self, current: PaletteScheme, previews: &[Preview; 2]) -> View {
        let t = &self.tokens;
        let cards = PaletteScheme::ALL.into_iter().map(|scheme| {
            let selected = current == scheme;
            let swatches = MODES.into_iter().zip(previews).map(|(mode, preview)| {
                let (from, to) = if selected {
                    (preview.primary, preview.pane)
                } else {
                    let colors = ThemeTokens::from_mode_with_scheme(mode, scheme);
                    (colors.primary_btn_bg, colors.pane_bg)
                };
                panel()
                    .size(px(36.0))
                    .rounded_full()
                    .border_1()
                    .border_color(color(if selected { t.ring } else { t.card_border }))
                    .bg_linear(deg(135.0))
                    .gradient_from(color(from))
                    .gradient_to(color(to))
            });
            self.choice(selected, scheme.label(), Action::Palette(scheme))
                .test_id(scheme.label())
                .h(px(104.0))
                .p(px(12.0))
                .child(
                    panel()
                        .flex_1()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(10.0))
                        .children(swatches),
                )
                .child(text(scheme.label()).text_size(px(13.0)))
        });
        panel()
            .gap(px(18.0))
            .child(
                panel()
                    .gap(px(10.0))
                    .child(
                        text("Built-in palettes")
                            .text_size(px(16.0))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        panel()
                            .grid()
                            .grid_cols(if self.size.narrow { 2u16 } else { 3u16 })
                            .gap(px(10.0))
                            .children(cards),
                    ),
            )
            .child(
                card(t)
                    .gap(px(8.0))
                    .p(px(14.0))
                    .child(
                        text("Theme settings file")
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(muted(
                        t,
                        "Edit settings.json, save it, then reload to apply your theme.",
                        11.0,
                    ))
                    .child(
                        panel().flex_row().flex_wrap().gap(px(8.0)).children(
                            [
                                (
                                    "open-theme-settings",
                                    "Open settings.json",
                                    Action::OpenTheme,
                                ),
                                ("reload-theme-settings", "Reload theme", Action::ReloadTheme),
                            ]
                            .map(|(id, label, action)| {
                                button(t, label, action)
                                    .test_id(id)
                                    .bg(color(t.secondary_btn_bg))
                                    .text_color(color(t.secondary_btn_fg))
                            }),
                        ),
                    ),
            )
    }
}

fn browser(
    t: &ThemeTokens,
    message: Option<&String>,
    action: Option<(&'static str, Action)>,
) -> View {
    panel().gap(px(12.0))
        .when(crate::browser_automation::SUPPORTED, |page| page.child(muted(t,
            "Agents can use the Browser pane automatically outside Plan Mode. @browser is optional. Shared tabs allow actions without confirmation. The browser engine downloads on first use.", 13.0)))
        .when_some(message, |page, message| page.child(muted(t, message.clone(), 13.0)))
        .when_some(action, |page, (label, action)| {
            if action == Action::InstallBrowser {
                page.child(primary(t, label, action).test_id("browser-install-action"))
            } else {
                page.child(button(t, label, action).test_id("remove-browser-helper"))
                    .child(muted(t, "Chrome for Testing is shared and is not removed.", 12.0))
            }
        })
}

fn updates(t: &ThemeTokens, update: &SettingsUpdate) -> View {
    let status = panel()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            panel()
                .size(px(32.0))
                .flex_shrink_0()
                .rounded(px(7.0))
                .bg(color(update.accent.opacity(0.12)))
                .items_center()
                .justify_center()
                .child(
                    svg(ImageSrc::svg_markup(update.icon.markup))
                        .size(px(17.0))
                        .text_color(color(update.accent)),
                ),
        )
        .child(
            text(update.title)
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD),
        );
    let installed = panel()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .px(px(8.0))
        .py(px(4.0))
        .rounded_full()
        .bg(color(t.card_hover))
        .text_size(px(12.0))
        .child(muted(t, "Installed", 12.0))
        .child(text(env!("CARGO_PKG_VERSION")));
    card(t)
        .rounded(px(10.0))
        .child(
            panel()
                .p(px(16.0))
                .gap(px(12.0))
                .child(
                    panel()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(status)
                        .child(installed),
                )
                .child(muted(t, update.detail.clone(), 13.0)),
        )
        .child(
            panel()
                .flex_row()
                .flex_wrap()
                .gap(px(8.0))
                .px(px(16.0))
                .py(px(12.0))
                .border_t_1()
                .border_color(color(t.card_border))
                .when_some(update.action, |row, label| {
                    row.child(
                        primary(t, label, Action::Update(label)).test_id("shob-update-action"),
                    )
                })
                .child(button(t, "View releases", Action::Releases).test_id("shob-release-notes")),
        )
}

#[derive(PartialEq)]
struct Skills {
    cwd: Option<String>,
    loading: bool,
    message: Option<&'static str>,
    error: Option<String>,
    entries: Vec<(String, String)>,
    limited: bool,
}

impl Skills {
    fn new(state: &AppState, cx: &App) -> Self {
        let skills = &state.skills;
        let query = skills
            .search
            .as_ref()
            .map(|(input, _)| input.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let entries: Vec<_> = skills
            .catalog
            .entries
            .iter()
            .filter(|skill| {
                query.is_empty()
                    || skill.name.to_lowercase().contains(&query)
                    || skill.description.to_lowercase().contains(&query)
            })
            .map(|skill| (format!("/skill:{}", skill.name), skill.description.clone()))
            .collect();
        let message = if skills.cwd.is_none() {
            Some("Open a project or chat to see its available skills.")
        } else if skills.loading.is_some() {
            Some("Loading skills…")
        } else if skills.error.is_some() {
            None
        } else if skills.catalog.entries.is_empty() {
            Some("Shob found no skills for this folder.")
        } else if entries.is_empty() {
            Some("No skills match your search.")
        } else {
            None
        };
        Self {
            cwd: skills.cwd.as_ref().map(|cwd| cwd.display().to_string()),
            loading: skills.loading.is_some(),
            message,
            error: skills.error.clone(),
            entries,
            limited: skills.catalog.limited,
        }
    }

    fn view(&self, t: &ThemeTokens, narrow: bool) -> View {
        panel().gap(px(12.0))
            .child(muted(t, "Type /skill:name in native Agent chat. To add a skill, place a SKILL.md under ~/.agents/skills or a trusted project’s .agents/skills. Start a new chat after changes.", 13.0))
            .when_some(self.cwd.as_ref(), |page, cwd| page.child(text(cwd.clone()).text_size(px(12.0)).text_color(color(t.text_muted)).truncate()))
            .child(panel().flex_row().flex_wrap().items_center().gap(px(8.0))
                .child(Slot::Filter.element().h(px(28.0)).flex_1().min_w(px(140.0)))
                .child(button(t, "Refresh", Action::RefreshSkills).test_id("skills-refresh").disabled(self.loading || self.cwd.is_none())))
            .when_some(self.error.as_ref(), |page, error| page.child(text(error.clone()).text_size(px(12.0)).text_color(color(t.block_failure))))
            .when_some(self.message, |page, message| page.child(muted(t, message, 13.0)))
            .when(!self.entries.is_empty(), |page| page.child(
                panel().grid().grid_cols(if narrow { 1u16 } else { 2u16 }).gap(px(8.0))
                    .children(self.entries.iter().map(|(name, description)| {
                        card(t).min_w(px(0.0)).gap(px(3.0)).p(px(10.0)).rounded(px(9.0))
                            .child(text(name.clone()).text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).truncate())
                            .child(muted(t, description.clone(), 12.0).number_of_lines(2u32))
                    }))
            ))
            .when(self.limited, |page| page.child(text("Only the first skills are listed. Other skills can still be entered by name.")
                .text_color(color(t.text_muted)).text_size(px(12.0))))
    }
}

#[derive(PartialEq)]
struct Shortcuts {
    rows: Vec<ShortcutRow>,
    busy: bool,
    defaults: bool,
    messages: Vec<String>,
}

#[derive(PartialEq)]
struct ShortcutRow {
    command: Shortcut,
    label: String,
    extend: bool,
    unbound: bool,
    custom: bool,
    message: Option<String>,
}

impl Shortcuts {
    fn new(state: &AppState, cx: &App) -> Self {
        let ui = &state.shortcuts_ui;
        let query = ui
            .search
            .as_ref()
            .map(|input| input.read(cx).value().to_lowercase())
            .unwrap_or_default();
        let rows = crate::shortcuts::COMMANDS
            .iter()
            .copied()
            .filter_map(|command| {
                let binding = state.shortcut_map.display(command);
                if !query.split_whitespace().all(|term| {
                    command.title().to_lowercase().contains(term)
                        || command.id().to_lowercase().contains(term)
                        || command.group().to_lowercase().contains(term)
                        || binding.contains(term)
                }) {
                    return None;
                }
                let chord = ui
                    .recording
                    .as_ref()
                    .filter(|(target, _)| *target == command)
                    .map(|(_, prefix)| prefix.as_str());
                let extend = ui.recent == Some(command)
                    && chord.is_none()
                    && !binding.contains(',')
                    && (1..crate::shortcuts::MAX_STROKES)
                        .contains(&binding.split_whitespace().count());
                let unbound = binding.is_empty();
                let label = match chord {
                    Some("") => "Press a key…".to_owned(),
                    Some(prefix) => format!("{prefix} …"),
                    None if unbound => "Unbound".to_owned(),
                    None => binding,
                };
                Some(ShortcutRow {
                    command,
                    label,
                    extend,
                    unbound,
                    custom: state.settings.keybinds.contains_key(command.id()),
                    message: chord.and(ui.message.as_ref()).cloned(),
                })
            })
            .collect();
        Self {
            rows,
            busy: ui.io_task.is_some(),
            defaults: state.settings.keybinds.is_empty(),
            messages: ui
                .message
                .iter()
                .filter(|_| ui.recording.is_none())
                .chain(&state.shortcut_map.errors)
                .cloned()
                .collect(),
        }
    }

    fn view(&self, t: &ThemeTokens, narrow: bool) -> View {
        let groups = [
            "General",
            "Session",
            "Navigation",
            "Model and agent",
            "Terminal",
            "Prompt",
        ];
        panel().gap(px(14.0))
            .child(muted(t, "Select a shortcut and press a key to set it. Use + to add another key to the chord. Escape cancels; Backspace removes the binding.", 13.0))
            .child(panel().flex_row().items_center().gap(px(8.0)).flex_wrap()
                .child(Slot::Filter.element().h(px(28.0)).flex_1().min_w(px(150.0)))
                .child(button(t, "Reload from file", Action::ReloadShortcuts).test_id("reload-shortcuts").disabled(self.busy))
                .child(button(t, "Reset all", Action::ResetShortcuts).test_id("reset-shortcuts").disabled(self.defaults)))
            .children(self.messages.iter().map(|message| muted(t, message.clone(), 12.0)))
            .when(self.rows.is_empty(), |page| page.child(text("No matching shortcuts").text_color(color(t.text_muted))))
            .children(groups.into_iter().filter_map(|group| {
                let mut rows = self.rows.iter().filter(|row| row.command.group() == group).peekable();
                rows.peek()?;
                Some(panel().key(group).gap(px(4.0))
                    .child(text(group).text_color(color(t.text_secondary)).font_weight(FontWeight::SEMIBOLD))
                    .children(rows.map(|row| row.view(t, narrow))))
            }))
    }
}

impl ShortcutRow {
    fn view(&self, t: &ThemeTokens, narrow: bool) -> View {
        let command = self.command;
        card(t)
            .key(command.id())
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .when(narrow, |row| row.flex_col().items_start())
            .rounded(px(6.0))
            .px(px(10.0))
            .py(px(5.0))
            .child(
                panel()
                    .gap(px(2.0))
                    .text_size(px(13.0))
                    .child(text(command.title()))
                    .when_some(self.message.as_ref(), |row, message| {
                        row.child(muted(t, message.clone(), 12.0))
                    }),
            )
            .child(
                panel()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .flex_wrap()
                    .child(button(
                        t,
                        self.label.clone(),
                        Action::Record(command, false),
                    ))
                    .when(self.extend, |actions| {
                        actions.child(button(t, "+", Action::Record(command, true)))
                    })
                    .when(!self.unbound, |actions| {
                        actions.child(
                            button(t, "Unbind", Action::Unbind(command))
                                .border_color(transparent_black()),
                        )
                    })
                    .when(self.custom, |actions| {
                        actions.child(
                            button(t, "Reset", Action::Reset(command))
                                .border_color(transparent_black()),
                        )
                    }),
            )
    }
}

#[derive(PartialEq)]
struct Storage {
    folder: String,
    total: Option<u64>,
    incomplete: bool,
    feedback: Option<(String, bool)>,
    usage: Vec<Usage>,
    revision: u64,
    busy: bool,
    confirm: Option<(Category, usize)>,
    clearing: bool,
    confirm_clear: bool,
    cleared: bool,
}

#[derive(PartialEq)]
struct Usage {
    category: Category,
    bytes: u64,
    removable: usize,
    files: Option<Vec<(String, u64)>>,
}

impl Storage {
    fn new(state: &AppState) -> Self {
        let storage = &state.local_storage;
        let report = storage.report.as_ref();
        let usage = report
            .into_iter()
            .flat_map(|report| &report.usage)
            .filter(|row| row.bytes != 0 || !row.files.is_empty())
            .map(|row| Usage {
                category: row.category,
                bytes: row.bytes,
                removable: row.removable_count,
                files: (storage.expanded == Some(row.category) && !row.files.is_empty()).then(
                    || {
                        row.files
                            .iter()
                            .map(|file| (file.name(), file.bytes))
                            .collect()
                    },
                ),
            })
            .collect();
        Self {
            folder: crate::paths::data_dir().display().to_string(),
            total: report.map(|report| report.total()),
            incomplete: report.is_some_and(|report| report.incomplete),
            feedback: storage.feedback.clone(),
            usage,
            revision: storage.revision,
            busy: storage.busy || state.clear_data_running,
            confirm: storage.confirm,
            clearing: state.clear_data_running,
            confirm_clear: state.clear_data_confirm,
            cleared: state.workspace_cleared,
        }
    }

    fn view(&self, t: &ThemeTokens) -> View {
        let folder = card(t)
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .px(px(14.0))
            .py(px(10.0))
            .child(
                panel()
                    .gap(px(2.0))
                    .min_w(px(0.0))
                    .flex_1()
                    .child(muted(t, "App data folder", 12.0))
                    .child(text(self.folder.clone()).text_size(px(12.0)).truncate()),
            )
            .child(
                button(t, "Open folder", Action::OpenFolder)
                    .test_id("open-data-folder")
                    .flex_shrink_0(),
            );
        let usage =
            card(t)
                .test_id("local-storage-usage")
                .gap(px(12.0))
                .p(px(14.0))
                .child(
                    panel()
                        .flex_row()
                        .flex_wrap()
                        .justify_between()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            panel()
                                .gap(px(3.0))
                                .child(muted(t, "Storage used by Shob", 12.0))
                                .child(
                                    text(
                                        self.total
                                            .map_or_else(|| "Scanning…".to_owned(), format_bytes),
                                    )
                                    .text_size(px(23.0))
                                    .font_weight(FontWeight::SEMIBOLD),
                                ),
                        )
                        .child(
                            button(
                                t,
                                if self.busy { "Updating…" } else { "Refresh" },
                                Action::RefreshStorage,
                            )
                            .test_id("storage-refresh")
                            .disabled(self.busy),
                        ),
                )
                .when_some(self.feedback.as_ref(), |card, (label, error)| {
                    card.child(text(label.clone()).text_size(px(12.0)).text_color(color(
                        if *error {
                            t.block_failure
                        } else {
                            t.text_secondary
                        },
                    )))
                })
                .when_some(self.total, |card, total| {
                    card.child(
                        panel()
                            .test_id("storage-chart")
                            .flex_row()
                            .w_full()
                            .h(px(12.0))
                            .overflow_hidden()
                            .rounded_full()
                            .bg(color(t.border_subtle))
                            .children(self.usage.iter().filter(|row| row.bytes > 0).map(|row| {
                                panel()
                                    .h_full()
                                    .flex_shrink_0()
                                    .w(relative((row.bytes as f64 / total as f64) as f32))
                                    .bg(row.color(t))
                            })),
                    )
                    .when(self.incomplete, |card| {
                        card.child(
                            text("Some folders could not be scanned. The total may be incomplete.")
                                .text_size(px(12.0))
                                .text_color(color(t.block_warning)),
                        )
                    })
                    .when(total == 0, |card| {
                        card.child(muted(t, "No local files are using space.", 12.0))
                    })
                    .children(self.usage.iter().map(|row| self.usage_row(t, row, total)))
                });
        let description = if self.clearing {
            "Clearing saved data…"
        } else if self.confirm_clear {
            "This cannot be undone. Your settings will be kept. Restart Shob to resume saving the workspace."
        } else if self.cleared {
            "Workspace saving is paused until you restart Shob."
        } else {
            "Delete saved layouts, scrollback, and Shob-owned agent sessions. Your settings will be kept."
        };
        let label = if !self.confirm_clear {
            "Clear saved data…"
        } else if self.busy {
            "Updating storage…"
        } else {
            "Confirm clear"
        };
        let clear = card(t)
            .gap(px(10.0))
            .p(px(14.0))
            .border_color(color(t.block_failure.opacity(0.4)))
            .child(
                text("Clear saved sessions & history")
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(muted(t, description, 12.0))
            .child(
                panel()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(8.0))
                    .when(self.confirm_clear, |actions| {
                        actions.child(
                            button(t, "Cancel", Action::CancelClear)
                                .test_id("cancel-clear-saved-data")
                                .bg(color(t.secondary_btn_bg)),
                        )
                    })
                    .child(
                        button(t, label, Action::Clear(self.confirm_clear))
                            .test_id(if self.confirm_clear {
                                "confirm-clear-saved-data"
                            } else {
                                "clear-saved-data"
                            })
                            .bg(color(t.block_failure.opacity(0.12)))
                            .text_color(color(t.block_failure))
                            .hover(|style| style.bg(color(t.block_failure.opacity(0.2)))),
                    ),
            );
        panel()
            .gap(px(10.0))
            .child(folder)
            .child(usage)
            .child(clear)
    }

    fn usage_row(&self, t: &ThemeTokens, row: &Usage, total: u64) -> View {
        let category = row.category;
        let share = if total == 0 {
            0.0
        } else {
            row.bytes as f64 * 100.0 / total as f64
        };
        let share = if share > 0.0 && share < 0.1 {
            "<0.1%".to_owned()
        } else {
            format!("{share:.1}%")
        };
        panel().key(category.label()).gap(px(6.0))
            .child(panel().flex_row().flex_wrap().items_center().gap(px(8.0))
                .child(panel().size(px(8.0)).rounded_full().bg(row.color(t)))
                .child(text(category.label()).flex_1().min_w(px(0.0)).text_size(px(13.0)))
                .child(muted(t, format!("{}  ·  {share}", format_bytes(row.bytes)), 12.0))
                .when(row.removable != 0, |line| line.child(
                    button(t, if row.files.is_some() { "Hide files" } else { "View files" }, Action::Expand(category))
                        .test_id(&format!("storage-files-{}", category.label()))))
                .when(category == Category::Voice, |line| line.child(
                    button(t, "Manage voice models", Action::Select(Section::Voice)).test_id("storage-manage-voice"))))
            .when_some(row.files.as_ref(), |usage, files| {
                usage.child(panel().gap(px(5.0)).p(px(8.0)).rounded(px(6.0)).border_1().border_color(color(t.card_border))
                    .when(category == Category::Scrollback, |section| section.child(
                        muted(t, "Removes the saved copy, not the open pane. Active panes can save it again.", 11.0)))
                    .when(row.removable > files.len(), |section| section.child(
                        muted(t, format!("Showing the {} largest of {} removable files.", files.len(), row.removable), 11.0)))
                    .children(files.iter().enumerate().map(|(index, (name, bytes))| {
                        let confirm = self.confirm == Some((category, index));
                        let remove = |confirmed| Action::RemoveFile(category, index, self.revision, confirmed);
                        panel().gap(px(3.0))
                            .child(panel().flex_row().items_center().gap(px(8.0))
                                .child(panel().flex_1().min_w(px(0.0))
                                    .tooltip(card(t).px(px(8.0)).py(px(4.0)).child(
                                        text(name.clone()).text_color(color(t.text_primary)).text_size(px(12.0))))
                                    .child(text(name.clone()).truncate().text_size(px(12.0))))
                                .child(muted(t, format_bytes(*bytes), 12.0).flex_shrink_0())
                                .child(button(t, "Remove…", remove(false)).test_id(&format!("storage-remove-{index}"))
                                    .flex_shrink_0().disabled(self.busy || confirm)))
                            .when(confirm, |file| file.child(panel().flex_row().flex_wrap().items_center().gap(px(6.0))
                                .child(text("Permanently remove this file?").text_size(px(12.0)).text_color(color(t.block_failure)))
                                .child(button(t, "Cancel", Action::CancelRemove).test_id("cancel-storage-remove"))
                                .child(button(t, "Remove file", remove(true)).test_id("confirm-storage-remove")
                                    .bg(color(t.block_failure)).text_color(color(t.on_scrim)))))
                    })))
            })
    }
}

impl Usage {
    fn color(&self, t: &ThemeTokens) -> Hsla {
        color(match self.category {
            Category::Scrollback => t.block_success,
            Category::AgentHistory => t.ring,
            Category::Voice => t.model_picker_accent,
            Category::Worktrees | Category::Scratch => t.block_warning,
            Category::Logs | Category::Backups => t.block_failure,
            _ => t.text_muted,
        })
    }
}
