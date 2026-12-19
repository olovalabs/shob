use super::*;
use crate::agent_bridge::AgentEvent;
use crate::agent_protocol::AgentUsage;
use std::cell::Cell;
use std::time::{Duration, Instant};

const MAX_MODELS: usize = 8;

#[derive(Clone, Default)]
pub(super) struct Spending {
    models: Vec<(String, String, f64)>,
    other: f64,
}

impl Spending {
    pub(super) fn record(&mut self, usage: &AgentUsage) {
        let Some(cost) = usage.cost.filter(|cost| *cost > 0.0) else {
            return;
        };
        if let Some(model) = usage.response.as_deref().filter(|model| {
            !model.model.is_empty() && model.provider.len() + model.model.len() <= 512
        }) {
            if let Some((_, _, amount)) = self
                .models
                .iter_mut()
                .find(|(provider, id, _)| *provider == model.provider && *id == model.model)
            {
                *amount += cost;
                return;
            }
            if self.models.len() < MAX_MODELS {
                self.models
                    .push((model.provider.clone(), model.model.clone(), cost));
                return;
            }
        }
        self.other += cost;
    }
}

// Live counters replace one another. They never enter the persisted ledger.
#[derive(Clone, Copy)]
struct Counters {
    input: i64,
    output: i64,
    reasoning: Option<i64>,
    read: i64,
    write: i64,
    cost: Option<f64>,
}

impl From<&AgentUsage> for Counters {
    fn from(u: &AgentUsage) -> Self {
        Self {
            input: u.input,
            output: u.output,
            reasoning: u.reasoning,
            read: u.cache_read,
            write: u.cache_write,
            cost: u.cost,
        }
    }
}

impl Counters {
    fn prompt(self) -> i64 {
        self.input
            .saturating_add(self.read)
            .saturating_add(self.write)
    }

    fn hit_rate(self) -> Option<f64> {
        let prompt = self.prompt();
        (prompt > 0).then(|| self.read as f64 * 100.0 / prompt as f64)
    }
}

#[derive(Default)]
pub(super) struct Stream {
    first: Option<Instant>,
    elapsed: Duration,
    bytes: usize,
    preview: Option<Counters>,
    last_rate: Option<(f64, bool)>,
    refreshed: Cell<Option<Instant>>,
}

impl Stream {
    fn sample(&mut self, now: Instant, bytes: usize) {
        self.elapsed = now.duration_since(*self.first.get_or_insert(now));
        self.bytes = self.bytes.saturating_add(bytes);
    }

    fn rate(&self, output: Option<i64>) -> Option<(f64, bool)> {
        if self.elapsed < Duration::from_millis(250) {
            return None;
        }
        let measured = output.filter(|n| *n > 0);
        let tokens = measured.map_or(self.bytes as f64 / 4., |n| n as f64);
        (tokens > 0.).then(|| (tokens / self.elapsed.as_secs_f64(), measured.is_none()))
    }

    fn finish(&mut self, output: Option<i64>) {
        if self.first.take().is_some() {
            self.last_rate = self.rate(output.or_else(|| self.preview.map(|u| u.output)));
        }
        self.preview = None;
        self.bytes = 0;
    }

    fn label(&self) -> String {
        let rate = if self.first.is_some() {
            self.rate(self.preview.map(|u| u.output))
        } else {
            self.last_rate
        };
        match rate {
            Some((value, estimated)) => {
                format!("{}{value:.1} tok/s", if estimated { "~" } else { "" })
            }
            None if self.first.is_some() => "Measuring…".into(),
            None => MISSING.into(),
        }
    }
}

impl ContextView {
    pub(crate) fn observe_event(&mut self, event: &AgentEvent) {
        let stream = &mut self.stream;
        match event {
            AgentEvent::Text(text) | AgentEvent::Thinking(text) if !text.is_empty() => {
                stream.sample(Instant::now(), text.len());
            }
            AgentEvent::CorrectText {
                previous_bytes,
                text,
            } => {
                stream.bytes = stream.bytes.saturating_sub(*previous_bytes);
                stream.sample(Instant::now(), text.len());
            }
            AgentEvent::Usage(usage) => stream.finish(Some(usage.output)),
            AgentEvent::Done
            | AgentEvent::Cancelled
            | AgentEvent::Closed
            | AgentEvent::Error(_)
            | AgentEvent::ToolStart { .. }
            | AgentEvent::AcpToolStart { .. } => stream.finish(None),
            _ => {}
        }
    }

    pub(crate) fn observe_usage(&mut self, usage: &AgentUsage) {
        if usage.output > 0 {
            self.stream.sample(Instant::now(), 0);
        }
        self.stream.preview = Some(usage.into());
    }

    pub(crate) fn refresh_due(&self) -> bool {
        let now = Instant::now();
        if self
            .stream
            .refreshed
            .get()
            .is_some_and(|last| now.duration_since(last) < Duration::from_millis(250))
        {
            return false;
        }
        self.stream.refreshed.set(Some(now));
        true
    }
}

pub(super) fn price(cost: Option<f64>) -> String {
    cost.map_or_else(|| MISSING.into(), |n| format!("${n:.4}"))
}

pub(super) fn render(chat: &PaneChat, tokens: ThemeTokens) -> Div {
    let stream = &chat.context_view.stream;
    let usage = &chat.context_usage;
    let current = stream
        .preview
        .or_else(|| usage.latest.as_ref().map(Counters::from));
    let total = chat
        .usage
        .as_ref()
        .or(usage.total.as_ref())
        .map(Counters::from);
    let hit = |s: Option<Counters>| {
        s.and_then(Counters::hit_rate)
            .map_or_else(|| MISSING.into(), |rate| format!("{rate:.1}%"))
    };
    let cost = if usage.snapshot.is_some() {
        usage.cost_label()
    } else {
        price(total.and_then(|u| u.cost))
    };
    let rows = [
        (
            "Prompt",
            number(current.map(Counters::prompt)),
            number(total.map(Counters::prompt)),
        ),
        (
            "Fresh input",
            number(current.map(|u| u.input)),
            number(total.map(|u| u.input)),
        ),
        (
            "Output¹",
            number(current.map(|u| u.output)),
            number(total.map(|u| u.output)),
        ),
        (
            "Reasoning",
            number(current.and_then(|u| u.reasoning)),
            number(total.and_then(|u| u.reasoning)),
        ),
        (
            "Cache read",
            number(current.map(|u| u.read)),
            number(total.map(|u| u.read)),
        ),
        (
            "Cache write",
            number(current.map(|u| u.write)),
            number(total.map(|u| u.write)),
        ),
        ("Cache hit", hit(current), hit(total)),
        ("Cost", price(current.and_then(|u| u.cost)), cost),
    ];
    let values = |label: &'static str, left: String, right: String| {
        div()
            .flex()
            .gap(px(4.))
            .items_center()
            .child(
                div()
                    .flex_1()
                    .text_color(tokens.text_secondary)
                    .child(label),
            )
            .children([left, right].map(|value| div().flex_1().min_w_0().text_right().child(value)))
    };
    let spending = &usage.spending;
    let charge = |label: String, amount| {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .truncate()
                    .text_color(tokens.text_secondary)
                    .child(label),
            )
            .child(div().flex_none().child(price(Some(amount))))
    };
    div().flex().flex_col().gap(px(10.)).text_color(tokens.text_primary)
        .child(div().flex().items_center().justify_between().gap(px(6.)).font_weight(gpui::FontWeight::MEDIUM)
            .child("Token analytics")
            .child(div().text_color(tokens.link).child(format!("{} · {}", if stream.first.is_some() { "Live" } else { "Last" }, stream.label()))))
        .child(div().flex().flex_col().gap(px(7.)).rounded(px(10.)).bg(tokens.card_bg)
            .border_1().border_color(tokens.card_border).p(px(12.)).text_size(px(12.))
            .child(div().text_color(tokens.text_muted).child(values("Tokens", if stream.preview.is_some() { "In flight" } else { "Latest" }.into(), "Session".into())))
            .children(rows.into_iter().map(|(label, left, right)| values(label, left, right))))
        .child(div().text_size(px(11.)).text_color(tokens.text_muted).child("Prompt = fresh input + cache reads + writes. Cache hit is the share read from cache. ¹ Includes reasoning. ~ indicates an estimated output rate. Unreported values show as —."))
        .when(!spending.models.is_empty() && usage.snapshot.is_none(), |section| section
            .child(div().font_weight(gpui::FontWeight::MEDIUM).child("Priced responses by model"))
            .children(spending.models.iter().map(|(provider, model, cost)| charge(format!("{provider} / {model}"), *cost)))
            .when(spending.other > 0., |s| s.child(charge("Other responses".into(), spending.other))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_rate_replaces_previews_and_resets_between_responses() {
        let now = Instant::now();
        let mut stream = Stream::default();
        stream.sample(now, 36);
        stream.sample(now + Duration::from_secs(2), 44);
        assert_eq!(stream.rate(None), Some((10., true)));
        stream.finish(Some(26));
        assert_eq!(stream.last_rate, Some((13., false)));
        stream.sample(now + Duration::from_secs(9), 8);
        assert!(stream.rate(None).is_none());
        stream.sample(now + Duration::from_secs(10), 4);
        assert_eq!(stream.rate(None), Some((3., true)));
    }

    #[test]
    fn cache_share_counts_writes_but_not_generated_tokens() {
        let counters = Counters::from(&AgentUsage {
            input: 20,
            cache_write: 5,
            cache_read: 75,
            output: 50,
            ..Default::default()
        });
        assert_eq!(counters.prompt(), 100);
        assert_eq!(counters.hit_rate(), Some(75.));
        assert_eq!(Counters::from(&AgentUsage::default()).hit_rate(), None);
    }

    #[test]
    fn spending_separates_providers_and_does_not_assign_missing_identity() {
        let mut ledger = Spending::default();
        for provider in [Some("a"), Some("b"), None, Some("a")] {
            ledger.record(&AgentUsage {
                cost: Some(0.25),
                response: provider.map(|id| {
                    Box::new(crate::agent_protocol::ResponseContext {
                        provider: id.into(),
                        model: "one".into(),
                        ..Default::default()
                    })
                }),
                ..Default::default()
            });
        }
        assert_eq!(
            ledger.models,
            [
                ("a".into(), "one".into(), 0.5),
                ("b".into(), "one".into(), 0.25)
            ]
        );
        assert_eq!(ledger.other, 0.25);
    }
}
