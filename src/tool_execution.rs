use crate::{
    ChatRowTarget, ChatTool, MONO_FONT, ThemeTokens, ToolActivity, ToolPlainText, ToolState,
    UiHost, chat_copy_button, tool_activity_chevron, tool_detail_button, tool_paint_marker,
};
use gpui::{
    Div, Hsla, InteractiveElement, IntoElement, ParentElement, SharedString, Styled, div,
    prelude::FluentBuilder, px, relative, svg,
};
use serde_json::Value;
use std::{
    borrow::Cow,
    sync::{Arc, LazyLock, OnceLock},
};

const REPORT_BYTES: usize = 64 * 1024;
const LIVE_BYTES: usize = 2048;
const MAX_FAILURES: usize = 8;
const MAX_FILES: usize = 8;

#[derive(Default, Clone)]
pub(crate) struct Cache(OnceLock<Option<Arc<Execution>>>);

enum Kind {
    Shell,
    Git,
    Notebook,
    Mcp,
}

struct Execution {
    kind: Kind,
    title: SharedString,
    input: SharedString,
    live: OnceLock<SharedString>,
    settled: OnceLock<Report>,
}

#[derive(Default)]
enum Report {
    Tests(Counts, Vec<Failure>),
    Git(GitSummary),
    Chart(Vec<f32>),
    #[default]
    Plain,
}

fn head(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit.min(text.len()))]
}

fn tail(text: &str, limit: usize) -> &str {
    &text[text.ceil_char_boundary(text.len().saturating_sub(limit))..]
}

fn clean(text: &str) -> Cow<'_, str> {
    if !text.contains('\x1b') {
        return Cow::Borrowed(text);
    }
    static CSI: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]").unwrap());
    CSI.replace_all(text, "")
}

fn live_tail(output: &SharedString) -> SharedString {
    let last = tail(output, LIVE_BYTES).trim_end();
    let last = last
        .rmatch_indices('\n')
        .nth(7)
        .map_or(last, |(i, _)| &last[i + 1..]);
    if last.len() == output.len() && !last.contains('\x1b') {
        return output.clone();
    }
    clean(last).as_ref().into()
}

fn mcp_call(name: &str) -> Option<(&str, &str)> {
    // Shob mints mcp__server_tool; other bridges use mcp__server__tool.
    if let Some(rest) = name.strip_prefix("mcp__") {
        rest.split_once("__").or_else(|| rest.split_once('_'))
    } else {
        name.strip_prefix("mcp.")?.split_once('.')
    }
}

fn git_operation(command: &str) -> Option<&str> {
    for segment in head(command, 2048).split([';', '&', '|', '\n']) {
        let mut args = segment
            .split_ascii_whitespace()
            .skip_while(|word| word.contains('=') || matches!(*word, "env" | "command"));
        if !matches!(args.next().map(crate::file_name), Some("git" | "git.exe")) {
            continue;
        }
        while let Some(arg) = args.next() {
            if matches!(
                arg,
                "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace"
            ) {
                args.next();
            } else if !arg.starts_with('-') {
                return Some(arg);
            }
        }
    }
    None
}

fn json(text: &str) -> Option<Value> {
    if text.len() > REPORT_BYTES {
        return None;
    }
    serde_json::from_str(text).ok()
}

fn pretty(text: &SharedString) -> SharedString {
    if text.len() <= 4096
        && let Some(value @ (Value::Object(_) | Value::Array(_))) = json(text)
    {
        let mut writer = std::io::Cursor::new([0u8; 8192]);
        if serde_json::to_writer_pretty(&mut writer, &value).is_ok() {
            let bytes = &writer.get_ref()[..writer.position() as usize];
            return std::str::from_utf8(bytes).unwrap().into();
        }
    }
    text.clone()
}

impl Execution {
    fn new(tool: &ChatTool) -> Option<Self> {
        let name = head(&tool.name, 256);
        let display = &tool.display;
        let raw = &display.input;
        let (kind, title, input) = if let Some((server, operation)) = mcp_call(name) {
            (
                Kind::Mcp,
                format!("{server}  /  {operation}").into(),
                pretty(raw),
            )
        } else if matches!(
            name,
            "eval"
                | "python"
                | "python3"
                | "py"
                | "javascript"
                | "js"
                | "node"
                | "run_python"
                | "run_javascript"
        ) {
            let args = json(raw);
            let field = |key: &str| args.as_ref()?.get(key)?.as_str();
            let language = match field("language").unwrap_or(name) {
                "python" | "python3" | "py" | "run_python" => "Python",
                "javascript" | "node" | "js" | "run_javascript" => "JavaScript",
                _ => "Notebook",
            };
            let title = match field("title").filter(|s| !s.is_empty()) {
                Some(label) => format!("{language}  ·  {}", head(label, 180)).into(),
                None => language.into(),
            };
            (
                Kind::Notebook,
                title,
                field("code")
                    .map(SharedString::from)
                    .unwrap_or_else(|| raw.clone()),
            )
        } else if display.activity() == ToolActivity::Shell {
            let command = display.shell_command.clone().unwrap_or_else(|| {
                if let Some(args) = json(raw) {
                    for key in ["command", "cmd"] {
                        if let Some(command) = args[key].as_str() {
                            return command.into();
                        }
                    }
                }
                raw.clone()
            });
            match git_operation(&command) {
                Some(op) => (
                    Kind::Git,
                    format!("Git  ·  {}", head(op, 48)).into(),
                    command,
                ),
                None => (
                    Kind::Shell,
                    if name == "powershell" {
                        "PowerShell"
                    } else if name == "bash" {
                        "Bash"
                    } else {
                        "Shell"
                    }
                    .into(),
                    command,
                ),
            }
        } else {
            return None;
        };
        Some(Self {
            kind,
            title,
            input,
            live: OnceLock::new(),
            settled: OnceLock::new(),
        })
    }

    fn report(&self, output: &str) -> Report {
        match self.kind {
            Kind::Git => {
                let summary = GitSummary::parse(&self.input, &clean(head(output, REPORT_BYTES)));
                if !summary.is_empty() {
                    return Report::Git(summary);
                }
            }
            Kind::Shell => {
                let text = clean(tail(output, REPORT_BYTES));
                if let Some(counts) = counts(&text) {
                    let failures = if counts.1 == 0 {
                        Vec::new()
                    } else {
                        failures(&text, counts.1)
                    };
                    return Report::Tests(counts, failures);
                }
            }
            Kind::Notebook => {
                if let Some(bars) = chart(output) {
                    return Report::Chart(bars);
                }
            }
            Kind::Mcp => {}
        }
        Report::Plain
    }
}

type Counts = (usize, usize, usize);

pub(crate) fn test_counts(output: &str) -> Option<(usize, usize, usize)> {
    counts(&clean(tail(output, REPORT_BYTES)))
}

fn counts(text: &str) -> Option<Counts> {
    let mut total = (0usize, 0usize, 0usize);
    let mut seen = false;
    let mut short = (0usize, 0usize, 0usize);
    let mut short_seen = false;
    let mut unittest = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(run) = line.strip_prefix("Ran ")
            && let Some((n, rest)) = run.split_once(' ')
            && (rest.starts_with("tests in ") || rest.starts_with("test in "))
        {
            unittest = n.parse::<usize>().ok();
            continue;
        }
        if let Some(n) = unittest
            && (line == "OK" || line.starts_with("OK (") || line.starts_with("FAILED ("))
        {
            let mut failed = 0usize;
            let mut skipped = 0usize;
            if let Some((_, stats)) = line.split_once('(') {
                for entry in stats.trim_end_matches(')').split(',') {
                    let (key, value) = entry.trim().split_once('=')?;
                    let value = value.parse::<usize>().ok()?;
                    match key {
                        "failures" | "errors" | "unexpected successes" => {
                            failed = failed.checked_add(value)?
                        }
                        "skipped" | "expected failures" => skipped = skipped.checked_add(value)?,
                        _ => {}
                    }
                }
            }
            total.0 = total
                .0
                .checked_add(n.checked_sub(failed)?.checked_sub(skipped)?)?;
            total.1 = total.1.checked_add(failed)?;
            total.2 = total.2.checked_add(skipped)?;
            seen = true;
            unittest = None;
            continue;
        }
        if let Some(event) = line.strip_prefix("--- ") {
            match event.split_once(':').map(|(key, _)| key) {
                Some("PASS") => short.0 = short.0.checked_add(1)?,
                Some("FAIL") => short.1 = short.1.checked_add(1)?,
                Some("SKIP") => short.2 = short.2.checked_add(1)?,
                _ => continue,
            }
            short_seen = true;
            continue;
        }
        if let Some(tap) = line.strip_prefix("# ")
            && let Some((label, n)) = tap.split_once(' ')
            && let Ok(n) = n.parse::<usize>()
        {
            match label {
                "pass" => {
                    short.0 = short.0.checked_add(n)?;
                    short_seen = true;
                }
                "fail" => {
                    short.1 = short.1.checked_add(n)?;
                    short_seen = true;
                }
                "skipped" | "todo" => short.2 = short.2.checked_add(n)?,
                _ => {}
            }
            continue;
        }
        let line = line.trim_matches('=').trim();
        let summary = line.starts_with("test result:")
            || line.starts_with("Tests:")
            || line.starts_with("Tests ");
        if !summary && !line.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            continue;
        }
        let mut parts = line
            .split(|c: char| c.is_ascii_whitespace() || matches!(c, ',' | ';' | '|'))
            .filter(|s| !s.is_empty());
        let mut row = (0usize, 0usize, 0usize);
        let mut fields = 0;
        while let Some(word) = parts.next() {
            let Ok(n) = word.parse::<usize>() else {
                continue;
            };
            match parts.next() {
                Some("passed") => row.0 = row.0.checked_add(n)?,
                Some("failed" | "error" | "errors") => row.1 = row.1.checked_add(n)?,
                Some("ignored" | "skipped" | "pending" | "todo" | "xfailed") => {
                    row.2 = row.2.checked_add(n)?
                }
                Some("pass") if line.ends_with(" pass") => {
                    short.0 = short.0.checked_add(n)?;
                    short_seen = true;
                    continue;
                }
                Some("fail") if line.ends_with(" fail") => {
                    short.1 = short.1.checked_add(n)?;
                    short_seen = true;
                    continue;
                }
                Some("skip") if line.ends_with(" skip") => {
                    short.2 = short.2.checked_add(n)?;
                    continue;
                }
                _ => continue,
            }
            fields += 1;
        }
        if fields > 0
            && (summary
                || fields > 1
                || line.contains(" in ")
                || line.ends_with(" passed")
                || line.ends_with(" failed")
                || line.ends_with(" skipped"))
        {
            total.0 = total.0.checked_add(row.0)?;
            total.1 = total.1.checked_add(row.1)?;
            total.2 = total.2.checked_add(row.2)?;
            seen = true;
        }
    }
    if seen {
        Some(total)
    } else {
        short_seen.then_some(short)
    }
}

struct Failure {
    name: SharedString,
    detail: SharedString,
}

fn failures(text: &str, failed: usize) -> Vec<Failure> {
    let mut sections: Vec<(&str, usize, usize)> = Vec::new();
    let limit = failed.min(MAX_FAILURES);
    let mut offset = 0;
    for raw in text.split_inclusive('\n') {
        let line = raw.trim();
        let name = line
            .strip_prefix("---- ")
            .and_then(|s| s.strip_suffix(" stdout ----"))
            .or_else(|| {
                line.strip_prefix("___")
                    .and_then(|s| s.strip_suffix("___"))
                    .map(|s| s.trim_matches('_').trim())
            })
            .or_else(|| {
                [
                    "FAIL ",
                    "FAIL: ",
                    "FAILED ",
                    "ERROR ",
                    "ERROR: ",
                    "● ",
                    "✗ ",
                    "× ",
                    "not ok ",
                    "--- FAIL: ",
                ]
                .into_iter()
                .find_map(|p| line.strip_prefix(p))
            })
            .filter(|s| !s.is_empty());
        if (name.is_some()
            || line == "failures:"
            || line.starts_with("test result:")
            || line.starts_with("Tests:")
            || line.starts_with("==="))
            && let Some(section) = sections.last_mut()
        {
            section.2 = section.2.min(offset);
        }
        if let Some(name) = name {
            if sections.len() == limit {
                break;
            }
            sections.push((name, offset, text.len()));
        }
        offset += raw.len();
    }
    if sections.is_empty() {
        sections.push(("Failure log", 0, text.len()));
    }
    sections
        .into_iter()
        .map(|(name, start, end)| {
            let detail = text[start..end].trim();
            let detail = if name == "Failure log" {
                tail(detail, 4096)
            } else {
                head(detail, 4096)
            };
            Failure {
                name: head(name, 180).into(),
                detail: detail.into(),
            }
        })
        .collect()
}

#[derive(Default)]
struct GitSummary {
    branch: Option<SharedString>,
    commit: Option<SharedString>,
    stat: Option<SharedString>,
    files: Vec<(SharedString, SharedString)>,
    count: usize,
}

impl GitSummary {
    fn is_empty(&self) -> bool {
        self.branch.is_none()
            && self.commit.is_none()
            && self.stat.is_none()
            && self.files.is_empty()
    }

    fn parse(command: &str, output: &str) -> Self {
        let mut git = Self::default();
        let command = head(command, 2048);
        let names = command.contains("--name-only");
        if (command.contains("--show-current") || command.contains("--abbrev-ref HEAD"))
            && let Some(branch) = output
                .lines()
                .next()
                .filter(|s| !s.is_empty() && !s.contains(char::is_whitespace))
        {
            git.branch = Some(head(branch, 160).into());
        }
        let mut untracked = false;
        for line in output.lines() {
            let text = line.trim();
            if text.is_empty() {
                continue;
            }
            if let Some(branch) = [
                "## ",
                "# branch.head ",
                "On branch ",
                "Switched to branch ",
                "Switched to a new branch ",
                "* ",
            ]
            .into_iter()
            .find_map(|prefix| text.strip_prefix(prefix))
            {
                git.branch = Some(head(branch.trim_matches('\''), 160).into());
                continue;
            }
            if let Some((info, title)) = text.strip_prefix('[').and_then(|s| s.split_once("] "))
                && let Some((branch, hash)) = info.rsplit_once(' ')
                && git_hash(hash)
            {
                git.branch = Some(head(branch, 160).into());
                git.commit = Some(format!("{hash}  {}", head(title, 180)).into());
                continue;
            }
            let commit = text.strip_prefix("commit ").unwrap_or(text);
            if commit.split_ascii_whitespace().next().is_some_and(git_hash) {
                git.commit.get_or_insert_with(|| head(commit, 200).into());
                continue;
            }
            if text.contains(" files changed")
                || text.contains(" file changed")
                || text.contains("working tree clean")
            {
                git.stat = Some(head(text, 200).into());
                continue;
            }
            if text == "Untracked files:" {
                untracked = true;
                continue;
            }
            let file = if let Some(diff) = line.strip_prefix("diff --git a/") {
                diff.split_once(" b/").map(|(_, path)| ("Δ", path))
            } else if let Some(path) = line.strip_prefix("? ") {
                Some(("??", path))
            } else if line.starts_with("1 ") || line.starts_with("2 ") {
                let fields = if line.starts_with('1') { 9 } else { 10 };
                line.splitn(fields, ' ')
                    .nth(fields - 1)
                    .and_then(|path| line.get(2..4).map(|code| (code.trim_matches('.'), path)))
            } else if let Some((path, _)) = text.split_once(" | ") {
                Some(("Δ", path.trim_end()))
            } else if let Some((label, path)) = text.split_once(':').filter(|(label, _)| {
                matches!(*label, "modified" | "new file" | "deleted" | "renamed")
            }) {
                Some((label, path.trim()))
            } else if let Some(code) = line
                .get(..2)
                .filter(|s| s.bytes().all(|c| b" MADRCUT?!".contains(&c)) && !s.trim().is_empty())
                && line.as_bytes().get(2) == Some(&b' ')
            {
                Some((code.trim(), &line[3..]))
            } else if let Some((code, path)) = line.split_once('\t').filter(|(code, _)| {
                code.len() <= 4 && code.starts_with(['A', 'D', 'M', 'R', 'C', 'T', 'U'])
            }) {
                Some((code, path))
            } else if untracked && line.starts_with('\t') {
                Some(("??", text))
            } else if names && !text.starts_with('[') {
                Some(("Δ", text))
            } else {
                None
            };
            if let Some((code, path)) = file {
                git.count += 1;
                if git.files.len() < MAX_FILES {
                    git.files.push((code.into(), head(path, 300).into()));
                }
            }
        }
        git
    }
}

fn git_hash(s: &str) -> bool {
    (7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn chart(text: &str) -> Option<Vec<f32>> {
    if text.len() > 4096 || !text.trim_start().starts_with('[') {
        return None;
    }
    let mut values: Vec<f32> = serde_json::from_str(text).ok()?;
    if !(2..=48).contains(&values.len()) || values.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let max = values.iter().copied().map(f32::abs).fold(0., f32::max);
    if max == 0. {
        return None;
    }
    for v in &mut values {
        *v /= max;
    }
    Some(values)
}

fn row() -> Div {
    div().w_full().min_w_0().flex().items_center().gap(px(7.0))
}

fn label(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_color(color)
        .child(text.into())
}

fn badge(text: impl Into<SharedString>, color: Hsla) -> Div {
    label(text, color)
        .flex_shrink_0()
        .rounded(px(5.0))
        .bg(color.opacity(0.1))
        .px(px(6.0))
        .py(px(2.0))
}

fn server_icon(color: Hsla) -> Div {
    let slot = || {
        div()
            .w_full()
            .h(px(6.0))
            .rounded(px(2.0))
            .border_1()
            .border_color(color)
            .flex()
            .items_center()
            .pl(px(2.0))
            .child(div().size(px(2.0)).rounded_full().bg(color))
    };
    div()
        .w(px(15.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(slot())
        .child(slot())
}

fn status(tool: &ChatTool, t: ThemeTokens) -> Div {
    let shell = tool.shell.unwrap_or_default();
    let mut color = match tool.state {
        ToolState::Running => t.link,
        ToolState::Failed => t.block_failure,
        ToolState::Completed => t.block_success,
        ToolState::Unknown => t.text_muted,
    };
    let text: SharedString = if shell.timed_out || shell.cancelled {
        color = t.block_warning;
        if shell.timed_out {
            "Timed out"
        } else {
            "Cancelled"
        }
        .into()
    } else if let Some(exit) = shell.exit_code.or_else(|| {
        (tool.display.activity() == ToolActivity::Shell && tool.state == ToolState::Failed)
            .then(|| crate::shell_exit_code(&tool.output).map(i64::from))
            .flatten()
    }) {
        if exit != 0 {
            color = t.block_failure;
        }
        format!("Exit {exit}").into()
    } else {
        match tool.state {
            ToolState::Running => "Running",
            ToolState::Failed => "Failed",
            ToolState::Completed => "Completed",
            ToolState::Unknown => "No result",
        }
        .into()
    };
    badge(text, color)
}

fn test_summary((passed, failed, skipped): Counts, t: ThemeTokens) -> Div {
    let mut bar = div()
        .w_full()
        .flex()
        .h(px(4.0))
        .rounded(px(2.0))
        .overflow_hidden()
        .bg(t.border);
    let mut labels = row().flex_wrap();
    let total = passed as f64 + failed as f64 + skipped as f64;
    for (n, title, color) in [
        (passed, "passed", t.block_success),
        (failed, "failed", t.block_failure),
        (skipped, "skipped", t.text_muted),
    ] {
        labels = labels.child(label(
            format!("{n} {title}"),
            if n == 0 { t.text_muted } else { color },
        ));
        if n > 0 {
            bar = bar.child(
                div()
                    .h_full()
                    .w(relative((n as f64 / total) as f32))
                    .bg(color),
            );
        }
    }
    div()
        .flex()
        .flex_col()
        .gap(px(7.0))
        .child(labels)
        .child(bar)
}

fn git_summary(git: &GitSummary, t: ThemeTokens) -> Div {
    let mut block = div().flex().flex_col().gap(px(5.0)).min_w_0();
    for (name, value) in [
        ("Branch", &git.branch),
        ("Commit", &git.commit),
        ("Changes", &git.stat),
    ] {
        if let Some(value) = value {
            block = block.child(
                row()
                    .child(label(name, t.text_muted).w(px(60.0)).flex_shrink_0())
                    .child(label(value.clone(), t.text_primary)),
            );
        }
    }
    for (code, path) in &git.files {
        let color = match code.as_str() {
            "A" | "new file" | "??" => t.block_success,
            "D" | "deleted" => t.block_failure,
            _ => t.link,
        };
        block = block.child(
            row()
                .font_family(MONO_FONT)
                .child(badge(code.clone(), color))
                .child(label(path.clone(), t.text_secondary)),
        );
    }
    if git.count > git.files.len() {
        block = block.child(label(
            format!("+{} more files", git.count - git.files.len()),
            t.text_muted,
        ));
    }
    block
}

fn plot(bars: &[f32], t: ThemeTokens) -> Div {
    let signed = bars.iter().any(|&v| v < 0.);
    let scale = if signed { 32. } else { 64. };
    let mut plot = row().gap(px(2.0)).h(px(64.0));
    for &v in bars {
        let top = if v > 0. { scale * (1. - v) } else { scale };
        plot = plot.child(
            div().flex_1().h_full().pt(px(top)).child(
                div()
                    .w_full()
                    .h(px(v.abs() * scale))
                    .rounded(px(2.0))
                    .bg(if v < 0. {
                        t.chart_contrast
                    } else {
                        t.chart_accent
                    }),
            ),
        );
    }
    plot
}

fn cell(id: SharedString, text: SharedString, color: Hsla) -> Div {
    div()
        .min_w_0()
        .w_full()
        .font_family(MONO_FONT)
        .whitespace_normal()
        .text_size(px(12.0))
        .line_height(relative(1.45))
        .text_color(color)
        .child(ToolPlainText { id, text })
}

pub(crate) fn render(
    target: ChatRowTarget,
    index: usize,
    tool: &ChatTool,
    tokens: ThemeTokens,
    host: &UiHost,
) -> Option<Div> {
    let exec = tool
        .execution
        .0
        .get_or_init(|| Execution::new(tool).map(Arc::new))
        .as_deref()?;
    let t = tokens;
    let key = format!("{}execution-{}-{index}", target.prefix(), target.pane_id);
    let glyph = |path: &'static str| {
        svg()
            .path(path)
            .size(px(15.0))
            .flex_shrink_0()
            .text_color(t.link)
            .into_any_element()
    };
    let (icon, input_label, output_label) = match exec.kind {
        Kind::Shell => (glyph("icons/terminal.svg"), "Command", "Output"),
        Kind::Git => (glyph("icons/git-branch.svg"), "Command", "Output"),
        Kind::Notebook => (glyph("icons/code-brackets.svg"), "In", "Out"),
        Kind::Mcp => (
            server_icon(t.link).into_any_element(),
            "Arguments",
            "Result",
        ),
    };
    let header = row()
        .px(px(10.0))
        .py(px(6.0))
        .bg(t.pane_header_bg)
        .child(icon)
        .child(
            label(exec.title.clone(), t.text_primary)
                .flex_1()
                .text_size(px(13.0)),
        )
        .when_some(tool.shell.and_then(|s| s.duration_ms), |row, ms| {
            let text = if ms < 1000 {
                format!("{ms} ms")
            } else {
                format!("{:.2} s", ms as f64 / 1000.)
            };
            row.child(label(text, t.text_muted))
        })
        .child(status(tool, t));
    let mut card = div()
        .relative()
        .min_w_0()
        .w_full()
        .flex()
        .flex_col()
        .rounded(px(9.0))
        .overflow_hidden()
        .border_1()
        .border_color(t.border_subtle)
        .text_size(px(12.0))
        .child(header);
    if !exec.input.is_empty() {
        card = card.child(
            div()
                .bg(t.chat().surface)
                .px(px(11.0))
                .pt(px(4.0))
                .pb(px(9.0))
                .min_w_0()
                .child(
                    row()
                        .child(label(input_label, t.text_muted).flex_1())
                        .child(chat_copy_button(
                            format!("{key}-copy").into(),
                            exec.input.clone(),
                            format!("Copy {}", input_label.to_ascii_lowercase()).into(),
                            t,
                        )),
                )
                .child(cell(
                    format!("{key}-in").into(),
                    exec.input.clone(),
                    t.text_primary,
                )),
        );
    }
    let running = tool.state == ToolState::Running;
    let mut body = div()
        .min_w_0()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .px(px(11.0))
        .py(px(9.0))
        .border_t_1()
        .border_color(t.border_subtle);
    if tool.output.is_empty() {
        let notice = if running {
            "Waiting for output…"
        } else {
            "No text output"
        };
        return Some(card.child(body.child(label(notice, t.text_muted))));
    }
    card = card.children(tool_paint_marker(tool.id.as_deref(), true));
    if !tool.expanded_output {
        body = body.debug_selector(move || format!("tool-output-{index}"));
    }
    let report = if running {
        &Report::Plain
    } else {
        exec.settled.get_or_init(|| exec.report(&tool.output))
    };
    match report {
        Report::Tests(counts, failures) => {
            body = body.child(test_summary(*counts, t));
            for (i, failure) in failures.iter().take(tool.expanded_calls.len()).enumerate() {
                let expanded = tool.expanded_calls[i];
                let title = row()
                    .py(px(3.0))
                    .child(label(failure.name.clone(), t.block_failure).flex_1())
                    .when(!expanded, |row| row.child(tool_activity_chevron(false, t)));
                body = body.child(tool_detail_button(
                    title,
                    target,
                    index,
                    Some(i),
                    expanded,
                    t,
                    host,
                ));
                if expanded {
                    body = body.child(cell(
                        format!("{key}-failure-{i}").into(),
                        failure.detail.clone(),
                        t.text_secondary,
                    ));
                }
            }
        }
        Report::Git(summary) => body = body.child(git_summary(summary, t)),
        Report::Plain | Report::Chart(_) => {
            let output = if running {
                exec.live.get_or_init(|| live_tail(&tool.output)).clone()
            } else {
                tool.output.clone()
            };
            let title = if running && output.len() < tool.output.len() {
                "Latest output"
            } else {
                output_label
            };
            body = body
                .child(
                    row()
                        .child(label(title, t.text_muted).flex_1())
                        .child(chat_copy_button(
                            format!("{key}-copy-output").into(),
                            tool.output.clone(),
                            "Copy output".into(),
                            t,
                        )),
                )
                .child(cell(format!("{key}-out").into(), output, t.text_secondary));
            if let Report::Chart(bars) = report {
                body = body.child(plot(bars, t));
            }
        }
    }
    Some(card.child(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runner_totals_do_not_count_suite_or_case_rows_twice() {
        for (output, expected) in [
            (
                "test broken ... FAILED\ntest result: FAILED. 2 passed; 1 failed; 1 ignored; 0 measured; 19 filtered out\ntest result: ok. 4 passed; 0 failed; 0 ignored;",
                (6, 1, 1),
            ),
            (
                "Test Suites: 1 failed, 2 passed\nTests: 3 failed, 2 skipped, 6 passed, 11 total",
                (6, 3, 2),
            ),
            (
                " Test Files  1 failed | 1 passed\n Tests  2 failed | 7 passed | 3 skipped (12)",
                (7, 2, 3),
            ),
            (
                "==== \x1b[31m1 failed\x1b[0m, 8 passed, 2 skipped, 3 warnings in 2.0s ===",
                (8, 1, 2),
            ),
            (" 12 pass\n 1 skip\n 2 fail\nRan 15 tests", (12, 2, 1)),
            ("# tests 8\n# pass 6\n# fail 1\n# skipped 1", (6, 1, 1)),
            (
                "Ran 9 tests in 0.2s\n\nFAILED (failures=2, errors=1, skipped=2)",
                (4, 3, 2),
            ),
            (
                "--- PASS: TestRead (0.1s)\n--- FAIL: TestWrite (0.1s)\n--- SKIP: TestLive (0.0s)",
                (1, 1, 1),
            ),
        ] {
            assert_eq!(test_counts(output), Some(expected), "{output}");
        }
        assert_eq!(
            test_counts("error: 2 failed builds\n1 failed to launch\n2 errors"),
            None
        );
    }

    #[test]
    fn failures_keep_individual_backtraces_and_summary_survives_large_utf8_output() {
        let run = "---- a stdout ----\nthread 'a' panicked at first\n---- b stdout ----\nsecond\nfailures:\na\nb\ntest result: FAILED. 1 passed; 2 failed; 0 ignored";
        let details = failures(run, 2);
        assert!(details[0].detail.contains("first") && !details[0].detail.contains("second"));
        assert_eq!(details[1].name.as_str(), "b");
        assert!(details[1].detail.ends_with("second"));
        assert_eq!(
            test_counts(&format!("{}\n{run}", "界".repeat(REPORT_BYTES / 2))),
            Some((1, 2, 0))
        );
    }

    #[test]
    fn git_preserves_spaces_and_distinguishes_branch_from_commit() {
        assert_eq!(
            git_operation("cd src && git -C repo -c color.ui=false status -sb"),
            Some("status")
        );
        assert_eq!(git_operation("echo git status"), None);
        let status = GitSummary::parse(
            "git status -sb",
            "## main...origin/main\n M a b.rs\n?? new file.txt",
        );
        assert_eq!(status.branch.as_deref(), Some("main...origin/main"));
        assert_eq!(status.files[0].1.as_str(), "a b.rs");
        assert_eq!(status.files[1].0.as_str(), "??");
        let commit = GitSummary::parse(
            "git commit",
            "[feature 0ba12cd] fix ordering\n 2 files changed, 3 insertions(+)",
        );
        assert_eq!(commit.branch.as_deref(), Some("feature"));
        assert_eq!(commit.commit.as_deref(), Some("0ba12cd  fix ordering"));
        assert!(commit.stat.unwrap().starts_with("2 files"));
    }

    #[test]
    fn notebook_charts_require_finite_series_and_mcp_names_keep_the_operation() {
        assert_eq!(chart("[-2, 0, 4]"), Some(vec![-0.5, 0., 1.]));
        assert_eq!(chart("[1, 1e99]"), None);
        assert_eq!(chart("[1, \"unknown\"]"), None);
        assert_eq!(
            mcp_call("mcp__git_create_issue"),
            Some(("git", "create_issue"))
        );
        assert_eq!(
            mcp_call("mcp__my_server__list_files"),
            Some(("my_server", "list_files"))
        );
    }
}
