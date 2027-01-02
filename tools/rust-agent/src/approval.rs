use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use serde_json::{Value, json};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

const MAX_PENDING: usize = 64;
pub(crate) const OUTPUT_CAPACITY: usize = 2 * MAX_PENDING + 32;
const CANCELLED: &str = "Desktop request cancelled";
const CLOSED: &str = "Desktop request channel closed";
const MALFORMED: &str = "Malformed desktop response";
static NEXT_ID: AtomicU64 = AtomicU64::new(0);

type Reply = Result<Value, String>;
type Pending = Mutex<HashMap<u64, oneshot::Sender<Reply>>>;

#[derive(Clone)]
pub(crate) struct ApprovalBroker {
    inner: Arc<Inner>,
}

struct Inner {
    output: mpsc::Sender<Value>,
    slots: Semaphore,
    pending: Pending,
    closed: CancellationToken,
}

struct Registration<'a> {
    pending: &'a Pending,
    cancel: Option<mpsc::Permit<'a, Value>>,
    id: u64,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        if self.pending.lock().unwrap().remove(&self.id).is_some()
            && let Some(cancel) = self.cancel.take()
        {
            cancel.send(json!({
                "type":"extension_ui_request","method":"cancel",
                "targetId":format!("native-{}",self.id),
            }));
        }
    }
}

impl ApprovalBroker {
    pub(crate) fn new(sender: mpsc::Sender<Value>) -> Self {
        Self {
            inner: Arc::new(Inner {
                output: sender,
                slots: Semaphore::new(MAX_PENDING),
                pending: Mutex::new(HashMap::new()),
                closed: CancellationToken::new(),
            }),
        }
    }

    pub(crate) async fn request(&self, payload: Value, cancel: CancellationToken) -> Reply {
        let inner = &self.inner;
        let _slot = inner
            .slots
            .try_acquire()
            .map_err(|_| "Too many pending desktop requests".to_owned())?;
        let mut permits = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(CANCELLED.into()),
            _ = inner.closed.cancelled() => return Err(CLOSED.into()),
            result = inner.output.reserve_many(2) => result.map_err(|_| CLOSED.to_owned())?,
        };
        let mut id = NEXT_ID.load(Ordering::Relaxed);
        loop {
            let next = id
                .checked_add(1)
                .ok_or_else(|| "Desktop request IDs exhausted".to_owned())?;
            match NEXT_ID.compare_exchange_weak(id, next, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(current) => id = current,
            }
        }
        let frame = json!({
            "type": "extension_ui_request",
            "method": "input",
            "title": "shob/native/v1",
            "id": format!("native-{id}"),
            "placeholder": payload.to_string(),
        });
        let (send, receive) = oneshot::channel();
        let registration = {
            let mut pending = inner.pending.lock().unwrap();
            if cancel.is_cancelled() {
                return Err(CANCELLED.into());
            }
            if inner.closed.is_cancelled() || inner.output.is_closed() {
                return Err(CLOSED.into());
            }
            pending.insert(id, send);
            permits.next().unwrap().send(frame);
            Registration {
                pending: &inner.pending,
                cancel: permits.next(),
                id,
            }
        };
        let reply = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(CANCELLED.into()),
            _ = inner.closed.cancelled() => return Err(CLOSED.into()),
            _ = inner.output.closed() => return Err(CLOSED.into()),
            result = receive => result.map_err(|_| CLOSED.to_owned())?,
        };
        drop(registration);
        // Cancellation or closure may have landed after select polled its guards.
        if inner.closed.is_cancelled() || inner.output.is_closed() {
            Err(CLOSED.into())
        } else if cancel.is_cancelled() {
            Err(CANCELLED.into())
        } else {
            reply
        }
    }

    pub(crate) fn respond(&self, frame: &Value) -> bool {
        if frame["type"].as_str() != Some("extension_ui_response") {
            return false;
        }
        let Some(id) = frame["id"].as_str().and_then(|id| {
            let digits = id.strip_prefix("native-")?;
            let number = digits.parse::<u64>().ok()?;
            // Only the canonical string matches the emitted ID.
            (!digits.starts_with('+') && (digits == "0" || !digits.starts_with('0')))
                .then_some(number)
        }) else {
            return false;
        };
        let Some(send) = self.inner.pending.lock().unwrap().remove(&id) else {
            return false;
        };
        let _ = send.send(parse_reply(frame));
        true
    }

    pub(crate) fn close(&self) {
        let mut pending = self.inner.pending.lock().unwrap();
        self.inner.closed.cancel();
        pending.clear();
    }
}

fn parse_reply(frame: &Value) -> Reply {
    for flag in ["cancelled", "timedOut"] {
        match frame.get(flag) {
            Some(Value::Bool(true)) => return Err(CANCELLED.into()),
            None | Some(Value::Bool(false)) => {}
            _ => return Err(MALFORMED.into()),
        }
    }
    let Some(Value::Object(mut envelope)) = frame["value"]
        .as_str()
        .and_then(|value| serde_json::from_str(value).ok())
    else {
        return Err(MALFORMED.into());
    };
    if envelope.len() == 1 {
        if let Some(value) = envelope.remove("value") {
            return Ok(value);
        }
        if let Some(Value::String(error)) = envelope.remove("error") {
            return Err(error);
        }
    }
    Err(MALFORMED.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start(
        broker: &ApprovalBroker,
        payload: Value,
        cancel: CancellationToken,
    ) -> tokio::task::JoinHandle<Reply> {
        let broker = broker.clone();
        tokio::spawn(async move { broker.request(payload, cancel).await })
    }

    fn response(request: &Value, envelope: Value) -> Value {
        json!({"type": "extension_ui_response", "id": request["id"], "value": envelope.to_string()})
    }

    #[tokio::test]
    async fn only_the_exact_pending_response_can_allow() {
        let (send, mut recv) = mpsc::channel(OUTPUT_CAPACITY);
        let broker = ApprovalBroker::new(send);
        let payload = json!({"name": "tool"});
        let first = start(&broker, payload.clone(), CancellationToken::new());
        let a = recv.recv().await.unwrap();
        let second = start(&broker, payload.clone(), CancellationToken::new());
        let b = recv.recv().await.unwrap();
        assert_eq!(a["type"], "extension_ui_request");
        assert_eq!(a["method"], "input");
        assert_eq!(a["title"], "shob/native/v1");
        assert_eq!(a["placeholder"], payload.to_string());
        assert_ne!(a["id"], b["id"]);
        let mut wrong = response(&a, json!({"value": "wrong"}));
        wrong["type"] = json!("response");
        assert!(!broker.respond(&wrong));
        wrong["type"] = json!("extension_ui_response");
        wrong["id"] = json!(a["id"].as_str().unwrap().replace("native-", "native-0"));
        assert!(!broker.respond(&wrong));
        let allow = response(&a, json!({"value": "allowed"}));
        assert!(broker.respond(&allow));
        assert!(!broker.respond(&allow));
        assert_eq!(first.await.unwrap(), Ok(json!("allowed")));
        assert!(broker.respond(&response(&b, json!({"error": "denied"}))));
        assert_eq!(second.await.unwrap(), Err("denied".to_owned()));
    }

    #[tokio::test]
    async fn cancellation_wins_over_a_queued_allow() {
        let (send, mut recv) = mpsc::channel(OUTPUT_CAPACITY);
        let broker = ApprovalBroker::new(send);
        let cancel = CancellationToken::new();
        let pending = start(&broker, json!({}), cancel.clone());
        let request = recv.recv().await.unwrap();
        assert!(broker.respond(&response(&request, json!({"value": true}))));
        cancel.cancel();
        assert_eq!(pending.await.unwrap(), Err(CANCELLED.to_owned()));
    }

    #[tokio::test]
    async fn closing_broker_or_output_denies_requests() {
        for close_broker in [false, true] {
            let (send, mut recv) = mpsc::channel(OUTPUT_CAPACITY);
            let broker = ApprovalBroker::new(send);
            let pending = start(&broker, json!({}), CancellationToken::new());
            let request = recv.recv().await.unwrap();
            if close_broker {
                broker.close();
            } else {
                recv.close();
            }
            assert_eq!(pending.await.unwrap(), Err(CLOSED.to_owned()));
            assert!(!broker.respond(&response(&request, json!({"value": true}))));
            assert_eq!(
                broker.request(json!({}), CancellationToken::new()).await,
                Err(CLOSED.to_owned())
            );
        }
    }

    #[tokio::test]
    async fn pending_limit_fails_closed_and_recovers_after_cancellation() {
        let (send, mut recv) = mpsc::channel(OUTPUT_CAPACITY);
        let broker = ApprovalBroker::new(send);
        let first_cancel = CancellationToken::new();
        let first = start(&broker, json!({}), first_cancel.clone());
        let request = recv.recv().await.unwrap();
        let mut pending = Vec::new();
        for _ in 1..MAX_PENDING {
            pending.push(start(&broker, json!({}), CancellationToken::new()));
            recv.recv().await.unwrap();
        }
        assert_eq!(
            broker.request(json!({}), CancellationToken::new()).await,
            Err("Too many pending desktop requests".to_owned())
        );

        first_cancel.cancel();
        assert_eq!(first.await.unwrap(), Err(CANCELLED.to_owned()));
        assert!(!broker.respond(&response(&request, json!({ "value": true }))));
        let cancelled = recv.recv().await.unwrap();
        assert_eq!(cancelled["method"], "cancel");
        assert_eq!(cancelled["targetId"], request["id"]);

        let next = start(&broker, json!({}), CancellationToken::new());
        let request = recv.recv().await.unwrap();
        assert!(broker.respond(&response(&request, json!({ "value": true }))));
        assert_eq!(next.await.unwrap(), Ok(json!(true)));
        broker.close();
        for task in pending {
            assert_eq!(task.await.unwrap(), Err(CLOSED.to_owned()));
        }
    }

    #[tokio::test]
    async fn malformed_and_cancelled_responses_deny() {
        let (send, mut recv) = mpsc::channel(OUTPUT_CAPACITY);
        let broker = ApprovalBroker::new(send);
        for raw in [
            json!(true),
            json!("not JSON"),
            json!("{}"),
            json!("{\"value\":true,\"error\":\"denied\"}"),
        ] {
            let pending = start(&broker, json!({}), CancellationToken::new());
            let request = recv.recv().await.unwrap();
            let mut frame = response(&request, json!({"value": true}));
            frame["value"] = raw;
            assert!(broker.respond(&frame));
            assert_eq!(pending.await.unwrap(), Err(MALFORMED.to_owned()));
        }
        let pending = start(&broker, json!({}), CancellationToken::new());
        let request = recv.recv().await.unwrap();
        let mut frame = response(&request, json!({"value": true}));
        frame["cancelled"] = json!(true);
        assert!(broker.respond(&frame));
        assert_eq!(pending.await.unwrap(), Err(CANCELLED.to_owned()));
    }
}
