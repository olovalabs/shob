import { expect, test } from "bun:test";
import { CodexInputHistory } from "@shob/natives/context-history";
import { buildResponsesDeltaInput, codexContinuation } from "../openai-shared";
import type { InputItem, RequestBody } from "./request-transformer";

const prompt = { type: "message", role: "user", content: "question" };
const call = { type: "function_call", name: "read", call_id: "c1", arguments: "{}" };
const result = { type: "function_call_output", call_id: "c1", output: "answer" };
const request: RequestBody = { model: "gpt-5", prompt_cache_key: "thread", input: [prompt] };

test("Codex reuses an exact baseline, even with no new items, without relaxing standard Responses", () => {
	const input = [prompt, call];
	expect(codexContinuation(request, [call], { ...request, input })).toEqual({
		reason: "incremental", matchedItems: 2, delta: [],
	});
	expect(buildResponsesDeltaInput(request, [call], { ...request, input })).toBeNull();
	expect(buildResponsesDeltaInput(request, [call], { ...request, input: [...input, result] })).toEqual([result]);
	const delivery: RequestBody = {
		...request,
		client_metadata: { turn: "new" },
		stream_options: { reasoning_summary_delivery: "sequential_cutoff" },
		input: [{ ...prompt, internal_chat_message_metadata_passthrough: { content_item_kinds: ["note"] } }, call, result],
	};
	expect(codexContinuation(request, [{ ...call, id: "id", status: "completed" }], delivery).delta).toEqual([result]);
	expect(buildResponsesDeltaInput(request, [call], delivery)).toBeNull();
});

test("Codex identifies the first changed context property without leaking arbitrary fields", () => {
	for (const [field, value] of Object.entries({
		model: "other", tools: [{ name: "grep" }], instructions: "new", prompt_cache_key: "other",
		prompt_cache_options: { mode: "explicit" }, service_tier: "ultrafast", reasoning: { effort: "high" },
	})) {
		expect(codexContinuation(request, [], { ...request, [field]: value })).toEqual({
			reason: `${field}_changed`, matchedItems: 0,
		});
	}
	expect(codexContinuation(request, [], { ...request, privateField: 1 }).reason).toBe("request_property_changed");
	expect(codexContinuation(request, [], { ...request, service_tier: "priority" }).delta).toEqual([]);
	expect(codexContinuation(undefined, [], request).reason).toBe("no_previous_request");
	expect(codexContinuation(request, undefined, request).reason).toBe("no_previous_response");
});

test("shortened input, rewritten messages and late tool results force a full frame", () => {
	const compare = (input: InputItem[]) => codexContinuation(request, [call, result], { ...request, input });
	expect(compare([prompt])).toEqual({ reason: "input_shortened", matchedItems: 1 });
	expect(compare([{ ...prompt, content: "other" }])).toEqual({ reason: "input_mismatch", matchedItems: 0 });
	expect(compare([prompt, { ...call, call_id: "c2" }, result])).toEqual({ reason: "input_mismatch", matchedItems: 1 });
	expect(compare([prompt, call, { ...result, output: "later" }, prompt])).toEqual({ reason: "input_mismatch", matchedItems: 2 });
});

test("wire diagnostics compare contiguous JSON items only, isolate sessions and discard oversized baselines", () => {
	const history = new CodexInputHistory();
	const observe = (input: unknown[]) => history.observe(JSON.stringify(input));
	const nested = { content: [{ text: '雪, ["]' }] };
	expect(observe([nested, prompt])).toBe(0);
	expect(observe([nested, prompt, call])).toBe(2);
	expect(observe([nested, result, call])).toBe(1);
	expect(new CodexInputHistory().observe(JSON.stringify([nested, result, call]))).toBe(0);
	expect(observe([nested])).toBe(1);
	expect(observe(Array(16_384).fill(prompt))).toBe(0);
	expect(observe(Array(16_385).fill(prompt))).toBe(-1);
	expect(observe([prompt])).toBe(0);
});
