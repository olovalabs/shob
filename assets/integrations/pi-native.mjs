// hostTools is supplied by the desktop before loading this extension.
async function host(ctx, payload) {
  if (ctx.mode !== "rpc" || !ctx.hasUI || ctx.signal?.aborted) throw Error("Shob is unavailable");
  const response = await ctx.ui.input("shob/native/v1", JSON.stringify(payload), { signal: ctx.signal });
  if (!response || ctx.signal?.aborted) throw Error("Shob cancelled the request");
  const reply = JSON.parse(response);
  if (reply.error) throw Error(reply.error);
  return reply.value;
}

export default function (pi) {
  let inherited;
  pi.on("before_agent_start", async (event, ctx) => {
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
    if (suffix) return { systemPrompt: `${event.systemPrompt}\n\n${suffix}` };
  });
  pi.on("before_provider_request", (_event, ctx) => {
    ctx.ui.setStatus("shob-provider", "request");
  });
  pi.on("tool_call", async (event, ctx) => {
    try {
      await host(ctx, { action: "before", name: event.toolName, input: event.input });
    } catch (error) {
      return { block: true, reason: error.message };
    }
  });
  for (const { name, description, inputSchema } of hostTools) {
    pi.registerTool({ name, label: name, description, parameters: inputSchema,
      async execute(_id, input, _signal, _update, ctx) {
        const content = await host(ctx, { action: "execute", name, input });
        return { content, terminate: name === "propose_plan" };
      }
    });
  }
  // The desktop verifies this command before sending the first prompt.
  pi.registerCommand("shob-native-v1", {
    handler: async (_args, ctx) => ctx.ui.notify("Shob desktop integration is active.")
  });
}
