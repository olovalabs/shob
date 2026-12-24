import { timingSafeEqual } from "node:crypto";
import { decodeBase64Url } from "@shob/wire";
import type { AgentSession } from "../session/agent-session";
import type { SessionEntry } from "../session/session-entries";
import {
	COLLAB_PROTO, type CollabFrame, type CollabParticipant, type CollabSessionState, type EncodedFrame,
	encodeEntryFrame, encodeEventFrame, encodeFrame, encodeSnapshotChunk,
} from "./protocol";
import type { CollabSocket } from "./relay-client";
import { type ReplicatedEntry, serializeReplicatedEntry, serializeReplicatedEvent } from "./replication-shrink";

export type HostSocket = Pick<CollabSocket, "onOpen" | "onClose" | "onControl" | "onFrame" | "onPeerOverload" |
	"connect" | "close" | "isOpen" | "isAdmitting" | "send" | "sendLatest" | "sendBatch">;

type Request = { id: string; name: string; text: string; followUp: boolean };
const MAX_PEERS = 8;
const MAX_SNAPSHOT_BYTES = 16 * 1024 * 1024;
const CHUNK_BYTES = 256 * 1024;

function visibleEntry(entry: SessionEntry): entry is ReplicatedEntry {
	switch (entry.type) {
		case "message":
			return ["user", "developer", "assistant", "toolResult"].includes(entry.message.role);
		case "custom_message": return entry.display;
		case "compaction":
		case "branch_summary":
		case "model_change":
		case "thinking_level_change": return true;
		default: return false;
	}
}

function displayName(name: string): string {
	return name.replace(/[\p{Cc}\p{Cf}]/gu, "").trim().slice(0, 48) || "Guest";
}

/** The relay carries session data only. Guest input must go through the native host's
 * review and ordinary turn admission, never session.prompt or the approval channel. */
export class DesktopHost {
	readonly #peers = new Map<number, CollabParticipant>();
	readonly #pending = new Map<number, Request>();
	readonly #sessionId: string;
	#unsubscribe?: () => void;
	#deadline?: NodeJS.Timeout;
	#closed = false;

	constructor(
		private readonly session: AgentSession,
		private readonly socket: HostSocket,
		private readonly hostName: string,
		private readonly writeToken: Uint8Array | undefined,
		private readonly notify: (message: string) => void,
		private readonly ended: (reason: string) => void,
	) {
		this.#sessionId = session.sessionManager.getSessionId();
	}

	get open() { return !this.#closed && this.socket.isOpen; }
	get guests() { return this.#peers.size; }
	get requests() { return Array.from(this.#pending.values()); }

	start(): void {
		const { socket, session } = this;
		this.#deadline = setTimeout(() => this.close("Relay connection timed out."), 15_000);
		socket.onClose = () => this.close("Relay disconnected. Start a new room to share again.");
		socket.onOpen = () => {
			if (!this.#current()) return;
			clearTimeout(this.#deadline);
			this.#deadline = setTimeout(() => this.close("The one-hour collaboration limit was reached."), 3_600_000);
			const manager = session.sessionManager;
			const previous = manager.onEntryAppended;
			const append = (entry: SessionEntry) => {
				previous?.(entry);
				if (this.#current() && this.guests && visibleEntry(entry)) socket.send(encodeEntryFrame(serializeReplicatedEntry(entry).json));
			};
			manager.onEntryAppended = append;
			const unsubscribe = session.subscribe(event => {
				if (!this.#current() || !this.guests) return;
				switch (event.type) {
					case "message_start":
					case "message_update":
					case "message_end":
						if (!["user", "developer", "assistant", "toolResult"].includes(event.message.role)) return;
						break;
					case "tool_execution_start":
					case "tool_execution_update":
					case "tool_execution_end":
					case "notice":
					case "agent_start":
						break;
					case "agent_end":
						socket.send(encodeEventFrame('{"type":"agent_end"}'));
						this.#broadcastState();
						return;
					default:
						this.#broadcastState();
						return;
				}
				const frame = encodeEventFrame(serializeReplicatedEvent(event).json);
				if (event.type === "message_update") socket.sendLatest("message", frame);
				else {
					socket.send(frame);
					this.#broadcastState();
				}
			});
			this.#unsubscribe = () => {
				if (manager.onEntryAppended === append) manager.onEntryAppended = previous;
				unsubscribe();
			};
			this.notify(`Live ${this.writeToken ? "interactive" : "view-only"} sharing started. Use /collab stop to end it.`);
		};
		socket.onControl = msg => {
			if (msg.t === "peer-left") this.#remove(msg.peer);
		};
		socket.onPeerOverload = peer => {
			this.#remove(peer);
			socket.send({ t: "error", message: "Reconnect to refresh this session.", resync: true }, peer);
		};
		socket.onFrame = (frame, peer) => {
			if (peer > 0 && this.#current() && socket.isOpen && socket.isAdmitting(peer) && frame) this.#receive(frame, peer);
		};
		try {
			socket.connect();
		} catch {
			this.close("Could not connect to the collaboration relay.");
		}
	}

	#current(): boolean {
		if (this.session.sessionManager.getSessionId() !== this.#sessionId) this.close("The session changed.");
		return !this.#closed;
	}

	close(reason: string): void {
		if (this.#closed) return;
		this.#closed = true;
		clearTimeout(this.#deadline);
		this.#unsubscribe?.();
		this.#peers.clear();
		this.#pending.clear();
		this.socket.close();
		this.ended(reason);
	}

	resolve(id: string, accept: boolean): Request | undefined {
		if (!this.#current() || !this.open) return;
		for (const [peer, request] of this.#pending) {
			if (request.id !== id || !this.socket.isAdmitting(peer)) continue;
			this.#pending.delete(peer);
			if (!accept) this.socket.send({ t: "error", message: "The host declined this prompt." }, peer);
			return request;
		}
	}

	#remove(peer: number): void {
		this.#pending.delete(peer);
		if (this.#peers.delete(peer)) this.#broadcastState();
	}

	#state(): CollabSessionState {
		const { session } = this;
		return {
			cwd: session.sessionManager.getCwd(), sessionName: session.sessionName,
			isStreaming: session.isStreaming, isCompacting: session.isCompacting,
			queuedMessageCount: session.queuedMessageCount, thinkingLevel: session.thinkingLevel,
			participants: [{ role: "host", name: this.hostName }, ...this.#peers.values()],
		};
	}

	#broadcastState(): void {
		if (this.guests && this.#current()) this.socket.sendLatest("state", { t: "state", state: this.#state() });
	}

	#receive(frame: CollabFrame, peer: number): void {
		const reject = (message: string) => this.socket.send({ t: "error", message }, peer);
		if (frame.t === "hello") {
			if (frame.proto !== COLLAB_PROTO || typeof frame.name !== "string") return void reject("Incompatible guest.");
			if (this.#peers.has(peer)) return;
			if (this.guests >= MAX_PEERS) return void reject("This room is full.");
			const token = typeof frame.writeToken === "string" && frame.writeToken.length <= 64
				? decodeBase64Url(frame.writeToken) : undefined;
			const readOnly = !this.writeToken || token?.length !== this.writeToken.length || !timingSafeEqual(token, this.writeToken);
			this.#peers.set(peer, { name: displayName(frame.name), role: "guest", readOnly });
			if (!this.#welcome(peer, readOnly)) {
				this.#remove(peer);
				reject("Session too large or relay congested. Try a smaller session.");
			} else this.#broadcastState();
			return;
		}
		const guest = this.#peers.get(peer);
		if (!guest || guest.readOnly) return void reject("View-only access.");
		if (frame.t !== "prompt" || typeof frame.text !== "string" || !frame.text.trim() || frame.text.length > 4096 ||
			frame.images?.length || /^\s*[!/]/.test(frame.text) || /[\u0000\u202a-\u202e\u2066-\u2069]/u.test(frame.text)) {
			return void reject("This host accepts plain-text prompts only (up to 4096 characters). Host approval is required.");
		}
		if (this.#pending.has(peer)) return void reject("Wait for the host to review your previous prompt.");
		this.#pending.set(peer, { id: crypto.randomUUID(), name: guest.name, text: frame.text, followUp: frame.followUp === true });
		this.notify("A guest submitted a prompt. Open /collab to review it before sending.");
	}

	#welcome(peer: number, readOnly: boolean): boolean {
		const { header, entries } = this.session.sessionManager.snapshotForReplication();
		const { type, id, title, timestamp, cwd, version } = header;
		const frames: EncodedFrame[] = [];
		let bytes = 0;
		let entryCount = 0;
		let chunk: string[] = [];
		let size = 0;
		for (const entry of entries) {
			if (!visibleEntry(entry)) continue;
			entryCount++;
			const { json } = serializeReplicatedEntry(entry);
			const length = Buffer.byteLength(json) + 1;
			bytes += length;
			if (bytes > MAX_SNAPSHOT_BYTES) return false;
			if (size && size + length > CHUNK_BYTES) {
				frames.push(encodeSnapshotChunk(chunk, false));
				chunk = [];
				size = 0;
			}
			chunk.push(json);
			size += length;
		}
		frames.unshift(encodeFrame({
			t: "welcome", proto: COLLAB_PROTO, header: { type, id, title, timestamp, cwd, version },
			state: this.#state(), agents: [], entryCount, readOnly,
		}));
		if (entryCount) frames.push(encodeSnapshotChunk(chunk, true));
		return this.socket.sendBatch(frames, peer, bytes + Buffer.byteLength(frames[0]!));
	}
}
