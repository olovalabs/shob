use crate::{settings::InterfaceFont, theme::ThemeTokens};
use gpui::{App, FontWeight, Global, Hsla, SharedString};
use gpui_component::ActiveTheme;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    #[default]
    Regular,
    Medium,
    Semibold,
    Bold,
    Italic,
}

impl Style {
    pub fn weight(self) -> FontWeight {
        match self {
            Self::Regular | Self::Italic => FontWeight::NORMAL,
            Self::Medium => FontWeight::MEDIUM,
            Self::Semibold => FontWeight::SEMIBOLD,
            Self::Bold => FontWeight::BOLD,
        }
    }

    pub fn italic(self) -> bool {
        self == Self::Italic
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Motion {
    #[default]
    System,
    On,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Typography {
    pub ui_size: u8,
    pub content_size: u8,
    pub code_size: u8,
    pub ui_style: Style,
    pub content_style: Style,
    pub code_style: Style,
    pub content_font: Option<InterfaceFont>,
    pub code_font: InterfaceFont,
}

impl Default for Typography {
    fn default() -> Self {
        Self {
            ui_size: 14,
            content_size: 15,
            code_size: 12,
            ui_style: Style::Regular,
            content_style: Style::Regular,
            code_style: Style::Regular,
            content_font: None,
            code_font: InterfaceFont::OpenMono,
        }
    }
}

impl Typography {
    pub fn normalize(&mut self) {
        self.ui_size = self.ui_size.clamp(11, 20);
        self.content_size = self.content_size.clamp(10, 32);
        self.code_size = self.code_size.clamp(9, 24);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    #[serde(flatten)]
    pub typography: Typography,
    pub reduce_motion: Motion,
    pub contrast: u8,
    pub full_width: bool,
    pub diff_markers: bool,
    pub pointer_cursors: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            typography: Typography::default(),
            reduce_motion: Motion::System,
            contrast: 60,
            full_width: false,
            diff_markers: false,
            pointer_cursors: true,
        }
    }
}

impl std::ops::Deref for Preferences {
    type Target = Typography;
    fn deref(&self) -> &Typography {
        &self.typography
    }
}

impl Global for Preferences {}

pub fn current(cx: &App) -> Preferences {
    cx.try_global::<Preferences>().copied().unwrap_or_default()
}

impl Preferences {
    pub fn content_family(self, cx: &App) -> SharedString {
        self.content_font.map_or_else(
            || cx.theme().font_family.clone(),
            |font| font.family().into(),
        )
    }

    pub fn code_family(self, _: &App) -> SharedString {
        match self.code_font {
            InterfaceFont::System if cfg!(target_os = "macos") => "Menlo",
            InterfaceFont::System if cfg!(windows) => "Consolas",
            InterfaceFont::System => "DejaVu Sans Mono",
            font => font.family(),
        }
        .into()
    }

    pub fn apply(self, cx: &mut App) {
        let reduced = match self.reduce_motion {
            Motion::On => true,
            Motion::Off => false,
            Motion::System => cx.try_global::<SystemMotion>().is_some_and(|value| value.0),
        };
        cx.set_reduce_motion(reduced);
        crate::pointer_platform::set_enabled(self.pointer_cursors);
        cx.set_global(self);
    }

    pub fn adjust_contrast(self, tokens: &mut ThemeTokens) {
        if self.contrast == 60 {
            return;
        }
        let stronger = self.contrast > 60;
        let amount = f32::from(self.contrast.abs_diff(60)) / if stronger { 120. } else { 200. };
        let adjust = |color: &mut Hsla, background: Hsla| {
            let target = if stronger {
                if background.l < 0.5 { 1. } else { 0. }
            } else {
                background.l
            };
            color.l += (target - color.l) * amount;
        };
        for color in [
            &mut tokens.text_primary,
            &mut tokens.text_secondary,
            &mut tokens.text_muted,
            &mut tokens.border,
            &mut tokens.border_subtle,
            &mut tokens.pane_border,
        ] {
            adjust(color, tokens.window_bg);
        }
        for color in [
            &mut tokens.sidebar_fg,
            &mut tokens.sidebar_muted,
            &mut tokens.sidebar_border,
        ] {
            adjust(color, tokens.sidebar_bg);
        }
        adjust(&mut tokens.card_border, tokens.card_bg);
        adjust(&mut tokens.titlebar_fg, tokens.titlebar_bg);
        adjust(&mut tokens.pane_header_fg, tokens.pane_header_bg);
        adjust(&mut tokens.secondary_btn_fg, tokens.secondary_btn_bg);
        adjust(&mut tokens.chat_user_fg, tokens.chat_user_bg);
    }
}

struct SystemMotion(bool);
impl Global for SystemMotion {}

pub fn load_system_motion(cx: &mut App) {
    let read = cx.background_executor().spawn(async { system_motion() });
    cx.spawn(async move |cx| {
        let reduced = read.await;
        cx.update(|cx| {
            cx.set_global(SystemMotion(reduced));
            if current(cx).reduce_motion == Motion::System {
                cx.set_reduce_motion(reduced);
            }
        });
    })
    .detach();
}

#[cfg(target_os = "linux")]
fn system_motion() -> bool {
    if std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|s| s.contains("KDE")) {
        for tool in ["kreadconfig6", "kreadconfig5"] {
            if let Ok(output) = std::process::Command::new(tool)
                .args(["--group", "KDE", "--key", "AnimationDurationFactor"])
                .output()
                && output.status.success()
            {
                return String::from_utf8_lossy(&output.stdout)
                    .trim()
                    .parse::<f32>()
                    == Ok(0.);
            }
        }
    }
    std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "enable-animations"])
        .output()
        .is_ok_and(|output| output.status.success() && output.stdout.trim_ascii() == b"false")
}

#[cfg(target_os = "macos")]
fn system_motion() -> bool {
    std::process::Command::new("/usr/bin/defaults")
        .args(["read", "com.apple.universalaccess", "reduceMotion"])
        .output()
        .is_ok_and(|output| output.status.success() && output.stdout.trim_ascii() == b"1")
}

#[cfg(windows)]
fn system_motion() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW,
    };
    let mut enabled = 1i32;
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0) != 0
            && enabled == 0
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn system_motion() -> bool {
    false
}
