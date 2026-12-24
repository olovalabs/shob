use crate::{ChatMessage, ThemeTokens, UiHost, chat_minimap};
use gpui::{
    App, ClipboardItem, EntityId, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement, StatefulInteractiveElement as _, Styled, Task, Window, div, px, svg,
};
use gpui_component::{
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    menu::{DropdownMenu as _, PopupMenuItem},
    notification::{Notification, NotificationType},
};
use std::sync::{Arc, Weak};

#[derive(Default)]
struct ReadAloud(Option<Playback>);
impl gpui::Global for ReadAloud {}

struct Playback {
    message: Weak<ChatMessage>,
    view: EntityId,
    _task: Task<()>,
}

impl Playback {
    fn matches(&self, message: &Arc<ChatMessage>) -> bool {
        self.message.as_ptr() == Arc::as_ptr(message)
    }
}

async fn speak(message: Arc<ChatMessage>) -> anyhow::Result<()> {
    use smol::io::AsyncWriteExt as _;
    use std::process::Stdio;

    let text = chat_minimap::preview_text(&message.text);
    #[cfg(target_os = "linux")]
    let amplitude = crate::sound::volume().to_string();
    #[cfg(target_os = "linux")]
    let (program, args) = ("espeak-ng", &["-a", amplitude.as_str(), "--stdin"][..]);
    #[cfg(target_os = "macos")]
    let (program, args) = ("/usr/bin/say", &[] as &[&str]);
    #[cfg(windows)]
    let (program, args) = (
        "powershell.exe",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::InputEncoding = [Text.Encoding]::UTF8; Add-Type -AssemblyName System.Speech; (New-Object System.Speech.Synthesis.SpeechSynthesizer).Speak([Console]::In.ReadToEnd())",
        ][..],
    );
    let mut child = async_process::Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| anyhow::anyhow!("Could not start {program}: {err}"))?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .await?;
    anyhow::ensure!(
        child.status().await?.success(),
        "{program} could not play audio"
    );
    Ok(())
}

fn toggle_read_aloud(message: &Arc<ChatMessage>, view: EntityId, window: &Window, cx: &mut App) {
    if let Some(previous) = cx.default_global::<ReadAloud>().0.take() {
        cx.notify(previous.view);
        if previous.matches(message) {
            return;
        }
    }
    let speech = cx.background_executor().spawn(speak(Arc::clone(message)));
    let task = window.spawn(cx, async move |cx| {
        let result = speech.await;
        let _ = cx.update(|window, cx| {
            cx.default_global::<ReadAloud>().0.take();
            cx.notify(view);
            if let Err(error) = result {
                window.push_notification(
                    Notification::new()
                        .title("Read aloud unavailable")
                        .message(error.to_string())
                        .with_type(NotificationType::Error),
                    cx,
                );
            }
        });
    });
    cx.default_global::<ReadAloud>().0 = Some(Playback {
        message: Arc::downgrade(message),
        view,
        _task: task,
    });
    cx.notify(view);
}

pub(super) fn render(
    message: &Arc<ChatMessage>,
    target: crate::ChatRowTarget,
    (start, end): (usize, usize),
    host: &UiHost,
    tokens: ThemeTokens,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let view = window.current_view();
    let playing = cx
        .try_global::<ReadAloud>()
        .and_then(|state| state.0.as_ref())
        .is_some_and(|playback| playback.matches(message));
    let color = tokens.chat().muted;
    let answer = Arc::clone(message);
    let speech = Arc::clone(message);
    let host = host.clone();
    let prefix = target.prefix();
    let pane_id = target.pane_id;
    let worker = target.worker;
    let button = |id: &'static str, title: &'static str, icon: &'static str| {
        Button::new((gpui::SharedString::from(format!("{prefix}{id}")), end))
            .debug_selector(move || format!("{id}-{end}"))
            .role(gpui::Role::Button)
            .aria_label(title)
            .ghost()
            .compact()
            .size(px(24.))
            .cursor_pointer()
            .tooltip(title)
            .child(svg().path(icon).size(px(15.)).text_color(color))
    };
    let key_answer = Arc::clone(message);
    let key_speech = Arc::clone(message);
    let annotate = Arc::clone(message);
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .child(
            button("chat-copy-answer", "Copy answer", "icons/chat-copy.svg")
                .on_key_down(move |event: &KeyDownEvent, _, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        cx.write_to_clipboard(ClipboardItem::new_string(key_answer.text.clone()));
                    }
                })
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(answer.text.clone()))
                }),
        )
        .child(
            button(
                "chat-read-aloud",
                if playing {
                    "Stop reading"
                } else {
                    "Read aloud"
                },
                if playing {
                    "icons/x.svg"
                } else {
                    "icons/read-aloud.svg"
                },
            )
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    toggle_read_aloud(&key_speech, view, window, cx);
                }
            })
            .on_click(move |_, window, cx| toggle_read_aloud(&speech, view, window, cx)),
        )
        .children((!worker).then(|| {
            button(
                "chat-annotate-answer",
                "Annotate a line",
                "icons/pencil.svg",
            )
            .on_click(host.listener(move |this, _, window, cx| {
                this.annotate_message(pane_id, annotate.clone(), window, cx);
            }))
        }))
        .child(
            button("chat-response-more", "More actions", "icons/ellipsis.svg").dropdown_menu(
                move |menu, _, _| {
                    menu.item(
                        PopupMenuItem::new("Copy full response").on_click(host.listener(
                            move |this, _, _, cx| {
                                this.copy_chat_response(pane_id, worker, start..=end, cx)
                            },
                        )),
                    )
                    .item(
                        PopupMenuItem::new("Export conversation…").on_click(host.listener(
                            move |this, _, window, cx| this.export_context(pane_id, window, cx),
                        )),
                    )
                },
            ),
        )
}
