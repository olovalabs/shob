use crate::project_diff::{self, DiffLine, DiffLineKind};
use crate::{
    ChatRowTarget, ChatTool, ThemeTokens, ToolState, UiHost, agent_appearance, file_icons,
    tool_file_link,
};
use gpui::{
    App, Div, Entity, HighlightStyle, Hsla, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, RenderOnce, SharedString, StatefulInteractiveElement, Styled,
    StyledImage, StyledText, Window, div, img, prelude::FluentBuilder, px, relative, svg,
};
use gpui_component::{ActiveTheme, highlighter::HighlightTheme};
use serde_json::Value;
use std::{collections::BTreeSet, sync::Arc};

const MAX_BYTES: usize = 64 * 1024;
const MAX_ROWS: usize = 80;
const MAX_LINE: usize = 4096;
const MAX_SITES: usize = 12;

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Read,
    Grep,
    Glob,
    List,
    Web,
}

pub(crate) fn render(
    target: ChatRowTarget,
    index: usize,
    tool: &ChatTool,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Option<Div> {
    if tool.state != ToolState::Completed || tool.output.is_empty() {
        return None;
    }
    let is = |names: &[&str]| {
        names
            .iter()
            .any(|name| tool.name.eq_ignore_ascii_case(name))
    };
    let kind = if is(&["read", "read_file"]) {
        Kind::Read
    } else if is(&["grep", "rg", "ast_grep", "search"]) {
        Kind::Grep
    } else if is(&["find", "glob"]) {
        Kind::Glob
    } else if is(&["ls", "list", "list_dir"]) {
        Kind::List
    } else if is(&["web_search", "websearch", "search_web"]) {
        Kind::Web
    } else {
        return None;
    };
    if matches!(
        tool.output.as_str(),
        "No matches found" | "No files found" | "(empty directory)"
    ) {
        return None;
    }
    Some(
        div()
            .w_full()
            .min_w_0()
            .pl(px(22.))
            .when(!tool.expanded_output, |body| {
                body.debug_selector(move || format!("tool-output-{index}"))
            })
            .child(Card {
                key: format!("{}source-{}-{index}", target.prefix(), target.pane_id),
                marker: crate::tool_paint_marker(tool.id.as_deref(), true)
                    .map(IntoElement::into_any_element),
                pane_id: target.pane_id,
                host: host.clone(),
                tokens,
                source: Source {
                    kind,
                    input: tool.display.input.clone(),
                    output: tool.output.clone(),
                },
            }),
    )
}

#[derive(Clone, PartialEq)]
struct Source {
    kind: Kind,
    input: SharedString,
    output: SharedString,
}

#[derive(IntoElement)]
struct Card {
    key: String,
    marker: Option<gpui::AnyElement>,
    pane_id: usize,
    host: UiHost,
    tokens: ThemeTokens,
    source: Source,
}

struct Cache {
    source: Source,
    theme: Arc<HighlightTheme>,
    accent: Hsla,
    preview: Option<Preview>,
    _pending: gpui::Task<()>,
}

struct Preview {
    body: Body,
    truncated: bool,
}

enum Body {
    Code(Vec<Group>),
    Tree(Vec<Entry>),
    Web(Vec<Site>),
}

impl RenderOnce for Card {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme().highlight_theme.clone();
        let tokens = self.tokens;
        let state = window.use_keyed_state(self.key.clone(), cx, |_, _| None::<Cache>);
        if state.read(cx).as_ref().is_none_or(|cache| {
            cache.source != self.source
                || !Arc::ptr_eq(&cache.theme, &theme)
                || cache.accent != tokens.link
        }) {
            state.update(cx, |cache, cx| {
                let source = self.source.clone();
                let palette = theme.clone();
                let task = cx
                    .background_executor()
                    .spawn(async move { source.parse(&palette, tokens.link) });
                *cache = Some(Cache {
                    source: self.source.clone(),
                    theme: theme.clone(),
                    accent: tokens.link,
                    preview: None,
                    _pending: cx.spawn(async move |entity, cx| {
                        let result = task.await;
                        let _ = entity.update(cx, |cache, cx| {
                            if let Some(cache) = cache {
                                cache.preview = Some(result);
                                cx.notify();
                            }
                        });
                    }),
                });
            });
        }
        let body = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(5.))
            .text_size(px(12.))
            .text_color(tokens.text_secondary);
        let Some(preview) = state
            .read(cx)
            .as_ref()
            .and_then(|cache| cache.preview.as_ref())
        else {
            return body.child("Preparing preview…");
        };
        let mut body = match &preview.body {
            Body::Code(groups) => {
                let fg = theme.style.editor_foreground.unwrap_or(tokens.text_primary);
                let bg = cx.theme().editor_background();
                body.children(
                    groups
                        .iter()
                        .enumerate()
                        .map(|(i, group)| self.code(i, group, fg, bg, cx)),
                )
            }
            Body::Tree(entries) => body.child(self.tree(entries, &state)),
            Body::Web(sites) => {
                body.children(sites.iter().enumerate().map(|(i, site)| self.site(i, site)))
            }
        };
        if preview.truncated {
            body = body.child(
                div()
                    .text_color(tokens.text_muted)
                    .child("Preview truncated · Open tool output for the rest"),
            );
        }
        body.relative().children(self.marker)
    }
}

fn clip<'a>(text: &'a str, limit: usize, truncated: &mut bool) -> &'a str {
    *truncated |= text.len() > limit;
    &text[..text.floor_char_boundary(text.len().min(limit))]
}

impl Source {
    fn parse(&self, theme: &HighlightTheme, accent: Hsla) -> Preview {
        let mut truncated = false;
        let text = clip(&self.output, MAX_BYTES, &mut truncated);
        let args = if self.input.len() <= MAX_BYTES && !matches!(self.kind, Kind::Web | Kind::Glob)
        {
            serde_json::from_str::<Value>(&self.input).unwrap_or_default()
        } else {
            Value::Null
        };
        let path = ["path", "file_path", "filePath"]
            .into_iter()
            .find_map(|k| args[k].as_str())
            .unwrap_or_default();
        let (path, start, raw) = read_target(path, &args);
        let body = match self.kind {
            Kind::Read if !raw && text.starts_with(".\n  - ") => {
                Body::Tree(tree(text, path, &mut truncated))
            }
            Kind::Read => Body::Code(vec![read(text, path, start, raw, theme, &mut truncated)]),
            Kind::Grep => Body::Code(grep(text, path, &args, accent, &mut truncated)),
            Kind::Glob => Body::Tree(tree(text, "", &mut truncated)),
            Kind::List => Body::Tree(tree(text, path, &mut truncated)),
            Kind::Web => Body::Web(sites(text, &mut truncated)),
        };
        Preview { body, truncated }
    }
}

pub(crate) fn read_target<'a>(path: &'a str, args: &Value) -> (&'a str, usize, bool) {
    let mut raw = args["raw"].as_bool().unwrap_or(false);
    let mut start = args["offset"].as_u64().unwrap_or(1).max(1) as usize;
    let mut file = path;
    while let Some((base, suffix)) = file.rsplit_once(':') {
        if suffix == "raw" {
            raw = true;
        } else if !suffix.is_empty()
            && suffix
                .bytes()
                .all(|b| b.is_ascii_digit() || b"-+,".contains(&b))
        {
            start = suffix
                .split(['-', '+', ','])
                .next()
                .and_then(|n| n.parse().ok())
                .unwrap_or(start);
        } else {
            break;
        }
        file = base;
    }
    (file, start, raw)
}

fn untag(path: &str) -> Option<&str> {
    let (path, tag) = path.rsplit_once('#')?;
    (tag.len() == 4
        && tag
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'A'..=b'F')))
    .then_some(path)
}

fn header(line: &str) -> Option<&str> {
    untag(line.strip_prefix('[')?.strip_suffix(']')?)
}

fn numbered(line: &str) -> Option<(&str, &str)> {
    let (n, text) = line.trim_start().split_once([':', '|', '│', '→'])?;
    let n = n.trim_end();
    let (first, last) = n.split_once('-').unwrap_or((n, n));
    first.parse::<u32>().ok()?;
    last.parse::<u32>().ok()?;
    Some((n, text))
}

#[derive(Default)]
struct Group {
    path: String,
    gutter: Vec<(SharedString, bool)>,
    lines: Vec<DiffLine>,
}

impl Group {
    fn push(&mut self, number: SharedString, hit: bool, text: &str, truncated: &mut bool) {
        self.gutter.push((number, hit));
        self.lines.push(DiffLine {
            kind: DiffLineKind::Context,
            text: clip(text, MAX_LINE, truncated).into(),
            highlights: Vec::new(),
        });
    }

    fn expand_tabs(&mut self) {
        for line in &mut self.lines {
            if let Some((text, offsets)) = project_diff::expand_tabs(&line.text, ' ') {
                line.text = text;
                offsets.apply(&mut line.highlights);
            }
        }
    }
}

fn read(
    text: &str,
    path: &str,
    start: usize,
    raw: bool,
    theme: &HighlightTheme,
    truncated: &mut bool,
) -> Group {
    let mut lines = text.lines().peekable();
    let file = if raw {
        None
    } else {
        lines.peek().copied().and_then(header)
    };
    if file.is_some() {
        lines.next();
    }
    let numbered_source =
        !raw && (file.is_some() || lines.peek().is_some_and(|line| numbered(line).is_some()));
    let mut group = Group::default();
    for (index, line) in lines.enumerate() {
        if index == MAX_ROWS {
            *truncated = true;
            break;
        }
        if numbered_source {
            if let Some((number, source)) = numbered(line) {
                group.push(number.into(), false, source, truncated);
            } else if !line.is_empty() {
                group.push("…".into(), false, line, truncated);
            }
        } else {
            group.push(
                start.saturating_add(index).to_string().into(),
                false,
                line,
                truncated,
            );
        }
    }
    let language = crate::file_preview::language(file.unwrap_or(path));
    project_diff::highlight_hunk(&mut group.lines, DiffLineKind::Context, &language, theme);
    group.expand_tabs();
    group
}

// The runtime folds common path prefixes and uses one '#' per tree level.
pub(crate) fn heading<'a>(line: &'a str, dirs: &mut Vec<&'a str>) -> Option<&'a str> {
    let name = line.trim_start_matches('#');
    let level = line.len().checked_sub(name.len() + 1)?;
    let name = name.strip_prefix(' ')?;
    dirs.truncate(level);
    if name.ends_with('/') {
        dirs.push(name);
    }
    Some(name)
}

fn rg_row(line: &str) -> Option<(&str, &str, &str)> {
    for (at, _) in line.match_indices(':') {
        if let Some((number, source)) = numbered(&line[at + 1..]) {
            return Some((&line[..at], number, source));
        }
    }
    None
}

fn grep(
    text: &str,
    fallback: &str,
    args: &Value,
    accent: Hsla,
    truncated: &mut bool,
) -> Vec<Group> {
    let pattern = args["pattern"]
        .as_str()
        .or_else(|| args["query"].as_str())
        .unwrap_or_default();
    let matcher = if pattern.is_empty() || pattern.len() > MAX_LINE {
        None
    } else {
        regex::RegexBuilder::new(pattern)
            .case_insensitive(
                args["case"] == false || args["ignore_case"] == true || args["-i"] == true,
            )
            .size_limit(512 * 1024)
            .dfa_size_limit(512 * 1024)
            .build()
            .ok()
    };
    let style = HighlightStyle {
        background_color: Some(accent.opacity(0.28)),
        font_weight: Some(gpui::FontWeight::BOLD),
        ..Default::default()
    };
    let mut groups: Vec<Group> = Vec::new();
    let mut dirs = Vec::new();
    let mut path = fallback.to_owned();
    let mut count = 0;
    for line in text.lines() {
        if let Some(name) = heading(line, &mut dirs) {
            if !name.ends_with('/') {
                path = dirs.concat() + untag(name).unwrap_or(name);
            }
            continue;
        }
        if let Some(name) = header(line) {
            path = name.to_owned();
            continue;
        }
        let trimmed = line.trim_start();
        let hit = trimmed.starts_with('*') || !line.starts_with(' ');
        let (number, source) = if let Some(row) = numbered(trimmed.trim_start_matches('*')) {
            row
        } else if let Some((name, number, source)) = rg_row(line) {
            path.clear();
            path.push_str(name);
            (number, source)
        } else {
            continue;
        };
        if count == MAX_ROWS {
            *truncated = true;
            break;
        }
        if path.len() > MAX_LINE {
            *truncated = true;
            continue;
        }
        count += 1;
        let group = match groups.iter().position(|group| group.path == path) {
            Some(i) => &mut groups[i],
            None => {
                groups.push(Group {
                    path: path.clone(),
                    ..Default::default()
                });
                groups.last_mut().unwrap()
            }
        };
        group.push(number.into(), hit, source, truncated);
        if hit && let Some(matcher) = &matcher {
            let line = group.lines.last_mut().unwrap();
            line.highlights.extend(
                matcher
                    .find_iter(&line.text)
                    .filter(|m| !m.is_empty())
                    .take(64)
                    .map(|m| (m.range(), style)),
            );
        }
    }
    for group in &mut groups {
        group.expand_tabs();
    }
    groups
}

struct Entry {
    path: String,
    depth: usize,
    open: bool,
}

fn next_visible(entries: &[Entry], index: usize) -> usize {
    let current = &entries[index];
    let mut next = index + 1;
    if !current.open {
        while entries
            .get(next)
            .is_some_and(|entry| entry.depth > current.depth)
        {
            next += 1;
        }
    }
    next
}

fn tree(text: &str, root: &str, truncated: &mut bool) -> Vec<Entry> {
    let mut paths = BTreeSet::new();
    let mut dirs = Vec::new();
    let listing = text.starts_with(".\n  - ");
    let base = if root.is_empty() || root == "." {
        String::new()
    } else {
        format!("{}/", root.trim_end_matches('/'))
    };
    for line in text.lines().skip(usize::from(listing)) {
        if line.is_empty() {
            break;
        }
        if line.starts_with('…') {
            *truncated = true;
            continue;
        }
        let mut path = if let Some(name) = heading(line, &mut dirs) {
            let mut path = dirs.concat();
            if !name.ends_with('/') {
                path.push_str(name);
            }
            path
        } else if listing {
            let trimmed = line.trim_start();
            let depth = (line.len() - trimmed.len()) / 2;
            dirs.truncate(depth.saturating_sub(1));
            let Some(entry) = trimmed.strip_prefix("- ") else {
                continue;
            };
            if entry.starts_with("… ") {
                *truncated = true;
                continue;
            }
            let name = if let Some((dir, _)) = entry.split_once("/ ") {
                &entry[..dir.len() + 1]
            } else if entry.ends_with(" ago") || entry.ends_with(" just now") {
                entry.rsplitn(4, ' ').nth(3).unwrap_or(entry)
            } else {
                entry
            };
            let path = dirs.concat() + name;
            if name.ends_with('/') {
                dirs.push(name);
            }
            path
        } else {
            dirs.concat() + line.trim_start_matches("- ")
        };
        if path.contains('\\') {
            path = path.replace('\\', "/");
        }
        if !base.is_empty() && !path.starts_with(&base) && !path.starts_with('/') {
            path.insert_str(0, &base);
        }
        let path = path.strip_prefix("./").unwrap_or(&path);
        if path.is_empty() || path.len() > MAX_LINE || path.contains("://") {
            *truncated = true;
            continue;
        }
        for (i, _) in path.match_indices('/').filter(|(i, _)| *i != 0) {
            let dir = &path[..=i];
            if !paths.contains(dir) {
                paths.insert(dir.to_owned());
            }
            if paths.len() > MAX_ROWS {
                break;
            }
        }
        if !path.ends_with('/') {
            paths.insert(path.to_owned());
        }
        if paths.len() > MAX_ROWS {
            *truncated = true;
            break;
        }
    }
    paths
        .into_iter()
        .take(MAX_ROWS)
        .map(|path| {
            let depth = path.trim_matches('/').matches('/').count();
            Entry {
                path,
                depth,
                open: true,
            }
        })
        .collect()
}

struct Site {
    host: Arc<String>,
    url: SharedString,
    title: SharedString,
    snippet: SharedString,
}

fn sites(text: &str, truncated: &mut bool) -> Vec<Site> {
    let mut sites: Vec<Site> = Vec::new();
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let line = line.trim();
        let (title, link, snippet) = if let Some((n, title)) =
            line.strip_prefix('[').and_then(|s| s.split_once("] "))
            && n.parse::<usize>().is_ok()
            && let Some(link) = lines.next_if(|line| line.starts_with("    "))
        {
            let snippet = lines
                .next_if(|line| line.starts_with("    "))
                .unwrap_or_default()
                .trim();
            (title.trim(), link.trim(), snippet)
        } else if let Some((_, rest)) = line.split_once('[')
            && let Some((title, rest)) = rest.split_once("](")
            && let Some((link, snippet)) = rest.rsplit_once(')')
        {
            (title, link, snippet.trim_start_matches([' ', '-', ':']))
        } else {
            ("", line, "")
        };
        if link.len() > MAX_LINE || link.chars().any(char::is_whitespace) {
            continue;
        }
        let Ok(url) = url::Url::parse(link) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            continue;
        }
        let Some(host) = url.host_str() else { continue };
        if sites.iter().any(|s| s.url.as_str() == url.as_str()) {
            continue;
        }
        if sites.len() == MAX_SITES {
            *truncated = true;
            break;
        }
        sites.push(Site {
            host: Arc::new(host.trim_start_matches("www.").to_owned()),
            url: url.as_str().into(),
            title: if title.is_empty() {
                host
            } else {
                clip(title, 512, truncated)
            }
            .into(),
            snippet: clip(snippet, 1024, truncated).into(),
        });
    }
    sites
}

fn action(id: SharedString, activate: impl Fn(&mut App) + Clone + 'static) -> gpui::Stateful<Div> {
    let keyboard = activate.clone();
    div()
        .id(id)
        .tab_index(0)
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            activate(cx);
        })
        .on_key_down(move |e: &KeyDownEvent, _, cx| {
            if matches!(e.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                keyboard(cx);
            }
        })
}

impl Card {
    fn code(&self, i: usize, group: &Group, fg: Hsla, bg: Hsla, cx: &App) -> Div {
        let t = self.tokens;
        let mut block = div()
            .w_full()
            .min_w_0()
            .rounded(px(7.))
            .border_1()
            .border_color(t.border_subtle)
            .overflow_hidden();
        if !group.path.is_empty() {
            block = block.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .bg(t.pane_header_bg)
                    .px(px(10.))
                    .py(px(5.))
                    .gap(px(6.))
                    .child(
                        svg()
                            .path(file_icons::icon_for_path(&group.path))
                            .size(px(14.))
                            .flex_none(),
                    )
                    .child(tool_file_link(
                        self.pane_id,
                        format!("{}-file-{i}", self.key).into(),
                        &group.path,
                        true,
                        t,
                        &self.host,
                    )),
            );
        }
        let mut lines = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w(relative(1.))
            .py(px(4.));
        let line_height = agent_appearance::code_line_height(cx);
        for ((number, hit), line) in group.gutter.iter().zip(&group.lines) {
            lines = lines.child(
                div()
                    .flex()
                    .h(line_height)
                    .pr(px(10.))
                    .when(*hit, |row| row.bg(t.link.opacity(0.07)))
                    .child(
                        div()
                            .min_w(px(56.))
                            .flex_shrink_0()
                            .text_right()
                            .text_color(if *hit { t.link } else { t.text_muted })
                            .px(px(8.))
                            .mr(px(10.))
                            .border_r_1()
                            .border_color(t.border_subtle)
                            .child(number.clone()),
                    )
                    .child(
                        StyledText::new(line.text.clone())
                            .with_highlights(line.highlights.iter().cloned()),
                    ),
            );
        }
        block.child(
            agent_appearance::code(div(), cx)
                .id(SharedString::from(format!("{}-code-{i}", self.key)))
                .w_full()
                .min_w_0()
                .overflow_x_scroll()
                .bg(bg)
                .text_color(fg)
                .whitespace_nowrap()
                .child(lines),
        )
    }

    fn tree(&self, entries: &[Entry], state: &Entity<Option<Cache>>) -> Div {
        let t = self.tokens;
        let mut tree = div().w_full().min_w_0().flex().flex_col();
        let mut i = 0;
        while let Some(entry) = entries.get(i) {
            let path = &entry.path;
            let dir = path.ends_with('/');
            let mut row = div()
                .flex()
                .items_center()
                .h(px(23.))
                .min_w_0()
                .pl(px(14. * entry.depth.min(12) as f32))
                .gap(px(6.));
            let id = SharedString::from(format!("{}-entry-{i}", self.key));
            if dir {
                let name = path
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .unwrap_or(path);
                row = row
                    .child(
                        svg()
                            .path("icons/folder.svg")
                            .size(px(14.))
                            .flex_none()
                            .text_color(t.link),
                    )
                    .child(SharedString::from(name));
                if entries
                    .get(i + 1)
                    .is_some_and(|next| next.depth > entry.depth)
                {
                    let state = state.clone();
                    let toggle = move |cx: &mut App| {
                        state.update(cx, |cache, cx| {
                            if let Some(Preview {
                                body: Body::Tree(entries),
                                ..
                            }) = cache.as_mut().and_then(|c| c.preview.as_mut())
                                && let Some(entry) = entries.get_mut(i)
                            {
                                entry.open = !entry.open;
                                cx.notify();
                            }
                        })
                    };
                    tree = tree.child(
                        action(id, toggle)
                            .role(gpui::Role::Button)
                            .aria_expanded(entry.open)
                            .rounded(px(4.))
                            .hover(move |s| s.bg(t.card_hover))
                            .focus_visible(move |s| s.bg(t.card_hover))
                            .flex()
                            .items_center()
                            .pl(px(14. * entry.depth.min(12) as f32))
                            .child(crate::tool_activity_chevron(entry.open, t))
                            .child(row.pl(px(0.))),
                    );
                    i = next_visible(entries, i);
                    continue;
                }
            } else {
                row = row
                    .child(
                        svg()
                            .path(file_icons::icon_for_path(path))
                            .size(px(14.))
                            .flex_none(),
                    )
                    .child(tool_file_link(self.pane_id, id, path, false, t, &self.host));
            }
            tree = tree.child(row.ml(px(14.)));
            i += 1;
        }
        tree
    }

    fn site(&self, i: usize, site: &Site) -> impl IntoElement + use<> {
        let t = self.tokens;
        let host = site.host.clone();
        let url = site.url.clone();
        let id = SharedString::from(format!("{}-site-{i}", self.key));
        let initial = SharedString::from(
            host.chars()
                .next()
                .unwrap_or('?')
                .to_ascii_uppercase()
                .to_string(),
        );
        let fallback = move || {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(t.card_hover)
                .child(initial.clone())
                .into_any_element()
        };
        action(id, move |cx| cx.open_url(&url))
            .role(gpui::Role::Link)
            .aria_label(site.url.clone())
            .w_full()
            .min_w_0()
            .rounded(px(7.))
            .border_1()
            .border_color(t.border_subtle)
            .bg(t.card_bg)
            .hover(move |s| s.bg(t.card_hover))
            .focus_visible(move |s| s.border_color(t.link))
            .flex()
            .flex_col()
            .gap(px(3.))
            .px(px(11.))
            .py(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .gap(px(7.))
                    .child(
                        img(move |window: &mut Window, cx: &mut App| {
                            window.use_asset::<crate::FaviconAsset>(&host, cx)
                        })
                        .size(px(16.))
                        .flex_none()
                        .with_loading(fallback.clone())
                        .with_fallback(fallback),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(t.text_muted)
                            .child(site.url.clone()),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(t.link)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .line_clamp(2)
                    .child(site.title.clone()),
            )
            .when(!site.snippet.is_empty(), |row| {
                row.child(div().line_clamp(3).child(site.snippet.clone()))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbered_reads_keep_source_gaps_and_tabbed_highlights() {
        let theme = HighlightTheme::default_light();
        let group = read(
            "[src/main.rs#A0BC]\n12:\tfn café() {\n13-29:    …\n30:}",
            "",
            1,
            false,
            &theme,
            &mut false,
        );
        assert_eq!(group.gutter[1].0.as_str(), "13-29");
        let line = &group.lines[0];
        assert_eq!(line.text.as_str(), "    fn café() {");
        assert!(
            line.highlights
                .iter()
                .any(|(r, _)| &line.text[r.clone()] == "fn")
        );
        let (path, start, raw) = read_target("src/x.rs:raw:42-43", &Value::Null);
        let group = read(
            "9:literal\n    5|value",
            path,
            start,
            raw,
            &theme,
            &mut false,
        );
        assert_eq!(group.lines[0].text.as_str(), "9:literal");
        assert_eq!(group.gutter[1].0.as_str(), "43");
    }

    #[test]
    fn grep_recovers_folded_file_headers_and_preserves_context() {
        let text = "# src/sub/\n## file.rs#BA00\n 4|context\n*5:\tα Foo12 foo8\n## nested/\n### next.rs\n*1|foo9\n# root.rs\n*6|foo5";
        let groups = grep(
            text,
            "",
            &json!({"pattern":"foo\\d+", "case":false}),
            gpui::black(),
            &mut false,
        );
        assert_eq!(
            groups.iter().map(|g| g.path.as_str()).collect::<Vec<_>>(),
            ["src/sub/file.rs", "src/sub/nested/next.rs", "root.rs"]
        );
        assert!(!groups[0].gutter[0].1);
        let hit = &groups[0].lines[1];
        assert_eq!(
            hit.highlights
                .iter()
                .map(|(r, _)| &hit.text[r.clone()])
                .collect::<Vec<_>>(),
            ["Foo12", "foo8"]
        );
        let groups = grep(
            "a:7:hit\nb:2:two\na:12:again",
            "",
            &Value::Null,
            gpui::black(),
            &mut false,
        );
        assert_eq!(groups[0].gutter[1].0.as_str(), "12");
    }

    #[test]
    fn directory_folds_skip_descendants_not_siblings() {
        let mut entries = tree(
            "# src/\na.rs\n## sub/\nb.rs\n# tests/\nc.rs",
            "",
            &mut false,
        );
        entries[2].open = false;
        entries[0].open = false;
        assert_eq!(entries[next_visible(&entries, 0)].path, "tests/");
        entries[0].open = true;
        assert_eq!(entries[next_visible(&entries, 0)].path, "src/a.rs");
        assert_eq!(entries[next_visible(&entries, 2)].path, "tests/");
        let listing = tree(
            ".\n  - source/ 2h ago\n    - a b.rs 1.1KB just now",
            "pkg",
            &mut false,
        );
        assert_eq!(listing.last().unwrap().path, "pkg/source/a b.rs");
    }

    #[test]
    fn web_cards_bind_snippets_to_safe_unique_links() {
        let text = "## Sources\n[1] Title (2h ago)\n    https://www.example.org/page\n    Example text\n[2] Unsafe\n    file:///tmp/a\n    secret\n[3] Duplicate\n    https://www.example.org/page\n[4] Other\n    http://example.com\n    Next";
        let cards = sites(text, &mut false);
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].host.as_str(), "example.org");
        assert_eq!(cards[0].title.as_str(), "Title (2h ago)");
        assert_eq!(cards[0].snippet.as_str(), "Example text");
        assert_eq!(cards[1].snippet.as_str(), "Next");
    }
}
