#[derive(Default)]
struct VoiceModelsUi {
    installed: Option<Vec<bool>>,
    scanning: bool,
    job: Option<VoiceModelJob>,
    message: Option<String>,
}

struct VoiceModelJob {
    index: usize,
    progress: Option<std::sync::Arc<crate::speech_models::DownloadProgress>>,
    _progress_task: Option<gpui::Task<()>>,
}

impl Drop for VoiceModelsUi {
    fn drop(&mut self) {
        if let Some(progress) = self.job.as_ref().and_then(|job| job.progress.as_ref()) {
            progress.cancel();
        }
    }
}

fn voice_download_bytes(bytes: u64) -> String {
    match bytes {
        0..1_000 => format!("{bytes} B"),
        1_000..1_000_000 => format!("{:.1} kB", bytes as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.2} GB", bytes as f64 / 1e9),
    }
}

impl AppState {
    fn scan_voice_models(&mut self, cx: &mut Context<Self>) {
        use crate::speech_models::{CATALOG, directory};
        if self.voice_models.scanning || self.voice_models.job.is_some() {
            return;
        }
        self.voice_models.scanning = true;
        cx.spawn(async move |this, cx| {
            let installed = smol::unblock(|| {
                let root = directory();
                CATALOG
                    .iter()
                    .map(|model| model.installed(&root))
                    .collect::<Vec<_>>()
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.voice_models.scanning = false;
                this.voice_models.installed = Some(installed);
                cx.notify();
            });
        })
        .detach();
    }

    fn change_voice_model(&mut self, index: usize, remove: bool, cx: &mut Context<Self>) {
        use crate::speech_models::{CATALOG, DownloadProgress, directory};
        use std::{sync::Arc, time::Duration};

        if self.voice_models.scanning || self.voice_models.job.is_some() {
            return;
        }
        let model = &CATALOG[index];
        let progress = (!remove).then(|| Arc::new(DownloadProgress::default()));
        let progress_task = progress.clone().map(|progress| {
            cx.spawn(async move |this, cx| {
                let executor = cx.background_executor().clone();
                let mut last_bytes = 0;
                loop {
                    executor.timer(Duration::from_millis(250)).await;
                    let bytes = progress.bytes_written();
                    if bytes != last_bytes {
                        last_bytes = bytes;
                        if this
                            .update(cx, |this, cx| {
                                if this.active_view == ActiveView::Settings
                                    && this.settings_section == SettingsSection::Voice
                                {
                                    cx.notify();
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            })
        });
        self.voice_models.job = Some(VoiceModelJob {
            index,
            progress: progress.clone(),
            _progress_task: progress_task,
        });
        self.voice_models.message = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = smol::unblock(move || {
                let root = directory();
                match progress {
                    Some(progress) => model.download(&root, &progress),
                    None => model.remove(&root),
                }
            })
            .await;
            let _ = this.update(cx, |this, cx| {
                this.voice_models.job = None;
                match result {
                    Ok(()) => {
                        if let Some(installed) = &mut this.voice_models.installed {
                            installed[index] = !remove;
                        }
                        if remove && this.settings.default_voice_model.as_deref() == Some(&model.id)
                        {
                            this.settings.default_voice_model = None;
                            this.schedule_workspace_save(cx);
                        }
                    }
                    Err(error) => {
                        this.voice_models.message = Some(format!("{}: {error}", model.name))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_voice_models(&self, narrow: bool, cx: &mut Context<Self>) -> Div {
        use crate::speech_models::{CATALOG, Engine};

        let tokens = self.tokens(cx);
        let Some(installed) = &self.voice_models.installed else {
            return div()
                .text_color(tokens.text_secondary)
                .child("Checking downloaded models…");
        };
        let busy = self.voice_models.scanning || self.voice_models.job.is_some();
        div().flex().flex_col().gap(px(8.0))
            .child(div().text_size(px(13.0)).text_color(tokens.text_secondary)
                .child(if crate::voice_dictation::supported_platform() {
                    "Set a downloaded model as the default to show the composer mic. Larger models may only update after a pause."
                } else {
                    "Models can be downloaded here. Composer dictation currently requires Linux with PipeWire."
                }))
            .children(self.voice_models.message.as_ref().map(|message| {
                div().text_size(px(13.0)).child(message.clone())
            }))
            .children(CATALOG.iter().enumerate().map(|(index, model)| {
                let selected = installed[index] && self.settings.default_voice_model.as_deref() == Some(&model.id);
                let job = self.voice_models.job.as_ref().filter(|job| job.index == index);
                let size = if model.size >= 1_000_000_000 {
                    format!("{:.1} GB", model.size as f64 / 1e9)
                } else {
                    format!("{} MB", model.size.div_ceil(1_000_000))
                };
                let engine = match model.engine {
                    Engine::Tstt => "tstt",
                    Engine::TranscribeCpp => "transcribe.cpp",
                };
                let mode = if model.supports_streaming { "Streaming-capable" } else { "Batch" };
                let languages = if model.languages == ["en"] { "English".into() } else if model.languages.len() == 1 {
                    model.languages[0].clone()
                } else {
                    format!("{} languages", model.languages.len())
                };
                div().p(px(10.0)).rounded(px(8.0)).border_1().border_color(tokens.titlebar_border)
                    .flex().gap(px(8.0))
                    .when(narrow, |row| row.flex_col())
                    .when(!narrow, |row| row.items_center().justify_between())
                    .child(div().min_w_0().flex().flex_col().gap(px(2.0))
                        .child(div().text_size(px(14.0)).font_weight(gpui::FontWeight::MEDIUM).child(model.name.clone()))
                        .child(div().text_size(px(12.0)).text_color(tokens.text_secondary)
                            .child(format!("{size} · {languages} · {mode} · {engine} · {}", model.license))))
                    .child(div().flex().items_center().gap(px(6.0))
                        .when(job.is_some(), |actions| {
                            if let Some(progress) = job.and_then(|job| job.progress.as_ref()) {
                                let cancelling = progress.is_cancelled();
                                let bytes = progress.bytes_written();
                                let status = if cancelling { "Cancelling…" } else if bytes == model.size { "Verifying…" } else { "Downloading…" };
                                let percent = bytes * 100 / model.size;
                                actions.child(div().flex().flex_col().text_size(px(12.0))
                                    .child(status)
                                    .child(format!("{} / {} ({percent}%)", voice_download_bytes(bytes), voice_download_bytes(model.size))))
                                    .child(Button::new(("voice-cancel", index)).label("Cancel").disabled(cancelling)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(progress) = this.voice_models.job.as_ref()
                                                .filter(|job| job.index == index).and_then(|job| job.progress.as_ref()) {
                                                progress.cancel();
                                                cx.notify();
                                            }
                                        })))
                            } else {
                                actions.child(div().text_size(px(12.0)).child("Removing…"))
                            }
                        })
                        .when(job.is_none() && !installed[index], |actions| {
                            actions.child(Button::new(("voice-download", index)).label("Download").disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| this.change_voice_model(index, false, cx))))
                        })
                        .when(job.is_none() && installed[index], |actions| {
                            actions.child(Button::new(("voice-default", index)).label(if selected { "Default" } else { "Set default" })
                                .disabled(busy || selected)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.settings.default_voice_model = Some(model.id.clone());
                                    this.schedule_workspace_save(cx);
                                    cx.notify();
                                })))
                                .child(Button::new(("voice-remove", index)).label("Remove").disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| this.change_voice_model(index, true, cx))))
                        }))
            }))
    }
}
