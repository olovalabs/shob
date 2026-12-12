//! Declaration-only views of complete source snapshots. Never parse a truncated page.

use std::fmt::Write;
use std::path::Path;

use agent::error::AgentError;
use tokio_util::sync::CancellationToken;
use tree_sitter::{Language, Node, ParseOptions, Parser};

use crate::truncate::{DEFAULT_MAX_BYTES, DEFAULT_MAX_LINES};

pub(super) const MAX_SOURCE_BYTES: usize = 1024 * 1024;
const MIN_LINES: usize = 100;
const MAX_OUTLINE_BYTES: usize = 16 * 1024;
const MAX_HEADER_CHARS: usize = 200;
const MAX_DEPTH: usize = 16;
static PARSERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub(crate) fn language(path: &Path) -> Option<Language> {
    Some(match path.extension()?.to_str()? {
        "rs" => tree_sitter_rust::LANGUAGE.into(),
        "js" | "jsx" | "mjs" | "cjs" => tree_sitter_javascript::LANGUAGE.into(),
        "ts" | "mts" | "cts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX.into(),
        "py" | "pyi" | "pyw" => tree_sitter_python::LANGUAGE.into(),
        _ => return None,
    })
}

pub(super) async fn analyze(
    bytes: &mut Vec<u8>,
    language: Language,
    symbol: Option<String>,
    raw: bool,
    signal: &CancellationToken,
) -> Result<Option<String>, AgentError> {
    if bytes.len() > MAX_SOURCE_BYTES || memchr::memchr(0, bytes).is_some() {
        return Ok(None);
    }
    let lines = memchr::memchr_iter(b'\n', bytes).count()
        + usize::from(!bytes.is_empty() && !bytes.ends_with(b"\n"));
    if symbol.is_none() && lines < MIN_LINES {
        return Ok(None);
    }
    let permit = tokio::select! {
        biased;
        _ = signal.cancelled() => return Err(AgentError::Tool(crate::FileError::aborted().to_string())),
        permit = PARSERS.acquire() => permit.expect("static semaphore never closes"),
    };
    let input = std::mem::take(bytes);
    let cancel = signal.clone();
    let (input, result) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let result = std::str::from_utf8(&input)
            .ok()
            .map(|source| render(source, language, lines, symbol.as_deref(), raw, &cancel));
        (input, result)
    })
    .await
    .map_err(|e| AgentError::Tool(format!("source analysis failed: {e}")))?;
    *bytes = input;
    crate::env::check_cancel_file(Some(signal), None)
        .map_err(|e| AgentError::Tool(e.to_string()))?;
    result.unwrap_or(Ok(None))
}

fn render(
    source: &str,
    language: Language,
    lines: usize,
    symbol: Option<&str>,
    raw: bool,
    signal: &CancellationToken,
) -> Result<Option<String>, AgentError> {
    let mut parser = Parser::new();
    parser
        .set_language(&language)
        .map_err(|e| AgentError::Tool(e.to_string()))?;
    let mut cancelled = |_: &tree_sitter::ParseState| signal.is_cancelled();
    let Some(tree) = parser.parse_with_options(
        &mut |offset, _| &source.as_bytes()[offset..],
        None,
        Some(ParseOptions::new().progress_callback(&mut cancelled)),
    ) else {
        return Ok(None);
    };
    let mut view = View {
        source,
        symbol,
        raw,
        signal,
        text: String::new(),
        clipped: false,
        selected_lines: 0,
    };
    view.declarations(tree.root_node(), None, 0)?;
    if let Some(name) = symbol {
        if view.text.is_empty() {
            return Err(AgentError::Tool(format!(
                "No declaration named {name} found. Try grep or a line range."
            )));
        }
    } else {
        if view.text.is_empty() {
            return Ok(None);
        }
        let omission = if view.clipped {
            "some declarations, "
        } else {
            ""
        };
        write!(view.text, "[Outline of {lines} lines; {omission}bodies and other lines omitted. Read :12-27,41 or :raw for source.]").unwrap();
    }
    Ok(Some(view.text))
}

struct View<'a> {
    source: &'a str,
    symbol: Option<&'a str>,
    raw: bool,
    signal: &'a CancellationToken,
    text: String,
    clipped: bool,
    selected_lines: usize,
}

impl View<'_> {
    fn declarations(
        &mut self,
        container: Node<'_>,
        enclosing: Option<&str>,
        depth: usize,
    ) -> Result<(), AgentError> {
        if depth > MAX_DEPTH {
            self.clipped = true;
            return Ok(());
        }
        let mut cursor = container.walk();
        for outer in container.named_children(&mut cursor) {
            if self.signal.is_cancelled() || (self.clipped && self.symbol.is_none()) {
                break;
            }
            let node = match outer.kind() {
                "export_statement" => outer.child_by_field_name("declaration").unwrap_or(outer),
                "decorated_definition" => outer.child_by_field_name("definition").unwrap_or(outer),
                "ambient_declaration" | "expression_statement" => {
                    outer.named_child(0).unwrap_or(outer)
                }
                _ => outer,
            };
            let nested = match node.kind() {
                "impl_item"
                | "trait_item"
                | "mod_item"
                | "class_definition"
                | "class_declaration"
                | "abstract_class_declaration"
                | "interface_declaration"
                | "internal_module" => true,
                "function_item"
                | "function_signature_item"
                | "struct_item"
                | "union_item"
                | "enum_item"
                | "type_item"
                | "associated_type"
                | "static_item"
                | "const_item"
                | "macro_definition"
                | "use_declaration"
                | "extern_crate_declaration"
                | "import_statement"
                | "import_from_statement"
                | "future_import_statement"
                | "export_statement"
                | "function_definition"
                | "function_declaration"
                | "generator_function_declaration"
                | "function_signature"
                | "method_definition"
                | "method_signature"
                | "abstract_method_signature"
                | "type_alias_declaration"
                | "enum_declaration"
                | "lexical_declaration"
                | "variable_declaration"
                | "public_field_definition"
                | "field_definition"
                | "assignment" => false,
                _ => continue,
            };
            let binding = if matches!(node.kind(), "lexical_declaration" | "variable_declaration") {
                node.named_child(0).unwrap_or(node)
            } else {
                node
            };
            let body = node.child_by_field_name("body");
            let value = binding
                .child_by_field_name("value")
                .or_else(|| binding.child_by_field_name("right"));
            let hidden = body.or_else(|| value.map(|v| v.child_by_field_name("body").unwrap_or(v)));
            let header_end = if node.kind() == "macro_definition" {
                node.child_by_field_name("name")
                    .map_or(node.end_byte(), |n| n.end_byte())
            } else {
                hidden.map_or(outer.end_byte(), |n| n.start_byte())
            };
            let header = self.source[outer.start_byte()..header_end].trim_end();
            let first = outer.start_position().row + 1;
            let last = outer.end_position().row + 1;
            if let Some(symbol) = self.symbol {
                let matches = |binding: Node<'_>| {
                    binding
                        .child_by_field_name("name")
                        .or_else(|| binding.child_by_field_name("left"))
                        .or_else(|| binding.child_by_field_name("property"))
                        .is_some_and(|n| &self.source[n.byte_range()] == symbol)
                };
                let named = if matches!(node.kind(), "lexical_declaration" | "variable_declaration")
                {
                    node.named_children(&mut node.walk()).any(matches)
                } else {
                    matches(binding)
                };
                if named {
                    let source = &self.source[outer.byte_range()];
                    self.selected_lines += last - first + 1;
                    if !self.text.is_empty() {
                        self.text.push('\n');
                    }
                    if !self.raw {
                        write!(self.text, "[{first}-{last}").unwrap();
                        if let Some(parent) = enclosing {
                            self.text.push_str(" in ");
                            append_header(&mut self.text, parent);
                        }
                        self.text.push_str("]\n");
                    }
                    if self.selected_lines > DEFAULT_MAX_LINES
                        || self.text.len() + source.len() > DEFAULT_MAX_BYTES
                    {
                        return Err(AgentError::Tool(
                            "Symbol exceeds display limit; select narrower line ranges.".into(),
                        ));
                    }
                    self.text.push_str(source);
                    continue;
                }
            } else {
                let before = self.text.len();
                write!(
                    self.text,
                    "{first}-{last} {:indent$}",
                    "",
                    indent = depth * 2
                )
                .unwrap();
                append_header(&mut self.text, header);
                if header_end < outer.end_byte() {
                    self.text.push_str(" …");
                }
                self.text.push('\n');
                if self.text.len() > MAX_OUTLINE_BYTES - 160 {
                    self.text.truncate(before);
                    self.clipped = true;
                    break;
                }
            }
            if let (true, Some(body)) = (nested, body) {
                self.declarations(body, Some(header), depth + 1)?;
            }
        }
        Ok(())
    }
}

fn append_header(out: &mut String, text: &str) {
    let mut space = false;
    for (i, ch) in text.chars().enumerate() {
        if i == MAX_HEADER_CHARS {
            out.push('…');
            break;
        }
        if ch.is_whitespace() {
            space = true;
        } else {
            if space {
                out.push(' ');
                space = false;
            }
            out.push(ch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlines_include_exports_and_methods_but_not_implementations() {
        for (path, source, signature) in [
            (
                "a.js",
                "export const load = () => { return 'secret'; };",
                "export const load = () =>",
            ),
            (
                "a.ts",
                "export class A { load(): string { return 'secret' } }",
                "load(): string",
            ),
            (
                "a.tsx",
                "export function View() { return <div>secret</div> }",
                "export function View()",
            ),
            (
                "a.py",
                "class A:\n    @staticmethod\n    def load():\n        return 'secret'",
                "@staticmethod def load():",
            ),
        ] {
            let text = render(
                source,
                language(Path::new(path)).unwrap(),
                source.lines().count(),
                None,
                false,
                &CancellationToken::new(),
            )
            .unwrap()
            .unwrap();
            assert!(text.contains(signature), "{text}");
            assert!(!text.contains("secret"), "{text}");
        }
    }

    #[test]
    fn clipped_outlines_advertise_missing_declarations() {
        let source = "pub fn example() { let value = 42; }\n".repeat(1000);
        let text = render(
            &source,
            language(Path::new("a.rs")).unwrap(),
            1000,
            None,
            false,
            &CancellationToken::new(),
        )
        .unwrap()
        .unwrap();
        assert!(text.len() <= MAX_OUTLINE_BYTES);
        assert!(text.contains("some declarations"));
    }
}
