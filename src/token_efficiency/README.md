# Token efficiency layer

A caching and token-reduction layer for Shob's embedded agent chat, built to
reduce prompt spend without hurting task success.

| Document | Contents |
| --- | --- |
| [1. Reference analysis](01-reference-analysis.md) | What oh-my-pi and opencode do, with file citations, and what Shob already had |
| [2. Design](02-design.md) | Architecture, cache keys, invalidation rules, configuration |
| [3. Token savings](03-token-savings.md) | Measured before/after benchmark, per-feature attribution, projections |
| [4. Tradeoffs](04-tradeoffs.md) | Risks, costs, the `agent/` diff, what is not done |

## The short version

| Feature | What it does | Where |
| --- | --- | --- |
| Read dedupe | A re-read of unchanged bytes becomes `[unchanged since turn N]` | `src/token_efficiency/cache.rs` |
| Search dedupe | `grep`/`find`/`ls` always run. An identical complete result can refer back to the earlier turn. | `src/token_efficiency/cache.rs`, `hooks.rs` |
| Anchor edits | `edit` accepts `PUT n.==m:` against a hashed line snapshot instead of retyped `oldText` | `src/token_efficiency/anchors.rs` |
| Output minimization | Repeated/blank/noise lines collapse in `bash`/`grep`/`find`/`ls` output | `src/token_efficiency/minimize.rs` |
| Prompt-prefix guard | Detects a volatile system prompt or reordered tools, which silently invalidate the provider cache | `src/token_efficiency/prefix.rs` |
| Measurement | Per-turn input/output/cache tokens and cache hit rate, as JSONL | `src/token_efficiency/metrics.rs` |

Set `"fresh": true` on a read or search to request the full tool result again.

## Try it

```bash
cargo run -- token-bench                 # the before/after table
cargo run -- token-bench --out out.md    # write it to a file
cargo test token_efficiency              # hits, misses, invalidation
SHOB_TOKEN_EFFICIENCY=0 cargo run        # run with the layer off
```

## Two invariants worth knowing before changing anything

1. Only successful, complete results of the same request qualify. File
   timestamps never determine whether a result is unchanged.
2. The prior result must still be present in full in the conversation. A
   compacted preview, a child agent's read or an internal Codemode call is not
   a substitute for a result the model actually received.
