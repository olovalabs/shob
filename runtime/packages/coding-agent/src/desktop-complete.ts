import { parseArgs } from "node:util";
import { completeSimple } from "@oh-my-pi/pi-ai";
import { presentNarrationAsAnswer } from "@oh-my-pi/pi-ai/utils/narration";
import { sanitizeText } from "@oh-my-pi/pi-utils";
import { cfgOffline } from "./config/auxiliary-model-policy";
import { ModelRegistry } from "./config/model-registry";
import { cfgDisabledProviders } from "./config/model-settings";
import { Settings } from "./config/settings";
import { discoverSessionAuthStorage } from "./session/auth-broker-config";
import { registerLocalInferenceApi } from "./tiny/local-inference-api";

/** A single model call, without an agent, workspace context, extensions, tools or history. */
export async function complete(args: string[]): Promise<void> {
	const { values } = parseArgs({ args, options: { model: { type: "string" }, "system-prompt": { type: "string" } } });
	const selector = values.model;
	const systemPrompt = values["system-prompt"];
	const slash = selector?.indexOf("/") ?? -1;
	if (!selector || slash <= 0 || slash === selector.length - 1 || !systemPrompt) {
		throw new Error("Expected a provider/model and system prompt");
	}
	const provider = selector.slice(0, slash);
	const input = await Bun.stdin.text();
	if (!input.trim()) throw new Error("Empty completion input");
	registerLocalInferenceApi();
	const settings = await Settings.init({ cwd: process.cwd() });
	cfgOffline.override(settings, true);
	if (cfgDisabledProviders.get(settings).includes(provider)) throw new Error("Provider disabled");
	const storage = await discoverSessionAuthStorage(undefined, { settings });
	try {
		const registry = new ModelRegistry(storage, undefined, { settings });
		await registry.createStartupModelCacheHydrator()(new Set([provider]));
		const model = registry.find(provider, selector.slice(slash + 1));
		if (!model) throw new Error("Unknown completion model");
		const result = await completeSimple(
			model,
			{ systemPrompt: [systemPrompt], messages: [{ role: "user", content: input, timestamp: Date.now() }] },
			{ apiKey: registry.resolver(model), disableReasoning: true },
		);
		if (result.stopReason === "error" || result.stopReason === "aborted") throw new Error("Completion failed");
		for (const part of presentNarrationAsAnswer(result).content) {
			if (part.type === "text") process.stdout.write(`${sanitizeText(part.text)}\n`);
		}
	} finally {
		storage.close();
	}
}
