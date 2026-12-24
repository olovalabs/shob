import { expect, test } from "bun:test";
import { encodeBase64Url } from "@shob/wire";
import type { AgentSession, AgentSessionEvent } from "../session/agent-session";
import type { SessionEntry } from "../session/session-entries";
import { DesktopHost, type HostSocket } from "./desktop-host";
import { COLLAB_PROTO, type CollabFrame, type EncodedFrame } from "./protocol";

const writeToken = new Uint8Array(16).fill(15);
const hello = { t: "hello", proto: COLLAB_PROTO, name: "Guest", writeToken: encodeBase64Url(writeToken) } as const;
const prompt = { t: "prompt", text: "Review these changes" } as const;

function fixture(interactive = false) {
	let id = "chat";
	let listener: ((event: AgentSessionEvent) => void) | undefined;
	const messages: CollabFrame[] = [];
	const notices: string[] = [];
	const original: string[] = [];
	const manager = {
		getSessionId: () => id,
		getCwd: () => "/project",
		onEntryAppended: (entry: SessionEntry) => { original.push(entry.id); },
		snapshotForReplication: () => ({
			header: { type: "session", id, timestamp: "now", cwd: "/project", providerPromptCacheKey: "PRIVATE" },
			entries: [
				{ type: "credential_pin", id: "a", hash: "PRIVATE" },
				{ type: "message", id: "b", message: { role: "user", content: "Hello" } },
				{ type: "custom", id: "c", data: "PRIVATE" },
			],
		}),
	};
	const previous = manager.onEntryAppended;
	const session = {
		sessionManager: manager,
		subscribe(callback: (event: AgentSessionEvent) => void) {
			listener = callback;
			return () => { listener = undefined; };
		},
	} as unknown as AgentSession;
	function send(frame: CollabFrame | EncodedFrame) {
		messages.push(typeof frame === "string" ? JSON.parse(frame) : frame);
		return true;
	}
	let open = false;
	const socket: HostSocket = {
		get isOpen() { return open; },
		connect() { open = true; socket.onOpen?.(); },
		close() { open = false; },
		isAdmitting: () => open,
		send,
		sendLatest: (_key, frame) => send(frame),
		sendBatch(frames) {
			for (const frame of frames) send(frame);
			return true;
		},
	};
	const host = new DesktopHost(session, socket, "Host", interactive ? writeToken : undefined,
		message => notices.push(message), reason => notices.push(reason));
	host.start();
	return {
		host, socket, messages, notices, manager, previous, original,
		receive: (frame: CollabFrame, peer = 1) => socket.onFrame?.(frame, peer),
		switchChat() { id = "next"; listener?.({ type: "notice", level: "info", message: "other conversation" }); },
		get subscribed() { return !!listener; },
	};
}

test("view rooms never accept prompts, even if a guest supplies a token; only wire-visible history is replicated", () => {
	const f = fixture();
	try {
		f.receive(hello);
		expect(f.messages[0]).toMatchObject({ t: "welcome", entryCount: 1, readOnly: true });
		expect(f.messages[1]).toMatchObject({ t: "snapshot-chunk", final: true, entries: [{ id: "b" }] });
		expect(JSON.stringify(f.messages)).not.toContain("PRIVATE");
		f.receive(prompt);
		expect(f.host.requests).toEqual([]);
		expect(f.messages.at(-1)).toMatchObject({ t: "error", message: "View-only access." });
	} finally { f.host.close("done"); }
});

test("only token holders may request plain text; approval cannot be replayed or replaced while reviewing", () => {
	const f = fixture(true);
	try {
		f.receive(prompt);
		f.receive({ ...hello, writeToken: encodeBase64Url(new Uint8Array(16)) });
		f.receive(prompt);
		f.receive(hello, 2);
		for (const text of [" /share", "!rm", "x".repeat(4097)]) f.receive({ ...prompt, text }, 2);
		f.receive({ t: "abort" }, 2);
		expect(f.host.requests).toEqual([]);
		f.receive(prompt, 2);
		const request = f.host.requests[0]!;
		f.receive({ ...prompt, text: "replacement" }, 2);
		expect(f.host.resolve(request.id, true)?.text).toBe(prompt.text);
		expect(f.host.resolve(request.id, true)).toBeUndefined();
		f.receive(prompt, 2);
		const pending = f.host.requests[0]!;
		f.socket.onControl?.({ t: "peer-left", peer: 2 });
		expect(f.host.resolve(pending.id, true)).toBeUndefined();
	} finally { f.host.close("done"); }
});

test("session changes revoke the room before the next chat event and restore the previous observer", () => {
	const f = fixture(true);
	try {
		f.receive(hello);
		f.receive(prompt);
		f.manager.onEntryAppended({ type: "thinking_level_change", id: "new", parentId: null, timestamp: "now" });
		expect(f.original).toEqual(["new"]);
		expect(f.messages.at(-1)).toMatchObject({ t: "entry", entry: { id: "new" } });
		f.switchChat();
		expect(f.host.open).toBe(false);
		expect(f.host.requests).toEqual([]);
		expect(f.subscribed).toBe(false);
		expect(f.manager.onEntryAppended).toBe(f.previous);
		expect(JSON.stringify(f.messages)).not.toContain("other conversation");
	} finally { f.host.close("done"); }
});
