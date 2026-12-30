use gpui::{Keystroke, Modifiers};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

pub type Overrides = BTreeMap<String, String>;
pub const MAX_STROKES: usize = 4;
const MAX_ALTERNATIVES: usize = 8;
const TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Global,
    Workspace,
    Agent,
    Prompt,
    ShellPrompt,
    Terminal,
    Files,
}

impl Scope {
    fn overlaps(self, other: Self) -> bool {
        use Scope::*;
        match (self, other) {
            (Global | Workspace, _) | (_, Global | Workspace) => true,
            (Files, Files) => true,
            (Files, _) | (_, Files) => false,
            (Agent, ShellPrompt | Terminal) | (ShellPrompt | Terminal, Agent) => false,
            (Terminal, Prompt | ShellPrompt) | (Prompt | ShellPrompt, Terminal) => false,
            _ => true,
        }
    }
}

macro_rules! commands {
    ($($variant:ident, $id:literal, $title:literal, $group:literal, $scope:ident, $default:expr;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Command { $($variant,)* }
        pub const COMMANDS: &[Command] = &[$(Command::$variant,)*];
        impl Command {
            pub fn id(self) -> &'static str { match self { $(Self::$variant => $id,)* } }
            pub fn title(self) -> &'static str { match self { $(Self::$variant => $title,)* } }
            pub fn group(self) -> &'static str { match self { $(Self::$variant => $group,)* } }
            pub fn scope(self) -> Scope { match self { $(Self::$variant => Scope::$scope,)* } }
            pub fn default_binding(self) -> &'static str { match self { $(Self::$variant => $default,)* } }
        }
    };
}

commands! {
    Palette, "command.palette", "Open command palette", "General", Global, "mod+shift+p";
    ThemeSwitcher, "app.themeSwitcher", "Toggle theme switcher", "General", Global, "mod+shift+x";
    Settings, "app.settings", "Toggle settings", "General", Global, if cfg!(target_os = "macos") { "mod+comma, ctrl+comma" } else { "mod+comma" };
    Shortcuts, "app.shortcuts", "Open shortcut settings", "General", Global, "mod+shift+comma";
    Sidebar, "sidebar.toggle", "Toggle sidebar", "General", Workspace, "mod+b";
    Search, "sidebar.search", "Search threads", "General", Workspace, "mod+k";
    ScopePicker, "sidebar.scope", "Filter projects", "General", Workspace, "mod+shift+b";
    FocusSidebar, "sidebar.focus", "Switch focus between sidebar and workspace", "Navigation", Workspace, "f6";
    Back, "thread.back", "Previous thread in navigation history", "Navigation", Workspace, "mod+[";
    Forward, "thread.forward", "Next thread in navigation history", "Navigation", Workspace, "mod+]";
    PreviousThread, "thread.previous", "Previous thread in sidebar", "Navigation", Workspace, "mod+shift+[";
    NextThread, "thread.next", "Next thread in sidebar", "Navigation", Workspace, "mod+shift+]";
    NewThread, "thread.new", "New thread", "Session", Workspace, "mod+n, mod+shift+o";
    NewLocal, "thread.newLocal", "New local thread", "Session", Workspace, "mod+shift+n";
    NewScratch, "thread.newScratch", "New thread without a project", "Session", Workspace, "mod+alt+n";
    Settle, "thread.settle", "Mark thread settled", "Session", Workspace, "mod+shift+s";
    RenameThread, "thread.rename", "Rename thread", "Session", Workspace, "f2";
    Files, "pane.files", "Open files", "Navigation", Workspace, "none";
    SaveFile, "file.save", "Save current file", "Navigation", Files, if cfg!(target_os = "macos") { "mod+s, ctrl+s" } else { "mod+s" };
    Git, "pane.git", "Open changes", "Navigation", Workspace, "none";
    SplitRight, "pane.splitRight", "Split pane right", "Terminal", Workspace, "mod+; right";
    SplitDown, "pane.splitDown", "Split pane down", "Terminal", Workspace, "mod+; down";
    ClosePane, "pane.close", "Close pane", "Terminal", Workspace, "none";
    Maximize, "pane.maximize", "Toggle pane maximization", "Terminal", Workspace, "none";
    PreviousPane, "pane.previous", "Focus previous pane", "Navigation", Workspace, "mod+; [";
    NextPane, "pane.next", "Focus next pane", "Navigation", Workspace, "mod+; ]";
    FocusPrompt, "pane.focusPrompt", "Focus prompt", "Navigation", Workspace, "none";
    ToolPanel, "pane.tools", "Toggle tool panel", "Navigation", Workspace, "none";
    NewTerminal, "terminal.new", "New Terminal", "Terminal", Workspace, "mod+shift+t";
    NewToolTerminal, "terminal.newInToolPanel", "New Tool Panel Terminal", "Terminal", Workspace, "none";
    NewScratchTerminal, "terminal.newScratch", "New Scratch Terminal", "Terminal", Workspace, "none";
    ToggleAgent, "agent.toggle", "Switch pane between agent and terminal", "Model and agent", Workspace, "none";
    Model, "model.choose", "Choose model", "Model and agent", Agent, "mod+; m";
    Reasoning, "model.reasoning", "Cycle reasoning effort", "Model and agent", Agent, "none";
    Plan, "agent.plan", "Toggle plan mode", "Model and agent", Agent, "none";
    UndoPrompt, "agent.undo", "Undo last prompt", "Model and agent", Agent, "none";
    RedoPrompt, "agent.redo", "Redo reverted prompts", "Model and agent", Agent, "none";
    Fast, "model.fast", "Toggle quick reasoning", "Model and agent", Agent, "none";
    StopAgent, "agent.stop", "Stop agent (or clear an idle prompt)", "Model and agent", Agent, "ctrl+c";
    Dequeue, "agent.dequeue", "Edit last queued message in composer", "Prompt", Agent, "alt+up, shift+up";
    Submit, "prompt.submit", "Send prompt or run command", "Prompt", Prompt, "enter";
    Newline, "prompt.newline", "Insert newline", "Prompt", Prompt, "shift+enter";
    Complete, "prompt.complete", "Complete input", "Prompt", Prompt, "tab";
    AcceptInline, "prompt.acceptInline", "Accept inline completion", "Prompt", Prompt, "right";
    ClearPrompt, "prompt.clear", "Dismiss completion or clear shell prompt", "Prompt", Prompt, "escape";
    HistorySearch, "prompt.historySearch", "Search shell history", "Prompt", ShellPrompt, "ctrl+r";
    HistoryPrevious, "prompt.historyPrevious", "Previous history entry or completion", "Prompt", Prompt, "ctrl+p, up";
    HistoryNext, "prompt.historyNext", "Next history entry or completion", "Prompt", Prompt, if cfg!(target_os = "macos") { "ctrl+n, down" } else { "down" };
    LineStart, "prompt.lineStart", "Move to start of line", "Prompt", ShellPrompt, "ctrl+a";
    LineEnd, "prompt.lineEnd", "Move to end of line", "Prompt", ShellPrompt, "ctrl+e";
    DeleteToStart, "prompt.deleteToStart", "Delete to start of line", "Prompt", ShellPrompt, "ctrl+u";
    DeleteToEnd, "prompt.deleteToEnd", "Delete to end of line", "Prompt", ShellPrompt, if cfg!(target_os = "macos") { "ctrl+k" } else { "none" };
    DeleteWord, "prompt.deleteWord", "Delete previous word", "Prompt", ShellPrompt, "ctrl+w, alt+backspace";
    PreviousWord, "prompt.previousWord", "Move to previous word", "Prompt", ShellPrompt, "alt+b";
    NextWord, "prompt.nextWord", "Move to next word", "Prompt", ShellPrompt, "alt+f";
    InterruptPrompt, "prompt.interrupt", "Interrupt shell from prompt", "Prompt", ShellPrompt, "ctrl+c";
    ClearScreen, "prompt.clearScreen", "Clear terminal from prompt", "Prompt", ShellPrompt, "ctrl+l";
    Eof, "prompt.eof", "Send end of file on an empty prompt", "Prompt", ShellPrompt, "ctrl+d";
    QuitJob, "prompt.quitJob", "Quit foreground job from prompt", "Prompt", ShellPrompt, "ctrl+backslash";
    Copy, "terminal.copy", "Copy terminal selection", "Terminal", Terminal, "ctrl+shift+c, ctrl+insert";
    Paste, "terminal.paste", "Paste into terminal", "Terminal", Terminal, if cfg!(target_os = "macos") { "mod+v, ctrl+shift+v, shift+insert" } else { "ctrl+shift+v, shift+insert" };
    AttachImage, "terminal.attachImage", "Attach clipboard image from terminal", "Terminal", Terminal, "ctrl+v";
    CopyOrInterrupt, "terminal.copyOrInterrupt", "Copy selection or send interrupt", "Terminal", Terminal, "ctrl+c";
    SelectAll, "terminal.selectAll", "Select all terminal text", "Terminal", Terminal, "ctrl+shift+a, ctrl+a";
    ClearSearch, "terminal.clearSearch", "Clear terminal search highlights", "Terminal", Terminal, "ctrl+shift+f";
    ViMode, "terminal.viMode", "Toggle terminal vi mode", "Terminal", Terminal, "ctrl+shift+space";
    PageUp, "terminal.pageUp", "Scroll terminal one page up", "Terminal", Terminal, "shift+pageup";
    PageDown, "terminal.pageDown", "Scroll terminal one page down", "Terminal", Terminal, "shift+pagedown";
    ScrollTop, "terminal.scrollTop", "Scroll terminal to top", "Terminal", Terminal, "shift+home";
    ScrollBottom, "terminal.scrollBottom", "Scroll terminal to bottom", "Terminal", Terminal, "shift+end";
    ZoomIn, "terminal.zoomIn", "Increase terminal font size", "Terminal", Workspace, "ctrl+=, ctrl+plus";
    ZoomOut, "terminal.zoomOut", "Decrease terminal font size", "Terminal", Workspace, "ctrl+-";
    ZoomReset, "terminal.zoomReset", "Reset terminal font size", "Terminal", Workspace, "none";
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stroke {
    modifiers: Modifiers,
    key: String,
}

type Chord = Vec<Stroke>;

fn key_alias(key: &str) -> &str {
    match key {
        "return" => "enter",
        "esc" => "escape",
        "arrowup" => "up",
        "arrowdown" => "down",
        "arrowleft" => "left",
        "arrowright" => "right",
        "comma" => ",",
        "plus" => "+",
        "backslash" => "\\",
        " " => "space",
        other => other,
    }
}

fn normalized_key<'a>(key: &'a str, modifiers: &mut Modifiers) -> &'a str {
    let key = key_alias(key);
    if !modifiers.shift {
        return key;
    }
    // Linux reports shifted symbols without Shift; other platforms may carry it separately.
    let symbol = match key {
        "1" => "!",
        "2" => "@",
        "3" => "#",
        "4" => "$",
        "5" => "%",
        "6" => "^",
        "7" => "&",
        "8" => "*",
        "9" => "(",
        "0" => ")",
        "`" => "~",
        "-" => "_",
        "=" => "+",
        "[" => "{",
        "]" => "}",
        "\\" => "|",
        ";" => ":",
        "'" => "\"",
        "," => "<",
        "." => ">",
        "/" => "?",
        "!" | "@" | "#" | "$" | "%" | "^" | "&" | "*" | "(" | ")" | "~" | "_" | "+" | "{" | "}"
        | "|" | ":" | "\"" | "<" | ">" | "?" => key,
        _ => return key,
    };
    modifiers.shift = false;
    symbol
}

fn modifier_key(key: &str) -> bool {
    matches!(
        key,
        "shift"
            | "ctrl"
            | "control"
            | "alt"
            | "option"
            | "meta"
            | "super"
            | "platform"
            | "cmd"
            | "command"
            | "mod"
            | "fn"
            | "function"
    )
}

fn platform_mod(modifiers: &mut Modifiers) {
    if cfg!(target_os = "macos") {
        modifiers.platform = true;
    } else {
        modifiers.control = true;
    }
}

impl Stroke {
    fn parse(text: &str) -> Option<Self> {
        let text = text.to_lowercase();
        let mut parts = text.rsplit('+');
        let key = key_alias(parts.next()?);
        let named = matches!(
            key,
            "enter"
                | "escape"
                | "tab"
                | "space"
                | "backspace"
                | "delete"
                | "insert"
                | "home"
                | "end"
                | "pageup"
                | "pagedown"
                | "up"
                | "down"
                | "left"
                | "right"
                | "menu"
                | "printscreen"
                | "pause"
                | "capslock"
                | "numlock"
                | "scrolllock"
                | "copy"
                | "cut"
                | "paste"
                | "save"
                | "open"
                | "new"
                | "back"
                | "forward"
        ) || key
            .strip_prefix('f')
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=35).contains(&n));
        if !named && !(key.chars().count() == 1 && !key.starts_with(char::is_control)) {
            return None;
        }
        let mut modifiers = Modifiers::default();
        for part in parts {
            match part {
                "mod" => platform_mod(&mut modifiers),
                "ctrl" | "control" => modifiers.control = true,
                "alt" | "option" => modifiers.alt = true,
                "shift" => modifiers.shift = true,
                "meta" | "cmd" | "super" => modifiers.platform = true,
                "fn" => modifiers.function = true,
                _ => return None,
            }
        }
        let key = normalized_key(key, &mut modifiers).to_owned();
        Some(Self { modifiers, key })
    }

    fn matches(&self, key: &str, modifiers: Modifiers) -> bool {
        self.modifiers == modifiers && self.key.eq_ignore_ascii_case(key)
    }

    pub fn record(keystroke: &Keystroke) -> Option<String> {
        let key = keystroke.key.to_lowercase();
        let mut m = keystroke.modifiers;
        let key = match normalized_key(&key, &mut m) {
            "," => "comma",
            "+" => "plus",
            "\\" => "backslash",
            key if key.is_empty() || modifier_key(key) => return None,
            key => key,
        };
        Self::parse(key)?;
        let mut parts = Vec::with_capacity(6);
        if if cfg!(target_os = "macos") {
            m.platform
        } else {
            m.control
        } {
            parts.push("mod");
        }
        if cfg!(target_os = "macos") && m.control {
            parts.push("ctrl");
        }
        if !cfg!(target_os = "macos") && m.platform {
            parts.push("meta");
        }
        if m.alt {
            parts.push("alt");
        }
        if m.shift {
            parts.push("shift");
        }
        if m.function {
            parts.push("fn");
        }
        parts.push(key);
        Some(parts.join("+"))
    }
}

fn parse(text: &str) -> Result<Vec<Chord>, &'static str> {
    if text.trim().eq_ignore_ascii_case("none") {
        return Ok(Vec::new());
    }
    if text.len() > 512 {
        return Err("Binding is too long");
    }
    let chords = text
        .split(',')
        .map(|chord| {
            let strokes = chord
                .split_whitespace()
                .map(Stroke::parse)
                .collect::<Option<Vec<_>>>()
                .ok_or("Invalid keystroke")?;
            if !(1..=MAX_STROKES).contains(&strokes.len()) {
                return Err("Use one to four keys per chord");
            }
            Ok(strokes)
        })
        .collect::<Result<Vec<_>, _>>()?;
    if chords.len() > MAX_ALTERNATIVES {
        return Err("Use at most eight alternatives");
    }
    for (index, chord) in chords.iter().enumerate() {
        if chords[..index].iter().any(|other| clashes(chord, other)) {
            return Err("Alternatives cannot duplicate or start one another");
        }
    }
    Ok(chords)
}

fn clashes(a: &[Stroke], b: &[Stroke]) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

#[derive(Default)]
pub struct Keymap {
    bindings: Vec<(Command, Chord)>,
    pending: Option<(Vec<usize>, usize, Instant)>,
    pub errors: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Match {
    None,
    Pending,
    Run(Command),
}

impl Keymap {
    pub fn new(overrides: &Overrides) -> Self {
        let mut map = Self::default();
        let mut overridden = Vec::new();
        for &command in COMMANDS {
            if let Some(binding) = overrides.get(command.id()) {
                match map.add(command, binding) {
                    Ok(()) => overridden.push(command),
                    Err(error) => map.errors.push(format!("{}: {error}", command.title())),
                }
            }
        }
        for id in overrides
            .keys()
            .filter(|id| !COMMANDS.iter().any(|command| command.id() == *id))
            .take(8)
        {
            map.errors.push(format!("Unknown shortcut command: {id}"));
        }
        for &command in COMMANDS {
            if !overridden.contains(&command) {
                for chord in parse(command.default_binding()).expect("valid shortcut defaults") {
                    if map.conflict(command, &chord).is_none() {
                        map.bindings.push((command, chord));
                    }
                }
            }
        }
        map
    }

    fn conflict(&self, command: Command, chord: &[Stroke]) -> Option<Command> {
        self.bindings.iter().find_map(|(other, candidate)| {
            (*other != command
                && command.scope().overlaps(other.scope())
                && clashes(chord, candidate))
            .then_some(*other)
        })
    }

    pub fn validate(&self, command: Command, binding: &str) -> Result<(), String> {
        for chord in parse(binding)? {
            if let Some(other) = self.conflict(command, &chord) {
                return Err(format!("Already used by {}", other.title()));
            }
        }
        Ok(())
    }

    fn add(&mut self, command: Command, binding: &str) -> Result<(), String> {
        self.validate(command, binding)?;
        self.bindings
            .extend(parse(binding)?.into_iter().map(|chord| (command, chord)));
        Ok(())
    }

    pub fn display(&self, command: Command) -> String {
        self.bindings
            .iter()
            .filter(|(bound, _)| *bound == command)
            .map(|(_, chord)| {
                chord
                    .iter()
                    .filter_map(|stroke| {
                        Stroke::record(&Keystroke {
                            modifiers: stroke.modifiers,
                            key: stroke.key.clone(),
                            key_char: None,
                        })
                    })
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    pub fn cancel(&mut self) {
        self.pending = None;
    }

    pub fn dispatch(
        &mut self,
        stroke: &Keystroke,
        now: Instant,
        mut eligible: impl FnMut(Command, bool) -> bool,
    ) -> Match {
        if modifier_key(&stroke.key) {
            return Match::None;
        }
        let mut modifiers = stroke.modifiers;
        let key = normalized_key(&stroke.key, &mut modifiers);
        if let Some((mut candidates, index, deadline)) = self.pending.take()
            && now <= deadline
        {
            candidates.retain(|&candidate| {
                let (command, chord) = &self.bindings[candidate];
                eligible(*command, true) && chord[index].matches(key, modifiers)
            });
            if let Some(&candidate) = candidates.first() {
                let (command, chord) = &self.bindings[candidate];
                if index + 1 == chord.len() {
                    return Match::Run(*command);
                }
                self.pending = Some((candidates, index + 1, now + TIMEOUT));
                return Match::Pending;
            }
        }
        let mut prefix = None;
        for (index, (command, chord)) in self.bindings.iter().enumerate() {
            if chord[0].matches(key, modifiers) && eligible(*command, false) {
                if chord.len() == 1 {
                    return Match::Run(*command);
                }
                prefix.get_or_insert_with(Vec::new).push(index);
            }
        }
        if let Some(prefix) = prefix {
            self.pending = Some((prefix, 1, now + TIMEOUT));
            Match::Pending
        } else {
            Match::None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(text: &str) -> Keystroke {
        let parsed = Stroke::parse(text).unwrap();
        Keystroke {
            modifiers: parsed.modifiers,
            key: parsed.key,
            key_char: None,
        }
    }

    #[test]
    fn shortcut_defaults_have_no_conflicts() {
        let mut map = Keymap::default();
        for &ch in COMMANDS {
            map.add(ch, ch.default_binding())
                .unwrap_or_else(|error| panic!("{}: {error}", ch.id()));
        }
    }

    #[test]
    fn shortcuts_replace_defaults_allow_alternatives_and_unbind() {
        let mut map = Keymap::new(&Overrides::from([
            (Command::Settings.id().into(), "f8, f9".into()),
            (Command::Copy.id().into(), "none".into()),
        ]));
        let now = Instant::now();
        for key in ["f8", "f9"] {
            assert_eq!(
                map.dispatch(&stroke(key), now, |_, _| true),
                Match::Run(Command::Settings)
            );
        }
        for key in ["mod+comma", "ctrl+shift+c", "ctrl+insert"] {
            assert_eq!(map.dispatch(&stroke(key), now, |_, _| true), Match::None);
        }
        assert_eq!(map.display(Command::Settings), "f8, f9");
        let mut modifiers = Modifiers::default();
        platform_mod(&mut modifiers);
        for (key, shift) in [("<", false), (",", true), ("<", true)] {
            modifiers.shift = shift;
            let keystroke = Keystroke {
                modifiers,
                key: key.into(),
                key_char: None,
            };
            assert_eq!(
                map.dispatch(&keystroke, now, |_, _| true),
                Match::Run(Command::Shortcuts)
            );
        }
    }

    #[test]
    fn shortcuts_reject_overlapping_prefixes_but_allow_disjoint_scopes() {
        let map = Keymap::new(&Overrides::default());
        assert!(map.validate(Command::Copy, "ctrl+c").is_err());
        assert!(
            map.validate(Command::Copy, "ctrl+shift+c a, ctrl+shift+c")
                .is_err()
        );
        assert!(map.validate(Command::ClosePane, "mod+;").is_err());
        assert!(map.validate(Command::Copy, "shift+enter").is_ok());
        assert!(map.validate(Command::Copy, "ctrl+enterr").is_err());
        let map = Keymap::new(&Overrides::from([(
            Command::Settings.id().into(),
            "bogus".into(),
        )]));
        assert_eq!(map.errors.len(), 1);
        assert!(!map.display(Command::Settings).is_empty());
    }

    #[test]
    fn shortcut_chords_timeout_and_retry_mismatches_without_swallowing_the_next_key() {
        let mut map = Keymap::new(&Overrides::from([
            (Command::Settings.id().into(), "f8 x".into()),
            (Command::Copy.id().into(), "f8 y".into()),
        ]));
        let now = Instant::now();
        assert_eq!(
            map.dispatch(&stroke("f8"), now, |_, _| true),
            Match::Pending
        );
        assert_eq!(
            map.dispatch(&stroke("x"), now, |cmd, _| cmd == Command::Settings),
            Match::Run(Command::Settings)
        );
        assert_eq!(
            map.dispatch(&stroke("f8"), now, |_, _| true),
            Match::Pending
        );
        assert_eq!(
            map.dispatch(
                &stroke("x"),
                now + TIMEOUT + Duration::from_millis(1),
                |_, _| true
            ),
            Match::None
        );
        assert_eq!(
            map.dispatch(&stroke("f8"), now, |_, _| true),
            Match::Pending
        );
        assert_eq!(
            map.dispatch(&stroke("mod+n"), now, |_, _| true),
            Match::Run(Command::NewThread)
        );
        assert_eq!(
            map.dispatch(&stroke("f8"), now, |_, _| true),
            Match::Pending
        );
        map.cancel();
        assert_eq!(map.dispatch(&stroke("y"), now, |_, _| true), Match::None);
    }
}
