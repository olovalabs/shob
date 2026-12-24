use crate::{
    AppState, ChatMessage, ChatRole, ThemeTokens, UiHost, project_diff::DiffLineKind,
    set_input_text, tool_path_link,
};
use gpui::{
    AppContext as _, Context, Div, SharedString, Window, div, prelude::*, px, uniform_list,
};
use gpui_component::{
    WindowExt as _,
    dialog::DialogButtonProps,
    input::{Input, InputState},
    notification::{Notification, NotificationType},
};
use serde::Deserialize;
use std::{cell::Cell, rc::Rc, sync::Arc};

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Verdict {
    Correct,
    Incorrect,
}

#[derive(Deserialize)]
struct Finding {
    title: String,
    body: String,
    #[serde(deserialize_with = "priority")]
    priority: u8,
    confidence: f64,
    file_path: String,
    line_start: u32,
    line_end: u32,
}

// The reviewer schema uses ordinals; persisted findings can also use labels.
fn priority<'de, D: serde::Deserializer<'de>>(de: D) -> Result<u8, D::Error> {
    match serde_json::Value::deserialize(de)? {
        serde_json::Value::Number(n) => n
            .as_u64()
            .filter(|n| *n <= 3)
            .map(|n| n as u8)
            .ok_or_else(|| serde::de::Error::custom("expected priority 0–3")),
        serde_json::Value::String(s) if matches!(s.as_bytes(), [b'P', b'0'..=b'3']) => {
            Ok(s.as_bytes()[1] - b'0')
        }
        _ => Err(serde::de::Error::custom("expected priority P0–P3")),
    }
}

#[derive(Deserialize)]
pub(super) struct Report {
    overall_correctness: Verdict,
    explanation: String,
    confidence: f64,
    #[serde(default)]
    findings: Vec<Finding>,
}

impl Report {
    // Parse once per worker snapshot, never on scroll or when painting a card.
    pub(super) fn parse(output: &str) -> Option<Arc<Self>> {
        if output.len() > 512 * 1024
            || !output.trim_start().starts_with('{')
            || !output.contains("\"overall_correctness\"")
        {
            return None;
        }
        let mut report: Self = serde_json::from_str(output).ok()?;
        if !(0.0..=1.0).contains(&report.confidence)
            || report.explanation.trim().is_empty()
            || report.findings.len() > 128
            || report.findings.iter().any(|f| {
                f.line_start == 0
                    || f.line_end < f.line_start
                    || f.file_path.trim().is_empty()
                    || f.title.trim().is_empty()
                    || !(0.0..=1.0).contains(&f.confidence)
            })
        {
            return None;
        }
        report.findings.sort_by_key(|finding| finding.priority);
        Some(Arc::new(report))
    }

    fn verdict(&self) -> &'static str {
        match self.overall_correctness {
            Verdict::Correct => "Correct",
            Verdict::Incorrect => "Incorrect",
        }
    }

    pub(super) fn render(
        self: &Arc<Self>,
        pane_id: usize,
        key: &str,
        tokens: ThemeTokens,
        host: &UiHost,
    ) -> Div {
        let color = match self.overall_correctness {
            Verdict::Correct => tokens.block_success,
            Verdict::Incorrect => tokens.block_failure,
        };
        let count = self.findings.len();
        let mut card = div()
            .debug_selector(|| "review-verdict".into())
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(12.))
            .border_1()
            .border_color(tokens.border_subtle)
            .rounded(px(8.))
            .text_size(px(13.))
            .text_color(tokens.chat().foreground)
            .child(div().text_color(color).child(format!(
                "Review · {} · {:.0}% confidence · {count} {}",
                self.verdict(),
                self.confidence * 100.,
                if count == 1 { "finding" } else { "findings" }
            )))
            .child(self.explanation.clone());
        for (index, finding) in self.findings.iter().enumerate() {
            let priority = finding.priority;
            let location = if finding.line_start == finding.line_end {
                format!("{}:{}", finding.file_path, finding.line_start)
            } else {
                format!(
                    "{}:{}–{}",
                    finding.file_path, finding.line_start, finding.line_end
                )
            };
            let report = self.clone();
            let open = tool_path_link(
                format!("review-file-{key}-{index}").into(),
                format!("Open {location}"),
                host,
                move |this, window, cx| {
                    if let Some(pane) = this.pane_ref(pane_id) {
                        let finding = &report.findings[index];
                        let path = this
                            .agent_working_directory_ref(pane)
                            .join(&finding.file_path);
                        this.open_file_at(pane_id, path, Some((finding.line_start, 1)), window, cx);
                    }
                },
            );
            let report = self.clone();
            let address = tool_path_link(
                format!("review-address-{key}-{index}").into(),
                "Draft a request to address this finding".into(),
                host,
                move |this, window, cx| {
                    let f = &report.findings[index];
                    let request = format!(
                        "Verify this review finding against the current code and fix it if confirmed.\n[P{}] {} ({}:{}-{})\n{}",
                        f.priority, f.title, f.file_path, f.line_start, f.line_end, f.body
                    );
                    this.append_feedback(pane_id, &request, window, cx);
                },
            );
            card = card.child(
                div()
                    .debug_selector(move || format!("review-finding-P{priority}"))
                    .border_t_1()
                    .border_color(tokens.border_subtle)
                    .pt(px(8.))
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_color(match priority {
                                0 => tokens.block_failure,
                                1 => tokens.block_warning,
                                2 => tokens.text_primary,
                                _ => tokens.text_secondary,
                            })
                            .child(format!(
                                "P{priority} · {} · {:.0}%",
                                finding.title,
                                finding.confidence * 100.
                            )),
                    )
                    .child(open.text_color(tokens.link).underline().child(location))
                    .child(finding.body.clone())
                    .child(
                        address
                            .self_start()
                            .text_color(tokens.link)
                            .child("Ask to fix"),
                    ),
            );
        }
        card
    }
}

// Prefer the assembled reviewer yield to resultText, which can be wrapped or
// truncated. Keep the ordinary worker result path for history, replay and copy.
pub(super) fn structured_result(entry: &serde_json::Value) -> Option<String> {
    if let Some(output) = entry
        .get("structuredOutput")
        .or_else(|| entry.get("structured"))
    {
        let data = output.get("data")?;
        if output["status"] != "valid"
            || !matches!(
                data["overall_correctness"].as_str(),
                Some("correct" | "incorrect")
            )
        {
            return None;
        }
        return serde_json::to_string(data).ok();
    }

    // A detached task's completed progress event can precede (or replace)
    // delivery through wait. Only assemble completed reviewer sections; never
    // treat an aborted or intermediate yield as a verdict.
    if entry["status"] != "completed" || entry["agent"] != "reviewer" {
        return None;
    }
    let items = entry["extractedToolData"]["yield"].as_array()?;
    if items.len() > 512 {
        return None;
    }
    let mut verdict = None;
    let mut explanation = None;
    let mut confidence = None;
    let mut findings = Vec::new();
    for item in items {
        if item["status"] != "success" || item["schemaOverridden"] == true {
            continue;
        }
        let Some(labels) = item["type"].as_array() else {
            if !item["data"].is_null() {
                return None;
            }
            continue;
        };
        let data = &item["data"];
        for label in labels {
            match label.as_str() {
                Some("overall_correctness") => verdict = Some(data),
                Some("explanation") => explanation = Some(data),
                Some("confidence") => confidence = Some(data),
                Some("findings") if findings.len() < 128 => findings.push(data),
                _ => return None,
            }
        }
    }
    #[derive(serde::Serialize)]
    struct Sections<'a> {
        overall_correctness: &'a serde_json::Value,
        explanation: &'a serde_json::Value,
        confidence: &'a serde_json::Value,
        findings: Vec<&'a serde_json::Value>,
    }
    serde_json::to_string(&Sections {
        overall_correctness: verdict?,
        explanation: explanation?,
        confidence: confidence?,
        findings,
    })
    .ok()
}

// Sparse offsets keep the picker small even for a long, newline-heavy answer.
const LINE_BLOCK: usize = 128;

enum Source {
    Message {
        message: Arc<ChatMessage>,
        blocks: Vec<usize>,
        count: usize,
    },
    Diff {
        location: String,
        quote: SharedString,
    },
}

impl Source {
    fn message(message: Arc<ChatMessage>) -> Self {
        let mut blocks = Vec::new();
        let mut offset = 0;
        let mut count = 0;
        for line in message.text.split_inclusive('\n') {
            if count % LINE_BLOCK == 0 {
                blocks.push(offset);
            }
            offset += line.len();
            count += 1;
        }
        Self::Message {
            message,
            blocks,
            count,
        }
    }

    fn line(&self, index: usize) -> &str {
        match self {
            Self::Message {
                message, blocks, ..
            } => message.text[blocks[index / LINE_BLOCK]..]
                .lines()
                .nth(index % LINE_BLOCK)
                .unwrap(),
            Self::Diff { quote, .. } => quote,
        }
    }

    fn feedback(&self, index: usize, note: &str) -> String {
        let label = match self {
            Self::Message { message, .. } => format!(
                "{} message, line {}",
                if message.role == ChatRole::User {
                    "User"
                } else {
                    "Assistant"
                },
                index + 1
            ),
            Self::Diff { location, .. } => location.clone(),
        };
        format!(
            "Feedback on {label}\n> {}\n\n{}",
            self.line(index),
            note.trim()
        )
    }
}

impl AppState {
    pub(super) fn annotate_review(
        &mut self,
        pane_id: usize,
        args: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match args.trim() {
            "code-review" => self.open_project_diff(pane_id, window, cx),
            "" | "message" => {
                let message = self
                    .pane_ref(pane_id)
                    .and_then(|pane| {
                        pane.chat.visible_messages().iter().rev().find(|msg| {
                            msg.role == ChatRole::Assistant
                                && !msg.streaming
                                && !msg.text.trim().is_empty()
                        })
                    })
                    .cloned();
                if let Some(message) = message {
                    self.annotate_message(pane_id, message, window, cx);
                } else {
                    window.push_notification(Notification::new().message("No completed answer to annotate. Use /annotate code-review for changes."), cx);
                }
            }
            _ => window.push_notification(
                Notification::new().message("Use /annotate message or /annotate code-review."),
                cx,
            ),
        }
    }

    pub(super) fn annotate_message(
        &mut self,
        pane_id: usize,
        message: Arc<ChatMessage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if message.text.is_empty() {
            window.push_notification(
                Notification::new().message("This message has no text to annotate."),
                cx,
            );
            return;
        }
        self.annotation_dialog(pane_id, Source::message(message), window, cx);
    }

    pub(super) fn annotate_diff_line(
        &mut self,
        pane_id: usize,
        path: &str,
        (kind, line): (DiffLineKind, usize),
        quote: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.pane_ref(pane_id);
        let owner = pane.and_then(|pane| pane.preview_owner).unwrap_or(pane_id);
        let side = match kind {
            DiffLineKind::Removed => "removed · old",
            DiffLineKind::Added => "added · new",
            DiffLineKind::Context => "context · new",
        };
        // Git's paths are repository-relative even when the session works in a subdirectory.
        let absolute = pane
            .and_then(|pane| pane.diff_preview.as_ref())
            .and_then(|view| view.result.as_ref()?.as_ref().ok())
            .map(|diff| diff.root.join(path));
        let path = absolute
            .as_deref()
            .and_then(|path| path.to_str())
            .unwrap_or(path);
        let location = format!("{path}:{line} ({side} line)");
        self.annotation_dialog(owner, Source::Diff { location, quote }, window, cx);
    }

    fn annotation_dialog(
        &mut self,
        pane_id: usize,
        source: Source,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let note = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("What should change?")
                .auto_grow(2, 5)
                .max_bytes(16384)
        });
        let form = note.clone();
        let source = Rc::new(source);
        let selected = Rc::new(Cell::new(0usize));
        let owner = cx.weak_entity();
        let tokens = self.tokens(cx);
        window.open_dialog(cx, move |dialog, _, _| {
            let mut dialog = dialog
                .title("Annotate line")
                .confirm()
                .button_props(DialogButtonProps::default().ok_text("Add to prompt"));
            match source.as_ref() {
                Source::Message { count, .. } => {
                    let selected = selected.clone();
                    let source = source.clone();
                    dialog = dialog.child(
                        uniform_list("annotation-lines", *count, move |range, _, _| {
                            range
                                .map(|index| {
                                    let selected = selected.clone();
                                    let line = source.line(index);
                                    let line =
                                        &line[..line.floor_char_boundary(line.len().min(512))];
                                    div()
                                        .id(("annotation-line", index))
                                        .debug_selector(move || {
                                            format!("annotation-line-{}", index + 1)
                                        })
                                        .h(px(26.))
                                        .w_full()
                                        .px(px(6.))
                                        .cursor_pointer()
                                        .truncate()
                                        .hover(move |s| s.bg(tokens.card_hover))
                                        .when(index == selected.get(), |row| {
                                            row.bg(tokens.pill_active_bg)
                                                .text_color(tokens.pill_active_fg)
                                        })
                                        .child(format!("{}   {line}", index + 1))
                                        .on_click(move |_, window, _| {
                                            selected.set(index);
                                            window.refresh();
                                        })
                                })
                                .collect::<Vec<_>>()
                        })
                        .h(px(170.))
                        .w_full(),
                    );
                }
                Source::Diff { location, .. } => dialog = dialog.child(location.clone()),
            }
            let owner = owner.clone();
            let note = form.clone();
            let selected = selected.clone();
            let source = source.clone();
            dialog
                .child(
                    div()
                        .id("annotation-quote")
                        .debug_selector(|| "annotation-quote".into())
                        .max_h(px(100.))
                        .overflow_y_scroll()
                        .text_color(tokens.text_secondary)
                        .child(source.line(selected.get()).to_owned()),
                )
                .child(Input::new(&form))
                .on_ok(move |_, window, cx| {
                    let note = note.read(cx).value();
                    if note.trim().is_empty() {
                        window.push_notification(
                            Notification::new()
                                .message("Enter feedback before adding it to the prompt.")
                                .with_type(NotificationType::Warning),
                            cx,
                        );
                        return false;
                    }
                    owner
                        .update(cx, |this, cx| {
                            this.append_feedback(
                                pane_id,
                                &source.feedback(selected.get(), &note),
                                window,
                                cx,
                            )
                        })
                        .unwrap_or(true)
                })
        });
        note.update(cx, |note, cx| note.focus(window, cx));
        cx.notify();
    }

    pub(super) fn draft_review(
        &mut self,
        pane_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self
            .pane_ref(pane_id)
            .filter(|pane| {
                pane.chat.auth.is_none() && !pane.input_submitting && !pane.chat.has_inline_worker()
            })
            .and_then(|pane| pane.input_state.clone())
        else {
            window.push_notification(
                Notification::new().message("Return to the agent chat to start a review."),
                cx,
            );
            return;
        };
        let draft = input.read(cx).value();
        if crate::command_argument(&draft, "/review").is_none() {
            let request = if draft.trim().is_empty() {
                "/review ".to_owned()
            } else {
                format!("/review Verify these notes independently against the changes:\n\n{draft}")
            };
            set_input_text(&input, request, window, cx);
        }
        self.focus_pane_input(pane_id, window, cx);
    }

    pub(super) fn draft_merge_resolution(
        &mut self,
        pane_id: usize,
        path: &str,
        line: usize,
        choice: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.pane_ref(pane_id) else {
            return;
        };
        let Some(owner) = pane.preview_owner else {
            return;
        };
        let Some(Ok(diff)) = pane
            .diff_preview
            .as_ref()
            .and_then(|view| view.result.as_ref())
        else {
            return;
        };
        let file = diff.root.join(path);
        let request = format!(
            "Read {:?} with the :conflicts selector. For the conflict starting at line {line}, \
             use conflict://N to resolve only that block: {choice}. If the marker has moved or is \
             ambiguous, ask me first. Verify the diff without staging or committing.",
            file
        );
        self.append_feedback(owner, &request, window, cx);
    }

    fn append_feedback(
        &mut self,
        pane_id: usize,
        feedback: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(input) = self
            .pane_ref(pane_id)
            .filter(|pane| {
                pane.chat.active
                    && pane.chat.auth.is_none()
                    && !pane.chat.has_inline_worker()
                    && !pane.input_submitting
            })
            .and_then(|pane| pane.input_state.clone())
        else {
            window.push_notification(
                Notification::new()
                    .message("Return to the agent chat to add feedback.")
                    .with_type(NotificationType::Warning),
                cx,
            );
            return false;
        };
        let mut draft = input.read(cx).value().to_string();
        if !draft.is_empty() {
            draft.push_str("\n\n");
        }
        draft.push_str(feedback);
        set_input_text(&input, draft, window, cx);
        cx.defer_in(window, move |this, window, cx| {
            this.focus_pane_input(pane_id, window, cx)
        });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn review_preserves_verdict_and_sorts_ordinal_and_labeled_priorities() {
        let finding = |priority: serde_json::Value| json!({"file_path":"lib.rs","line_start":4,"line_end":7,"title":"Handle input","body":"Check the bound.","confidence":0.9,"priority":priority});
        let mut result = json!({"structuredOutput":{"status":"valid","data":{"overall_correctness":"incorrect","explanation":"Risk of crash.","confidence":0.82,"findings":[finding(json!(3)),finding(json!("P0"))]}}});
        let report = Report::parse(&structured_result(&result).unwrap()).unwrap();
        assert_eq!(report.verdict(), "Incorrect");
        assert_eq!(report.findings[0].priority, 0);
        assert_eq!(report.findings[1].priority, 3);
        result["structuredOutput"]["data"]["findings"][0]["line_start"] = json!(8);
        assert!(Report::parse(&structured_result(&result).unwrap()).is_none());
        result["structuredOutput"]["status"] = json!("invalid");
        assert!(structured_result(&result).is_none());
    }

    #[test]
    fn detached_review_uses_final_scalar_and_ignores_aborted_findings() {
        let mut progress = json!({"agent":"reviewer", "status":"running", "extractedToolData":{"yield":[
            {"status":"success", "type":["overall_correctness"], "data":"incorrect"},
            {"status":"aborted", "type":["findings"], "data":{"title":"Discarded"}},
            {"status":"success", "type":["overall_correctness"], "data":"correct"},
            {"status":"success", "type":["confidence"], "data":0.8},
            {"status":"success", "type":["explanation"], "data":"No defects."}
        ]}});
        assert!(structured_result(&progress).is_none());
        progress["status"] = json!("completed");
        let report = Report::parse(&structured_result(&progress).unwrap()).unwrap();
        assert_eq!(report.verdict(), "Correct");
        assert!(report.findings.is_empty());
    }

    #[test]
    fn review_accepts_clean_verdict_without_findings() {
        let report = Report::parse(
            r#"{"overall_correctness":"correct","explanation":"No defects.","confidence":1}"#,
        )
        .unwrap();
        assert_eq!(report.verdict(), "Correct");
        assert!(report.findings.is_empty());
    }

    #[test]
    fn message_feedback_quotes_selected_source_line_including_blank_lines_and_unicode() {
        let message = Arc::new(ChatMessage::new(
            ChatRole::Assistant,
            "One\r\n\r\n  三\n".into(),
        ));
        let source = Source::message(message);
        assert_eq!(source.line(1), "");
        assert_eq!(
            source.feedback(2, " Fix this "),
            "Feedback on Assistant message, line 3\n>   三\n\nFix this"
        );
        let text = format!("{}尾行", "x\n".repeat(LINE_BLOCK));
        let source = Source::message(Arc::new(ChatMessage::new(ChatRole::Assistant, text)));
        assert_eq!(source.line(LINE_BLOCK), "尾行");
    }
}
