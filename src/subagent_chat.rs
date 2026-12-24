use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ChatMessage, ChatRole, is_agent_tool};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worker {
    pub id: String,
    pub title: String,
    pub status: String,
    #[serde(skip)]
    pub detached: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity: Option<String>,
    pub transcript: Option<PathBuf>,
    pub result: Option<String>,
}

impl Worker {
    pub fn display_title(&self) -> String {
        let mut title = String::new();
        let mut chars = self.title.chars().peekable();
        let mut previous: Option<char> = None;
        while let Some(character) = chars.next() {
            if matches!(character, '_' | '-') {
                if !title.ends_with(' ') {
                    title.push(' ');
                }
            } else {
                if character.is_uppercase()
                    && previous.is_some_and(|prev| {
                        prev.is_lowercase()
                            || (prev.is_uppercase()
                                && chars.peek().is_some_and(|next| next.is_lowercase()))
                    })
                {
                    title.push(' ');
                }
                title.push(character);
            }
            previous = Some(character);
        }
        crate::title_case(title.trim())
    }

    pub fn status_label(&self) -> &'static str {
        match self.status.as_str() {
            "pending" | "queued" => "Starting",
            "running" => "Running",
            "completed" | "success" | "succeeded" | "done" => "Completed",
            "failed" | "error" => "Failed",
            "cancelled" | "canceled" | "aborted" => "Cancelled",
            "interrupted" => "Interrupted",
            "idle" => "Idle",
            "parked" => "Parked",
            _ => "Reported",
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        matches!(self.status.as_str(), "pending" | "queued" | "running")
    }

    fn finished(&self) -> bool {
        matches!(
            self.status_label(),
            "Completed" | "Failed" | "Cancelled" | "Interrupted"
        )
    }

    pub fn mark_interrupted(&mut self) {
        if self.is_active() {
            self.status = "interrupted".to_owned();
            self.activity = None;
        }
    }

    // Live activity is disposable; terminal activity holds the final tool count and duration.
    pub(crate) fn needs_history_update(&self, next: &Self) -> bool {
        (next.transcript.is_some() && self.transcript != next.transcript)
            || (next.title != next.id && self.title != next.title)
            || (next.result.is_some() && self.result != next.result)
            || (!self.finished() && self.status != next.status)
            || (next.finished()
                && (self.status != next.status
                    || (next.activity.is_some() && self.activity != next.activity)))
    }

    fn update(&mut self, next: &Self) {
        if next.title != next.id || self.title.is_empty() {
            self.title.clone_from(&next.title);
        }
        let new_transcript = self
            .transcript
            .as_ref()
            .zip(next.transcript.as_ref())
            .is_some_and(|(previous, next)| previous != next);
        if new_transcript || !self.finished() || next.finished() {
            self.detached |= next.detached;
            if new_transcript || next.activity.is_some() || self.finished() != next.finished() {
                self.activity.clone_from(&next.activity);
            }
            self.status.clone_from(&next.status);
        }
        if next.transcript.is_some() {
            self.transcript.clone_from(&next.transcript);
        }
        if next.result.is_some() {
            self.result.clone_from(&next.result);
        }
    }
}

pub fn update_workers(current: &mut Vec<Worker>, updates: Vec<Worker>) {
    for worker in updates {
        if let Some(previous) = current.iter_mut().find(|previous| previous.id == worker.id) {
            previous.update(&worker);
        } else {
            current.push(worker);
        }
    }
}

fn transcript_path(session: &Path, id: &str) -> Option<PathBuf> {
    if id.is_empty() || id == "." || id == ".." || id.contains(['/', '\\', ':', '\0']) {
        return None;
    }
    Some(session.with_extension("").join(format!("{id}.jsonl")))
}

fn result_body(text: &str) -> &str {
    if text.starts_with("<task-result ") {
        let result = text
            .split_once("</task-result>")
            .map_or(text, |(body, _)| body);
        if let Some((_, output)) = result.split_once("<output>") {
            return output.strip_suffix("</output>\n").unwrap_or(output).trim();
        }
        return result
            .split_once('>')
            .map_or(result, |(_, body)| body)
            .trim();
    }
    text.trim()
}

fn task_entries(details: &Value) -> &[Value] {
    details["progress"]
        .as_array()
        .filter(|progress| !progress.is_empty())
        .or_else(|| details["results"].as_array())
        .map_or(&[], Vec::as_slice)
}

fn activity(entry: &Value) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(percent) = entry["completionPercent"].as_u64().filter(|n| *n <= 100) {
        parts.push(format!("~{percent}%"));
    }
    if let Some(tools) = tool_count(entry) {
        parts.push(tools);
    }
    append_usage(entry, &mut parts);
    let streaming = &entry["streaming"];
    let field = |key: &str| entry[key].as_str().filter(|text| !text.is_empty());
    let retry = entry["retryState"]["attempt"]
        .as_u64()
        .map(|attempt| format!("Retrying (attempt {attempt})"));
    let step = retry
        .as_deref()
        .or_else(|| {
            ["stage", "currentToolIntent", "currentTool"]
                .into_iter()
                .find_map(field)
        })
        .or_else(|| match streaming["kind"].as_str() {
            Some("thinking") => Some("Thinking"),
            Some("text") => Some("Writing a response"),
            Some("call") => streaming["intent"].as_str(),
            _ => None,
        });
    let preparing = (step.is_none() && streaming["kind"] == "call")
        .then(|| streaming["tool"].as_str())
        .flatten()
        .map(|tool| format!("Preparing {}", &tool[..tool.floor_char_boundary(128)]));
    if let Some(step) = step.or(preparing.as_deref()).or_else(|| {
        ["lastIntent", "description", "task"]
            .into_iter()
            .find_map(field)
    }) {
        let step = crate::first_line(&step[..step.floor_char_boundary(512)]);
        parts.push(crate::clip_tool_text(step, 128).0.to_string());
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn tool_count(entry: &Value) -> Option<String> {
    let n = entry["toolCount"].as_u64().filter(|n| *n > 0)?;
    Some(format!("{n} {}", if n == 1 { "tool" } else { "tools" }))
}

fn append_usage(entry: &Value, parts: &mut Vec<String>) {
    if let Some(count) = entry["unread"].as_u64().filter(|n| *n > 0) {
        parts.push(format!("{count} unread"));
    }
    if let Some(tokens) = entry["tokens"].as_u64().filter(|n| *n > 0) {
        parts.push(format!("{tokens} tokens"));
    }
    if let Some(requests) = entry["requests"].as_u64().filter(|n| *n > 0) {
        parts.push(format!(
            "{requests} {}",
            if requests == 1 { "request" } else { "requests" }
        ));
    }
    if let Some(cost) = entry["usage"]["cost"]["total"]
        .as_f64()
        .or_else(|| entry["cost"].as_f64())
        .filter(|n| *n > 0.0)
    {
        parts.push(if cost < 0.001 {
            "<$0.001".into()
        } else {
            format!("${cost:.3}")
        });
    }
    if entry["advisor"] == true {
        parts.push("Advisor enabled".into());
    }
}

fn outcome_stats(entry: &Value) -> Option<String> {
    let mut parts = Vec::new();
    parts.extend(tool_count(entry));
    parts.extend(
        entry["durationMs"]
            .as_u64()
            .filter(|n| *n > 0)
            .map(crate::agent_appearance::work_duration),
    );
    append_usage(entry, &mut parts);
    (!parts.is_empty()).then(|| parts.join(" · "))
}

#[derive(PartialEq, Eq)]
pub(crate) struct HubWorker {
    pub worker: Worker,
    pub advisor: bool,
    pub can_message: bool,
    pub model: Option<String>,
    pub generation: u64,
}

#[derive(Default, PartialEq, Eq)]
pub(crate) struct Hub {
    pub session: String,
    pub agents: std::collections::BTreeMap<String, HubWorker>,
    pub advisors: Vec<String>,
    pub spend: Option<String>,
}

impl Hub {
    pub fn parse(payload: &Value, session: &str) -> Option<Self> {
        if payload["rootSessionId"].as_str()? != session {
            return None;
        }
        let mut agents = std::collections::BTreeMap::new();
        let root = crate::paths::shob_sessions_dir();
        let mut spend = 0.0;
        for entry in payload["hub"].as_array()? {
            let Some(generation) = entry["generation"].as_u64() else {
                continue;
            };
            let Some(mut worker) = runtime_workers(entry, None).into_iter().next() else {
                continue;
            };
            let Some(file) = worker.transcript.as_ref() else {
                continue;
            };
            if !file.starts_with(&root)
                || file
                    .components()
                    .any(|p| p == std::path::Component::ParentDir)
            {
                continue;
            }
            spend += entry["cost"].as_f64().unwrap_or_default();
            let advisor = entry["kind"] == "advisor";
            if advisor {
                worker.title.insert_str(0, "Advisor: ");
            }
            agents.insert(
                worker.id.clone(),
                HubWorker {
                    worker,
                    advisor,
                    can_message: entry["kind"] == "sub" && entry["canMessage"] == true,
                    model: entry["model"].as_str().map(str::to_owned),
                    generation,
                },
            );
        }
        let advisors = payload["advisors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|advisor| {
                let name = advisor["name"].as_str()?;
                let status = advisor["status"].as_str()?.replace('_', " ");
                let mut detail = format!("Advisor · {name} · {status}");
                if let Some(model) = advisor["model"]["id"].as_str() {
                    detail.push_str(" · ");
                    detail.push_str(model);
                }
                if let Some(n) = advisor["backlog"].as_u64().filter(|n| *n > 0) {
                    detail.push_str(&format!(" · {n} pending"));
                }
                Some(detail)
            })
            .collect();
        Some(Self {
            session: session.to_owned(),
            agents,
            advisors,
            spend: (spend > 0.0).then(|| format!(" · Workers ${spend:.3}")),
        })
    }

    pub fn lookup(&self, worker: &Worker) -> Option<&HubWorker> {
        self.agents
            .get(&worker.id)
            .filter(|agent| agent.worker.transcript == worker.transcript)
    }

    // Restored agents and passive advisors need not have a visible parent tool call.
    pub fn supplement<'a>(&'a self, rows: &mut Vec<Row<'a>>) {
        if self.agents.is_empty() {
            return;
        }
        let present: std::collections::HashSet<_> = rows
            .iter()
            .filter_map(|row| {
                self.lookup(row.worker)
                    .map(|agent| agent.worker.id.as_str())
            })
            .collect();
        for agent in self.agents.values() {
            if !present.contains(agent.worker.id.as_str()) {
                rows.push(Row {
                    index: usize::MAX,
                    avatar: rows.len() % AVATARS.len(),
                    worker: &agent.worker,
                    result: None,
                });
            }
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum HubFilter {
    #[default]
    All,
    Running,
    Parked,
    Advisors,
    Failed,
}

impl HubFilter {
    pub fn includes(self, worker: &Worker, agent: Option<&HubWorker>) -> bool {
        let current = agent.map_or(worker, |a| &a.worker);
        match self {
            Self::All => true,
            Self::Running => current.is_active(),
            Self::Parked => current.status == "parked",
            Self::Advisors => agent.is_some_and(|a| a.advisor),
            Self::Failed => {
                matches!(
                    worker.status_label(),
                    "Failed" | "Cancelled" | "Interrupted"
                ) || current.status == "aborted"
            }
        }
    }
}

fn collect_workers(
    entries: &[Value],
    session: Option<&Path>,
    parent: Option<&str>,
    detached: bool,
    nested_budget: &mut usize,
    workers: &mut Vec<Worker>,
) {
    for entry in entries {
        if parent.is_some() {
            if *nested_budget == 0 {
                break;
            }
            *nested_budget -= 1;
        }
        let Some(handle) = entry["agentUrlId"]
            .as_str()
            .or_else(|| entry["id"].as_str())
        else {
            continue;
        };
        let id = match parent {
            Some(parent) if !handle.contains('.') => format!("{parent}.{handle}"),
            _ => handle.to_owned(),
        };
        let status = entry["status"].as_str().unwrap_or_else(|| {
            if entry["aborted"] == true {
                "cancelled"
            } else if let Some(exit) = entry["exitCode"].as_i64() {
                if exit == 0 && entry["error"].is_null() {
                    "completed"
                } else {
                    "failed"
                }
            } else {
                "running"
            }
        });
        let status = if status == "started" {
            "running"
        } else {
            status
        };
        let worker = Worker {
            title: entry["label"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(&id)
                .to_owned(),
            status: status.to_owned(),
            detached,
            activity: if matches!(status, "running" | "pending" | "queued") {
                activity(entry)
            } else {
                outcome_stats(entry)
            },
            transcript: entry["transcript"]
                .as_str()
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
                .or_else(|| session.and_then(|path| transcript_path(path, &id))),
            result: crate::review::structured_result(entry).or_else(|| {
                entry["resultText"]
                    .as_str()
                    .or_else(|| entry["output"].as_str().filter(|text| !text.is_empty()))
                    .or_else(|| entry["error"].as_str())
                    .or_else(|| entry["abortReason"].as_str())
                    .or_else(|| entry["retryFailure"]["errorMessage"].as_str())
                    .map(result_body)
                    .filter(|body| !body.is_empty())
                    .map(str::to_owned)
            }),
            id,
        };
        let index = workers.len();
        workers.push(worker);
        // Shob publishes live descendants separately from finished child calls.
        let snapshots = entry["extractedToolData"]["task"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(entry.get("inflightTaskDetails"));
        for snapshot in snapshots {
            if *nested_budget == 0 || workers[index].id.len() > 256 {
                break;
            }
            *nested_budget -= 1;
            let parent = workers[index].id.clone();
            collect_workers(
                task_entries(snapshot),
                session,
                Some(&parent),
                detached || snapshot["async"]["state"] == "running",
                nested_budget,
                workers,
            );
        }
    }
}

pub(crate) fn runtime_workers(payload: &Value, session: Option<&Path>) -> Vec<Worker> {
    let entry = payload.get("progress").unwrap_or(payload);
    let mut workers = Vec::new();
    collect_workers(
        std::slice::from_ref(entry),
        session,
        None,
        payload["detached"] == true,
        &mut 128,
        &mut workers,
    );
    if let Some(root) = workers.first_mut()
        && let Some(path) = payload["sessionFile"]
            .as_str()
            .filter(|path| !path.is_empty())
    {
        root.transcript = Some(PathBuf::from(path));
    }
    workers
}

pub fn structured(name: &str, details: &Value, session: Option<&Path>) -> Vec<Worker> {
    let entries = if is_agent_tool(name) {
        task_entries(details)
    } else if name.eq_ignore_ascii_case("wait") {
        details["jobs"]
            .as_array()
            .filter(|jobs| jobs.iter().all(|job| job["type"] == "task"))
            .map_or(&[][..], Vec::as_slice)
    } else {
        return Vec::new();
    };
    let mut workers = Vec::new();
    let mut nested_budget = 128;
    collect_workers(
        entries,
        session,
        None,
        details["async"]["state"] == "running",
        &mut nested_budget,
        &mut workers,
    );
    // A mixed launch carries synchronous results alongside the background roster.
    if is_agent_tool(name)
        && details["progress"]
            .as_array()
            .is_some_and(|p| !p.is_empty())
        && let Some(results) = details["results"].as_array().filter(|r| !r.is_empty())
    {
        let mut finished = Vec::new();
        collect_workers(
            results,
            session,
            None,
            false,
            &mut nested_budget,
            &mut finished,
        );
        for result in finished {
            if let Some(worker) = workers.iter_mut().find(|w| w.id == result.id) {
                worker.update(&result);
            } else {
                workers.push(result);
            }
        }
    }
    workers
}

pub(crate) fn rpc_workers(tool_id: &str, details: &Value) -> Vec<Worker> {
    let workers = structured(crate::agent_protocol::subagent_tool::NAME, details, None);
    if !workers.is_empty() {
        return workers;
    }
    // Pi's example extension reports ordered results without IDs, including
    // pending slots. Two parallel calls can use the same agent name.
    details["results"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter_map(|(slot, entry)| {
            let title = entry["agent"].as_str()?;
            let status = entry["status"].as_str()?;
            let result = entry["messages"]
                .as_array()?
                .iter()
                .rev()
                .find(|message| message["role"] == "assistant")
                .map(|message| message_text(message, ChatRole::Assistant))
                .filter(|text| !text.is_empty())
                .or_else(|| entry["errorMessage"].as_str().map(str::to_owned));
            Some(Worker {
                id: format!("{tool_id}:{slot}"),
                title: title.to_owned(),
                status: status.to_owned(),
                detached: false,
                activity: None,
                transcript: None,
                result,
            })
        })
        .collect()
}

// Older Shob logs only stored the rendered Shob tool output.
pub fn legacy(name: &str, text: &str) -> Vec<Worker> {
    let spawn = is_agent_tool(name) && text.starts_with("Spawned ");
    let wait = name.eq_ignore_ascii_case("wait")
        && (text.starts_with("## Completed (") || text.starts_with("## Still Running ("));
    if !spawn && !wait {
        return Vec::new();
    }
    let mut workers = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let entry = if spawn {
            line.strip_prefix("- `")
                .and_then(|line| line.split_once("` (job `"))
                .or_else(|| {
                    line.strip_prefix("Spawned agent `")
                        .and_then(|line| line.split_once('`'))
                })
                .map(|(id, _)| (id, "running"))
        } else if let Some((id, status)) = line
            .strip_prefix("### ")
            .and_then(|line| line.split_once(" [task] — "))
        {
            Some((id, status))
        } else {
            line.strip_prefix("- `")
                .and_then(|line| line.split_once("` [task] — "))
                .map(|(id, _)| (id, "running"))
        };
        if let Some((id, status)) = entry {
            workers.push(Worker {
                id: id.to_owned(),
                title: id.to_owned(),
                status: status.to_owned(),
                detached: false,
                activity: None,
                transcript: None,
                result: None,
            });
        } else if wait && line.starts_with("<task-result ") {
            let mut body = String::from(line);
            for line in lines.by_ref() {
                body.push('\n');
                body.push_str(line);
                if line == "</task-result>" {
                    break;
                }
            }
            if let Some(worker) = workers.last_mut() {
                worker.result = Some(result_body(&body).to_owned());
            }
        } else if wait
            && (line.starts_with("### ") || (line.starts_with("- `") && line.contains("` [")))
        {
            // A wait can report shell jobs too. Keep mixed reports visible.
            return Vec::new();
        }
    }
    workers
}

/// Legacy logs lack the Shob session path. A matching parent tool-call ID
/// identifies the session even when several chats used the same worker name.
pub fn find_legacy_transcript(id: &str, tool_id: &str) -> Option<PathBuf> {
    let agent_dir = crate::paths::data_dir().join("provider/agent");
    for project in fs::read_dir(agent_dir.join("sessions")).ok()?.flatten() {
        let Ok(sessions) = fs::read_dir(project.path()) else {
            continue;
        };
        for session in sessions.flatten() {
            let path = session.path();
            if path.extension().is_some() || !path.is_dir() {
                continue;
            }
            let parent = path.with_extension("jsonl");
            let child = transcript_path(&parent, id)?;
            if child.is_file() && parent_has_call(&parent, tool_id) {
                return Some(child);
            }
        }
    }
    None
}

fn parent_has_call(path: &Path, tool_id: &str) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    let reader = BufReader::new(file.take(16 * 1024 * 1024));
    reader.lines().map_while(Result::ok).any(|line| {
        if !line.contains(tool_id) {
            return false;
        }
        let Ok(record) = serde_json::from_str::<Value>(&line) else {
            return false;
        };
        let message = &record["message"];
        message["toolCallId"].as_str() == Some(tool_id)
            || message["content"].as_array().is_some_and(|blocks| {
                blocks.iter().any(|block| {
                    block["type"] == "toolCall" && block["id"].as_str() == Some(tool_id)
                })
            })
    })
}

pub(crate) fn message_text(message: &Value, role: ChatRole) -> String {
    if role != ChatRole::Thinking
        && let Some(text) = message["content"].as_str()
    {
        return text.to_owned();
    }
    let block_type = if role == ChatRole::Thinking {
        "thinking"
    } else {
        "text"
    };
    message["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|block| block["type"] == block_type)
        .filter_map(|block| block[block_type].as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

// Pi sends the current turn, then a sliding 2 KiB UTF-8 tail prefixed with an ellipsis.
// Keep the explicit ellipsis if a skipped snapshot left a gap in the live text.
pub(crate) fn preview_delta<'a>(
    current: &str,
    snapshot: &'a str,
    previous: Option<(u32, usize)>,
    position: Option<(u32, usize)>,
) -> Option<&'a str> {
    let Some(((old_turn, old_end), (turn, end))) = previous.zip(position) else {
        return snapshot.strip_prefix(current);
    };
    if turn != old_turn {
        return None;
    }
    let added = end.saturating_sub(old_end);
    let start = snapshot.len().saturating_sub(added);
    Some(snapshot.get(start..).unwrap_or(snapshot))
}

#[derive(Default)]
pub struct TranscriptReader {
    offset: u64,
    messages: Vec<Arc<ChatMessage>>,
}

impl TranscriptReader {
    /// Child JSONL is append-only. Tool results can also amend a previously emitted row.
    pub(crate) fn report(transcript: &Path) -> Option<String> {
        const LIMIT: u64 = 128 * 1024;
        let report = transcript.with_extension("md").canonicalize().ok()?;
        if report.parent()? != transcript.parent()?.canonicalize().ok()? || !report.is_file() {
            return None;
        }
        let mut bytes = Vec::new();
        File::open(report)
            .ok()?
            .take(LIMIT + 4)
            .read_to_end(&mut bytes)
            .ok()?;
        let len = bytes.len();
        let mut text = String::from_utf8(bytes)
            .or_else(|err| {
                let utf8 = err.utf8_error();
                if len <= LIMIT as usize || utf8.error_len().is_some() {
                    return Err(err);
                }
                let mut bytes = err.into_bytes();
                bytes.truncate(utf8.valid_up_to());
                String::from_utf8(bytes)
            })
            .ok()?;
        if text.len() > LIMIT as usize {
            text.truncate(text.floor_char_boundary(LIMIT as usize));
            text.push_str("\n\n… Result truncated.");
        }
        (!text.trim().is_empty()).then_some(text)
    }

    pub fn refresh(&mut self, path: &Path) -> Option<(usize, Vec<Arc<ChatMessage>>)> {
        const LIMIT: u64 = 16 * 1024 * 1024;
        let len = path.metadata().ok()?.len().min(LIMIT);
        if len == self.offset {
            return None;
        }
        let directory = path.parent()?.canonicalize().ok()?;
        let path = path.canonicalize().ok()?;
        if path.parent()? != directory || !path.is_file() {
            return None;
        }
        let mut file = File::open(&path).ok()?;
        let reset = len < self.offset;
        if reset {
            self.offset = 0;
            self.messages.clear();
        }
        file.seek(SeekFrom::Start(self.offset)).ok()?;
        let mut reader = BufReader::new(file.take(len - self.offset));
        let mut from = self.messages.len();
        let mut line = Vec::new();
        loop {
            line.clear();
            let Ok(bytes) = reader.read_until(b'\n', &mut line) else {
                break;
            };
            if bytes == 0 {
                break;
            }
            match serde_json::from_slice::<Value>(&line) {
                Ok(record) => {
                    apply_record(&mut self.messages, &record["message"], &path, &mut from);
                }
                Err(_) if !line.ends_with(b"\n") => break,
                Err(_) => {}
            }
            self.offset += bytes as u64;
        }
        (reset || from < self.messages.len()).then(|| (from, self.messages[from..].to_vec()))
    }
}

fn apply_record(
    messages: &mut Vec<Arc<ChatMessage>>,
    message: &Value,
    path: &Path,
    from: &mut usize,
) {
    if message["role"] == "toolResult" {
        if let (Some(id), Some(name)) =
            (message["toolCallId"].as_str(), message["toolName"].as_str())
        {
            if let Some(index) = crate::running_chat_tool_index(messages, Some(id), name) {
                *from = (*from).min(index);
            }
            crate::push_chat_event(
                messages,
                crate::agent_bridge::AgentEvent::ToolEnd {
                    id: Some(id.to_owned()),
                    name: name.to_owned(),
                    output: message_text(message, ChatRole::Tool),
                    failed: message["isError"] == true,
                },
            );
            let workers = structured(name, &message["details"], Some(path));
            if !workers.is_empty() {
                crate::push_chat_event(
                    messages,
                    crate::agent_bridge::AgentEvent::Subagents {
                        tool_id: id.to_owned(),
                        workers,
                    },
                );
            }
        }
        return;
    }
    let roles: &[ChatRole] = match message["role"].as_str() {
        Some("user") => &[ChatRole::User],
        Some("assistant") => &[ChatRole::Thinking, ChatRole::Assistant],
        _ => return,
    };
    for &role in roles {
        let text = message_text(message, role);
        if !text.trim().is_empty() {
            let mut row = ChatMessage::new(role, text);
            row.source_timestamp = message["timestamp"].as_u64();
            messages.push(Arc::new(row));
        }
    }
    for block in message["content"].as_array().into_iter().flatten() {
        if block["type"] == "toolCall"
            && let (Some(id), Some(name)) = (block["id"].as_str(), block["name"].as_str())
        {
            crate::push_chat_event(
                messages,
                crate::agent_bridge::AgentEvent::ToolStart {
                    id: Some(id.to_owned()),
                    name: name.to_owned(),
                    input: block["arguments"].to_string(),
                },
            );
        }
    }
}

macro_rules! worker_avatars {
    ($($id:literal),+ $(,)?) => {
        &[$((concat!("subagents/light-", $id, ".svg"), concat!("subagents/dark-", $id, ".svg"))),+]
    };
}

pub const AVATARS: &[(&str, &str)] = worker_avatars![
    "01", "02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12", "13", "14", "15", "16",
    "17", "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28",
];

pub(crate) fn interrupt_workers(message: &mut Arc<ChatMessage>, include_detached: bool) {
    let interrupt = |worker: &Worker| worker.is_active() && (include_detached || !worker.detached);
    if message
        .tool
        .as_ref()
        .is_some_and(|tool| tool.workers.iter().any(interrupt))
    {
        let tool = Arc::make_mut(message).tool.as_mut().unwrap();
        if let Some(child) = &mut tool.acp_child {
            crate::finish_chat_tools(&mut child.stream.messages);
        }
        for worker in &mut tool.workers {
            if interrupt(worker) {
                if tool.acp_child.is_some() && tool.state == crate::ToolState::Completed {
                    // The launch receipt doesn't tell us how the background session ended.
                    worker.status = "reported".into();
                    worker.activity = None;
                } else {
                    worker.mark_interrupted();
                }
            }
        }
    }
}

pub struct Row<'a> {
    pub index: usize,
    pub avatar: usize,
    pub worker: &'a Worker,
    pub result: Option<&'a str>,
}

pub fn rows<M: std::ops::Deref<Target = ChatMessage>>(messages: &[M]) -> Vec<Row<'_>> {
    let mut rows: Vec<Row<'_>> = Vec::new();
    let mut indices = std::collections::HashMap::new();
    let mut turn = 0;
    for (index, message) in messages.iter().enumerate() {
        if message.role == ChatRole::User {
            turn = index;
        }
        let Some(tool) = &message.tool else { continue };
        for worker in &tool.workers {
            // Native transcripts identify a worker across turns. Old logs only
            // have names, which may be reused by a different worker later.
            let scope = worker.transcript.as_ref().map_or(Ok(turn), Err);
            let key = (scope, worker.id.as_str());
            let slot = *indices.entry(key).or_insert(rows.len());
            if let Some(row) = rows.get_mut(slot) {
                // A stale wait snapshot is marked interrupted when its parent settles.
                // It cannot undo a real outcome or mask richer live launch progress.
                let replace = if worker.finished() {
                    !row.worker.finished() || worker.status != "interrupted"
                } else {
                    !row.worker.finished()
                        && (worker.activity.is_some()
                            || row.worker.activity.is_none()
                            || row.worker.status_label() == "Starting")
                };
                if replace {
                    row.worker = worker;
                }
                row.result = worker.result.as_deref().or(row.result);
            } else {
                rows.push(Row {
                    index,
                    avatar: slot % AVATARS.len(),
                    worker,
                    result: worker.result.as_deref(),
                });
            }
        }
    }
    rows
}

pub(crate) fn tree(rows: &[Row<'_>]) -> Vec<(usize, usize)> {
    let anchors: std::collections::HashMap<_, _> = rows
        .iter()
        .enumerate()
        .map(|(slot, row)| ((row.index, row.worker.id.as_str()), slot))
        .collect();
    let mut children = vec![Vec::new(); rows.len()];
    let mut pending = Vec::new();
    for (slot, row) in rows.iter().enumerate() {
        let parent = row
            .worker
            .id
            .rsplit_once('.')
            .and_then(|(parent, _)| anchors.get(&(row.index, parent)));
        if let Some(&parent) = parent {
            children[parent].push(slot);
        } else {
            pending.push((slot, 0));
        }
    }
    pending.reverse();
    let mut ordered = Vec::with_capacity(rows.len());
    while let Some((slot, depth)) = pending.pop() {
        ordered.push((slot, depth));
        pending.extend(children[slot].iter().rev().map(|&child| (child, depth + 1)));
    }
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agent_bridge::AgentEvent, push_chat_event};
    use serde_json::json;

    #[test]
    fn hub_scopes_reused_ids_and_keeps_advisors_read_only() {
        let path = crate::paths::shob_sessions_dir().join("a");
        let payload = json!({"rootSessionId":"a",
            "advisors":[{"name":"Risk","status":"no_model","backlog":2}], "hub":[
            {"id":"Scout","kind":"sub","sessionFile":path.join("Scout.jsonl"),
             "generation":2,"status":"parked","canMessage":true,"tokens":120,"cost":0.003,"unread":2},
            {"id":"Audit","kind":"advisor","sessionFile":path.join("Audit.jsonl"),
             "generation":4,"status":"idle","canMessage":true},
            {"id":"Escape","kind":"sub","sessionFile":path.join("../../Escape.jsonl"),
             "generation":3,"status":"running","canMessage":true}
        ]});
        assert!(Hub::parse(&payload, "b").is_none());
        let hub = Hub::parse(&payload, "a").unwrap();
        assert_eq!(hub.advisors, ["Advisor · Risk · no model · 2 pending"]);
        let mut previous = hub.agents["Scout"].worker.clone();
        previous.transcript = Some(path.join("old.jsonl"));
        assert!(hub.lookup(&previous).is_none());
        let mut rows = vec![Row {
            index: 1,
            avatar: 0,
            worker: &previous,
            result: None,
        }];
        hub.supplement(&mut rows);
        assert_eq!(rows.len(), 3);
        let scout = &hub.agents["Scout"];
        assert_eq!(
            scout.worker.activity.as_deref(),
            Some("2 unread · 120 tokens · $0.003")
        );
        assert!(hub.spend.as_deref().unwrap().contains("$0.003"));
        assert!(HubFilter::Parked.includes(&scout.worker, Some(scout)));
        let audit = &hub.agents["Audit"];
        assert!(HubFilter::Advisors.includes(&audit.worker, Some(audit)));
        assert!(!audit.can_message);
    }

    #[test]
    fn structured_updates_keep_workers_in_their_original_rows() {
        let session = Path::new("/sessions/parent.jsonl");
        let spawn = structured(
            "task",
            &json!({"progress": [
                {"id":"AnalyzeTechStack","status":"running"},
                {"id":"AnalyzeRoutesAndUI","status":"pending"}
            ]}),
            Some(session),
        );
        let complete = structured(
            "wait",
            &json!({"jobs": [
                {"id":"job-a","agentUrlId":"AnalyzeTechStack","type":"task","status":"completed",
                 "resultText":"<task-result id=\"AnalyzeTechStack\">\n<output>\n### Report\n</output>\n</task-result>"},
            ]}),
            Some(session),
        );
        let mut messages = Vec::new();
        for (id, name, workers) in [("a", "task", spawn), ("b", "wait", complete)] {
            push_chat_event(
                &mut messages,
                AgentEvent::ToolEnd {
                    id: Some(id.into()),
                    name: name.into(),
                    output: String::new(),
                    failed: false,
                },
            );
            push_chat_event(
                &mut messages,
                AgentEvent::Subagents {
                    tool_id: id.into(),
                    workers,
                },
            );
        }
        let rows = rows(&messages);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].index, 0);
        assert_eq!(rows[0].worker.status_label(), "Completed");
        assert_eq!(rows[0].result, Some("### Report"));
        assert_eq!(rows[1].worker.display_title(), "Analyze Routes And UI");
        assert_eq!(
            rows[1].worker.transcript.as_deref(),
            Some(Path::new("/sessions/parent/AnalyzeRoutesAndUI.jsonl"))
        );
    }

    #[test]
    fn nested_progress_and_results_share_one_worker_and_keep_activity_out_of_the_reply() {
        let mut workers = structured(
            "task",
            &json!({"progress":[{"id":"Build", "status":"running",
                "inflightTaskDetails":{"progress":[{"id":"Build.Check", "status":"running",
                    "stage":"Checking", "completionPercent":65}]}
            }]}),
            Some(Path::new("/sessions/root.jsonl")),
        );
        assert_eq!(workers[1].activity.as_deref(), Some("~65% · Checking"));
        assert!(workers[1].result.is_none());
        update_workers(
            &mut workers,
            structured(
                "task",
                &json!({"progress":[], "results":[{"id":"Build","exitCode":0,
                    "extractedToolData":{"task":[{"results":[{"id":"Build.Check","exitCode":1,
                        "output":"Test failed"}]}]}
                }]}),
                Some(Path::new("/sessions/root.jsonl")),
            ),
        );
        assert_eq!(workers.len(), 2);
        assert_eq!(workers[1].status_label(), "Failed");
        assert_eq!(workers[1].result.as_deref(), Some("Test failed"));
        assert!(workers[1].activity.is_none());
    }

    #[test]
    fn stale_wait_cannot_replace_launch_progress_or_completion_on_settlement() {
        let mut messages = Vec::new();
        for (tool, entry) in [
            (
                "launch",
                json!({"id":"A","status":"running","completionPercent":42,"toolCount":3,"stage":"Testing"}),
            ),
            ("wait", json!({"id":"A","status":"running"})),
            (
                "launch",
                json!({"id":"A","status":"completed","durationMs":12500,"toolCount":4}),
            ),
            ("launch", json!({"id":"A","status":"completed"})),
        ] {
            push_chat_event(
                &mut messages,
                AgentEvent::Subagents {
                    tool_id: tool.into(),
                    workers: runtime_workers(&entry, None),
                },
            );
            if tool == "wait" {
                assert_eq!(
                    rows(&messages)[0].worker.activity.as_deref(),
                    Some("~42% · 3 tools · Testing")
                );
            }
        }
        crate::finish_chat_tools(&mut messages);
        let workers = rows(&messages);
        assert_eq!(workers[0].worker.status_label(), "Completed");
        assert_eq!(workers[0].worker.activity.as_deref(), Some("4 tools · 12s"));
        assert_eq!(
            activity(&json!({"completionPercent":0})).as_deref(),
            Some("~0%")
        );
        assert_eq!(
            activity(&json!({"streaming":{"kind":"call","tool":"read"}})).as_deref(),
            Some("Preparing read")
        );
    }

    #[test]
    fn mixed_task_keeps_the_finished_error_and_the_live_sibling() {
        let workers = structured(
            "task",
            &json!({"progress":[{"id":"A","status":"pending"},{"id":"B","status":"running"}],
                "results":[{"id":"A","exitCode":1,"error":"Write denied","output":""}]}),
            None,
        );
        assert_eq!(workers.len(), 2);
        assert_eq!(workers[0].status_label(), "Failed");
        assert_eq!(workers[0].result.as_deref(), Some("Write denied"));
        assert_eq!(workers[1].status_label(), "Running");
    }

    #[test]
    fn rolling_worker_preview_keeps_markdown_above_the_window() {
        let text = format!("Intro\n\n{}\n\n## Findings\n\n", "abc世界".repeat(400));
        let mut visible = String::new();
        let mut previous = None;
        for end in (100..text.len()).step_by(100).chain([text.len()]) {
            let end = text.floor_char_boundary(end);
            let start = text.ceil_char_boundary(end.saturating_sub(2048));
            let snapshot = if start == 0 {
                text[..end].to_owned()
            } else {
                format!("…{}", &text[start..end])
            };
            let position = Some((1, end));
            let delta = preview_delta(&visible, &snapshot, previous, position).unwrap();
            previous = position;
            visible.push_str(delta);
            assert_eq!(visible, text[..end]);
        }
        assert_eq!(
            preview_delta(&visible, "…after a gap", previous, Some((1, 9000))),
            Some("…after a gap")
        );
        assert_eq!(
            preview_delta(&visible, "Different response", previous, Some((2, 9000))),
            None
        );
    }

    #[test]
    fn child_transcript_reads_only_visible_conversation_messages() {
        let dir = std::env::temp_dir().join(crate::paths::uid("worker-transcript"));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("worker.jsonl");
        fs::write(&path, concat!(
            "{\"type\":\"session\",\"id\":\"child\"}\n",
            "{\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"Inspect files\"}]}}\n",
            "{\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"thinking\",\"thinking\":\"private\"},{\"type\":\"text\",\"text\":\"### Report\"}]}}\n",
            "{\"message\":{\"role\":\"toolResult\",\"content\":[{\"type\":\"text\",\"text\":\"tool log\"}]}}\n",
            "{\"incomplete\""
        )).unwrap();
        let mut reader = TranscriptReader::default();
        let (from, messages) = reader.refresh(&path).unwrap();
        assert_eq!(from, 0);
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[0].text, "Inspect files");
        assert_eq!(messages[1].role, ChatRole::Thinking);
        assert_eq!(messages[1].text, "private");
        assert!(!messages[1].expanded);
        assert_eq!(messages[2].text, "### Report");
        use std::io::Write;
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(file, ":true}}").unwrap();
        file.write_all(
            b"{\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"toolCall\",\"id\":\"t\",\"name\":\"read\",\"arguments\":{}}]}}\n",
        )
        .unwrap();
        let (from, calls) = reader.refresh(&path).unwrap();
        assert_eq!(from, 3);
        assert_eq!(
            calls[0].tool.as_ref().unwrap().state,
            crate::ToolState::Running
        );
        file.write_all(
            br#"{"message":{"role":"toolResult","toolCallId":"t","toolName":"read","content":"hel"#,
        )
        .unwrap();
        assert!(reader.refresh(&path).is_none());
        writeln!(file, "lo\"}}}}").unwrap();
        let (from, calls) = reader.refresh(&path).unwrap();
        assert_eq!(from, 3);
        assert_eq!(calls[0].tool.as_ref().unwrap().output, "hello");
        drop(file);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn structured_subagent_preserves_explicit_transcript_and_label() {
        let transcript = Path::new("/tmp/shob/sessions/subagents/parent-1/child-1.jsonl");
        let workers = structured(
            "subagent",
            &json!({
                "progress": [{
                    "id": "child-1",
                    "label": "Researcher",
                    "status": "completed",
                    "transcript": transcript.to_string_lossy(),
                    "resultText": "Found the bug"
                }]
            }),
            None,
        );
        assert_eq!(workers.len(), 1);
        assert_eq!(workers[0].id, "child-1");
        assert_eq!(workers[0].title, "Researcher");
        assert_eq!(workers[0].status_label(), "Completed");
        assert_eq!(workers[0].transcript.as_deref(), Some(transcript));
        assert_eq!(workers[0].result.as_deref(), Some("Found the bug"));
    }
}
