mod checkpoint;
mod files;
mod hunks;
mod journal;

pub(crate) use journal::TravelFiles;

use crate::{AppState, ChatMessage, ChatRole, MONO_FONT, ThemeTokens, ToolState};
use anyhow::{Context as _, Result, ensure};
use checkpoint::Checkpoint;
use files::Change;
use gpui::{
    AnyView, App, AppContext as _, Context, Div, IntoElement, Render, SharedString, WeakEntity,
    Window, div, prelude::*, px,
};
use gpui_component::{
    Disableable as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
};
use hunks::{Hunk, Pick};
use std::{collections::HashSet, path::PathBuf, sync::Arc};

const PAGE: usize = 20;
const MAX_EDITS: usize = 1024;
const MAX_MESSAGES: usize = 8192;

pub(crate) fn panel(
    owner: WeakEntity<AppState>,
    pane_id: usize,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    cx.new(|cx| {
        cx.defer_in(window, |this: &mut History, _, cx| this.refresh(cx));
        History {
            owner,
            pane_id,
            scope: None,
            edits: Vec::new(),
            checkpoints: Vec::new(),
            showing_saved: false,
            page: 0,
            busy: false,
            note: None,
            warning: None,
            review: None,
            deleting: None,
        }
    })
    .into()
}

#[derive(Clone, PartialEq)]
struct Scope {
    cwd: PathBuf,
    uid: String,
    key: String,
    session: Option<String>,
}

impl Scope {
    fn read(app: &AppState, pane_id: usize) -> Result<(Self, &crate::PaneChat)> {
        let pane = app.pane_ref(pane_id).context("This pane has closed")?;
        ensure!(!app.clear_data_running, "History is being cleared");
        let chat = &pane.chat;
        let cwd = app.agent_working_directory(pane);
        ensure!(cwd.is_absolute(), "No project folder is available");
        Ok((
            Self {
                cwd,
                uid: pane.uid.clone(),
                key: chat.conversation_key.clone(),
                session: chat.shob_session_id.clone(),
            },
            chat,
        ))
    }
}

struct Edit {
    turn: usize,
    title: SharedString,
    path: PathBuf,
    label: SharedString,
    write: Option<journal::Write>,
    patch: Option<SharedString>,
}

struct Transcript {
    turns: Vec<(u64, SharedString)>,
    edits: Vec<Edit>,
    clipped: bool,
}

impl Transcript {
    fn capture(messages: &[Arc<ChatMessage>]) -> Self {
        let start = messages.len().saturating_sub(MAX_MESSAGES);
        let messages = &messages[start..];
        let mut turns = vec![(0, SharedString::from("Earlier changes"))];
        for m in messages.iter().filter(|m| m.role == ChatRole::User) {
            let title = m.text[..m.text.floor_char_boundary(160)]
                .lines()
                .next()
                .unwrap_or("");
            let number = turns.len();
            turns.push((
                m.source_timestamp.unwrap_or(0),
                format!("Turn {number}  ·  {title}").into(),
            ));
        }
        let mut edits = Vec::new();
        let mut turn = turns.len() - 1;
        let mut clipped = start > 0;
        for m in messages.iter().rev() {
            if m.role == ChatRole::User {
                turn -= 1;
                continue;
            }
            let Some(tool) = &m.tool else { continue };
            if tool.state != ToolState::Completed {
                continue;
            }
            let Some(diff) = &tool.display.diff else {
                continue;
            };
            for file in &diff.files {
                if edits.len() == MAX_EDITS {
                    clipped = true;
                    break;
                }
                let label = match file.counts {
                    Some((a, d)) => format!("{}  +{a} −{d}", tool.name),
                    None => tool.name.clone(),
                };
                edits.push(Edit {
                    turn,
                    title: turns[turn].1.clone(),
                    path: PathBuf::from(&file.path),
                    label: label.into(),
                    write: None,
                    patch: Some(file.patch.clone()),
                });
            }
        }
        Self {
            turns,
            edits,
            clipped,
        }
    }

    fn merge(mut self, scope: &Scope) -> (Vec<Edit>, Option<SharedString>) {
        let mut edits = Vec::new();
        let mut warning = None;
        for edit in &mut self.edits {
            if let Ok(path) = edit.path.strip_prefix(&scope.cwd) {
                edit.path = path.to_owned();
            }
        }
        match journal::Journal::open(&scope.cwd, scope.session.as_deref()) {
            Ok(Some(journal)) => {
                let mut recorded = HashSet::new();
                let mut times: Vec<_> = self
                    .turns
                    .iter()
                    .enumerate()
                    .filter(|(_, (at, _))| *at > 0)
                    .map(|(i, (at, _))| (*at, i))
                    .collect();
                times.sort_unstable();
                for (record, write) in journal.writes() {
                    if edits.len() == MAX_EDITS {
                        self.clipped = true;
                        break;
                    }
                    let turn = times
                        .partition_point(|&(at, _)| at <= record.at)
                        .checked_sub(1)
                        .map_or(0, |i| times[i].1);
                    let path = record
                        .path
                        .strip_prefix(&scope.cwd)
                        .unwrap_or(&record.path)
                        .to_owned();
                    let time = chrono::DateTime::from_timestamp_millis(record.at as i64)
                        .map(|at| {
                            at.with_timezone(&chrono::Local)
                                .format("%H:%M:%S")
                                .to_string()
                        })
                        .unwrap_or_default();
                    let label = format!("{}  ·  {}  ·  {time}", record.tool, record.agent).into();
                    let patch = self
                        .edits
                        .iter_mut()
                        .find(|edit| edit.turn == turn && edit.path == path && edit.patch.is_some())
                        .and_then(|edit| edit.patch.take());
                    recorded.insert((turn, path.clone()));
                    edits.push(Edit {
                        turn,
                        title: self.turns[turn].1.clone(),
                        path,
                        label,
                        write: record.sum.map(|_| write),
                        patch,
                    });
                }
                self.edits
                    .retain(|edit| !recorded.contains(&(edit.turn, edit.path.clone())));
            }
            Ok(None) => (),
            Err(error) => warning = Some(format!("Native undo unavailable: {error}").into()),
        }
        edits.extend(self.edits);
        edits.sort_by(|a, b| b.turn.cmp(&a.turn).then(a.path.cmp(&b.path)));
        if self.clipped {
            warning = Some("Showing recent changes only".into());
        }
        (edits, warning)
    }
}

struct Review {
    title: String,
    root: PathBuf,
    changes: Arc<Vec<Change>>,
    undo: bool,
    conflict: bool,
    picks: Vec<Pick>,
    detail: Option<(usize, Preview)>,
}

impl Review {
    fn new(title: String, root: PathBuf, changes: Vec<Change>, undo: bool, conflict: bool) -> Self {
        let picks = changes
            .iter()
            .map(|c| {
                if undo || c.to.is_some() {
                    Pick::Whole
                } else {
                    Pick::Keep
                }
            })
            .collect();
        let detail = (changes.len() == 1).then(|| (0, Preview::new(&changes[0])));
        Self {
            title,
            root,
            changes: Arc::new(changes),
            undo,
            conflict,
            picks,
            detail,
        }
    }
}

struct Preview {
    summary: SharedString,
    before: SharedString,
    after: SharedString,
    hunks: Arc<[Hunk]>,
    index: usize,
}

impl Preview {
    fn show(&mut self, change: &Change, index: usize) {
        let h = &self.hunks[index];
        self.index = index;
        self.before = excerpt(
            &change.from.as_ref().unwrap().bytes[h.old.clone()],
            '-',
            h.old_line,
        );
        self.after = excerpt(
            &change.to.as_ref().unwrap().bytes[h.new.clone()],
            '+',
            h.new_line,
        );
    }
    fn new(change: &Change) -> Self {
        let describe = |image: &Option<files::Image>| {
            image.as_ref().map_or_else(
                || "Absent".into(),
                |f| format!("{} bytes · {:03o}", f.bytes.len(), f.mode),
            )
        };
        let mut summary = format!("{}  →  {}", describe(&change.from), describe(&change.to));
        let old = change.from.as_ref().map_or(&[][..], |f| &f.bytes);
        let new = change.to.as_ref().map_or(&[][..], |f| &f.bytes);
        if let (Ok(a), Ok(b)) = (std::str::from_utf8(old), std::str::from_utf8(new))
            && !a.contains('\0')
            && !b.contains('\0')
        {
            if change.from.is_some() && change.to.is_some() && a != b {
                if let Some(hunks) = hunks::diff(a, b) {
                    let mut detail = Self {
                        summary: summary.into(),
                        before: SharedString::default(),
                        after: SharedString::default(),
                        hunks: hunks.into(),
                        index: 0,
                    };
                    detail.show(change, 0);
                    return detail;
                }
                summary.push_str("  ·  Large rewrite · whole file only");
            }
            let mut first = 1;
            let head: usize = a
                .split_inclusive('\n')
                .zip(b.split_inclusive('\n'))
                .take_while(|(x, y)| x == y)
                .map(|(x, _)| {
                    first += 1;
                    x.len()
                })
                .sum();
            let tail: usize = a[head..]
                .split_inclusive('\n')
                .rev()
                .zip(b[head..].split_inclusive('\n').rev())
                .take_while(|(x, y)| x == y)
                .map(|(x, _)| x.len())
                .sum();
            return Self {
                summary: summary.into(),
                before: excerpt(&old[head..old.len() - tail], '-', first),
                after: excerpt(&new[head..new.len() - tail], '+', first),
                hunks: Arc::default(),
                index: 0,
            };
        }
        summary.push_str("  ·  Binary file · whole file only");
        Self {
            summary: summary.into(),
            before: SharedString::default(),
            after: SharedString::default(),
            hunks: Arc::default(),
            index: 0,
        }
    }
}

fn excerpt(bytes: &[u8], sign: char, first: usize) -> SharedString {
    use std::fmt::Write as _;
    let changed = std::str::from_utf8(bytes).unwrap();
    let mut result = String::new();
    let mut shown = 0;
    for (i, line) in changed.split_inclusive('\n').take(80).enumerate() {
        let limit =
            line.floor_char_boundary(2048.min((16 * 1024usize).saturating_sub(result.len())));
        if limit == 0 {
            break;
        }
        let _ = writeln!(
            result,
            "{sign}{:>5}  {}",
            first + i,
            line[..limit].trim_end_matches('\n').replace('\r', "␍")
        );
        shown += limit;
        if limit < line.len() {
            break;
        }
    }
    if shown < changed.len() {
        result.push_str("… Preview clipped");
    } else if shown > 0 && !changed.ends_with('\n') {
        result.push_str("No final newline");
    }
    result.into()
}

struct History {
    owner: WeakEntity<AppState>,
    pane_id: usize,
    scope: Option<Scope>,
    edits: Vec<Edit>,
    checkpoints: Vec<Checkpoint>,
    showing_saved: bool,
    page: usize,
    busy: bool,
    note: Option<SharedString>,
    warning: Option<SharedString>,
    review: Option<Review>,
    deleting: Option<usize>,
}

impl History {
    fn run<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, T) + 'static,
    ) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.note = None;
        self.deleting = None;
        cx.notify();
        let task = cx.background_executor().spawn(async move { work() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(value) => done(this, value),
                    Err(error) => this.note = Some(format!("{error:#}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let input = self
            .owner
            .upgrade()
            .context("Closed workspace")
            .and_then(|owner| {
                let (scope, chat) = Scope::read(owner.read(cx), self.pane_id)?;
                Ok((scope, Transcript::capture(&chat.messages)))
            });
        self.review = None;
        self.page = 0;
        self.run(
            cx,
            move || {
                let (scope, transcript) = input?;
                let (edits, warning) = transcript.merge(&scope);
                let root = scope.cwd.canonicalize()?;
                let store = checkpoint::directory(&root, &scope.uid, &scope.key)?;
                Ok((scope, edits, warning, checkpoint::list(&store)?))
            },
            |this, (scope, edits, warning, points)| {
                this.scope = Some(scope);
                this.edits = edits;
                this.warning = warning;
                this.checkpoints = points;
            },
        );
    }

    fn project(&self, cx: &App, mutate: bool) -> Result<Scope> {
        let owner = self.owner.upgrade().context("Closed workspace")?;
        let (scope, chat) = Scope::read(owner.read(cx), self.pane_id)?;
        ensure!(
            self.scope.as_ref() == Some(&scope),
            "Session changed. Refresh history."
        );
        ensure!(
            !mutate || !chat.running,
            "Wait for the current agent turn to finish"
        );
        Ok(scope)
    }

    fn checkpoint(&mut self, delete: Option<Checkpoint>, cx: &mut Context<Self>) {
        let scope = self.project(cx, true);
        self.run(
            cx,
            move || {
                let scope = scope?;
                let root = scope.cwd.canonicalize()?;
                let store = checkpoint::directory(&root, &scope.uid, &scope.key)?;
                let note = if let Some(point) = delete {
                    point.delete(&store)?;
                    "Checkpoint deleted".to_owned()
                } else {
                    let point = checkpoint::save(&root, &store)?;
                    format!("Saved {} files · {} skipped", point.files, point.skipped)
                };
                Ok((checkpoint::list(&store)?, note))
            },
            |this, (points, note)| {
                this.checkpoints = points;
                this.note = Some(note.into());
            },
        );
    }

    fn open(&mut self, i: usize, cx: &mut Context<Self>) {
        let scope = self.project(cx, false);
        let saved = self.showing_saved.then(|| self.checkpoints[i].clone());
        let edit = (!self.showing_saved).then(|| {
            let e = &self.edits[i];
            (e.write.clone(), e.path.clone(), e.patch.clone())
        });
        self.run(
            cx,
            move || {
                let scope = scope?;
                let root = scope.cwd.canonicalize()?;
                if let Some(point) = saved {
                    let store = checkpoint::directory(&root, &scope.uid, &scope.key)?;
                    let changes = point.review(&root, &store)?;
                    return Ok(Review::new(
                        format!("Restore · {}", point.date),
                        root,
                        changes,
                        false,
                        false,
                    ));
                }
                let (write, path, patch) = edit.unwrap();
                let result = write
                    .context("No lossless journal entry")
                    .and_then(|w| w.undo(&root, &scope.cwd));
                match result {
                    Ok((change, status)) => Ok(Review::new(
                        if matches!(status, journal::Undo::NonOverlapping) {
                            "Undo · only non-overlapping hunks · later edits kept".into()
                        } else {
                            "Undo · recorded result → original".into()
                        },
                        root,
                        vec![change],
                        true,
                        matches!(status, journal::Undo::Blocked),
                    )),
                    Err(error) => {
                        let Some(patch) = patch else {
                            return Err(error);
                        };
                        let mut review = Review::new(
                            format!("Recorded diff · {}", path.display()),
                            root,
                            Vec::new(),
                            true,
                            true,
                        );
                        review.detail = Some((
                            0,
                            Preview {
                                summary: format!("Read only · {error}").into(),
                                before: SharedString::default(),
                                after: patch,
                                hunks: Arc::default(),
                                index: 0,
                            },
                        ));
                        Ok(review)
                    }
                }
            },
            |this, review| {
                this.review = Some(review);
                this.page = 0;
            },
        );
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        let Some(review) = &self.review else { return };
        if review.conflict {
            return;
        }
        let scope = self.project(cx, true);
        let root = review.root.clone();
        let changes = review.changes.clone();
        let picks = review.picks.clone();
        self.run(
            cx,
            move || {
                ensure!(
                    scope?.cwd.canonicalize()? == root,
                    "The project folder changed"
                );
                files::apply(&root, &changes, Some(&picks))
            },
            |this, count| {
                this.review = None;
                this.page = 0;
                this.note = Some(format!("Restored {count} file(s)").into());
            },
        );
    }
}

fn line() -> Div {
    div()
        .h_flex()
        .w_full()
        .min_w_0()
        .flex_none()
        .gap(px(8.))
        .py(px(5.))
}

impl History {
    fn list(&self, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let mut body = div().v_flex().gap(px(4.)).w_full();
        if self.showing_saved {
            body = body.child(div().text_color(t.text_secondary).child(
                "Saves project files locally with this chat, not Git or chat state. Git projects include tracked and non-ignored files. Other folders exclude hidden directories, dependencies and build caches. Skips links, .env files and files over 4 MiB. Up to 8 checkpoints, 8,192 files and 64 MiB each."
            ));
            for (i, point) in self.checkpoints.iter().enumerate() {
                let confirming = self.deleting == Some(i);
                body = body.child(
                    line()
                        .border_b_1()
                        .border_color(t.border_subtle)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .v_flex()
                                .child(point.date.clone())
                                .child(div().text_color(t.text_muted).child(format!(
                                    "{} files · {} skipped",
                                    point.files, point.skipped
                                ))),
                        )
                        .child(
                            Button::new(("checkpoint-review", i))
                                .small()
                                .ghost()
                                .disabled(self.busy)
                                .label(if confirming { "Cancel" } else { "Review" })
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if confirming {
                                        view.deleting = None;
                                        cx.notify();
                                    } else {
                                        view.open(i, cx);
                                    }
                                })),
                        )
                        .child(
                            Button::new(("checkpoint-remove", i))
                                .small()
                                .disabled(self.busy)
                                .when(confirming, |b| b.danger())
                                .when(!confirming, |b| b.ghost())
                                .label(if confirming {
                                    "Confirm delete"
                                } else {
                                    "Delete"
                                })
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    if confirming && view.deleting == Some(i) {
                                        view.checkpoint(Some(view.checkpoints[i].clone()), cx);
                                    } else {
                                        view.deleting = Some(i);
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            }
            if !self.busy && self.checkpoints.is_empty() {
                body = body.child(
                    div()
                        .py(px(14.))
                        .text_color(t.text_muted)
                        .child("No saved checkpoints in this chat and folder."),
                );
            }
        } else {
            if let Some(warning) = &self.warning {
                body = body.child(div().text_color(t.block_warning).child(warning.clone()));
            }
            if !self.busy && self.edits.is_empty() {
                body = body.child(
                    div()
                        .text_color(t.text_muted)
                        .child("No recorded file changes in this conversation."),
                );
            }
            let start = self.page * PAGE;
            for (i, edit) in self.edits.iter().enumerate().skip(start).take(PAGE) {
                if i == start || self.edits[i - 1].turn != edit.turn {
                    body = body.child(
                        div()
                            .mt(px(7.))
                            .flex_none()
                            .truncate()
                            .text_color(t.link)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(edit.title.clone()),
                    );
                }
                let file = if edit.path.as_os_str().is_empty() {
                    "Unnamed file".to_owned()
                } else {
                    edit.path.display().to_string()
                };
                body = body.child(
                    line()
                        .border_b_1()
                        .border_color(t.border_subtle)
                        .child(
                            gpui::svg()
                                .path(crate::file_icons::icon_for_path(&file))
                                .size(px(16.))
                                .flex_none()
                                .text_color(t.text_secondary),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .v_flex()
                                .child(div().truncate().child(file))
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(t.text_muted)
                                        .child(edit.label.clone()),
                                ),
                        )
                        .child(
                            Button::new(("history-open", i))
                                .small()
                                .ghost()
                                .label(if edit.write.is_some() {
                                    "Review undo"
                                } else if edit.patch.is_some() {
                                    "View diff"
                                } else {
                                    "No snapshot"
                                })
                                .disabled(
                                    self.busy || (edit.write.is_none() && edit.patch.is_none()),
                                )
                                .on_click(cx.listener(move |view, _, _, cx| view.open(i, cx))),
                        ),
                );
            }
        }
        body
    }

    fn review_body(&self, review: &Review, t: ThemeTokens, cx: &Context<Self>) -> Div {
        let mut body = div().v_flex().gap(px(5.)).w_full().child(
            div()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(review.title.clone()),
        );
        if review.conflict && !review.changes.is_empty() {
            body = body.child(div().text_color(t.block_warning).child("This file no longer matches the recorded result. Undo is blocked to preserve later edits."));
        } else if !review.undo {
            if review.changes.is_empty() {
                return body.child("All captured files match the checkpoint.");
            }
            body = body.child(div().text_color(t.text_secondary).child(
                "Restoring overwrites selected changes, including uncommitted work. Extra files are kept unless selected for removal. Compare a file to choose individual hunks."
            ));
            if review.changes.len() > 1 {
                let mut controls = line().flex_wrap();
                for (include, label) in [(false, "Clear selection"), (true, "Select saved files")] {
                    controls = controls.child(
                        Button::new(label)
                            .small()
                            .ghost()
                            .disabled(self.busy)
                            .label(label)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                let Some(r) = &mut view.review else { return };
                                for (pick, change) in r.picks.iter_mut().zip(r.changes.iter()) {
                                    *pick = if include && change.to.is_some() {
                                        Pick::Whole
                                    } else {
                                        Pick::Keep
                                    };
                                }
                                cx.notify();
                            })),
                    );
                }
                let extras = review
                    .changes
                    .iter()
                    .zip(&review.picks)
                    .filter(|(c, _)| c.to.is_none());
                let total = extras.clone().count();
                if total > 0 {
                    let selected = extras
                        .filter(|(_, pick)| !matches!(pick, Pick::Keep))
                        .count();
                    controls = controls.child(
                        Button::new("history-extras")
                            .small()
                            .ghost()
                            .disabled(self.busy)
                            .label(if selected > 0 {
                                format!("Keep extras · {selected} marked for removal")
                            } else {
                                format!("Remove all {total} extra files")
                            })
                            .on_click(cx.listener(move |view, _, _, cx| {
                                let Some(r) = &mut view.review else { return };
                                for (pick, change) in r.picks.iter_mut().zip(r.changes.iter()) {
                                    if change.to.is_none() {
                                        *pick = if selected > 0 {
                                            Pick::Keep
                                        } else {
                                            Pick::Whole
                                        };
                                    }
                                }
                                cx.notify();
                            })),
                    );
                }
                body = body.child(controls);
            }
        }
        for (i, change) in review
            .changes
            .iter()
            .enumerate()
            .skip(self.page * PAGE)
            .take(PAGE)
        {
            let pick = &review.picks[i];
            let keep = matches!(pick, Pick::Keep);
            let open = review.detail.as_ref().is_some_and(|(n, _)| *n == i);
            body = body.child(
                line()
                    .bg(t.pane_header_bg)
                    .px(px(8.))
                    .rounded(px(5.))
                    .child(
                        div()
                            .text_color(if keep {
                                t.text_muted
                            } else if change.to.is_none() {
                                t.block_failure
                            } else {
                                t.link
                            })
                            .child(match pick {
                                Pick::Keep => "Keep",
                                Pick::Whole => change.action(),
                                Pick::Partial(..) => "Partial",
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(change.path.display().to_string()),
                    )
                    .when(!review.conflict, |row| {
                        row.child(
                            Button::new(("history-select", i))
                                .small()
                                .ghost()
                                .disabled(self.busy)
                                .label(if !keep {
                                    "Exclude file"
                                } else if change.to.is_none() {
                                    "Remove file"
                                } else {
                                    "Include file"
                                })
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    let Some(r) = &mut view.review else { return };
                                    r.picks[i] = if keep { Pick::Whole } else { Pick::Keep };
                                    cx.notify();
                                })),
                        )
                    })
                    .when(review.changes.len() > 1, |row| {
                        row.child(
                            Button::new(("history-inspect", i))
                                .small()
                                .ghost()
                                .disabled(self.busy)
                                .label(if open { "Hide" } else { "Compare" })
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    let Some(r) = &mut view.review else { return };
                                    if open {
                                        r.detail = None;
                                        cx.notify();
                                        return;
                                    }
                                    let changes = r.changes.clone();
                                    view.run(
                                        cx,
                                        move || Ok(Preview::new(&changes[i])),
                                        move |view, preview| {
                                            if let Some(r) = &mut view.review {
                                                r.detail = Some((i, preview));
                                            }
                                        },
                                    );
                                })),
                        )
                    }),
            );
            if open {
                let detail = &review.detail.as_ref().unwrap().1;
                let n = detail.hunks.len();
                if n > 1 {
                    let at = detail.index;
                    let mut controls = line().flex_wrap();
                    for (label, index) in [
                        ("Previous hunk", at.checked_sub(1)),
                        ("Next hunk", (at + 1 < n).then_some(at + 1)),
                    ] {
                        controls = controls.child(
                            Button::new(label)
                                .small()
                                .ghost()
                                .disabled(self.busy || index.is_none())
                                .label(label)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    let Some(r) = &mut view.review else { return };
                                    if let Some((file, detail)) = &mut r.detail
                                        && *file == i
                                        && let Some(index) = index
                                    {
                                        detail.show(&r.changes[i], index);
                                        cx.notify();
                                    }
                                })),
                        );
                    }
                    controls = controls.child(format!("{} / {n}", at + 1));
                    if !review.conflict {
                        let included = pick.includes(at);
                        let count = match pick {
                            Pick::Keep => 0,
                            Pick::Whole => n,
                            Pick::Partial(_, flags) => flags.iter().filter(|&&v| v).count(),
                        };
                        controls = controls.child(format!("· {count} selected")).child(
                            Button::new("history-hunk-toggle")
                                .small()
                                .disabled(self.busy)
                                .label(if included {
                                    "Exclude hunk"
                                } else {
                                    "Include hunk"
                                })
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    let Some(r) = &mut view.review else { return };
                                    if let Some((file, detail)) = &r.detail
                                        && *file == i
                                    {
                                        r.picks[i].toggle(&detail.hunks, at);
                                        cx.notify();
                                    }
                                })),
                        );
                    }
                    body = body.child(controls);
                }
                body = body.child(preview(detail, t, false));
            }
        }
        if review.changes.is_empty()
            && let Some((_, detail)) = &review.detail
        {
            body = body.child(preview(detail, t, true));
        }
        body
    }
}

fn preview(detail: &Preview, t: ThemeTokens, patch: bool) -> Div {
    let mut output = div()
        .v_flex()
        .flex_none()
        .gap(px(4.))
        .text_color(t.text_secondary)
        .child(detail.summary.clone());
    for (text, color) in [
        (&detail.before, t.block_failure),
        (
            &detail.after,
            if patch {
                t.text_primary
            } else {
                t.block_success
            },
        ),
    ] {
        if !text.is_empty() {
            let end = text.floor_char_boundary(18 * 1024);
            let lines = text[..end]
                .split_inclusive('\n')
                .take(180)
                .map(str::len)
                .sum::<usize>();
            let part = if lines == text.len() {
                text.clone()
            } else {
                format!("{}\n… Preview clipped", &text[..lines]).into()
            };
            output = output.child(
                div()
                    .flex_none()
                    .bg(color.opacity(0.07))
                    .text_color(color)
                    .p(px(6.))
                    .font_family(MONO_FONT)
                    .line_height(px(18.))
                    .child(part),
            );
        }
    }
    output
}

impl Render for History {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = *crate::theme::active_tokens(cx);
        let mut header = line().flex_wrap();
        let (body, len) = if let Some(review) = &self.review {
            let count = review
                .picks
                .iter()
                .filter(|p| !matches!(p, Pick::Keep))
                .count();
            header = header
                .child(
                    Button::new("history-back")
                        .small()
                        .ghost()
                        .label("Back")
                        .disabled(self.busy)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.review = None;
                            view.page = 0;
                            view.note = None;
                            cx.notify();
                        })),
                )
                .child(div().flex_1());
            if !review.conflict && count > 0 {
                let action = if review.undo {
                    "Confirm undo".to_owned()
                } else {
                    format!("Confirm restore · {count} files")
                };
                header = header.child(
                    Button::new("history-confirm")
                        .small()
                        .danger()
                        .label(action)
                        .disabled(self.busy)
                        .on_click(cx.listener(|view, _, _, cx| view.confirm(cx))),
                );
            }
            (self.review_body(review, t, cx), review.changes.len())
        } else {
            for (saved, label) in [(false, "Edits"), (true, "Checkpoints")] {
                header = header.child(
                    Button::new(("history-tab", usize::from(saved)))
                        .small()
                        .disabled(self.busy)
                        .when(saved != self.showing_saved, |b| b.ghost())
                        .label(label)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.showing_saved = saved;
                            view.page = 0;
                            view.deleting = None;
                            view.note = None;
                            cx.notify();
                        })),
                );
            }
            header = header
                .child(div().flex_1())
                .child(
                    Button::new("history-refresh")
                        .small()
                        .ghost()
                        .disabled(self.busy)
                        .label("Refresh")
                        .on_click(cx.listener(|view, _, _, cx| view.refresh(cx))),
                )
                .when(self.showing_saved, |h| {
                    h.child(
                        Button::new("history-save")
                            .small()
                            .primary()
                            .label("Save checkpoint")
                            .disabled(self.busy || self.scope.is_none())
                            .on_click(cx.listener(|view, _, _, cx| view.checkpoint(None, cx))),
                    )
                });
            (
                self.list(t, cx),
                if self.showing_saved {
                    self.checkpoints.len()
                } else {
                    self.edits.len()
                },
            )
        };
        let mut root = div()
            .size_full()
            .v_flex()
            .gap(px(6.))
            .text_size(px(13.))
            .text_color(t.text_primary)
            .child(header);
        if let Some(scope) = &self.scope {
            root = root.child(
                div()
                    .flex_none()
                    .truncate()
                    .text_color(t.text_muted)
                    .child(scope.cwd.display().to_string()),
            );
        }
        if self.busy {
            root = root.child(div().text_color(t.text_muted).child("Working…"));
        } else if let Some(note) = &self.note {
            root = root.child(
                div()
                    .id("history-message")
                    .flex_none()
                    .max_h(px(74.))
                    .overflow_y_scroll()
                    .text_color(t.block_warning)
                    .child(note.clone()),
            );
        }
        let key = 4 * self.page
            + 2 * usize::from(self.showing_saved)
            + usize::from(self.review.is_some());
        root = root.child(
            div()
                .id(("history-content", key))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(body),
        );
        if len > PAGE {
            let last = (len - 1) / PAGE;
            let mut nav = line().justify_center();
            for (label, target) in [
                ("Previous", self.page.saturating_sub(1)),
                ("Next", (self.page + 1).min(last)),
            ] {
                nav = nav.child(
                    Button::new(label)
                        .small()
                        .ghost()
                        .label(label)
                        .disabled(self.busy || target == self.page)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.page = target;
                            cx.notify();
                        })),
                );
            }
            root = root.child(nav.child(format!("{} / {}", self.page + 1, last + 1)));
        }
        root
    }
}
