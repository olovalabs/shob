#[path = "common/mod.rs"]
mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use agent::{AgentContext, AgentEvent, AgentMessage};
use ai::event_stream::create_assistant_message_event_stream_with_cancellation;
use ai::types::{AssistantMessageEvent, Content, DoneReason, Message, StopReason};
use common::{assistant_text, base_config, run_and_collect, user_message};

#[derive(Clone, Copy, PartialEq, Eq)]
enum First {
    Repeated,
    Exhausted,
    Visible,
    Healthy,
}

async fn run_case(first: First) {
    let mut config = base_config();
    config.model.id = "deepseek-v4.1-flash".into();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let should_recover = matches!(first, First::Repeated | First::Exhausted);
    let runner = agent::stream_fn(move |_, ctx, opts| {
        let attempt = counter.fetch_add(1, Ordering::SeqCst);
        assert!(attempt < 2);
        assert_eq!(ctx.messages.len(), 1 + attempt);
        if attempt == 1 {
            assert!(should_recover);
            assert!(matches!(ctx.messages.last(), Some(Message::User(_))));
        }
        let (mut producer, stream) =
            create_assistant_message_event_stream_with_cancellation(&opts.signal);
        tokio::spawn(async move {
            let mut message = assistant_text("fixed", StopReason::Stop);
            if attempt == 0 {
                message.content = if first == First::Visible {
                    vec![Content::text("partial user-visible answer")]
                } else {
                    vec![Content::thinking("Check the next source line.")]
                };
                message.usage.reasoning = Some(12);
                message.usage.output = 12;
                message.usage.total_tokens = 12;
            } else {
                message.usage.reasoning = Some(5);
                message.usage.output = 9;
                message.usage.total_tokens = 9;
            }
            let partial = Arc::new(message.clone());
            producer
                .push(AssistantMessageEvent::Start {
                    partial: Arc::clone(&partial),
                })
                .await;
            if attempt == 0 && first == First::Repeated {
                // If the stream is not cut, deliberately complete without an answer.
                for _ in 0..16 {
                    if !producer
                        .push(AssistantMessageEvent::ThinkingDelta {
                            content_index: 0,
                            delta: "The same question remains without any new evidence. ".into(),
                            partial: Arc::clone(&partial),
                        })
                        .await
                    {
                        return;
                    }
                }
            }
            let reason = if attempt == 0 && matches!(first, First::Exhausted | First::Visible) {
                message.stop_reason = StopReason::Length;
                DoneReason::Length
            } else {
                DoneReason::Stop
            };
            producer
                .push(AssistantMessageEvent::Done { reason, message })
                .await;
        });
        stream
    });
    let (events, messages) = run_and_collect(
        vec![user_message("fix the issue")],
        AgentContext::default(),
        config,
        runner,
    )
    .await;
    assert_eq!(
        calls.load(Ordering::SeqCst),
        if should_recover { 2 } else { 1 }
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, AgentEvent::RetryScheduled { .. }))
            .count(),
        usize::from(should_recover)
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                AgentEvent::MessageUpdate {
                    assistant_message_event: AssistantMessageEvent::Start { .. },
                    ..
                }
            ))
            .count(),
        usize::from(should_recover),
        "clients must have a restart boundary without reopening the logical message",
    );
    assert_eq!(messages.len(), 2, "continuation must not enter history");
    let AgentMessage::Assistant(final_answer) = &messages[1] else {
        panic!("expected the assistant result");
    };
    if should_recover {
        assert_eq!(final_answer.content, [Content::text("fixed")]);
        assert_eq!(final_answer.usage.output, 21);
        assert_eq!(final_answer.usage.reasoning, Some(17));
    }
}

#[tokio::test]
async fn resumes_a_streaming_loop_before_it_finishes() {
    run_case(First::Repeated).await;
}

#[tokio::test]
async fn resumes_reasoning_only_exhaustion_without_replaying_the_attempt() {
    run_case(First::Exhausted).await;
}

#[tokio::test]
async fn does_not_retry_visible_or_normal_responses() {
    run_case(First::Visible).await;
    run_case(First::Healthy).await;
}
