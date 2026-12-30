//! User-editable settings (`<config>/settings.json`) and window geometry.
//!
//! Settings are loaded synchronously before the window is created so the saved
//! bounds can be restored. The file is parsed with `jsonc-parser`, so comments
//! and trailing commas are preserved when updating existing settings.

use crate::agent_auth::AgentModel;
use crate::paths;
use crate::theme::{PaletteScheme, ThemeColors, ThemePreference};
use gpui::{Bounds, Pixels, Size, WindowBounds, point, px, size};
use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

const DEFAULT_WINDOW_WIDTH: f32 = 1200.0;
const DEFAULT_WINDOW_HEIGHT: f32 = 780.0;
const MIN_WINDOW_WIDTH: f32 = 400.0;
const MIN_WINDOW_HEIGHT: f32 = 300.0;

pub fn minimum_window_size() -> Size<Pixels> {
    size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))
}

static WRITE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowState {
    #[default]
    Windowed,
    Maximized,
    Fullscreen,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    #[serde(default)]
    pub state: WindowState,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Default for SavedWindow {
    fn default() -> Self {
        Self {
            state: WindowState::Windowed,
            x: 0.0,
            y: 0.0,
            width: DEFAULT_WINDOW_WIDTH,
            height: DEFAULT_WINDOW_HEIGHT,
        }
    }
}

impl SavedWindow {
    pub fn from_bounds(bounds: WindowBounds) -> Self {
        let inner = bounds.get_bounds();
        let state = match bounds {
            WindowBounds::Windowed(_) => WindowState::Windowed,
            WindowBounds::Maximized(_) => WindowState::Maximized,
            WindowBounds::Fullscreen(_) => WindowState::Fullscreen,
        };
        Self {
            state,
            x: f32::from(inner.origin.x),
            y: f32::from(inner.origin.y),
            width: f32::from(inner.size.width),
            height: f32::from(inner.size.height),
        }
    }

    fn is_usable(&self) -> bool {
        self.width.is_finite()
            && self.height.is_finite()
            && self.x.is_finite()
            && self.y.is_finite()
            && self.width >= MIN_WINDOW_WIDTH
            && self.height >= MIN_WINDOW_HEIGHT
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SidebarLayout {
    #[default]
    Inbox,
    ProjectFolders,
    ProjectRail,
}

fn deserialize_sidebar_layout<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<SidebarLayout, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Layout {
        Current(SidebarLayout),
        ProjectFolders(bool),
    }
    Ok(match Layout::deserialize(deserializer)? {
        Layout::Current(layout) => layout,
        Layout::ProjectFolders(true) => SidebarLayout::ProjectFolders,
        Layout::ProjectFolders(false) => SidebarLayout::Inbox,
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedSidebar {
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default = "default_sidebar_width")]
    pub width: f32,
    /// Canonical path of the primary project shown by the sidebar filter.
    #[serde(default)]
    pub project_scope: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_project_scopes: Vec<PathBuf>,
    #[serde(default = "default_true")]
    pub working_expanded: bool,
    #[serde(default)]
    pub snoozed_expanded: bool,
    #[serde(default)]
    pub settled_expanded: bool,
    #[serde(
        default,
        alias = "project_folders",
        deserialize_with = "deserialize_sidebar_layout"
    )]
    pub layout: SidebarLayout,
    #[serde(default)]
    pub multiline_folder_rows: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_order: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_projects: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inbox_order: Vec<String>,
}

impl Default for SavedSidebar {
    fn default() -> Self {
        Self {
            visible: true,
            width: default_sidebar_width(),
            project_scope: None,
            extra_project_scopes: Vec::new(),
            working_expanded: true,
            snoozed_expanded: false,
            settled_expanded: false,
            layout: SidebarLayout::Inbox,
            multiline_folder_rows: false,
            project_order: Vec::new(),
            pinned_projects: Vec::new(),
            inbox_order: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RestoreOptions {
    #[serde(default = "default_true")]
    pub sessions: bool,
    #[serde(default = "default_true")]
    pub scrollback: bool,
    #[serde(default = "default_true")]
    pub agent_history: bool,
}

impl Default for RestoreOptions {
    fn default() -> Self {
        Self {
            sessions: true,
            scrollback: true,
            agent_history: true,
        }
    }
}

/// Idle-session resource policy.
///
/// Defaults reclaim only sessions the person is not looking at; hiding a pane
/// never kills its shell. Setting `hibernation` to false restores the old
/// resident model where every grid stays in memory until the pane is closed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MemorySettings {
    pub hibernation: bool,
    /// Seconds a quiescent pane waits before releasing disposable caches.
    pub idle_after_secs: u64,
    /// Seconds of no input or output before its grid is dropped.
    pub hibernate_after_secs: u64,
    /// In-memory scrollback for a live grid. A hibernated grid keeps none.
    pub terminal_scrollback_lines: usize,
}

impl Default for MemorySettings {
    fn default() -> Self {
        Self {
            hibernation: true,
            idle_after_secs: 0,
            hibernate_after_secs: 900,
            terminal_scrollback_lines: 10_000,
        }
    }
}

impl MemorySettings {
    /// `SHOB_IDLE_SECS`, `SHOB_HIBERNATE_SECS` and `SHOB_DISABLE_HIBERNATION`
    /// override the file for one run, as documented in the README.
    pub fn policy(&self) -> crate::session_lifecycle::LifecyclePolicy {
        let policy = crate::session_lifecycle::LifecyclePolicy::from_lookup(
            |key| std::env::var(key).ok(),
            Duration::from_secs(self.idle_after_secs),
            Duration::from_secs(self.hibernate_after_secs),
        );
        crate::session_lifecycle::LifecyclePolicy {
            enabled: policy.enabled && self.hibernation,
            ..policy
        }
    }

    /// Hand-edited settings cannot ask for a grid that would exhaust memory or
    /// one so small that the shell's own startup output is lost.
    pub fn scrollback(&self) -> usize {
        self.terminal_scrollback_lines.clamp(1_000, 100_000)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Beautify {
    #[default]
    Off,
    Still,
    Animated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WelcomeWallpaper {
    SereneSummer,
    SunlitGarden,
    SunlitHibiscus,
    SunlitTabby,
    SunsetLake,
    GlowingBlueSakuraNight,
    RainyNightCat,
    WhiteAndBlackCats,
    Custom,
    Desktop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceFont {
    #[default]
    Inter,
    OpenMono,
    System,
    Plex,
    Lilex,
}

impl InterfaceFont {
    pub fn family(self) -> &'static str {
        match self {
            Self::Inter => crate::assets::SANS_FONT,
            Self::OpenMono => crate::assets::MONO_FONT,
            Self::System => ".SystemUIFont",
            Self::Plex => "IBM Plex Sans",
            Self::Lilex => "Lilex",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeStyle {
    pub dark: bool,
    pub palette_scheme: PaletteScheme,
    pub interface_font: InterfaceFont,
    pub typography: crate::appearance::Typography,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub version: u32,
    pub theme: ThemePreference,
    pub palette_scheme: PaletteScheme,
    pub theme_colors: ThemeColors,
    pub beautify: Beautify,
    pub welcome_wallpaper: Option<WelcomeWallpaper>,
    pub match_wallpaper_colors: bool,
    pub interface_font: InterfaceFont,
    pub appearance: crate::appearance::Preferences,
    pub other_mode: Option<ModeStyle>,
    pub default_agent_model: Option<AgentModel>,
    pub acp_agents_enabled: bool,
    pub app_volume: u8,
    pub default_voice_model: Option<String>,
    pub voice_input_device: Option<String>,
    pub dictation_cleanup_model: Option<AgentModel>,
    pub dictation_clean: bool,
    pub desktop_dictation_shortcut: Option<String>,
    pub desktop_dictation_terminal_paste: bool,
    pub close_to_background: bool,
    pub share_launch_stats: bool,
    pub permission_mode: crate::agent_bridge::PermissionMode,
    #[serde(alias = "enabled_agent_models")]
    pub favorite_agent_models: Vec<AgentModel>,
    /// Explicit Shob execution opt-ins, scoped to canonical workspace paths.
    #[serde(alias = "trusted_omp_workspaces")]
    pub trusted_shob_workspaces: Vec<PathBuf>,
    pub sidebar: SavedSidebar,
    pub preferred_editor: Option<String>,
    pub project_scripts: std::collections::BTreeMap<PathBuf, Vec<ProjectScript>>,
    pub window: Option<SavedWindow>,
    pub restore: RestoreOptions,
    /// Idle-session reclamation. Missing in older files, so it defaults on.
    pub memory: MemorySettings,
    #[serde(skip_serializing_if = "crate::shortcuts::Overrides::is_empty")]
    pub keybinds: crate::shortcuts::Overrides,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProjectScript {
    pub name: String,
    pub command: String,
}

impl AppSettings {
    pub fn mode_style(&self, dark: bool) -> ModeStyle {
        ModeStyle {
            dark,
            palette_scheme: self.palette_scheme,
            interface_font: self.interface_font,
            typography: self.appearance.typography,
        }
    }

    pub fn activate_mode(&mut self, dark: bool) {
        if let Some(style) = self.other_mode.filter(|style| style.dark == dark) {
            self.other_mode = Some(self.mode_style(!dark));
            self.palette_scheme = style.palette_scheme;
            self.interface_font = style.interface_font;
            self.appearance.typography = style.typography;
        }
    }

    pub(crate) fn uses_local_dictation_cleanup(&self, model: &crate::speech_models::Model) -> bool {
        self.dictation_clean
            && self.dictation_cleanup_model.is_none()
            && crate::local_cleanup::supports(model)
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            version: 1,
            theme: ThemePreference::default(),
            palette_scheme: PaletteScheme::default(),
            theme_colors: ThemeColors::default(),
            beautify: Beautify::Off,
            welcome_wallpaper: None,
            match_wallpaper_colors: true,
            interface_font: InterfaceFont::default(),
            appearance: Default::default(),
            other_mode: None,
            default_agent_model: None,
            acp_agents_enabled: false,
            app_volume: 100,
            default_voice_model: None,
            voice_input_device: None,
            dictation_cleanup_model: None,
            dictation_clean: true,
            desktop_dictation_shortcut: None,
            desktop_dictation_terminal_paste: false,
            close_to_background: true,
            share_launch_stats: true,
            permission_mode: crate::agent_bridge::PermissionMode::Ask,
            favorite_agent_models: Vec::new(),
            trusted_shob_workspaces: Vec::new(),
            sidebar: SavedSidebar::default(),
            preferred_editor: None,
            project_scripts: Default::default(),
            window: None,
            restore: RestoreOptions::default(),
            memory: MemorySettings::default(),
            keybinds: Default::default(),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_sidebar_width() -> f32 {
    f32::from(crate::SIDEBAR_WIDTH)
}

/// Parse JSONC (comments allowed) into `T`. Falls back to plain JSON so files
/// written by older versions still load.
fn parse_jsonc<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, String> {
    let value = jsonc_parser::parse_to_serde_value(text, &jsonc_parser::ParseOptions::default())
        .map_err(|error| format!("invalid JSONC: {error}"))?;
    serde_json::from_value(value).map_err(|error| format!("invalid settings: {error}"))
}

fn load_from(path: &Path) -> Option<AppSettings> {
    let text = fs::read_to_string(path).ok()?;
    match parse_settings(&text) {
        Ok(settings) => Some(settings),
        Err(error) => {
            eprintln!("failed to parse {}: {error}", path.display());
            None
        }
    }
}

/// Load settings, migrating the pre-settings fields from a legacy workspace
/// file on first run.
pub fn load() -> AppSettings {
    let path = paths::settings_path();
    if path.exists() {
        return load_from(&path).unwrap_or_default();
    }

    let mut settings = AppSettings::default();
    if let Some(legacy) = load_legacy_settings() {
        settings.theme = legacy.theme.unwrap_or_default();
        settings.palette_scheme = legacy.palette_scheme.unwrap_or_default();
        settings.default_agent_model = legacy.default_agent_model;
        settings.sidebar.visible = legacy.sidebar_visible.unwrap_or(true);
        settings.sidebar.width = legacy
            .sidebar_width
            .filter(|width| width.is_finite() && *width > 0.0)
            .unwrap_or_else(default_sidebar_width);
    }
    if let Err(error) = save_atomic(&settings) {
        eprintln!("failed to write initial settings: {error}");
    }
    settings
}

#[derive(Deserialize)]
struct LegacySettings {
    #[serde(default)]
    theme: Option<ThemePreference>,
    #[serde(default)]
    palette_scheme: Option<PaletteScheme>,
    #[serde(default)]
    default_agent_model: Option<AgentModel>,
    #[serde(default)]
    sidebar_visible: Option<bool>,
    #[serde(default)]
    sidebar_width: Option<f32>,
}

fn load_legacy_settings() -> Option<LegacySettings> {
    for path in paths::legacy_workspace_paths() {
        if !path.exists() {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) =
            jsonc_parser::parse_to_serde_value(&text, &jsonc_parser::ParseOptions::default())
        else {
            continue;
        };
        if let Ok(legacy) = serde_json::from_value::<LegacySettings>(value) {
            return Some(legacy);
        }
    }
    None
}

pub fn save_atomic(settings: &AppSettings) -> io::Result<()> {
    let _guard = WRITE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    save_unlocked(&paths::settings_path(), settings)
}

fn save_unlocked(path: &Path, settings: &AppSettings) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(settings).map_err(io::Error::other)?;
    write_unlocked(path, &bytes)
}

fn write_unlocked(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    fs::write(&temp, bytes)?;
    if let Err(error) = paths::atomic_replace(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

fn cst_value(value: &Value) -> CstInputValue {
    match value {
        Value::Null => CstInputValue::Null,
        Value::Bool(value) => (*value).into(),
        Value::Number(value) => CstInputValue::Number(value.to_string()),
        Value::String(value) => value.as_str().into(),
        Value::Array(items) => CstInputValue::Array(items.iter().map(cst_value).collect()),
        Value::Object(fields) => CstInputValue::Object(
            fields
                .iter()
                .map(|(key, value)| (key.clone(), cst_value(value)))
                .collect(),
        ),
    }
}

fn patch_settings(object: &CstObject, before: &Map<String, Value>, after: &Map<String, Value>) {
    for (key, old) in before {
        if !after.contains_key(key)
            && let Some(property) = object.get(key)
        {
            // Preserve unknown siblings even if all known keys were removed.
            if let (Some(old), Some(child)) = (old.as_object(), property.object_value()) {
                patch_settings(&child, old, &Map::new());
            } else {
                property.remove();
            }
        }
    }
    for (key, new) in after {
        let old = before.get(key);
        if old == Some(new) {
            continue;
        }
        if let Some(property) = object.get(key) {
            if let (Some(child), Some(new)) = (property.object_value(), new.as_object()) {
                if let Some(old) = old.and_then(Value::as_object) {
                    patch_settings(&child, old, new);
                } else {
                    patch_settings(&child, &Map::new(), new);
                }
            } else {
                property.set_value(cst_value(new));
            }
        } else {
            object.append(key, cst_value(new));
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct ColorEdits {
    changes: std::collections::BTreeMap<(bool, &'static str), Option<u32>>,
    reset_modes: [bool; 2],
    pub restore_defaults: bool,
    pub palette_changed: bool,
}

impl ColorEdits {
    pub fn set(&mut self, dark: bool, key: &'static str, rgb: Option<u32>) {
        self.changes.insert((dark, key), rgb);
    }

    pub fn reset_mode(&mut self, dark: bool) {
        self.changes.retain(|&(mode, _), _| mode != dark);
        self.reset_modes[usize::from(dark)] = true;
    }

    pub fn reset_all(&mut self) {
        self.changes.clear();
        self.reset_modes = [true; 2];
        self.restore_defaults = true;
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty() && !self.reset_modes.contains(&true) && !self.palette_changed
    }

    pub fn apply(&self, colors: &mut ThemeColors) {
        if self.reset_modes[0] {
            colors.light = Default::default();
        }
        if self.reset_modes[1] {
            colors.dark = Default::default();
        }
        for (&(dark, key), &rgb) in &self.changes {
            let style = if dark {
                &mut colors.dark.style
            } else {
                &mut colors.light.style
            };
            if let Some(rgb) = rgb {
                style.insert(key.into(), format!("#{rgb:06x}"));
            } else {
                style.remove(key);
            }
        }
    }
}

/// Preserve manually edited theme and shortcuts during routine autosaves.
pub fn save_preserving_theme(settings: &AppSettings, edits: &ColorEdits) -> io::Result<()> {
    save_preserving_theme_in(&paths::settings_path(), settings, edits, None)
}

pub fn save_preserving_theme_if_current(
    settings: &AppSettings,
    edits: &ColorEdits,
    generation: &AtomicU64,
    expected: u64,
) -> io::Result<()> {
    save_preserving_theme_in(
        &paths::settings_path(),
        settings,
        edits,
        Some((generation, expected)),
    )
}

fn save_preserving_theme_in(
    path: &Path,
    settings: &AppSettings,
    edits: &ColorEdits,
    generation: Option<(&AtomicU64, u64)>,
) -> io::Result<()> {
    update_settings_in(path, generation, |disk| {
        let mut merged = settings.clone();
        if let Some(disk) = disk {
            if !edits.restore_defaults {
                merged.theme_colors = disk.theme_colors;
                merged.theme = disk.theme;
                if !edits.palette_changed
                    && merged.other_mode.is_none()
                    && disk.other_mode.is_none()
                {
                    merged.palette_scheme = disk.palette_scheme;
                }
            }
            merged.keybinds = disk.keybinds;
        }
        edits.apply(&mut merged.theme_colors);
        merged
    })
    .map(|_| ())
}

pub(crate) enum ThemeChange {
    Preference(ThemePreference),
    Palette(PaletteScheme),
}

pub(crate) fn save_theme_change(
    current: &AppSettings,
    change: ThemeChange,
) -> io::Result<AppSettings> {
    save_theme_change_in(&paths::settings_path(), current, change)
}

fn save_theme_change_in(
    path: &Path,
    current: &AppSettings,
    change: ThemeChange,
) -> io::Result<AppSettings> {
    update_settings_in(path, None, |disk| {
        let mut settings = disk.unwrap_or_else(|| current.clone());
        match change {
            ThemeChange::Preference(preference) => settings.theme = preference,
            ThemeChange::Palette(scheme) => {
                settings
                    .theme_colors
                    .change_scheme(settings.palette_scheme, scheme);
                settings.palette_scheme = scheme;
            }
        }
        settings
    })?
    .ok_or_else(|| io::Error::other("theme change was superseded"))
}

pub(crate) fn save_keybinds_if_current(
    path: &Path,
    keybinds: &crate::shortcuts::Overrides,
    generation: &AtomicU64,
    expected: u64,
) -> io::Result<()> {
    update_settings_in(path, Some((generation, expected)), |disk| {
        let mut settings = disk.unwrap_or_default();
        settings.keybinds.clone_from(keybinds);
        settings
    })
    .map(|_| ())
}

pub(crate) fn save_agent_preferences_if_current(
    path: &Path,
    model: Option<AgentModel>,
    permission: crate::agent_bridge::PermissionMode,
    generation: &AtomicU64,
    expected: u64,
) -> io::Result<()> {
    update_settings_in(path, Some((generation, expected)), |disk| {
        let mut settings = disk.unwrap_or_default();
        settings.default_agent_model = model;
        settings.permission_mode = permission;
        settings
    })
    .map(|_| ())
}

fn update_settings_in(
    path: &Path,
    generation: Option<(&AtomicU64, u64)>,
    update: impl FnOnce(Option<AppSettings>) -> AppSettings,
) -> io::Result<Option<AppSettings>> {
    let _guard = WRITE_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some((generation, expected)) = generation
        && generation.load(Ordering::SeqCst) != expected
    {
        return Ok(None);
    }
    let (text, disk) = match fs::read_to_string(path) {
        Ok(text) => {
            let disk = parse_settings(&text).map_err(io::Error::other)?;
            (Some(text), Some(disk))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (None, None),
        Err(error) => return Err(error),
    };
    let next = update(disk.clone());
    if let (Some(text), Some(disk)) = (text, disk) {
        if disk != next {
            let root = CstRootNode::parse(&text, &jsonc_parser::ParseOptions::default())
                .map_err(io::Error::other)?;
            let object = root
                .object_value()
                .ok_or_else(|| io::Error::other("expected a settings object"))?;
            let before = serde_json::to_value(&disk).map_err(io::Error::other)?;
            let after = serde_json::to_value(&next).map_err(io::Error::other)?;
            let (Some(before), Some(after)) = (before.as_object(), after.as_object()) else {
                return Err(io::Error::other("expected a settings object"));
            };
            if disk.sidebar.layout != next.sidebar.layout
                && let Some(sidebar) = object.get("sidebar").and_then(|p| p.object_value())
                && let Some(legacy) = sidebar.get("project_folders")
            {
                legacy.remove();
            }
            patch_settings(&object, before, after);
            write_unlocked(path, root.to_string().as_bytes())?;
        }
    } else {
        save_unlocked(path, &next)?;
    }
    Ok(Some(next))
}

fn parse_settings(text: &str) -> Result<AppSettings, String> {
    let mut settings: AppSettings = parse_jsonc(text)?;
    settings.app_volume = settings.app_volume.min(100);
    settings.appearance.typography.normalize();
    settings.appearance.contrast = settings.appearance.contrast.min(100);
    if let Some(style) = &mut settings.other_mode {
        style.typography.normalize();
    }
    let colors = &mut settings.theme_colors;
    if let Some(other) = settings
        .other_mode
        .filter(|s| s.palette_scheme != settings.palette_scheme)
    {
        let mut inactive = ThemeColors::default();
        if other.dark {
            inactive.dark = std::mem::take(&mut colors.dark);
        } else {
            inactive.light = std::mem::take(&mut colors.light);
        }
        colors.migrate_generated_colors(settings.palette_scheme);
        inactive.migrate_generated_colors(other.palette_scheme);
        if other.dark {
            colors.dark = inactive.dark;
        } else {
            colors.light = inactive.light;
        }
    } else {
        colors.migrate_generated_colors(settings.palette_scheme);
    }
    Ok(settings)
}

/// Read the user's file without silently replacing invalid settings with defaults.
pub fn reload() -> Result<AppSettings, String> {
    let path = paths::settings_path();
    let text = fs::read_to_string(&path).map_err(|error| error.to_string())?;
    let settings = parse_settings(&text)?;
    settings.theme_colors.validate_overrides()?;
    Ok(settings)
}

/// Convert persisted geometry into `WindowBounds`, falling back to a centered
/// default when the saved position is unusable or off-screen.
pub fn window_bounds(saved: Option<SavedWindow>, displays: &[Bounds<Pixels>]) -> WindowBounds {
    let default_size = size(px(DEFAULT_WINDOW_WIDTH), px(DEFAULT_WINDOW_HEIGHT));
    let primary = displays.first().copied();
    let centered = |size: Size<Pixels>| -> Bounds<Pixels> {
        match primary {
            Some(display) => Bounds::centered_at(display.center(), size),
            None => Bounds {
                origin: point(px(0.0), px(0.0)),
                size,
            },
        }
    };

    let Some(saved) = saved.filter(SavedWindow::is_usable) else {
        return WindowBounds::Windowed(centered(default_size));
    };

    let size = size(px(saved.width), px(saved.height));
    let origin = point(px(saved.x), px(saved.y));
    let bounds = Bounds { origin, size };
    let center = bounds.center();
    let on_screen = displays.is_empty() || displays.iter().any(|display| display.contains(&center));
    let bounds = if on_screen { bounds } else { centered(size) };

    match saved.state {
        WindowState::Windowed => WindowBounds::Windowed(bounds),
        WindowState::Maximized => WindowBounds::Maximized(bounds),
        WindowState::Fullscreen => WindowBounds::Fullscreen(bounds),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(origin_x: f32, origin_y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(origin_x), px(origin_y)),
            size: size(px(width), px(height)),
        }
    }

    #[test]
    fn settings_roundtrip() {
        let defaults: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(defaults.share_launch_stats);

        let settings = AppSettings {
            preferred_editor: Some("Zed".into()),
            voice_input_device: Some("test-usb-microphone".into()),
            desktop_dictation_shortcut: Some("Ctrl+Alt+D".into()),
            desktop_dictation_terminal_paste: true,
            close_to_background: false,
            share_launch_stats: false,
            app_volume: 35,
            keybinds: [
                ("prompt.submit".into(), "mod+enter, f8 enter".into()),
                ("terminal.copy".into(), "none".into()),
            ]
            .into(),
            project_scripts: [(
                PathBuf::from("/tmp/project"),
                vec![ProjectScript {
                    name: "Test".into(),
                    command: "cargo test".into(),
                }],
            )]
            .into(),
            permission_mode: crate::agent_bridge::PermissionMode::Full,
            theme: ThemePreference::Dark,
            palette_scheme: PaletteScheme::Github,
            beautify: Beautify::Animated,
            welcome_wallpaper: Some(WelcomeWallpaper::Desktop),
            match_wallpaper_colors: false,
            interface_font: InterfaceFont::Lilex,
            trusted_shob_workspaces: vec![PathBuf::from("/tmp/explicit-workspace")],
            sidebar: SavedSidebar {
                visible: false,
                width: 300.0,
                project_scope: Some(PathBuf::from("/tmp/one")),
                extra_project_scopes: vec![PathBuf::from("/tmp/two")],
                working_expanded: true,
                snoozed_expanded: true,
                settled_expanded: true,
                layout: SidebarLayout::ProjectRail,
                multiline_folder_rows: true,
                project_order: vec![PathBuf::from("/tmp/two"), PathBuf::from("/tmp/one")],
                pinned_projects: vec![PathBuf::from("/tmp/two")],
                inbox_order: vec!["thread-2".into(), "thread-1".into()],
            },
            window: Some(SavedWindow {
                state: WindowState::Maximized,
                x: 10.0,
                y: 20.0,
                width: 900.0,
                height: 700.0,
            }),
            restore: RestoreOptions {
                sessions: true,
                scrollback: false,
                agent_history: true,
            },
            ..Default::default()
        };
        let text = serde_json::to_string(&settings).unwrap();
        let restored: AppSettings = serde_json::from_str(&text).unwrap();
        assert_eq!(settings, restored);
    }

    #[test]
    fn separate_modes_survive_saves_and_share_the_active_palette_when_joined() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let mut settings = parse_settings(
            r#"{"appearance":{"code_size":0,"ui_size":99,"contrast":200,"full_width":true}}"#,
        )
        .unwrap();
        assert_eq!(settings.appearance.ui_size, 20);
        assert_eq!(settings.appearance.code_size, 9);
        assert_eq!(settings.appearance.contrast, 100);
        let mut edits = ColorEdits::default();
        save_preserving_theme_in(&path, &settings, &edits, None).unwrap();
        settings.other_mode = Some(settings.mode_style(false));
        settings.palette_scheme = PaletteScheme::Nord;
        settings.appearance.typography.ui_size = 15;
        settings.interface_font = InterfaceFont::Plex;
        save_preserving_theme_in(&path, &settings, &edits, None).unwrap();
        let mut restored = load_from(&path).unwrap();
        restored.activate_mode(false);
        assert_eq!(restored.appearance.ui_size, 20);
        assert_eq!(restored.interface_font, InterfaceFont::Inter);
        assert_eq!(restored.appearance.code_font, InterfaceFont::OpenMono);
        assert_eq!(restored.palette_scheme, PaletteScheme::Shob);
        assert!(restored.appearance.full_width);
        restored.activate_mode(true);
        assert_eq!(restored, settings);
        restored.activate_mode(false);
        restored.other_mode = None;
        edits.palette_changed = true;
        save_preserving_theme_in(&path, &restored, &edits, None).unwrap();
        let mut joined = load_from(&path).unwrap();
        joined.activate_mode(true);
        assert_eq!(joined, restored);
    }

    #[test]
    fn theme_changes_preserve_manual_jsonc_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        fs::write(
            &path,
            r##"{
          // hand-edited root
          "theme": "dark",
          "palette_scheme": "shob",
          "future_setting": true,
          "theme_colors": {"dark": {"style": {
            // keep this accent
            "primary": "#ff00ff",
          }}},
        }"##,
        )
        .unwrap();
        let stale = AppSettings::default();
        let mode = save_theme_change_in(
            &path,
            &stale,
            ThemeChange::Preference(ThemePreference::Light),
        )
        .unwrap();
        assert_eq!(mode.theme, ThemePreference::Light);
        let palette =
            save_theme_change_in(&path, &stale, ThemeChange::Palette(PaletteScheme::Nord)).unwrap();
        assert_eq!(palette.theme, ThemePreference::Light);
        assert_eq!(palette.palette_scheme, PaletteScheme::Nord);
        assert_eq!(palette.theme_colors.dark.style["primary"], "#ff00ff");
        let mut edits = ColorEdits::default();
        edits.set(false, "primary.btn.bg", Some(0x0088cc));
        edits.set(true, "sidebar.bg", Some(0x111122));
        save_preserving_theme_in(&path, &stale, &edits, None).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("// hand-edited root"));
        assert!(text.contains("// keep this accent"));
        assert!(text.contains(r#""future_setting": true"#));
        let saved = parse_settings(&text).unwrap();
        assert_eq!(saved.theme_colors.dark.style["primary"], "#ff00ff");
        assert_eq!(saved.theme_colors.light.style["primary.btn.bg"], "#0088cc");
        assert_eq!(saved.theme_colors.dark.style["sidebar.bg"], "#111122");
        edits.set(true, "sidebar.bg", None);
        save_preserving_theme_in(&path, &stale, &edits, None).unwrap();
        let saved = load_from(&path).unwrap();
        assert!(!saved.theme_colors.dark.style.contains_key("sidebar.bg"));
        assert_eq!(saved.theme_colors.dark.style["primary"], "#ff00ff");
        edits.reset_mode(true);
        save_preserving_theme_in(&path, &stale, &edits, None).unwrap();
        let saved = load_from(&path).unwrap();
        assert_eq!(saved.theme_colors.dark, Default::default());
        assert_eq!(saved.theme_colors.light.style["primary.btn.bg"], "#0088cc");
        assert_eq!(saved.palette_scheme, PaletteScheme::Nord);
        edits.reset_all();
        edits.set(true, "terminal.cursor", Some(0x123456));
        save_preserving_theme_in(&path, &stale, &edits, None).unwrap();
        let saved = load_from(&path).unwrap();
        assert_eq!(saved.palette_scheme, PaletteScheme::default());
        assert_eq!(saved.theme, ThemePreference::System);
        assert_eq!(saved.theme_colors.light, Default::default());
        assert_eq!(saved.theme_colors.dark.style["terminal.cursor"], "#123456");
        assert!(fs::read_to_string(path).unwrap().contains("future_setting"));
    }

    #[test]
    fn superseded_snapshot_cannot_overwrite_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let current = AppSettings {
            theme: ThemePreference::Dark,
            keybinds: [("app.settings".into(), "f8".into())].into(),
            restore: RestoreOptions {
                sessions: false,
                ..Default::default()
            },
            ..Default::default()
        };
        let stale = AppSettings::default();
        let generation = AtomicU64::new(2);
        let edits = ColorEdits::default();
        save_preserving_theme_in(&path, &current, &edits, None).unwrap();
        save_preserving_theme_in(&path, &stale, &edits, Some((&generation, 1))).unwrap();
        assert_eq!(load_from(&path), Some(current.clone()));
        save_keybinds_if_current(&path, &stale.keybinds, &generation, 1).unwrap();
        save_preserving_theme_in(&path, &stale, &edits, Some((&generation, 2))).unwrap();
        let restored = load_from(&path).unwrap();
        assert_eq!(restored.theme, ThemePreference::Dark);
        assert_eq!(restored.restore, stale.restore);
        assert_eq!(restored.keybinds, current.keybinds);
        save_keybinds_if_current(&path, &stale.keybinds, &generation, 2).unwrap();
        assert!(load_from(&path).unwrap().keybinds.is_empty());
    }

    #[test]
    fn agent_preferences_commit_without_a_workspace_and_ignore_stale_choices() {
        use crate::agent_bridge::PermissionMode;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut expected = AppSettings {
            theme: ThemePreference::Dark,
            preferred_editor: Some("Zed".into()),
            default_voice_model: Some("tstt/tiny".into()),
            dictation_cleanup_model: Some(AgentModel {
                provider: "anthropic".into(),
                id: "claude-haiku-4-5".into(),
                backend: crate::agent_auth::ModelBackend::Embedded,
            }),
            restore: RestoreOptions {
                sessions: false,
                ..Default::default()
            },
            ..Default::default()
        };
        save_unlocked(&path, &expected).unwrap();

        let generation = AtomicU64::new(0);
        for (index, (id, permission)) in [
            ("grok-4.7", PermissionMode::Auto),
            ("grok-4.3", PermissionMode::Full),
            ("grok-4.7", PermissionMode::Ask),
        ]
        .into_iter()
        .enumerate()
        {
            let revision = index as u64 + 1;
            generation.store(revision, Ordering::SeqCst);
            let model = AgentModel {
                provider: "xai-oauth".into(),
                id: id.into(),
                backend: crate::agent_auth::ModelBackend::Embedded,
            };
            save_agent_preferences_if_current(
                &path,
                Some(model.clone()),
                permission,
                &generation,
                revision,
            )
            .unwrap();
            save_agent_preferences_if_current(&path, None, PermissionMode::Full, &generation, 0)
                .unwrap();

            expected.default_agent_model = Some(model);
            expected.permission_mode = permission;
            assert_eq!(load_from(&path).unwrap(), expected);
        }
    }

    #[test]
    fn legacy_settings_never_grant_shob_trust() {
        let settings: AppSettings =
            serde_json::from_str(r#"{"version":1,"theme":"dark"}"#).unwrap();
        assert!(settings.trusted_shob_workspaces.is_empty());
        assert!(settings.default_voice_model.is_none());
        assert!(settings.voice_input_device.is_none());
        assert!(settings.dictation_cleanup_model.is_none());
        assert!(settings.dictation_clean);
        assert_eq!(
            settings.permission_mode,
            crate::agent_bridge::PermissionMode::Ask
        );
        assert!(AppSettings::default().trusted_shob_workspaces.is_empty());
    }

    #[test]
    fn obsolete_cloud_transcription_setting_keeps_the_local_model() {
        for source in ["openai", "chat_gpt"] {
            let settings = parse_settings(&format!(
                r#"{{"call_transcription":"{source}","default_voice_model":"tstt/tiny"}}"#
            ))
            .unwrap();
            assert_eq!(settings.default_voice_model.as_deref(), Some("tstt/tiny"));
        }
    }

    #[test]
    fn legacy_workspace_trust_key_is_read_and_renamed_on_save() {
        let settings: AppSettings =
            serde_json::from_str(r#"{"trusted_omp_workspaces":["/tmp/explicit-workspace"]}"#)
                .unwrap();
        assert_eq!(
            settings.trusted_shob_workspaces,
            vec![PathBuf::from("/tmp/explicit-workspace")]
        );
        let saved = serde_json::to_value(settings).unwrap();
        assert!(saved.get("trusted_shob_workspaces").is_some());
        assert!(saved.get("trusted_omp_workspaces").is_none());
    }

    #[test]
    fn jsonc_comments_are_accepted() {
        let text = r##"{
            // appearance
            "theme": "dark",
            "palette_scheme": "shob",
            "sidebar": { "visible": false, "width": 320.0 },
            "theme_colors": { "light": { "style": {
                "primary.btn.fg": "#ffffffff", "pill.active.fg": "#123456",
                "ring": "#00c2ffff", "model_picker.bg": "#ffffffff"
            } } }
        }"##;
        let settings = parse_settings(text).unwrap();
        assert_eq!(settings.theme, ThemePreference::Dark);
        assert_eq!(settings.palette_scheme, PaletteScheme::Shob);
        let style = &settings.theme_colors.light.style;
        assert_eq!(style["primary.btn.fg"], "#111111ff");
        assert_eq!(style["pill.active.fg"], "#123456");
        assert!(!style.contains_key("ring"));
        assert!(!style.contains_key("model_picker.bg"));
        assert!(!settings.sidebar.visible);
        assert_eq!(settings.sidebar.width, 320.0);
    }

    #[test]
    fn defaults_restore_everything() {
        let settings = AppSettings::default();
        assert!(settings.restore.agent_history);
        assert!(settings.restore.scrollback);
        assert!(settings.restore.sessions);
        assert!(settings.sidebar.visible);
    }

    #[test]
    fn offscreen_window_is_centered() {
        let displays = vec![display(0.0, 0.0, 1920.0, 1080.0)];
        let saved = SavedWindow {
            state: WindowState::Windowed,
            x: 5000.0,
            y: 5000.0,
            width: 800.0,
            height: 600.0,
        };
        let bounds = window_bounds(Some(saved), &displays);
        let inner = bounds.get_bounds();
        assert_eq!(inner.size, size(px(800.0), px(600.0)));
        assert_eq!(inner.center(), displays[0].center());
    }

    #[test]
    fn tiny_window_falls_back_to_default_size() {
        let displays = vec![display(0.0, 0.0, 1920.0, 1080.0)];
        let saved = SavedWindow {
            state: WindowState::Windowed,
            x: 10.0,
            y: 10.0,
            width: 10.0,
            height: 10.0,
        };
        let inner = window_bounds(Some(saved), &displays).get_bounds();
        assert_eq!(
            inner.size,
            size(px(DEFAULT_WINDOW_WIDTH), px(DEFAULT_WINDOW_HEIGHT))
        );
    }

    #[test]
    fn window_state_is_preserved() {
        let displays = vec![display(0.0, 0.0, 1920.0, 1080.0)];
        let saved = SavedWindow {
            state: WindowState::Maximized,
            x: 100.0,
            y: 100.0,
            width: 900.0,
            height: 700.0,
        };
        assert!(matches!(
            window_bounds(Some(saved), &displays),
            WindowBounds::Maximized(_)
        ));
    }
}

#[cfg(test)]
mod memory_settings_tests {
    use super::*;

    #[test]
    fn memory_defaults_reclaim_by_default_without_shrinking_scrollback() {
        let settings = AppSettings::default();
        assert!(settings.memory.hibernation);
        assert_eq!(settings.memory.hibernate_after_secs, 900);
        assert_eq!(settings.memory.scrollback(), 10_000);
        // The mapping itself (and its environment overrides) is tested in
        // `session_lifecycle`; here only the persisted defaults matter, because
        // the test process may carry a developer's `SHOB_*` overrides.
    }

    #[test]
    fn hand_edited_scrollback_is_clamped() {
        let mut memory = MemorySettings {
            terminal_scrollback_lines: 10,
            ..MemorySettings::default()
        };
        assert_eq!(memory.scrollback(), 1_000);
        memory.terminal_scrollback_lines = 10_000_000;
        assert_eq!(memory.scrollback(), 100_000);
    }

    #[test]
    fn an_older_settings_file_gains_defaults() {
        let settings = parse_settings(
            r#"{"version":1,"agent_layout":false,"chat_minimap":false,
                "send_native_image_attachments":false,"prewarm_chat_folders":["/old"]}"#,
        )
        .unwrap();
        assert_eq!(settings.memory, MemorySettings::default());
        assert_eq!(settings.beautify, Beautify::Off);
        assert_eq!(settings.welcome_wallpaper, None);
        assert!(settings.match_wallpaper_colors);
        assert!(settings.restore.sessions);
    }

    #[test]
    fn disabling_hibernation_keeps_the_rest_of_the_policy() {
        let memory = MemorySettings {
            hibernation: false,
            hibernate_after_secs: 120,
            ..MemorySettings::default()
        };
        assert!(!memory.policy().enabled);
    }

    #[test]
    fn sidebar_settings_accept_legacy_style() {
        assert!(!SavedSidebar::default().snoozed_expanded);
        assert!(!SavedSidebar::default().settled_expanded);
        let legacy: AppSettings = serde_json::from_str(r#"{"version":1,"theme":"dark"}"#).unwrap();
        assert!(legacy.sidebar.project_scope.is_none());
        let old: AppSettings = serde_json::from_str(r#"{"sidebar":{"style":"projects"}}"#).unwrap();
        assert_eq!(old.sidebar, SavedSidebar::default());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for (enabled, layout) in [
            (true, SidebarLayout::ProjectFolders),
            (false, SidebarLayout::Inbox),
        ] {
            fs::write(
                &path,
                format!(r#"{{"sidebar":{{"project_folders":{enabled},"future":1}}}}"#),
            )
            .unwrap();
            let mut settings = load_from(&path).unwrap();
            assert_eq!(settings.sidebar.layout, layout);
            settings.sidebar.layout = SidebarLayout::ProjectRail;
            save_preserving_theme_in(&path, &settings, &ColorEdits::default(), None).unwrap();
            assert_eq!(load_from(&path).unwrap().sidebar, settings.sidebar);
            assert!(fs::read_to_string(&path).unwrap().contains("future"));
        }
    }
}
