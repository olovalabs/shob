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
    pub inline_code: Hsla,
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
            link: theme.ring,
            inline_code: theme.card_hover,
        }
    }

    pub fn markdown(
        self,
        dark: bool,
        user: bool,
        highlight_theme: std::sync::Arc<HighlightTheme>,
    ) -> TextViewStyle {
        TextViewStyle {
            agent_markdown: if user {
                AgentMarkdown::User
            } else {
                AgentMarkdown::Assistant
            },
            heading_base_font_size: FONT_SIZE,
            paragraph_gap: gpui::rems(1.0),
            is_dark: dark,
            colors: Some(MarkdownColors {
                text_base: if user {
                    self.user_foreground
                } else {
                    self.foreground
                },
                text_muted: self.muted,
                link: self.link,
                border_base: self.border,
                border_muted: self.border,
                code_bg: self.surface,
                shell_code_bg: self.surface,
                inline_code_bg: self.inline_code,
                table_frame_bg: self.surface,
                table_body_bg: self.background,
                table_body_border: self.border,
            }),
            highlight_theme,
            ..Default::default()
        }
        .heading_font_size(|level, _| {
            px(match level {
                1 => 20.,
                2 => 18.,
                3 => 16.,
                _ => 14.,
            })
        })
    }
}

pub fn worked_label(millis: u64) -> String {
    work_duration_label("Worked", millis)
}

pub fn working_label(millis: u64) -> String {
    work_duration_label("Working", millis)
}

fn work_duration_label(verb: &str, millis: u64) -> String {
    let seconds = millis / 1000;
    if seconds >= 3600 {
        format!("{verb} for {}h {}m", seconds / 3600, seconds % 3600 / 60)
    } else if seconds >= 60 {
        format!("{verb} for {}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{verb} for {seconds}s")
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
