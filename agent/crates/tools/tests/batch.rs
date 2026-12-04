use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use agent::agent_tool::AgentTool;
use agent::error::AgentError;
use agent::types::{AgentToolResult, TextContentOrImage, ToolExecutionMode, ToolResultPartial};
use ai::types::{Schema, Tool};
use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

struct ConcurrentRead {
    schema: Tool,
    release: Notify,
    release_first: Notify,
    started: AtomicUsize,
}

impl ConcurrentRead {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            schema: Tool {
                name: "read".into(),
                description: String::new(),
                parameters: Schema::new(
                    json!({"type":"object", "properties":{"index":{"type":"integer"}}, "required":["index"]}),
                ),
                constrained_sampling: None,
            },
            release: Notify::new(),
            release_first: Notify::new(),
            started: AtomicUsize::new(0),
        })
    }
}

#[async_trait]
impl AgentTool for ConcurrentRead {
    fn schema(&self) -> &Tool {
        &self.schema
    }
    fn label(&self) -> &str {
        "read"
    }
    fn execution_mode(&self) -> ToolExecutionMode {
        ToolExecutionMode::Parallel
    }
    async fn execute(
        &self,
        _: &str,
        arguments: Value,
        _: CancellationToken,
        _: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        self.started.fetch_add(1, Ordering::Relaxed);
        let index = arguments["index"].as_u64().unwrap();
        if index == 0 {
            self.release_first.notified().await;
        } else if index < 4 {
            self.release.notified().await;
        }
        let result = AgentToolResult {
            content: vec![TextContentOrImage::text(format!("file-{index}"))],
            details: json!({"source": index}),
            ..Default::default()
        };
        if index == 2 {
            Err(AgentError::StructuredTool(Box::new(result)))
        } else {
            Ok(result)
        }
    }
}

#[tokio::test]
async fn overlaps_independent_reads_preserving_order_and_structured_failures() {
    let read = ConcurrentRead::new();
    let metrics = Arc::new(tools::metrics::ToolMetrics::default());
    let measured = tools::metrics::measure_tool(read.clone(), metrics.clone());
    let batch = tools::metrics::measure_tool(tools::create_batch_tool(vec![measured]), metrics);
    let calls: Vec<Value> = (0..5)
        .map(|index| json!({"tool":"read", "index":index}))
        .collect();
    let progress = Arc::new(std::sync::Mutex::new(None));
    let execution = batch.execute(
        "batch-1",
        json!({"calls":calls}),
        CancellationToken::new(),
        Arc::new({
            let progress = Arc::clone(&progress);
            move |result| {
                let TextContentOrImage::Text(text) = &result.content[0] else {
                    panic!("text progress")
                };
                *progress.lock().unwrap() = Some(text.text.clone());
            }
        }),
    );
    tokio::pin!(execution);
    assert!(futures::poll!(&mut execution).is_pending());
    assert_eq!(read.started.load(Ordering::Relaxed), 4);
    read.release.notify_waiters();
    assert!(futures::poll!(&mut execution).is_pending());
    assert_eq!(read.started.load(Ordering::Relaxed), 5);
    let partial: Vec<Value> =
        serde_json::from_str(progress.lock().unwrap().as_deref().unwrap()).unwrap();
    assert_eq!(partial.len(), 4);
    assert!(partial.iter().all(|item| item["index"] != 0));
    read.release_first.notify_one();
    let result = execution.await.unwrap();
    let TextContentOrImage::Text(text) = &result.content[0] else {
        panic!("text result")
    };
    let items: Vec<Value> = serde_json::from_str(&text.text).unwrap();
    assert_eq!(read.started.load(Ordering::Relaxed), 5);
    assert_eq!(items.len(), 5);
    for (index, item) in items.iter().enumerate() {
        assert_eq!(
            item["result"]["content"][0]["text"],
            format!("file-{index}")
        );
        assert_eq!(item["is_error"], index == 2);
        assert_eq!(item["result"]["details"]["source"], index);
        assert_eq!(
            item["result"]["details"]["performance"]["displayed_text_bytes"],
            6
        );
    }
    assert_eq!(result.details["performance"]["session_executions"], 6);
}

#[tokio::test]
async fn mixed_batch_keeps_valid_reads_and_never_executes_shell() {
    let read = ConcurrentRead::new();
    let mut shell = ConcurrentRead::new();
    Arc::get_mut(&mut shell).unwrap().schema.name = "bash".into();
    let batch = tools::metrics::measure_tool(
        tools::create_batch_tool(vec![read.clone(), shell.clone()]),
        Arc::new(tools::metrics::ToolMetrics::default()),
    );
    let call: ai::types::ToolCall = serde_json::from_value(json!({
        "id":"mixed", "name":"batch", "arguments":{"calls":[
            {"tool":"read","index":4},
            {"tool":"bash","index":6},
            {"tool":"read"},
            {"tool":"read","index":5},
            {"tool":"grep","pattern":"disabled"},
            null
        ]}
    }))
    .unwrap();
    assert!(ai::validate_tool_arguments(batch.schema(), &call).is_err());
    let arguments = ai::validate_tool_arguments(batch.validation_schema(), &call).unwrap();
    let result = batch
        .execute(
            &call.id,
            arguments,
            CancellationToken::new(),
            Arc::new(|_| {}),
        )
        .await
        .unwrap();
    assert_eq!(shell.started.load(Ordering::Relaxed), 0);
    let TextContentOrImage::Text(text) = &result.content[0] else {
        panic!("text result")
    };
    let items: Vec<Value> = serde_json::from_str(&text.text).unwrap();
    assert_eq!(read.started.load(Ordering::Relaxed), 2);
    assert_eq!(items[0]["result"]["content"][0]["text"], "file-4");
    assert_eq!(items[1]["tool"], "bash");
    assert_eq!(items[1]["is_error"], true);
    assert_eq!(items[1]["skipped"], true);
    assert!(items[1]["error"].as_str().unwrap().contains("standalone"));
    assert_eq!(items[2]["is_error"], true);
    assert_eq!(items[3]["result"]["content"][0]["text"], "file-5");
    assert!(items[4]["error"]
        .as_str()
        .unwrap()
        .contains("Enabled batch tools: read"));
    assert!(items[5]["error"]
        .as_str()
        .unwrap()
        .contains("expected a call object"));
}

#[tokio::test]
async fn rejects_invalid_batch_envelopes_before_starting_any_child() {
    let read = ConcurrentRead::new();
    let batch = tools::create_batch_tool(vec![read.clone()]);
    for calls in [
        json!(null),
        json!([]),
        json!((0..=tools::tools::batch::MAX_CALLS)
            .map(|index| json!({"tool":"read","index":index}))
            .collect::<Vec<_>>()),
    ] {
        let result = batch
            .execute(
                "invalid",
                json!({"calls": calls}),
                CancellationToken::new(),
                Arc::new(|_| {}),
            )
            .await;
        assert!(matches!(result, Err(AgentError::Validation(_))));
        assert_eq!(read.started.load(Ordering::Relaxed), 0);
    }
}

#[tokio::test]
async fn oversized_item_is_an_explicit_failure_not_a_truncated_success() {
    let env = Arc::new(tools::InMemoryExecutionEnv::new());
    env.seed_file(
        "/image.png",
        [
            b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".as_slice(),
            &vec![0; 200_000],
        ]
        .concat(),
    )
    .await;
    let context = tools::ExecutionToolContext::new(env, None);
    let batch = tools::create_batch_tool(vec![tools::create_read_tool(&context, None)]);
    let result = batch
        .execute(
            "large",
            json!({"calls":[{"tool":"read","path":"/image.png"}]}),
            CancellationToken::new(),
            Arc::new(|_| {}),
        )
        .await
        .unwrap();
    let TextContentOrImage::Text(text) = &result.content[0] else {
        panic!("text result")
    };
    let items: Vec<Value> = serde_json::from_str(&text.text).unwrap();
    assert_eq!(items[0]["is_error"], true);
    assert!(items[0]["error"].as_str().unwrap().contains("standalone"));
}

#[tokio::test]
async fn flat_calls_pass_provider_validation_and_read_the_requested_files() {
    use tools::FileSystem;

    let env = Arc::new(tools::InMemoryExecutionEnv::new());
    for (path, contents) in [
        ("/package.json", "{\"name\":\"batch-fixture\"}"),
        ("/nuxt.config.ts", "export default defineNuxtConfig({})"),
        ("/README.md", "# Fixture project"),
        ("/app/about.vue", "<template>About</template>"),
        ("/app/page.vue", "<template>fixture page</template>"),
    ] {
        env.seed_file(path, contents.as_bytes().to_vec()).await;
    }
    env.create_dir("/app", true, None).await.unwrap();
    let context = tools::ExecutionToolContext::new(env, None);
    let batch = tools::create_batch_tool(vec![
        tools::create_read_tool(&context, None),
        tools::create_ls_tool(&context, None),
        tools::create_grep_tool(&context, None),
    ]);
    let validator = jsonschema::JSONSchema::compile(&batch.schema().parameters.0).unwrap();
    for (input, expected) in [
        (
            json!({"calls": [
                {"tool":"read","path":"package.json"},
                {"tool":"read","path":"nuxt.config.ts"},
                {"path":"README.md","tool":"read"},
                {"tool":"read","path":"app/page.vue"},
                {"tool":"read","path":"app/about.vue"},
                {"path":"app","tool":"ls"}
            ]}),
            vec![
                "batch-fixture",
                "defineNuxtConfig",
                "# Fixture project",
                "<template>fixture page</template>",
                "<template>About</template>",
                "page.vue",
            ],
        ),
        (
            json!({"calls": [{"tool":"grep","pattern":"batch-fixture","mode":"files"}]}),
            vec!["package.json"],
        ),
    ] {
        assert!(validator.is_valid(&input), "{input}");
        let result = batch
            .execute("flat", input, CancellationToken::new(), Arc::new(|_| {}))
            .await
            .unwrap();
        let TextContentOrImage::Text(text) = &result.content[0] else {
            panic!("batch text");
        };
        let items: Vec<Value> = serde_json::from_str(&text.text).unwrap();
        assert_eq!(items.len(), expected.len());
        for (item, expected) in items.iter().zip(expected) {
            assert_eq!(item["is_error"], false, "{item}");
            assert!(item["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains(expected));
        }
    }
    for invalid in [
        json!({"calls": [{"tool":"read"}]}),
        json!({"calls": [{"tool":"grep","pattern":"fixture","mode":"invalid"}]}),
        json!({"calls": [{"tool":"bash","command":"touch unexpected"}]}),
        json!({"calls": [{"tool":"read","arguments":{"path":"package.json"}}]}),
    ] {
        assert!(!validator.is_valid(&invalid), "{invalid}");
    }
}
