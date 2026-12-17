mod render;
mod source;
mod worker;

use crate::{AppState, theme::active_tokens};
use gpui::{
    AnyView, App, AppContext as _, Context, Entity, SharedString, Task, WeakEntity, Window,
};
use gpui_component::input::InputState;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use source::{Line, Location};
use std::{path::PathBuf, time::Duration};
use worker::{Reply, Worker};

const PAGE_SIZE: usize = 20;
const MAX_BREAKPOINTS: usize = 32;

pub(crate) fn panel(
    owner: WeakEntity<AppState>,
    pane_id: usize,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    let root = owner.upgrade().and_then(|owner| {
        let app = owner.read(cx);
        app.pane_ref(pane_id)
            .map(|pane| app.agent_working_directory(pane))
    });
    let mut field = |placeholder: &'static str, max| {
        cx.new(|cx| {
            InputState::new(window, cx)
                .max_bytes(max)
                .placeholder(placeholder)
        })
    };
    let location = field("Source path[:line[:column]]", 4096);
    let symbol = field("Symbol or name#2", 256);
    let program = field("Program or script path", 4096);
    let adapter = field("Adapter · auto", 80);
    let arguments = field("Arguments as JSON, e.g. [\"--help\"]", 4096);
    let breakpoint = field("Breakpoint · file:line", 4096);
    cx.new(|_| DevTools {
        root,
        location,
        symbol,
        program,
        adapter,
        arguments,
        breakpoint,
        tab: Tab::Problems,
        analysis: Session::default(),
        debugger: Session::default(),
        problems: Listing::default(),
        symbols: Listing::default(),
        debug: DebugState::default(),
        next_poll: None,
        source: None,
    })
    .into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Problems,
    Symbols,
    Debug,
}

#[derive(Default)]
struct Session {
    worker: Option<Worker>,
    pending: Option<Task<()>>,
    error: Option<SharedString>,
}

#[derive(Default)]
struct Listing {
    results: Option<Results>,
    page: usize,
    warnings: Option<bool>,
}

#[derive(Deserialize)]
struct Results {
    source: String,
    note: String,
    items: Vec<Hit>,
    total: usize,
}

#[derive(Deserialize)]
struct Hit {
    #[serde(flatten)]
    at: Location,
    #[serde(default)]
    warning: bool,
    message: String,
}

#[derive(Deserialize, Serialize, Default)]
struct Breakpoint {
    file: String,
    line: u32,
    #[serde(skip_serializing)]
    verified: bool,
    #[serde(skip_serializing)]
    message: Option<String>,
}

#[derive(Deserialize)]
struct Frame {
    id: i64,
    name: String,
    #[serde(flatten)]
    at: Location,
}

#[derive(Deserialize)]
struct Variable {
    id: i64,
    name: String,
    value: Option<String>,
    kind: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct DebugState {
    status: String,
    reason: String,
    adapter: String,
    exit: Option<i64>,
    error: String,
    output: String,
    breakpoints: Vec<Breakpoint>,
    frames: Vec<Frame>,
    selected: Option<i64>,
    scopes: Vec<Variable>,
    trail: Vec<String>,
    variables: Vec<Variable>,
}

impl DebugState {
    fn live(&self) -> bool {
        !matches!(self.status.as_str(), "" | "terminated")
    }
}

struct Source {
    at: Location,
    lines: Option<Result<Vec<Line>, String>>,
    _task: Task<()>,
}

struct DevTools {
    root: Option<PathBuf>,
    tab: Tab,
    location: Entity<InputState>,
    symbol: Entity<InputState>,
    program: Entity<InputState>,
    adapter: Entity<InputState>,
    arguments: Entity<InputState>,
    breakpoint: Entity<InputState>,
    analysis: Session,
    debugger: Session,
    problems: Listing,
    symbols: Listing,
    debug: DebugState,
    next_poll: Option<Task<()>>,
    source: Option<Source>,
}

impl DevTools {
    fn session(&mut self, tab: Tab) -> &mut Session {
        if tab == Tab::Debug {
            &mut self.debugger
        } else {
            &mut self.analysis
        }
    }

    fn listing(&mut self) -> &mut Listing {
        if self.tab == Tab::Problems {
            &mut self.problems
        } else {
            &mut self.symbols
        }
    }

    fn query(&self, action: &str, cx: &App) -> Result<Value, &'static str> {
        let loc = Location::parse(&self.location.read(cx).value())?;
        let symbol = self.symbol.read(cx).value();
        let symbol = symbol.trim();
        if symbol.is_empty() && (action == "symbols" || loc.column == 0) {
            return Err("Enter a symbol name, or use file:line:column for an exact lookup.");
        }
        Ok(
            json!({ "action": action, "file": loc.file, "line": loc.line, "column": loc.column, "symbol": symbol }),
        )
    }

    fn launch(&self, cx: &App) -> Result<Value, &'static str> {
        let program = self.program.read(cx).value();
        if program.trim().is_empty() {
            return Err("Enter the path to a program or script.");
        }
        let args = self.arguments.read(cx).value();
        let args: Vec<String> = if args.trim().is_empty() {
            Vec::new()
        } else {
            serde_json::from_str(&args).map_err(|_| "Arguments must be a JSON array of strings.")?
        };
        Ok(
            json!({ "action":"launch", "program": program.trim(), "adapter": self.adapter.read(cx).value().trim(), "args": args, "breakpoints": self.debug.breakpoints }),
        )
    }

    fn toggle_point(&mut self, location: Result<Location, &'static str>, cx: &mut Context<Self>) {
        if self.debugger.pending.is_some() {
            return;
        }
        let Some(loc) = location.ok().filter(|loc| loc.line > 0) else {
            self.debugger.error =
                Some("Enter a breakpoint as file:line, starting at line 1.".into());
            return;
        };
        let index = self
            .debug
            .breakpoints
            .iter()
            .position(|b| b.file == loc.file && b.line == loc.line);
        self.debugger.error = None;
        if index.is_none() && self.debug.breakpoints.len() >= MAX_BREAKPOINTS {
            self.debugger.error = Some("Limit of 32 breakpoints reached.".into());
        } else if self.debug.live() {
            self.request(Tab::Debug, Ok(json!({ "action": "breakpoint", "file": loc.file, "line": loc.line, "remove": index.is_some() })), cx);
        } else if let Some(index) = index {
            self.debug.breakpoints.remove(index);
        } else {
            self.debug.breakpoints.push(Breakpoint {
                file: loc.file,
                line: loc.line,
                ..Default::default()
            });
        }
    }

    fn request(&mut self, tab: Tab, command: Result<Value, &'static str>, cx: &mut Context<Self>) {
        let Some(root) = self.root.as_ref() else {
            return;
        };
        let session = if tab == Tab::Debug {
            &mut self.debugger
        } else {
            &mut self.analysis
        };
        if session.pending.is_some() {
            return;
        }
        let command = match command {
            Ok(command) => command,
            Err(message) => {
                session.error = Some(message.into());
                return;
            }
        };
        match tab {
            Tab::Debug => self.next_poll = None,
            Tab::Problems => self.problems = Listing::default(),
            Tab::Symbols => self.symbols = Listing::default(),
        }
        let jump = matches!(
            command["action"].as_str(),
            Some(
                "launch"
                    | "stepIn"
                    | "stepOut"
                    | "stepOver"
                    | "continue"
                    | "poll"
                    | "pause"
                    | "frame"
            )
        );
        let worker = session
            .worker
            .get_or_insert_with(|| Worker::start(root.clone(), cx));
        let reply = worker.send(command);
        session.error = None;
        session.pending = Some(cx.spawn(async move |owner, cx| {
            let response = reply
                .recv()
                .await
                .unwrap_or_else(|_| Err("Worker disconnected.".into()));
            let _ = owner.update(cx, |this, cx| {
                this.session(tab).pending = None;
                match response {
                    Err(error) => {
                        *this.session(tab) = Session {
                            error: Some(error.into()),
                            ..Default::default()
                        };
                        if tab == Tab::Debug {
                            this.end_session();
                        }
                    }
                    Ok(Reply::Error(message)) => this.session(tab).error = Some(message.into()),
                    Ok(Reply::Results(results)) => {
                        if tab == Tab::Symbols && this.tab == tab && results.items.len() == 1 {
                            this.navigate(results.items[0].at.clone(), cx);
                        }
                        let listing = if tab == Tab::Symbols {
                            &mut this.symbols
                        } else {
                            &mut this.problems
                        };
                        *listing = Listing {
                            results: Some(results),
                            ..Default::default()
                        };
                    }
                    Ok(Reply::Debug(debug)) => {
                        this.debug = debug;
                        if this.debug.live() && this.debug.status != "stopped" {
                            this.next_poll = Some(cx.spawn(async move |owner, cx| {
                                smol::Timer::after(Duration::from_millis(600)).await;
                                let _ = owner.update(cx, |this, cx| {
                                    this.request(Tab::Debug, Ok(json!({"action":"poll"})), cx)
                                });
                            }));
                        } else if jump
                            && this.tab == Tab::Debug
                            && let Some(frame) = this.debug.frames.iter().find(|f| {
                                Some(f.id) == this.debug.selected && !f.at.file.is_empty()
                            })
                        {
                            this.navigate(frame.at.clone(), cx);
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    fn end_session(&mut self) {
        self.next_poll = None;
        self.debug = DebugState {
            breakpoints: std::mem::take(&mut self.debug.breakpoints),
            ..Default::default()
        };
    }

    fn navigate(&mut self, mut at: Location, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else {
            return;
        };
        at.line = at.line.max(1);
        at.column = at.column.max(1);
        let target = at.clone();
        let load = cx
            .background_executor()
            .spawn(async move { target.read(&root) });
        let task = cx.spawn(async move |owner, cx| {
            let lines = load.await;
            let _ = owner.update(cx, |this, cx| {
                if let Some(source) = &mut this.source {
                    source.lines = Some(lines);
                    cx.notify();
                }
            });
        });
        self.source = Some(Source {
            at,
            lines: None,
            _task: task,
        });
    }
}
