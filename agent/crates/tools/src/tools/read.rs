//! Mirrors `packages/agent/src/harness/tools/read.ts` — the built-in `read`
//! `AgentTool`. Reads a file (text or image), applies head-truncation with a
//! continuation hint, and detects supported image MIME types. An optional
//! `ReadImageProcessor` seam supports resize/convert implementations; without
//! one, BMP images yield an omitted notice and other formats are inlined.

use std::sync::Arc;

use agent::agent_tool::AgentTool;
use agent::error::AgentError;
use agent::types::{AgentToolResult, TextContentOrImage, ToolResultPartial};
use ai::types::{
    ConstrainedSamplingConfig, ConstrainedStrictness, ImageContent, ImageContentType, Tool,
};
use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::env::{ExecutionEnv, ReadToolFile};
use crate::file_io::{
    resolve_client_path, FileIOOperation, FileIOReadRange, FileIORouter, FileIOSnapshot,
};
use crate::image::{detect_supported_image_mime_type, encode_base64};
use crate::path_utils::resolve_read_tool_path;
use crate::tools::tool_context::ExecutionToolContext;
use crate::truncate::{
    format_size, truncate_head, TruncationOptions, TruncationResult, DEFAULT_MAX_BYTES,
    DEFAULT_MAX_LINES,
};
/// Input for the read tool. Mirrors TS `ReadToolInput`. `offset` is 1-indexed.
#[derive(Debug, Clone, JsonSchema, Deserialize)]
pub struct ReadInput {
    /// Path to the file to read (relative or absolute).
    pub path: String,
    /// Line number to start reading from (1-indexed).
    #[serde(default)]
    pub offset: Option<u32>,
    /// Maximum number of lines to read.
    #[serde(default)]
    pub limit: Option<u32>,
    /// Return the content even when this conversation has already been given a
    /// byte-identical copy of it. A host-side read cache uses this to answer a
    /// repeat with "unchanged since turn N" instead of the body; `true` opts out
    /// (`src/token_efficiency/README.md`).
    #[serde(default)]
    pub fresh: Option<bool>,
}

/// Structured details for the read tool. Mirrors TS `ReadToolDetails`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ReadToolDetails {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncation: Option<TruncationResult>,
}

/// Options for `create_read_tool`. Mirrors TS `ReadToolOptions`.
pub struct ReadToolOptions {
    /// Whether an injected image processor should resize images. Default true.
    pub auto_resize_images: bool,
    /// Optional image conversion/resizing implementation.
    pub image_processor: Option<Arc<dyn ReadImageProcessor>>,
}

impl Clone for ReadToolOptions {
    fn clone(&self) -> Self {
        Self {
            auto_resize_images: self.auto_resize_images,
            image_processor: self.image_processor.clone(),
        }
    }
}

impl std::fmt::Debug for ReadToolOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadToolOptions")
            .field("auto_resize_images", &self.auto_resize_images)
            .field("image_processor", &self.image_processor.is_some())
            .finish()
    }
}

impl Default for ReadToolOptions {
    fn default() -> Self {
        Self {
            auto_resize_images: true,
            image_processor: None,
        }
    }
}

/// Optional image-conversion seam. Mirrors TS `ReadImageProcessor`.
pub trait ReadImageProcessor: Send + Sync {
    fn process(
        &self,
        bytes: &[u8],
        mime_type: &str,
        auto_resize: bool,
    ) -> Result<ProcessedImage, String>;
}

/// Result of a successful [`ReadImageProcessor::process`].
pub struct ProcessedImage {
    pub data: String,
    pub mime_type: String,
    pub hints: Vec<String>,
}

/// The built-in `read` tool. Holds an `Arc<dyn ExecutionEnv>` (read-only view)
/// and an optional image processor.
pub struct ReadTool {
    schema: Tool,
    env: Arc<dyn ExecutionEnv>,
    file_io: Option<Arc<FileIORouter>>,
    options: ReadToolOptions,
    image_processor: Option<Arc<dyn ReadImageProcessor>>,
}

impl ReadTool {
    fn schema() -> Tool {
        let params = schemars::schema_for!(ReadInput);
        Tool {
            name: "read".to_string(),
            description: format!(
                "Read the contents of a file. Supports text files and images (jpg, png, gif, webp, bmp). \
                 Images are sent as attachments. For text files, output is truncated to {DEFAULT_MAX_LINES} \
                 lines or {kb}KB (whichever is hit first). Use offset/limit for large files. When you need \
                 the full file, continue with offset until complete.",
                kb = DEFAULT_MAX_BYTES / 1024
            ),
            parameters: ai::types::Schema::new(serde_json::to_value(params).unwrap_or_default()),
            constrained_sampling: Some(ConstrainedSamplingConfig::JsonSchema {
                strict: ConstrainedStrictness::Prefer,
            }),
        }
    }
}

/// Build the `read` tool from a context. Mirrors TS `createReadTool`.
pub fn create_read_tool(
    context: &ExecutionToolContext,
    options: Option<ReadToolOptions>,
) -> Arc<dyn AgentTool> {
    let options = options.unwrap_or_default();
    let image_processor = options.image_processor.clone();
    Arc::new(ReadTool {
        schema: ReadTool::schema(),
        env: context.env().clone(),
        file_io: context.file_io().cloned(),
        options,
        image_processor,
    })
}

#[async_trait]
impl AgentTool for ReadTool {
    fn schema(&self) -> &Tool {
        &self.schema
    }
    fn label(&self) -> &str {
        "read"
    }
    fn execution_mode(&self) -> agent::ToolExecutionMode {
        agent::ToolExecutionMode::Parallel
    }

    fn supports_early_argument_preparation(&self) -> bool {
        true
    }

    async fn execute(
        &self,
        _tool_call_id: &str,
        params: serde_json::Value,
        signal: CancellationToken,
        _on_update: Arc<dyn Fn(ToolResultPartial) + Send + Sync>,
    ) -> Result<AgentToolResult, AgentError> {
        let input: ReadInput = serde_json::from_value(params)
            .map_err(|e| AgentError::Validation(format!("read input invalid: {e}")))?;

        if let Some(router) = &self.file_io {
            if let Some(client) = router
                .select(FileIOOperation::Read)
                .await
                .map_err(|e| file_err_to_agent(e.into()))?
            {
                let abs = resolve_client_path(self.env.cwd(), &input.path)
                    .map_err(|e| file_err_to_agent(e.into()))?;
                // Text only: never sniff extensions or fetch host image bytes.
                return client_text_result(&client, &abs, &input, &signal).await;
            }
        }

        let abs = resolve_read_tool_path(&*self.env, &input.path, Some(&signal))
            .await
            .map_err(file_err_to_agent)?;
        let offset = u64::from(input.offset.unwrap_or(1).max(1));
        let max_lines = input
            .limit
            .map_or(DEFAULT_MAX_LINES, |limit| limit as usize)
            .min(DEFAULT_MAX_LINES);
        let bytes = match self
            .env
            .read_tool_file(&abs, offset, max_lines, Some(&signal))
            .await
            .map_err(file_err_to_agent)?
        {
            ReadToolFile::Complete(bytes) => bytes,
            ReadToolFile::Page {
                mut text,
                next_offset,
            } => {
                let details = match next_offset {
                    Some(next) => {
                        if !text.is_empty() {
                            text.push_str("\n\n");
                        }
                        if max_lines == 0 {
                            text.push_str("[Use a positive limit to read lines.]");
                        } else {
                            text.push_str(&format!(
                                "[More lines in file. Use offset={next} to continue.]"
                            ));
                        }
                        serde_json::json!({ "next_offset": next })
                    }
                    None => serde_json::Value::Null,
                };
                return Ok(AgentToolResult {
                    content: vec![TextContentOrImage::text(text)],
                    details,
                    ..Default::default()
                });
            }
            ReadToolFile::OversizedFirstLine => {
                return Ok(AgentToolResult {
                    content: vec![TextContentOrImage::text(format!(
                        "[Line {offset} exceeds the {} display limit. Use offset={} to try the next line.]",
                        format_size(DEFAULT_MAX_BYTES), offset + 1,
                    ))],
                    ..Default::default()
                });
            }
            ReadToolFile::OffsetPastEnd { total_lines } => {
                return Err(AgentError::Tool(format!(
                    "Offset {offset} is beyond end of file ({total_lines} lines total)"
                )));
            }
        };

        // Image path.
        if let Some(mime) = detect_supported_image_mime_type(&bytes) {
            return Ok(image_result(
                mime,
                &bytes,
                &self.options,
                self.image_processor.as_deref(),
            ));
        }

        // Text path.
        let text_content = String::from_utf8_lossy(&bytes);
        let total_file_lines = memchr::memchr_iter(b'\n', text_content.as_bytes()).count() + 1;
        let start_line = input
            .offset
            .map(|o| (o.saturating_sub(1)) as usize)
            .unwrap_or(0);
        let start_line_display = start_line + 1;
        if start_line >= total_file_lines {
            return Err(AgentError::Tool(format!(
                "Offset {} is beyond end of file ({} lines total)",
                input.offset.unwrap_or(1),
                total_file_lines
            )));
        }

        let (selected_content, user_limited_lines) =
            line_window(&text_content, start_line, input.limit, total_file_lines);
        let truncation = truncate_head(selected_content, TruncationOptions::default());
        let (output_text, details): (String, Option<TruncationResult>) = if truncation
            .first_line_exceeds_limit
        {
            let first_line_size = format_size(
                selected_content
                    .split('\n')
                    .next()
                    .unwrap_or_default()
                    .len(),
            );
            (
                format!(
                    "[Line {start_line_display} is {first_line_size}, exceeds {} limit. \
                         Use bash: sed -n '{start_line_display}p' {} | head -c {DEFAULT_MAX_BYTES}]",
                    format_size(DEFAULT_MAX_BYTES),
                    input.path
                ),
                Some(truncation),
            )
        } else if truncation.truncated {
            let end_line_display = start_line_display + truncation.output_lines - 1;
            let next_offset = end_line_display + 1;
            let mut text = truncation.content.clone();
            match truncation.truncated_by {
                Some(crate::truncate::TruncationLimit::Lines) => {
                    text.push_str(&format!(
                        "\n\n[Showing lines {start_line_display}-{end_line_display} of \
                             {total_file_lines}. Use offset={next_offset} to continue.]"
                    ));
                }
                _ => {
                    text.push_str(&format!(
                        "\n\n[Showing lines {start_line_display}-{end_line_display} of \
                             {total_file_lines} ({} limit). Use offset={next_offset} to continue.]",
                        format_size(DEFAULT_MAX_BYTES)
                    ));
                }
            }
            (text, Some(truncation))
        } else if let Some(ull) = user_limited_lines {
            if start_line + ull < total_file_lines {
                let remaining = total_file_lines - (start_line + ull);
                let next_offset = start_line + ull + 1;
                (
                    format!(
                        "{}\n\n[{remaining} more lines in file. Use offset={next_offset} to continue.]",
                        truncation.content
                    ),
                    None,
                )
            } else {
                (truncation.content, None)
            }
        } else {
            (truncation.content, None)
        };

        let details_value = match details {
            Some(t) => serde_json::to_value(ReadToolDetails {
                truncation: Some(t),
            })
            .unwrap_or(serde_json::Value::Null),
            None => serde_json::Value::Null,
        };
        Ok(AgentToolResult {
            content: vec![TextContentOrImage::text(output_text)],
            details: details_value,
            ..Default::default()
        })
    }
}

/// The backend has already applied offset. The sentinel proves only that more
/// content exists; neither its length nor truncation totals are whole-file
/// metadata. EOF (including an offset beyond EOF) is a valid empty range.
async fn client_text_result(
    client: &FileIOSnapshot,
    absolute_path: &str,
    input: &ReadInput,
    signal: &CancellationToken,
) -> Result<AgentToolResult, AgentError> {
    let offset = input.offset.unwrap_or(1).max(1);
    let display_lines = input
        .limit
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_MAX_LINES)
        .min(DEFAULT_MAX_LINES);
    let text = client
        .read_text(
            absolute_path,
            FileIOReadRange::Lines {
                offset_1based: offset,
                limit: display_lines as u32 + 1,
            },
            signal,
        )
        .await
        .map_err(|e| file_err_to_agent(e.into()))?;
    let lines = crate::truncate::split_lines_for_counting(&text);
    let has_sentinel = lines.len() > display_lines;
    let selected = if has_sentinel {
        let selected_lines = &lines[..display_lines];
        let mut selected = selected_lines.join("\n");
        // A final blank source line needs its terminator to remain countable.
        // Otherwise a one-blank-line page becomes empty and never advances.
        if selected_lines.last() == Some(&"") {
            selected.push('\n');
        }
        selected
    } else {
        text
    };
    let truncation = truncate_head(
        &selected,
        TruncationOptions {
            max_lines: Some(display_lines),
            max_bytes: Some(DEFAULT_MAX_BYTES),
        },
    );
    let mut output = truncation.content.clone();
    if truncation.first_line_exceeds_limit {
        output = format!(
            "[Line {offset} exceeds {} display limit. Client text was not displayed.]",
            format_size(DEFAULT_MAX_BYTES)
        );
    } else if has_sentinel || truncation.truncated {
        let next = u64::from(offset) + truncation.output_lines as u64;
        output.push_str(&format!("\n\n[More content may remain; total line count unknown. Use offset={next} to continue.]"));
    }
    // Native TruncationResult.total_lines describes its bounded input, not the
    // client file. Do not serialize it as misleading file metadata.
    Ok(AgentToolResult {
        content: vec![TextContentOrImage::text(output)],
        details: serde_json::Value::Null,
        ..Default::default()
    })
}

/// Build the image-path result, honoring an optional processor. Mirrors the TS
/// image branch.
fn image_result(
    mime: &str,
    bytes: &[u8],
    options: &ReadToolOptions,
    processor: Option<&dyn ReadImageProcessor>,
) -> AgentToolResult {
    if let Some(proc) = processor {
        match proc.process(bytes, mime, options.auto_resize_images) {
            Ok(p) => {
                let hints = if p.hints.is_empty() {
                    String::new()
                } else {
                    format!("\n{}", p.hints.join("\n"))
                };
                return AgentToolResult {
                    content: vec![
                        TextContentOrImage::text(format!(
                            "Read image file [{}]{}",
                            p.mime_type, hints
                        )),
                        TextContentOrImage::Image(ImageContent {
                            kind: ImageContentType,
                            data: p.data.into(),
                            mime_type: p.mime_type,
                        }),
                    ],
                    details: serde_json::Value::Null,
                    ..Default::default()
                };
            }
            Err(message) => {
                return AgentToolResult {
                    content: vec![TextContentOrImage::text(format!(
                        "Read image file [{mime}]\n{message}"
                    ))],
                    details: serde_json::Value::Null,
                    ..Default::default()
                };
            }
        }
    }
    // No processor — BMP is omitted; others are inlined.
    if mime == "image/bmp" {
        return AgentToolResult {
            content: vec![TextContentOrImage::text(
                "Read image file [image/bmp]\n[Image omitted: configure an imageProcessor to convert BMP images.]",
            )],
            details: serde_json::Value::Null,
            ..Default::default()
        };
    }
    AgentToolResult {
        content: vec![
            TextContentOrImage::text(format!("Read image file [{mime}]")),
            TextContentOrImage::Image(ImageContent {
                kind: ImageContentType,
                data: encode_base64(bytes).into(),
                mime_type: mime.to_string(),
            }),
        ],
        details: serde_json::Value::Null,
        ..Default::default()
    }
}

/// Map a `FileError` into an `AgentError::Tool`, mirroring the TS `getOrThrow`
/// surface (the message carries the path + code).
fn file_err_to_agent(e: crate::error::FileError) -> AgentError {
    AgentError::Tool(e.to_string())
}

/// Borrow the selected UTF-8 range. Newline byte boundaries are always valid
/// character boundaries. Keep split('\n') semantics for the trailing empty line.
fn line_window(
    text: &str,
    start: usize,
    limit: Option<u32>,
    total: usize,
) -> (&str, Option<usize>) {
    let offset = if start == 0 {
        0
    } else {
        memchr::memchr_iter(b'\n', text.as_bytes())
            .nth(start - 1)
            .map_or(text.len(), |i| i + 1)
    };
    let tail = &text[offset..];
    let Some(limit) = limit else {
        return (tail, None);
    };
    let count = (limit as usize).min(total - start);
    let end = if count == 0 {
        0
    } else if count == total - start {
        tail.len()
    } else {
        memchr::memchr_iter(b'\n', tail.as_bytes())
            .nth(count - 1)
            .unwrap_or(tail.len())
    };
    (&tail[..end], Some(count))
}

#[test]
fn borrowed_windows_match_split_and_join() {
    for text in ["", "\n", "α\r\nβ\n", "a\n\nb", "🦀"] {
        let lines: Vec<_> = text.split('\n').collect();
        for start in 0..lines.len() {
            for limit in [None, Some(0u32), Some(1), Some(2), Some(u32::MAX)] {
                let (view, count) = line_window(text, start, limit, lines.len());
                let n = (limit.unwrap_or(u32::MAX) as usize).min(lines.len() - start);
                assert_eq!(view, lines[start..start + n].join("\n"));
                assert_eq!(count, limit.map(|_| n));
            }
        }
    }
}
