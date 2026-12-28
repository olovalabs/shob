use std::{cell::Cell, time::Instant};

use gpui::Global;
use gpui_component::{
    menu::{DropdownMenu as _, PopupMenuItem},
    progress::Progress,
};

use super::*;

const POLL: Duration = Duration::from_millis(400);
const HIDDEN: Duration = Duration::from_secs(3);
const LEASE: Duration = Duration::from_secs(6);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Panel {
    session_id: String,
    capture: Option<Capture>,
    setup: Option<Setup>,
}

#[derive(Deserialize)]
struct Capture {
    id: String,
    live: bool,
    active: bool,
    closing: bool,
    muted: bool,
    phase: String,
    issue: Option<String>,
    input: u8,
    output: u8,
    text: String,
    turns: Vec<Turn>,
}

#[derive(Deserialize)]
struct Turn {
    role: String,
    text: String,
}

#[derive(Deserialize)]
struct Setup {
    revision: String,
    inputs: Vec<Device>,
    outputs: Vec<Device>,
    input: String,
    output: String,
    provider: String,
    idle: f64,
    enabled: bool,
    available: bool,
    busy: bool,
}

#[derive(Clone, Deserialize)]
struct Device {
    id: String,
    name: String,
}

struct Binding {
    id: String,
    session: String,
    generation: String,
    context: String,
}

struct Recording(Option<String>);
impl Global for Recording {}

pub(crate) fn voice_recording(cx: &App) -> bool {
    cx.try_global::<Recording>()
        .is_some_and(|owner| owner.0.is_some())
}

fn release(id: &str, cx: &mut App) {
    if cx
        .try_global::<Recording>()
        .and_then(|owner| owner.0.as_deref())
        == Some(id)
    {
        cx.global_mut::<Recording>().0 = None;
        cx.refresh_windows();
    }
}

pub(super) struct Fields {
    voice: Entity<InputState>,
    instructions: Entity<InputState>,
    input: Option<String>,
    output: Option<String>,
    pending: Option<Binding>,
    binding: Option<Binding>,
    rendered: Cell<Instant>,
    _release: gpui::Subscription,
}

impl Fields {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Manage>) -> Self {
        Self {
            voice: field("Use the configured voice", 128, window, cx),
            instructions: field("Add optional instructions for this call", 4096, window, cx),
            input: None,
            output: None,
            pending: None,
            binding: None,
            rendered: Cell::new(Instant::now()),
            _release: cx.on_release(|this, cx| this.leave_voice(cx)),
        }
    }
}

fn device_name<'a>(devices: &'a [Device], selected: &str) -> &'a str {
    if selected.is_empty() {
        "System default"
    } else {
        devices
            .iter()
            .find(|device| device.id == selected)
            .map_or("Unavailable device", |device| device.name.as_str())
    }
}

impl Manage {
    pub(super) fn claim_voice(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(binding) = self.voice.pending.take() else {
            return false;
        };
        let ready = self.voice_target(&binding, cx).is_some_and(|owner| {
            let local = &owner.read(cx).voice_dictation;
            local.session.is_none() && local.desktop.session.is_none() && local.call.is_none()
        });
        if !ready || voice_recording(cx) {
            self.error = Some(
                if ready || voice_recording(cx) {
                    "Stop the other recording before starting Voice."
                } else {
                    "The pane changed or local dictation is active. Refresh Voice."
                }
                .into(),
            );
            cx.notify();
            return false;
        }
        cx.set_global(Recording(Some(binding.id.clone())));
        self.voice.binding = Some(binding);
        true
    }

    fn voice_target(&self, binding: &Binding, cx: &App) -> Option<Entity<AppState>> {
        let owner = self.owner.upgrade()?;
        let pane = owner.read(cx).pane_ref(self.pane_id)?;
        (pane.generation == binding.generation
            && pane.chat.active
            && pane.chat.bridge.as_ref()?.session_id().as_deref() == Some(binding.session.as_str()))
        .then_some(owner)
    }

    pub(super) fn leave_voice(&mut self, cx: &mut App) {
        self.monitor = None;
        self.voice.pending = None;
        let Some(binding) = self.voice.binding.take() else {
            return;
        };
        let response = self.voice_target(&binding, cx).and_then(|owner| {
            owner
                .read(cx)
                .agent_query(
                    self.pane_id,
                    json!({
                        "type": "shob_manage", "action": "voiceStop", "params": {
                            "context": binding.context, "session": binding.session,
                            "id": binding.id, "discard": "yes"
                        }
                    }),
                )
                .ok()
        });
        if cx
            .try_global::<Recording>()
            .and_then(|owner| owner.0.as_deref())
            != Some(binding.id.as_str())
        {
            return;
        }
        // If the cancellation cannot reach the worker, stop renewing its lease.
        cx.spawn(async move |cx| {
            if let Some(response) = response {
                smol::future::race(
                    async {
                        if receive(response).await.is_err() {
                            smol::Timer::after(LEASE).await;
                        }
                    },
                    async {
                        smol::Timer::after(LEASE).await;
                    },
                )
                .await;
            } else {
                smol::Timer::after(LEASE).await;
            }
            cx.update(|cx| release(&binding.id, cx));
        })
        .detach();
    }

    pub(super) fn voice_params(&self) -> Value {
        self.voice.binding.as_ref().map_or_else(
            || json!({}),
            |binding| json!({"id": binding.id, "session": binding.session}),
        )
    }

    pub(super) fn monitor_voice(&mut self, cx: &mut Context<Self>) {
        let Some(binding) = &self.voice.binding else {
            return;
        };
        if self.voice_target(binding, cx).is_none() {
            self.leave_voice(cx);
            self.error = Some("The pane or session changed. Refresh Voice.".into());
            return;
        }
        let Some(Data::Voice(panel)) = self.reply.as_ref().map(|reply| &reply.data) else {
            return;
        };
        if panel.session_id != binding.session {
            self.leave_voice(cx);
            return;
        }
        let Some(capture) = panel
            .capture
            .as_ref()
            .filter(|capture| capture.id == binding.id)
        else {
            self.leave_voice(cx);
            return;
        };
        if !capture.active {
            release(&binding.id, cx);
            return;
        }
        let params = self.voice_params();
        self.monitor = Some(cx.spawn(async move |this, cx| {
            smol::Timer::after(POLL).await;
            let _ = this.update(cx, |this, cx| {
                if this.voice.rendered.get().elapsed() >= HIDDEN
                    || this
                        .voice
                        .binding
                        .as_ref()
                        .is_none_or(|binding| this.voice_target(binding, cx).is_none())
                {
                    this.leave_voice(cx);
                    this.reply = None;
                    cx.notify();
                } else {
                    this.query_worker("voice", params, true, cx);
                }
            });
        }));
    }

    fn review_voice(&mut self, live: bool, cx: &mut Context<Self>) {
        let Some(Reply {
            data: Data::Voice(panel),
            context,
            ..
        }) = &self.reply
        else {
            return;
        };
        let Some(setup) = &panel.setup else { return };
        let Some(owner) = self.owner.upgrade() else {
            return;
        };
        let Some(pane) = owner.read(cx).pane_ref(self.pane_id) else {
            return;
        };
        let mut random = [0_u8; 16];
        if getrandom::fill(&mut random).is_err() {
            self.error = Some("Could not start a recording. Try again.".into());
            cx.notify();
            return;
        }
        let binding = Binding {
            id: format!("{:032x}", u128::from_ne_bytes(random)),
            session: panel.session_id.clone(),
            generation: pane.generation.clone(),
            context: context.clone(),
        };
        let input = self.voice.input.as_deref().unwrap_or(&setup.input);
        let output = self.voice.output.as_deref().unwrap_or(&setup.output);
        let microphone = device_name(&setup.inputs, input);
        let (message, label, action) = if live {
            (
                format!(
                    "Use {microphone} and play the call on {}? The Live provider ({}) receives microphone audio and conversation context. The call is part of this chat. Leaving Voice stops the call.",
                    device_name(&setup.outputs, output),
                    setup.provider
                ),
                "Start live call",
                "voiceLive",
            )
        } else {
            (
                format!(
                    "Record from {microphone}? The configured speech-to-text model may send audio to its provider. Stopping produces a draft for you to review; nothing is submitted. Leaving Voice discards unfinished dictation."
                ),
                "Start dictation",
                "voiceDictate",
            )
        };
        let params = json!({
            "session":binding.session, "id":binding.id, "revision":setup.revision, "record":"yes",
            "input":input, "output":output, "voice":self.voice.voice.read(cx).value().as_ref(),
            "instructions":self.voice.instructions.read(cx).value().as_ref()
        });
        self.voice.pending = Some(binding);
        self.review(message, label, action, params, cx);
    }

    fn device_menu(&self, setup: &Setup, output: bool, cx: &Context<Self>) -> impl IntoElement {
        let (id, label, devices, selected) = if output {
            (
                "voice-output",
                "Speaker",
                &setup.outputs,
                self.voice.output.as_ref().unwrap_or(&setup.output),
            )
        } else {
            (
                "voice-input",
                "Microphone",
                &setup.inputs,
                self.voice.input.as_ref().unwrap_or(&setup.input),
            )
        };
        let caption = format!("{label}: {}", device_name(devices, selected));
        let items = std::iter::once((String::new(), "System default".to_owned()))
            .chain(
                devices
                    .iter()
                    .map(|device| (device.id.clone(), device.name.clone())),
            )
            .collect::<Vec<_>>();
        let selected = selected.clone();
        let view = cx.weak_entity();
        Button::new(id)
            .small()
            .label(caption)
            .disabled(self.request.is_some())
            .dropdown_menu(move |mut menu, _, _| {
                for (id, name) in &items {
                    let view = view.clone();
                    let chosen = id.clone();
                    menu = menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(id == &selected)
                            .on_click(move |_, _, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    if output {
                                        this.voice.output = Some(chosen.clone());
                                    } else {
                                        this.voice.input = Some(chosen.clone());
                                    }
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu.scrollable(true)
            })
    }

    fn insert_voice_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Reply {
            data: Data::Voice(panel),
            ..
        }) = &self.reply
        else {
            return;
        };
        let Some(binding) = self.voice.binding.as_ref() else {
            return;
        };
        let Some(capture) = panel.capture.as_ref().filter(|capture| {
            capture.id == binding.id
                && !capture.active
                && !capture.live
                && !capture.text.trim().is_empty()
        }) else {
            return;
        };
        let Some(owner) = self.voice_target(binding, cx) else {
            self.leave_voice(cx);
            self.error = Some("The original chat changed. The transcript was not inserted.".into());
            cx.notify();
            return;
        };
        let text = capture.text.trim();
        let pane_id = self.pane_id;
        let inserted = owner.update(cx, |app, cx| {
            let Some(input) = app
                .pane_ref(pane_id)
                .filter(|pane| !pane.chat.has_inline_worker() && pane.chat.auth.is_none())
                .and_then(|pane| pane.input_state.clone())
            else {
                return false;
            };
            let current = input.read(cx).value();
            let draft = crate::append_dictated_text(current.as_ref(), text);
            input.update(cx, |state, cx| state.set_value(draft, window, cx));
            let value = input.read(cx).value();
            if value == current {
                return false;
            }
            if let Some(pane) = app.pane_mut(pane_id) {
                pane.pending_draft = value.to_string();
            }
            app.schedule_workspace_save(cx);
            cx.notify();
            true
        });
        if !inserted {
            self.error = Some("The transcript did not fit or the composer is unavailable.".into());
            cx.notify();
            return;
        }
        let params = json!({"id":binding.id, "session":binding.session});
        self.voice.binding = None;
        self.send("voiceClear", params, cx);
    }

    pub(super) fn render_voice(&self, panel: &Panel, cx: &mut Context<Self>) -> Div {
        self.voice.rendered.set(Instant::now());
        let t = *active_tokens(cx);
        let busy = self.request.is_some();
        let mut page = column();
        if let Some(capture) = panel.capture.as_ref().filter(|capture| {
            self.voice.binding.as_ref().is_some_and(|binding| {
                binding.id == capture.id
                    && binding.session == panel.session_id
                    && self.voice_target(binding, cx).is_some()
            })
        }) {
            let mut controls = row();
            let params = json!({"id":capture.id, "session":panel.session_id});
            if capture.active {
                if capture.live && capture.phase != "connecting" {
                    let mut mute = params.clone();
                    mute["muted"] = json!(if capture.muted { "no" } else { "yes" });
                    controls = controls.child(
                        button("voice-mute", if capture.muted { "Unmute" } else { "Mute" })
                            .disabled(busy || capture.closing)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.send("voiceMute", mute.clone(), cx)
                            })),
                    );
                }
                if capture.live || !capture.closing {
                    let stop = params.clone();
                    let label = if capture.live {
                        "End live call"
                    } else if capture.phase == "starting" {
                        "Cancel startup"
                    } else {
                        "Stop and transcribe"
                    };
                    controls = controls.child(
                        button("voice-stop", label)
                            .danger()
                            .disabled(busy || capture.closing)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.send("voiceStop", stop.clone(), cx)
                            })),
                    );
                }
                if !capture.live {
                    let mut discard = params;
                    discard["discard"] = json!("yes");
                    controls = controls.child(
                        button("voice-discard-active", "Cancel and discard")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.send("voiceStop", discard.clone(), cx)
                            })),
                    );
                }
            } else {
                controls = controls.child(
                    button(
                        "voice-clear",
                        if capture.live {
                            "Clear transcript view"
                        } else {
                            "Discard draft"
                        },
                    )
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.send("voiceClear", params.clone(), cx)
                    })),
                );
                if !capture.live && !capture.text.trim().is_empty() {
                    controls = controls.child(
                        button("voice-insert", "Append to composer")
                            .primary()
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.insert_voice_draft(window, cx)
                            })),
                    );
                }
            }
            let mut status = card(t)
                .child(heading(
                    if capture.live {
                        "Live call"
                    } else {
                        "Dictation"
                    },
                    t,
                ))
                .child(capture.phase.clone())
                .children(capture.issue.iter().cloned())
                .when(capture.active, |status| {
                    status
                        .child(format!("Microphone {}%", capture.input))
                        .child(Progress::new().value(f32::from(capture.input)))
                        .when(capture.live, |status| {
                            status
                                .child(format!("Speaker {}%", capture.output))
                                .child(Progress::new().value(f32::from(capture.output)))
                        })
                })
                .child(controls);
            if !capture.live && !capture.text.trim().is_empty() {
                status = status
                    .child(heading(
                        if capture.active {
                            "Preview"
                        } else {
                            "Draft for review"
                        },
                        t,
                    ))
                    .child(capture.text.clone());
            }
            for turn in &capture.turns {
                status = status.child(
                    div()
                        .child(heading(
                            if turn.role == "user" {
                                "You"
                            } else {
                                "Assistant"
                            },
                            t,
                        ))
                        .child(turn.text.clone()),
                );
            }
            page = page.child(status);
            if capture.active {
                return page;
            }
        }
        let Some(setup) = &panel.setup else {
            return page.child("Voice is already in use for this chat. Stop it in the original panel, then refresh.");
        };
        let disabled = busy || setup.busy || voice_recording(cx);
        page.child(card(t).child(heading("Audio devices", t))
            .child("These choices apply to recordings started from this panel.")
            .child(row().child(self.device_menu(setup, false, cx)).child(self.device_menu(setup, true, cx))))
            .child(card(t).child(heading("Live conversation", t))
                .child(format!("Provider: {} · Idle timeout: {}", setup.provider,
                    if setup.idle == 0.0 { "off".to_owned() } else { format!("{} min", setup.idle) }))
                .child(Input::new(&self.voice.voice).disabled(busy))
                .child(Input::new(&self.voice.instructions).disabled(busy))
                .child(button("voice-live", "Review live call").primary().disabled(disabled)
                    .on_click(cx.listener(|this, _, _, cx| this.review_voice(true, cx)))))
            .child(card(t).child(heading("Dictation", t))
                .child(if setup.available {
                    "Record speech to review as a draft. Dictation never sends a message."
                } else if setup.enabled {
                    "Choose an available dictation model in Settings."
                } else {
                    "Enable speech-to-text to record a draft using the runtime's dictation model."
                })
                .child(row().child(button("voice-record", "Review dictation").primary()
                    .disabled(disabled || !setup.available)
                    .on_click(cx.listener(|this, _, _, cx| this.review_voice(false, cx))))
                    .child(button("voice-enable", if setup.enabled { "Disable speech-to-text" } else { "Enable speech-to-text" })
                        .disabled(disabled).on_click(cx.listener({
                            let enabled = !setup.enabled;
                            let params = json!({"session":panel.session_id, "revision":setup.revision,
                                "enabled":if enabled { "yes" } else { "no" }});
                            move |this, _, _, cx| this.review(if enabled {
                                "Enable speech-to-text in the runtime settings? This does not start recording."
                            } else {
                                "Disable speech-to-text in the runtime settings?"
                            }.into(), if enabled { "Enable" } else { "Disable" }, "voiceEnable", params.clone(), cx)
                        })))))
    }
}
