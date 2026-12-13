use gpui::{Hsla, Pixels, px};
use gpui_component::highlighter::HighlightTheme;
use gpui_component::text::{AgentMarkdown, MarkdownColors, TextViewStyle};

pub const COLUMN_WIDTH: Pixels = px(736. + 32.);
pub const GUTTER: Pixels = px(16.);
pub const FONT_SIZE: Pixels = px(14.);
pub const LINE_HEIGHT: Pixels = px(23.);

#[derive(Clone, Copy, Debug)]
pub struct ChatAppearance {
    pub background: Hsla,
    pub foreground: Hsla,
    pub muted: Hsla,
    pub border: Hsla,
    pub surface: Hsla,
    pub composer: Hsla,
    pub user_background: Hsla,
    pub user_foreground: Hsla,
    pub user_border: Hsla,
    pub link: Hsla,
}

impl ChatAppearance {
    pub fn from_theme(theme: &crate::theme::ThemeTokens) -> Self {
        Self {
            background: theme.pane_bg,
            foreground: theme.text_primary,
            muted: theme.text_muted,
            border: theme.border_subtle,
            surface: theme.card_bg,
            composer: theme.editor_bar_bg,
            user_background: theme.chat_user_bg,
            user_foreground: theme.chat_user_fg,
            user_border: theme.chat_user_border,
            link: theme.link,
        }
    }

    pub fn markdown(
        self,
        dark: bool,
        user: bool,
        highlight_theme: std::sync::Arc<HighlightTheme>,
    ) -> TextViewStyle {
        use crate::theme::readable;

        let surface = if user {
            self.background.blend(self.user_background)
        } else {
            self.background
        };
        let text = if user {
            self.user_foreground
        } else {
            self.foreground
        };
        let code_bg = surface.blend(self.surface);
        let inline_code_bg = text.opacity(0.065);
        TextViewStyle {
            agent_markdown: if user {
                AgentMarkdown::User
            } else {
                AgentMarkdown::Assistant
            },
            file_icon: Some(|target, base| {
                let path = crate::file_preview::local_link_path(target, base)?;
                Some(crate::file_icons::icon_for_path(path.to_str()?))
            }),
            heading_base_font_size: FONT_SIZE,
            paragraph_gap: gpui::rems(0.65),
            is_dark: dark,
            colors: Some(MarkdownColors {
                text_base: text,
                text_muted: readable(self.muted, surface),
                link: readable(self.link, surface.blend(inline_code_bg)),
                border_base: self.border,
                border_muted: surface.blend(text.opacity(0.22)),
                code_bg,
                code_text: readable(self.foreground, code_bg),
                code_header_text: readable(self.muted, code_bg),
                shell_code_bg: code_bg,
                inline_code_bg,
                table_frame_bg: code_bg,
                table_header_text: readable(self.muted, code_bg.blend(inline_code_bg)),
                table_body_bg: surface,
                table_body_border: surface.blend(text.opacity(0.13)),
            }),
            highlight_theme,
            ..Default::default()
        }
        .heading_font_size(|level, base| base * heading_scale(level))
    }
}

pub fn heading_scale(level: u8) -> f32 {
    match level {
        1 => 1.75,
        2 => 1.55,
        3 => 1.35,
        4 => 1.2,
        5 => 1.1,
        _ => 1.0,
    }
}

pub fn worked_label(millis: u64) -> String {
    format!("Worked for {}", work_duration(millis))
}

pub fn work_duration(millis: u64) -> String {
    let seconds = millis / 1000;
    if seconds >= 3600 {
        format!("{}h {}m", seconds / 3600, seconds % 3600 / 60)
    } else if seconds >= 60 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

pub fn provider_error_message(error: &str) -> Option<String> {
    if error.len() > 64 * 1024 {
        return None;
    }
    let mut body = error.trim();
    if let Some((prefix, rest)) = body.split_once(':')
        && (prefix == "http error"
            || prefix.strip_prefix("http error ").is_some_and(|status| {
                status.len() == 3 && status.bytes().all(|byte| byte.is_ascii_digit())
            }))
    {
        body = rest.trim_start();
    }
    if !body.starts_with('{') {
        return None;
    }
    let payload: serde_json::Value = serde_json::from_str(body).ok()?;
    let message = payload["error"]["message"]
        .as_str()
        .or_else(|| payload["error"].as_str())
        .or_else(|| payload["message"].as_str())?;
    (!message.trim().is_empty()).then(|| message.to_owned())
}
