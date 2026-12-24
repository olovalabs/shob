import { isLocalRelayHostname, normalizeRelayOrigin } from "@shob/wire";
import { generateRoomKey, generateWriteToken, importRoomKey } from "./collab/crypto";
import { DesktopHost } from "./collab/desktop-host";
import { formatCollabWebLink, generateRoomId } from "./collab/protocol";
import { CollabSocket } from "./collab/relay-client";
import { cfgCollabDisplayName, cfgCollabRelayUrl, cfgCollabWebUrl } from "./collab/settings";
import { cfgShareRedactSecrets, cfgShareServerUrl, cfgShareStore } from "./commands/settings";
import { normalizeShareServerUrl, shareSession, type ShareSessionResult } from "./export/share";
import type { AgentSession } from "./session/agent-session";

function viewer(raw: string): string | undefined {
	if (!URL.canParse(raw)) return;
	const url = new URL(raw);
	if (url.username || url.password || url.search || url.hash || raw.includes("#") || raw.includes("?")) return;
	if (url.protocol !== "https:" && !(url.protocol === "http:" && isLocalRelayHostname(url.hostname))) return;
	return url.href.replace(/\/+$/, "");
}

/** Capability links stay in this RPC session and the management view, never in chat history. */
export class DesktopSharing {
	#context = crypto.randomUUID();
	#sessionId?: string;
	#config?: string;
	#room?: { host: DesktopHost; link: string; interactive: boolean };
	#snapshot?: ShareSessionResult;
	#upload?: AbortController;
	#failure?: string;
	#closed = false;

	constructor(
		private readonly session: AgentSession,
		private readonly notify: (message: string) => void,
		private readonly activity: (active: boolean) => void,
	) {}

	reset(closed = false): void {
		this.#closed ||= closed;
		this.#room?.host.close("The chat changed or closed.");
		this.#context = crypto.randomUUID();
		this.#snapshot = undefined;
		if (this.#upload) {
			this.#upload.abort();
			this.#upload = undefined;
			this.activity(false);
		}
		this.#failure = undefined;
	}

	async manage(action: string, p: Record<string, string>): Promise<Record<string, unknown>> {
		const { session } = this;
		if (this.#closed) return { fault: "The chat has closed." };
		if (this.#sessionId !== session.sessionManager.getSessionId()) {
			this.reset();
			this.#sessionId = session.sessionManager.getSessionId();
		}
		const settings = session.settings;
		const relay = normalizeRelayOrigin(cfgCollabRelayUrl.get(settings));
		const relayUrl = "origin" in relay ? relay.origin : undefined;
		const web = cfgCollabWebUrl.get(settings).trim();
		const webUrl = viewer(web || relayUrl?.replace(/^ws/, "http") || "");
		const serverUrl = viewer(normalizeShareServerUrl(cfgShareServerUrl.get(settings)));
		const store = cfgShareStore.get(settings);
		const obfuscator = cfgShareRedactSecrets.get(settings) ? session.obfuscator : undefined;
		const redaction = !!obfuscator?.hasSecrets();
		const name = cfgCollabDisplayName.get(settings).trim().slice(0, 48) || "Host";
		const config = JSON.stringify([serverUrl, store, redaction, relayUrl, webUrl, name]);
		if (this.#config !== config) {
			this.#config = config;
			this.#context = crypto.randomUUID();
		}
		const context = this.#context;
		if (action !== "sharing" && p.context !== context) return { fault: "The chat or settings changed. Refresh and review again." };
		let approved;
		switch (action) {
			case "sharing": break;
			case "sharingStop":
				this.#room?.host.close("Stopped by host.");
				this.#failure = undefined;
				break;
			case "sharingAccept":
			case "sharingDecline": {
				const request = this.#room?.host.resolve(p.id ?? "", action === "sharingAccept");
				if (!request) return { fault: "This request expired. Refresh to see current guests." };
				if (action === "sharingAccept") approved = request;
				break;
			}
			case "sharingSnapshot": {
				if (!serverUrl || p.confirm !== action) return { fault: "Review the share destination before uploading." };
				if (this.#upload) return { fault: "A snapshot is already uploading." };
				this.#snapshot = undefined;
				this.#failure = undefined;
				// Never park the RPC input queue behind an upload; /collab stop must remain available.
				const scope = this.#sessionId;
				const upload = new AbortController();
				this.#upload = upload;
				this.activity(true);
				void shareSession(session.sessionManager, {
					serverUrl, store, state: session.state, obfuscator, signal: upload.signal,
				}).then(
					result => {
						if (this.#upload !== upload) return;
						this.#upload = undefined;
						this.activity(!!this.#room);
						if (scope !== session.sessionManager.getSessionId()) return;
						this.#snapshot = result;
						this.notify("Encrypted snapshot uploaded. Open /collab to copy its private link.");
					},
					() => {
						if (this.#upload !== upload) return;
						this.#upload = undefined;
						this.activity(!!this.#room);
						if (scope !== session.sessionManager.getSessionId()) return;
						this.#failure = "Encrypted upload failed. Check the share server and try again.";
						this.notify(this.#failure);
					},
				);
				break;
			}
			case "sharingInteractive":
			case "sharingView": {
				if (this.#room) return { fault: "Stop the existing room before starting another." };
				if (!relayUrl || !webUrl || p.confirm !== action) return { fault: "Review the relay and access mode before sharing." };
				const interactive = action === "sharingInteractive";
				const key = generateRoomKey();
				const token = interactive ? generateWriteToken() : undefined;
				const id = generateRoomId();
				const link = formatCollabWebLink(relayUrl, id, key, token, webUrl);
				const socket = new CollabSocket({ role: "host", wsUrl: `${relayUrl}/r/${id}`, key: await importRoomKey(key) });
				if (this.#context !== context || session.sessionManager.getSessionId() !== this.#sessionId || this.#room) return { fault: "The chat changed. Refresh first." };
				const host = new DesktopHost(session, socket, name, token, this.notify, reason => {
					this.#room = undefined;
					this.activity(!!this.#upload);
					this.#failure = reason;
					if (!this.#closed) this.notify(`Live sharing ended. ${reason}`);
				});
				this.#failure = undefined;
				this.#room = { host, link, interactive };
				this.activity(true);
				host.start();
				break;
			}
			default: return { fault: "Unknown sharing action." };
		}
		const room = this.#room;
		return {
			kind: "sharing", context, serverUrl, store, redaction, relayUrl, webUrl, name,
			uploading: !!this.#upload, failure: this.#failure, approved,
			snapshot: this.#snapshot && { link: this.#snapshot.url, truncated: this.#snapshot.truncated, method: this.#snapshot.method },
			room: room && {
				interactive: room.interactive, guests: room.host.guests, requests: room.host.requests,
				link: room.host.open ? room.link : undefined,
			},
		};
	}
}
