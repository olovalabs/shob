import { expect, test } from "bun:test";
import { type AgentMessage, invalidateMessageCache, Tokenizer } from "@shob/agent-core";
import type { AssistantMessage, Model, UserMessage } from "@shob/ai";
import { convertToLlm, INTERRUPTED_THINKING_MESSAGE_TYPE, LIVE_DELEGATION_MESSAGE_TYPE, ReplayHistory } from "./messages";

function users(length = 80): UserMessage[] {
	return Array.from({ length }, (_, timestamp) => ({ role: "user", content: `input ${timestamp}`, timestamp }));
}

function assistant(totalTokens: number): AssistantMessage {
	return {
		role: "assistant", api: "openai-responses", model: "gpt-5", provider: "openai", timestamp: 100,
		content: [{ type: "text", text: "answer" }, { type: "thinking", thinking: "unfinished" }],
		stopReason: "stop",
		usage: {
			input: 0, output: totalTokens, totalTokens, cacheRead: 0, cacheWrite: 0,
			cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
		},
	};
}

test("a rebuilt history reprojects the assistant at a changed boundary and respects the reader", () => {
	const history = new ReplayHistory();
	const messages = [...users(), assistant(1)];
	const marker = { role: "custom", customType: INTERRUPTED_THINKING_MESSAGE_TYPE, content: "quote", display: false, timestamp: 101 } as const;
	const before = convertToLlm(messages, undefined, undefined, history);
	const appended = convertToLlm([...messages, marker], undefined, undefined, history);
	expect(appended.at(-1)?.content).toEqual([{ type: "text", text: "answer" }]);
	expect(before.at(-1)?.content).toHaveLength(2);
	const reader = { api: "openai-responses", provider: "openai", id: "gpt-5", compat: {} } as Model;
	const switched = convertToLlm([...messages, marker], reader, undefined, history);
	expect(switched).toEqual(convertToLlm([...messages, marker], reader));
	expect(switched.length).toBe(before.length + 1);
	expect(convertToLlm([...messages], undefined, undefined, history)).toEqual(before);
});

test("replay restores voice state, handles variable output widths and rewinds on interior changes", () => {
	const history = new ReplayHistory();
	const messages: AgentMessage[] = [...users(), {
		role: "custom", customType: LIVE_DELEGATION_MESSAGE_TYPE, content: "spoken", display: false, timestamp: 81,
	}, assistant(1)];
	convertToLlm(messages, undefined, undefined, history);
	const next = [...messages, ...users(3)];
	const projected = convertToLlm(next, undefined, undefined, history);
	expect(projected).toEqual(convertToLlm([...next]));
	expect(projected.length).toBe(next.length + 1);
	const branch = [...next];
	branch[5] = { role: "user", content: "replacement", timestamp: 5 };
	expect(convertToLlm(branch, undefined, undefined, history)).toEqual(convertToLlm([...branch]));
	const notice: AgentMessage = {
		role: "custom", customType: "example", content: "private", display: false, timestamp: 15,
	};
	branch[15] = notice;
	convertToLlm([...branch], undefined, undefined, history);
	notice.excludeFromContext = true;
	invalidateMessageCache(notice);
	expect(convertToLlm([...branch], undefined, undefined, history)).toEqual(convertToLlm([...branch]));
});

test("token checkpoints follow branches, owner invalidation, streaming, and capacity boundaries", () => {
	const tokenizer = new Tokenizer();
	const check = (messages: AgentMessage[]) => {
		for (const excludeEncryptedReasoning of [false, true]) {
			const options = { excludeEncryptedReasoning };
			const expected = messages.reduce((n, message) => n + tokenizer.countMessage(message, options), 0);
			expect(tokenizer.countMessages(messages, options)).toBe(expected);
		}
	};
	const base = users(256);
	const partial = assistant(0);
	check(base.slice(1));
	check(base);
	check([...base, partial]);
	partial.content = [{ type: "text", text: "stream update".repeat(100) }];
	check([...base, partial]);
	partial.usage.totalTokens = 20;
	check([...base, partial]);
	base[7].content = "changed".repeat(100);
	invalidateMessageCache(base[7]);
	check([...base, partial]);
	check([...base.slice(0, 20), ...base.slice(21), partial]);
	const full = Array<UserMessage>(16_384).fill(base[1]);
	check(full);
	check([...full, partial]);
	check(base);
});
