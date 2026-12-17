use std::collections::VecDeque;

use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Notify;

const EVENT_QUEUE_RECORDS: usize = 256;
const EVENT_QUEUE_BYTES: usize = 4 * 1024 * 1024;
const POLL_RECORDS: usize = 64;
const POLL_BYTES: usize = 256 * 1024;

pub trait QueuedEvent {
    fn queued_bytes(&self) -> usize;
    fn is_snapshot(&self) -> bool;
    fn supersedes(&self, previous: &Self) -> bool;
}

pub struct EventQueue<E> {
    state: Mutex<QueueState<E>>,
    ready: Notify,
    space: Condvar,
}

struct QueueState<E> {
    events: VecDeque<(E, usize)>,
    bytes: usize,
    closed: bool,
}

impl<E> Default for EventQueue<E> {
    fn default() -> Self {
        Self {
            state: Mutex::new(QueueState {
                events: VecDeque::new(),
                bytes: 0,
                closed: false,
            }),
            ready: Notify::new(),
            space: Condvar::new(),
        }
    }
}

impl<E: QueuedEvent> QueueState<E> {
    fn insert(&mut self, event: E, size: usize) -> Result<(), E> {
        // Progress cannot replace a snapshot across a durable event boundary.
        let replaced = if event.is_snapshot() {
            self.events
                .iter()
                .enumerate()
                .rev()
                .take_while(|(_, (old, _))| old.is_snapshot())
                .find(|(_, (old, _))| event.supersedes(old))
                .map(|(index, (_, bytes))| (index, *bytes))
        } else {
            None
        };
        let count = self.events.len() - usize::from(replaced.is_some());
        let bytes = self.bytes - replaced.map_or(0, |(_, bytes)| bytes);
        // Admit oversized results exclusively rather than truncating or stalling forever.
        if count != 0
            && (count >= EVENT_QUEUE_RECORDS || bytes.saturating_add(size) > EVENT_QUEUE_BYTES)
        {
            return Err(event);
        }
        if let Some((index, _)) = replaced {
            self.events.remove(index);
        }
        self.bytes = bytes + size;
        self.events.push_back((event, size));
        Ok(())
    }
}

impl<E: QueuedEvent> EventQueue<E> {
    pub async fn send(&self, mut event: E) -> Result<(), ()> {
        let size = event.queued_bytes();
        loop {
            let notified = {
                let mut state = self.state.lock();
                if state.closed {
                    return Err(());
                }
                match state.insert(event, size) {
                    Ok(()) => return Ok(()),
                    Err(pending) => event = pending,
                }
                // Register before unlocking so a concurrent drain or close can't be missed.
                self.ready.notified()
            };
            notified.await;
        }
    }

    pub(crate) fn try_send(&self, event: E) -> bool {
        let size = event.queued_bytes();
        let mut state = self.state.lock();
        !state.closed && state.insert(event, size).is_ok()
    }

    pub fn send_blocking(&self, mut event: E) -> Result<(), ()> {
        let size = event.queued_bytes();
        let mut state = self.state.lock();
        while !state.closed {
            match state.insert(event, size) {
                Ok(()) => return Ok(()),
                Err(pending) => event = pending,
            }
            self.space.wait(&mut state);
        }
        Err(())
    }

    /// The host must resignal its coalesced wake if the batch leaves a backlog.
    pub fn drain(&self) -> (Vec<E>, bool) {
        self.drain_while(|_| true)
    }

    pub(crate) fn drain_while(&self, accept: impl Fn(&E) -> bool) -> (Vec<E>, bool) {
        let mut state = self.state.lock();
        let mut events = Vec::with_capacity(state.events.len().min(POLL_RECORDS));
        let mut bytes = 0usize;
        while events.len() < POLL_RECORDS {
            let Some((event, size)) = state.events.front() else {
                break;
            };
            if !accept(event) || (!events.is_empty() && bytes.saturating_add(*size) > POLL_BYTES) {
                break;
            }
            bytes += size;
            events.push(state.events.pop_front().expect("front exists").0);
        }
        state.bytes -= bytes;
        let more = !state.events.is_empty();
        drop(state);
        if !events.is_empty() {
            self.wake_producers();
        }
        (events, more)
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.state.lock().closed
    }

    pub fn close(&self) {
        self.state.lock().closed = true;
        self.wake_producers();
    }

    fn wake_producers(&self) {
        self.ready.notify_waiters();
        self.space.notify_all();
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AgentUsage {
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub cost: Option<f64>,
    /// Already included in output by the provider adapters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<Box<ResponseContext>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ResponseContext {
    pub provider: String,
    pub model: String,
    pub model_name: Option<String>,
    pub context_limit: Option<u64>,
    pub created_at: Option<u64>,
}

impl AgentUsage {
    pub fn token_count(&self) -> i64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
    }

    pub fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            + self.response.as_ref().map_or(0, |response| {
                size_of::<ResponseContext>()
                    + response.provider.len()
                    + response.model.len()
                    + response.model_name.as_ref().map_or(0, String::len)
            })
    }
}

pub const MAX_CODEMODE_CALLS: usize = 32;
pub const MAX_BATCH_CALLS: usize = 8;
pub const MAX_BATCH_OUTPUT_BYTES: usize = MAX_BATCH_CALLS * (128 * 1024 + 1) + 1;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct CodemodeReport {
    pub calls: Vec<CodemodeCall>,
    pub elapsed_ms: Option<u64>,
}

impl CodemodeReport {
    pub fn retained_bytes(&self) -> usize {
        self.calls.capacity() * size_of::<CodemodeCall>()
            + self
                .calls
                .iter()
                .map(|call| {
                    call.name.capacity()
                        + call.target.as_ref().map_or(0, String::capacity)
                        + call.query.as_ref().map_or(0, String::capacity)
                        + call.error.as_ref().map_or(0, String::capacity)
                        + call.preview.as_ref().map_or(0, String::capacity)
                })
                .sum::<usize>()
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CodemodeCall {
    pub name: String,
    pub state: CodemodeCallState,
    pub elapsed_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

impl CodemodeCall {
    pub fn running(name: &str, arguments: Option<&Value>) -> Self {
        let field = |key| {
            arguments
                .and_then(|args| args.get(key))
                .and_then(Value::as_str)
        };
        let path = || field("path");
        let (target, query) = match name {
            "read" | "write" | "edit" | "apply_patch" => (path(), None),
            "ls" => (path().or(Some(".")), None),
            "grep" | "find" => (path(), field("pattern")),
            "web_search" | "websearch" => (None, field("query")),
            "web_fetch" | "webfetch" => (None, field("url")),
            "bash" | "powershell" => (None, field("command")),
            _ => (None, None),
        };
        Self {
            name: name.chars().take(96).collect(),
            state: CodemodeCallState::Running,
            elapsed_ms: None,
            target: target.and_then(|text| call_label(text, 300)),
            query: query.and_then(|text| call_label(text, 120)),
            error: None,
            preview: None,
        }
    }

    pub fn output_preview(text: &str) -> Option<String> {
        const MAX_BYTES: usize = 768;
        const MAX_LINES: usize = 12;
        const OMITTED: &str = "\n[More output omitted]";
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let end = text[..text.floor_char_boundary(MAX_BYTES)]
            .match_indices('\n')
            .nth(MAX_LINES - 1)
            .map_or(text.len(), |(at, _)| at);
        if end == text.len() && end <= MAX_BYTES {
            return Some(text.to_owned());
        }
        let end = text.floor_char_boundary(end.min(MAX_BYTES - OMITTED.len()));
        let mut preview = String::with_capacity(end + OMITTED.len());
        preview.push_str(&text[..end]);
        preview.push_str(OMITTED);
        Some(preview)
    }

    pub fn detail(&self) -> Option<&str> {
        self.error.as_deref().or(self.preview.as_deref())
    }

    pub fn set_error(&mut self, message: &str) {
        self.error = call_label(message, 240);
    }
}

fn call_label(text: &str, limit: usize) -> Option<String> {
    let line = text.trim_start().lines().next()?.trim_end();
    if line.is_empty() {
        return None;
    }
    if line.len() <= limit {
        return Some(line.to_owned());
    }
    let end = line.floor_char_boundary(limit - '…'.len_utf8());
    let mut label = String::with_capacity(end + '…'.len_utf8());
    label.push_str(&line[..end]);
    label.push('…');
    Some(label)
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum CodemodeCallState {
    Running,
    Completed,
    Failed,
    Cancelled,
}

pub mod task_list {
    use serde::{Deserialize, Serialize};

    pub const NAME: &str = "update_task_list";

    #[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
    pub struct TaskList {
        pub tasks: Vec<Task>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub phases: Vec<TaskPhase>,
    }

    #[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
    pub struct TaskPhase {
        pub name: String,
        /// First task in the flat checklist, after removing abandoned work.
        pub start: usize,
    }

    #[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
    pub struct Task {
        pub text: String,
        pub status: TaskStatus,
    }

    #[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "snake_case")]
    pub enum TaskStatus {
        Pending,
        InProgress,
        Completed,
    }
}

pub mod subagent_tool {
    pub const NAME: &str = "subagent";
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use super::*;
    use crate::agent_bridge::AgentEvent;

    #[test]
    fn oversized_result_waits_for_exclusive_delivery_and_close_releases_sender() {
        let queue = EventQueue::default();
        let mut cx = Context::from_waker(Waker::noop());
        for _ in 0..2 {
            queue
                .send_blocking(AgentEvent::Text("x".repeat(POLL_BYTES)))
                .unwrap();
        }
        let mut large = pin!(queue.send(AgentEvent::Text("y".repeat(EVENT_QUEUE_BYTES + 1))));
        assert!(large.as_mut().poll(&mut cx).is_pending());
        let (batch, more) = queue.drain();
        assert!(more && matches!(&batch[..], [AgentEvent::Text(s)] if s.len() == POLL_BYTES));
        assert!(large.as_mut().poll(&mut cx).is_pending());
        assert!(!queue.drain().1);
        assert_eq!(large.poll(&mut cx), Poll::Ready(Ok(())));
        assert!(!queue.try_send(AgentEvent::Status("health warning".into())));
        let mut done = pin!(queue.send(AgentEvent::Done));
        assert!(done.as_mut().poll(&mut cx).is_pending());
        queue.close();
        assert_eq!(done.poll(&mut cx), Poll::Ready(Err(())));
        let (batch, more) = queue.drain();
        assert!(!more);
        assert!(matches!(&batch[..], [AgentEvent::Text(s)] if s.len() > EVENT_QUEUE_BYTES));
    }

    #[test]
    fn progress_replaces_only_within_a_run_of_snapshots() {
        let queue = EventQueue::default();
        let progress = |output: &str| AgentEvent::ToolUpdate {
            id: Some("id".into()),
            name: "bash".into(),
            output: output.into(),
        };
        queue.send_blocking(progress("first")).unwrap();
        queue.send_blocking(progress("latest")).unwrap();
        queue
            .send_blocking(AgentEvent::Text("boundary".into()))
            .unwrap();
        queue.send_blocking(progress("after")).unwrap();
        assert!(matches!(
            &queue.drain().0[..],
            [AgentEvent::ToolUpdate { output: before, .. }, AgentEvent::Text(_), AgentEvent::ToolUpdate { output: after, .. }]
                if before == "latest" && after == "after"
        ));
    }
}
