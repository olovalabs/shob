import { createCodemodeExtension } from "@earendil-works/pi-coding-agent";

const marker = "shob/tool-permission/v1";

export default function (pi) {
  createCodemodeExtension({ mode: "only", models: false })(pi);

  pi.on("before_agent_start", (event) => {
    event.systemPromptOptions.sections.shob_exact_edits =
      "For tools.edit, read the current file first and use the exact existing text, including whitespace. " +
      "Prefer reading and computing the exact replacement in the same script. If an edit reports a mismatch, re-read the file and build a new edit; do not repeat the same arguments. " +
      "Return shell output as text(result.output) when printing a tools.bash result, not the whole object.";
  });

  pi.on("tool_call", async (event, ctx) => {
    if (event.toolName === "codemode" && !event.parentToolCallId) return;
    if (!event.parentToolCallId) {
      return { block: true, reason: "Call workspace tools through codemode in Shob" };
    }
    try {
      if (ctx.mode === "rpc" && ctx.hasUI && !ctx.signal?.aborted) {
        const input = JSON.stringify(event.input);
        const detail = input.length > 2048 ? `${input.slice(0, 2047)}…` : input;
        const message = JSON.stringify({ id: event.toolCallId, name: event.toolName, detail });
        if (await ctx.ui.confirm(marker, message, { signal: ctx.signal }) && !ctx.signal?.aborted) {
          return;
        }
      }
    } catch {
      // An unavailable approval UI must not let a tool run.
    }
    return { block: true, reason: "Tool call not approved in Shob" };
  });

  pi.registerCommand("shob-tool-permission-v1", { handler: async () => {} });
}
