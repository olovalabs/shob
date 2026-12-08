import { createCodemodeExtension } from "@earendil-works/pi-coding-agent";

const marker = "shob/tool-permission/v1";

export default function (pi) {
  createCodemodeExtension({ mode: "only", models: false })(pi);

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
