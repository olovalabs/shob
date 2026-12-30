use anyhow::Result;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Bounds, ClipboardEntry, Context, CursorStyle, Div, Edges,
    ElementId, Entity, ExternalPaths, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit, ParentElement, Pixels, Point, Rems,
    Render, SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled,
    StyledImage as _, StyledText, Window, WindowDecorations, WindowOptions, canvas, deferred, div,
    img, px, relative, rems, rgba, size, svg,
};
#[cfg(target_os = "linux")]
use gpui_component::TitleBar;
use gpui_component::WindowExt as _;
use gpui_component::button::Button;
use gpui_component::highlighter::HighlightTheme;
use gpui_component::input::{Input, InputEvent, InputState, RopeExt as _};
use gpui_component::notification::{Notification, NotificationType};
use gpui_component::resizable::{h_resizable, resizable_panel, v_resizable};
use gpui_component::scroll::{ScrollableElement as _, TranscriptListState, transcript_list};
use gpui_component::text::{MarkdownBlocks, StreamingCode, StreamingCodeFragment, TextView};
use gpui_component::{ActiveTheme as _, Root, Sizable as _, StyledExt};
use gpui_kit::base::{Scrollbar as KitScrollbar, VirtualListScrollHandle, v_virtual_list};
#[cfg(not(target_os = "linux"))]
use gpui_kit::component::TitleBar;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use terminal::{ColorPalette, ShellEvent, TerminalConfig, TerminalView};

mod acp_agents;
mod acp_child;
mod acp_instances;
mod acp_registry;
mod acp_session;
mod acp_usage;
mod agent_appearance;
mod agent_auth;
mod agent_bridge;
mod agent_compare;
mod agent_composer;
mod agent_devtools;
mod agent_history;
mod agent_interaction;
mod agent_jobs;
mod agent_manage;
mod agent_plan;
mod agent_progress;
mod agent_protocol;
mod agent_rules;
mod agent_tools;
mod agent_writer;
mod analytics;
mod appearance;
mod ascii_glow;
mod assets;
mod attachments;
mod attention;
mod background_tray;
mod beautify;
mod bot_avatar;
mod browser;
#[cfg_attr(not(embedded_browser), allow(dead_code))]
mod browser_automation;
#[cfg(embedded_browser)]
mod browser_engine;
#[cfg(embedded_browser)]
mod browser_surface;
mod chat_batch;
mod chat_diff;
mod chat_diff_card;
#[path = "app/chat_minimap.rs"]
mod chat_minimap;
mod pointer_platform;
mod thought_heading;
mod tool_draft;
mod tool_execution;
mod tool_file_activity;
mod tool_lsp;
mod tool_rich;
mod tool_sources;
use chat_minimap::{ChatMinimap, ChatMinimapIndex, ChatMinimapViewport};
mod agent_tasks;
mod cli;
mod completion;
mod confirmation_prompt;
mod conversation_header;
mod conversations;
mod custom_bots;
mod diagnostics;
mod file_icons;
mod file_preview;
mod files_surface;
mod git_hosting;
mod git_workspace;
#[cfg(target_os = "linux")]
mod gui_instance;
mod integrations;
mod local_storage;
mod logos;
mod paths;
mod project_diff;
mod queued_prompts;
mod review;
mod runtime_ui;
mod session_context;
#[cfg(unix)]
mod shob_compat;
mod shob_runtime;
mod shob_storage;
mod worktree_handoff;
use terminal::pty_session;
mod desktop_dictation;
mod desktop_wallpaper;
mod local_cleanup;
mod response_actions;
mod session_lifecycle;
mod settings;
mod shell_history;
#[path = "blocks/shell_integration.rs"]
mod shell_integration;
mod shortcuts;
mod skills;
mod sound;
mod speech_models;
mod status;
#[cfg(unix)]
mod status_bus;
mod stream_timing;
mod subagent_chat;
mod system_detection;
mod theme;
mod thread_tools;
mod time_travel;
mod updater;
mod voice_call_tts;
#[cfg(all(
    any(target_os = "linux", target_os = "macos", windows),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod voice_cpp;
mod voice_dictation;
mod voice_input;
mod window_chrome;
mod workspace_state;
use workspace_state::SessionKind;
mod workspace_switcher;

#[path = "strem-ui/mod.rs"]
mod stream_artifact;

include!("app/01_init_shob_input_bindings.rs");
include!("app/02_chat_output_expander.rs");
include!("app/03_chat_tool_card.rs");
include!("app/04_chat_row_cache_tests.rs");
include!("app/05_panechat.rs");
include!("app/06_panenode.rs");
include!("app/07_appstate.rs");
include!("app/08_build_pane_input.rs");
include!("app/09_chat_render_isolation_tests.rs");
