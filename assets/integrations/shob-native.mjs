// hostTools is supplied by the desktop before loading this extension.
async function host(ctx, payload, signal = ctx.signal) {
  if (ctx.mode !== "rpc" || !ctx.hasUI) throw Error("Shob is unavailable");
  signal?.throwIfAborted();
  if (ctx.agent?.kind === "sub") {
    payload.agentId = ctx.agent.id;
    payload.cwd = ctx.cwd;
  }
  const response = await ctx.ui.input("shob/native/v1", JSON.stringify(payload), { signal });
  if (!response || signal?.aborted) throw Error("Shob cancelled the request");
  const reply = JSON.parse(response);
  if (reply.error) throw Error(reply.error);
  if (!Object.hasOwn(reply, "value")) throw Error("Invalid Shob response");
  return reply.value;
}

export default function (pi) {
  let inherited;
  pi.on("before_agent_start", async (event, ctx) => {
    // Only the root owns desktop history, prompt suffixes and thinking overrides.
    if (ctx.agent?.kind === "sub") return;
    const { suffix, level, thinkingRpc } = await host(ctx, { action: "start" });
    if (thinkingRpc) {
      inherited = undefined;
    } else if (level) {
      inherited ??= pi.getThinkingLevel();
      pi.setThinkingLevel(level);
    } else if (inherited) {
      pi.setThinkingLevel(inherited);
      inherited = undefined;
    }
    const identity = "You are Shob. When asked your name or agent identity, answer Shob, not OMP or Pi.";
    const instructions = suffix ? [suffix, identity] : [identity];
    const tools = pi.getActiveTools();
    if (tools.includes("todo")) {
      instructions.push("Shob shows todo updates live. For multi-step work, use todo with short, concrete steps, group related steps into named phases, and update progress as work happens. Mark steps complete only after verifying the outcome. Skip the checklist for simple requests.");
    }
    if (tools.includes("task")) {
      instructions.push("Shob shows each task worker by name and activity. When independent work benefits from parallelism, use short distinct worker names, put shared constraints in context, and give each worker a specific outcome and non-overlapping scope. Integrate and verify results before reporting success.");
    }
    return { systemPrompt: Array.isArray(event.systemPrompt)
      ? [...event.systemPrompt, ...instructions]
      : [event.systemPrompt, ...instructions].join("\n\n") };
  });
  pi.on("before_provider_request", (_event, ctx) => {
    if (ctx.agent?.kind !== "sub") ctx.ui.setStatus("shob-provider", "request");
  });
  pi.on("tool_call", async (event, ctx) => {
    try {
      if ((event.toolName === "bash" || event.toolName === "powershell") && event.input.timeout == null) {
        event.input.timeout = 600;
      }
      await host(ctx, {
        action: "before", toolCallId: event.toolCallId, parentToolCallId: event.parentToolCallId,
        name: event.toolName, input: event.input
      });
    } catch (error) {
      return { block: true, reason: error.message };
    }
  });
  for (const { name, description, inputSchema } of hostTools) {
    pi.registerTool({ name, label: name, description, parameters: inputSchema, loadMode: "essential",
      async execute(toolCallId, input, signal, onUpdate, ctx) {
        const abort = signal && ctx.signal && signal !== ctx.signal
          ? AbortSignal.any([signal, ctx.signal]) : signal ?? ctx.signal;
        abort?.throwIfAborted();
        if (name === "shob_thread" && input.action === "wait") {
          onUpdate?.({ content: [{ type: "text", text: "Waiting for the delegated thread…" }], details: undefined });
        }
        const content = await host(ctx, { action: "execute", toolCallId, name, input }, abort);
        return { content, details: undefined, terminate: name === "propose_plan" };
      }
    });
  }
  // The desktop verifies this command before sending the first prompt.
  pi.registerCommand("shob-native-v1", {
    handler: async (_args, ctx) => ctx.ui.notify("Shob desktop integration is active.")
  });
}
