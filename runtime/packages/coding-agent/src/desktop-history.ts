import { constants, copyFile, mkdir, opendir, stat, writeFile } from "node:fs/promises";
import * as path from "node:path";
import { isEnoent } from "@shob/utils";
import { resolveLocalRoot } from "./internal-urls/local-root";
import type { AgentSession } from "./session/agent-session";
import { MCP_MEDIA_DIR, URL_SEARCH_DIR } from "./session/artifacts-dir-entries";
import { readColdTransiently } from "./session/cold-store";
import { createInterruptedToolResults, hasRestorableTurn } from "./session/exit-diagnostics";
import type { SessionEntry } from "./session/session-entries";
import type { SessionManager } from "./session/session-manager";
import { isUserRequestEntry, textContent, userTurnDraft } from "./session/transcript/transcript-entry";
import { userTurnForRewind } from "./session/user-turn-rewind";

const PAGE = 24;
const CHECKPOINT = "shob.history.checkpoint";
const FORGET = "shob.history.forget";
const STALE = "This chat changed. Refresh and review the point again.";
const BUSY = "Finish or stop the current turn and pending work before changing history.";

type Point = "request" | "answer" | "checkpoint" | "agent";

function point(entry: SessionEntry, forgotten: ReadonlySet<string>, active?: string | null): Point | undefined {
	if (entry.type === "custom" && entry.customType === CHECKPOINT && typeof entry.data === "string" && !forgotten.has(entry.id)) return "checkpoint";
	if (entry.id === active) return "agent";
	if ((entry.type !== "custom_message" || entry.attribution === "user" || entry.attribution === undefined) && isUserRequestEntry(entry)) return "request";
	if (entry.type === "message" && entry.message.role === "assistant" && entry.message.stopReason === "stop") return "answer";
}

function displayText(entry: SessionEntry): string {
	if (entry.type === "message" && entry.message.role === "assistant") return textContent(entry.message.content, "\n");
	if (entry.type === "message" || entry.type === "custom_message") return userTurnDraft(entry) ?? "";
	return "";
}

function clip(text: string, max: number): string {
	if (text.length <= max) return text;
	const end = /[\ud800-\udbff]/.test(text[max - 1]!) ? max - 1 : max;
	return `${text.slice(0, end)}…`;
}

// Only a display tail goes over RPC. The child's journal, not this preview, is the model context.
function preview(entries: readonly SessionEntry[]) {
	const rows: { user: boolean; text: string }[] = [];
	let clipped = false;
	for (let i = entries.length - 1; i >= 0; i--) {
		const entry = entries[i]!;
		if (entry.type === "reset_boundary") break;
		if (rows.length === 32 || i < entries.length - 512) {
			clipped = true;
			break;
		}
		const user = isUserRequestEntry(entry);
		if (!user && (entry.type !== "message" || entry.message.role !== "assistant")) continue;
		const text = displayText(entry);
		if (text) rows.push({ user, text: clip(text, 4096) });
		if (text.length > 4096) clipped = true;
	}
	return { rows: rows.reverse(), clipped };
}

// Never copy the artifact root wholesale: sibling task journals, drafts and change logs belong to the source.
async function copyReferences(source: SessionManager, child: SessionManager) {
	let remaining = 128 * 1024 * 1024;
	let count = 4096;
	async function copy(from: string, to: string, depth = 0): Promise<void> {
		let dir;
		try {
			dir = await opendir(from);
		} catch (error) {
			if (isEnoent(error)) return;
			throw error;
		}
		for await (const item of dir) {
			if (--count < 0 || depth > 32) throw new Error("Artifact count limit exceeded");
			const file = path.join(from, item.name);
			const target = path.join(to, item.name);
			if (item.isDirectory()) await copy(file, target, depth + 1);
			else if (item.isFile()) {
				remaining -= (await stat(file)).size;
				if (remaining < 0) throw new Error("Artifact byte limit exceeded");
				await mkdir(to, { recursive: true });
				await copyFile(file, target, constants.COPYFILE_EXCL);
			}
		}
	}
	const [from, to] = [source, child].map(manager => resolveLocalRoot({
		getSessionId: () => manager.getSessionId(),
		getArtifactsDir: () => manager.getArtifactsDir(),
	})) as [string, string];
	await copy(from, to);
	for (const dir of [MCP_MEDIA_DIR, URL_SEARCH_DIR]) {
		await copy(path.join(source.getArtifactsDir()!, dir), path.join(child.getArtifactsDir()!, dir));
	}
}

async function fork(
	session: AgentSession, entry: SessionEntry, rewind: boolean, current: () => boolean,
) {
	const manager = session.sessionManager;
	const source = manager.getSessionId();
	const file = manager.getSessionFile();
	if (!file || !manager.getArtifactsDir()) return { fault: "This chat has no durable journal." };
	const draft = rewind && (entry.type === "message" || entry.type === "custom_message")
		? readColdTransiently(() => userTurnForRewind(manager, entry)) : undefined;
	if (draft && !draft.text && draft.images.length === 0) return { fault: "This request has no draft to recover." };
	if (draft && Buffer.byteLength(draft.text) > 64 * 1024) return { fault: "This draft exceeds 64 KiB. Fork at the previous reply instead." };
	const images = draft?.images ?? [];
	if (images.length > 4 || images.some(image => !["image/png", "image/jpeg"].includes(image.mimeType)) ||
		images.reduce((bytes, image) => bytes + Buffer.byteLength(image.data, "base64"), 0) > 8 * 1024 * 1024) {
		return { fault: "Rewind supports up to four PNG or JPEG attachments, 8 MiB total. Fork at the previous reply instead." };
	}
	const leaf = draft ? draft.parentId : entry.id;
	const origin = rewind && leaf ? await manager.resolveBranchOrigin(leaf) : undefined;
	if (!current()) return { fault: STALE };
	// A live AgentSession.branch/fork would switch this pane's writer and cancel its jobs.
	const child = manager.cloneCurrentSession();
	let published = false;
	try {
		if (leaf === null) {
			await child.newSession({ parentSession: file, forkTrigger: "rewind", additionalDirectories: manager.getAdditionalDirectories() });
		} else {
			child.createBranchedSession(leaf, {
				trigger: rewind ? "rewind" : "fork", origin, subagentTree: { cost: 0 },
			});
			const kept = child.getBranchView();
			if (kept.length && kept[0]?.parentId !== null) throw new Error("Incomplete branch");
			const interrupted = readColdTransiently(() => createInterruptedToolResults(kept, "fork"));
			for (const result of interrupted) child.appendMessage(result);
		}
		if (child.getSessionId() === source || !child.getArtifactsDir()) throw new Error("No independent session");
		await child.flush();
		if (!child.isSessionConfirmedOnDisk()) throw new Error("Session was not persisted");
		if (leaf !== null) await copyReferences(manager, child);
		const attachments: string[] = [];
		if (images.length) {
			const folder = child.getArtifactsDir()!;
			await mkdir(folder, { recursive: true });
			for (const [index, image] of images.entries()) {
				const ext = image.mimeType === "image/png" ? "png" : "jpg";
				await writeFile(path.join(folder, `shob-rewind-${index}.${ext}`), Buffer.from(image.data, "base64"), { flag: "wx", mode: 0o600 });
				attachments.push(ext);
			}
		}
		if (!current()) return { fault: STALE };
		const result = {
			kind: "history", source, session: child.getSessionId(), draft: draft?.text, attachments,
			...readColdTransiently(() => preview(child.getBranchView())),
		};
		await child.close();
		if (!current()) return { fault: STALE };
		published = true;
		return result;
	} finally {
		if (!published) {
			try {
				const created = child.getSessionFile();
				if (created && created !== file && child.getSessionId() !== source) await child.dropSession(created);
			} finally {
				if (child.getSessionId() !== source) await child.close();
			}
		}
	}
}

export async function history(
	session: AgentSession, action: string, p: Record<string, string>, _reload: () => Promise<void>, digest: (value: unknown) => string,
): Promise<Record<string, unknown>> {
	const manager = session.sessionManager;
	const source = manager.getSessionId();
	const file = manager.getSessionFile();
	if (!file || manager.getHeader()?.forkTrigger === "task" || session.isCollabReplica ||
		path.resolve(path.dirname(file)) !== path.resolve(manager.getSessionDir()) || !file.endsWith(`_${source}.jsonl`)) {
		return { fault: "History requires a saved top-level chat with the bundled agent." };
	}
	const busy = () => session.isBusyForSnapshot || session.isSessionTransitioning || session.isRunActive || session.queuedMessageCount > 0;
	const revision = () => digest([source, manager.getSessionFile(), manager.bodyRevision, manager.getLeafId(), manager.getEntriesView().length]);
	const current = () => !busy() && manager.getSessionId() === source && p.source === source && revision() === p.revision;
	const branch = manager.getBranchView();
	if (branch.length && branch[0]?.parentId !== null) return { fault: "This history has a missing or cyclic parent. The original has not been changed." };
	const active = session.getCheckpointState()?.checkpointEntryId;
	const page = Math.max(1, Math.min(Number.parseInt(p.page ?? "1", 10) || 1, 1_000_000));
	const offset = (page - 1) * PAGE;
	const rows: { id: string; type: Point; time: string; text: string }[] = [];
	const forgotten = new Set<string>();
	let total = 0;
	let recovery: string | undefined;
	let beforeReset = true;
	let selected: SessionEntry | undefined;
	let type: Point | undefined;
	readColdTransiently(() => {
		for (let i = branch.length - 1; i >= 0; i--) {
			const entry = branch[i]!;
			if (entry.type === "reset_boundary") beforeReset = false;
			if (entry.type === "custom" && entry.customType === FORGET && typeof entry.data === "string") forgotten.add(entry.data);
			const kind = point(entry, forgotten, active);
			if (!kind) continue;
			if (beforeReset && kind === "request") recovery ??= entry.id;
			if (entry.id === p.id) {
				selected = entry;
				type = kind;
			}
			if (action !== "history" || total++ < offset || rows.length >= PAGE) continue;
			const label = kind === "checkpoint" && entry.type === "custom" ? String(entry.data)
				: kind === "agent" ? "Active agent checkpoint" : displayText(entry);
			rows.push({ id: entry.id, time: entry.timestamp, type: kind, text: clip(label, 280).replace(/\s+/g, " ").trim() });
		}
	});
	if (action === "history") {
		const running = busy();
		return {
			kind: "history", source, revision: revision(), page, total, more: total > offset + PAGE, rows,
			busy: running,
			recovery: !running && recovery && readColdTransiently(() => hasRestorableTurn(branch)) ? recovery : undefined,
		};
	}
	if (busy()) return { fault: BUSY };
	if (!current() || manager.isOwnedElsewhere()) return { fault: STALE };
	if (!branch.length) return { fault: "Send a message before saving history." };
	await manager.flush();
	if (!current()) return { fault: STALE };
	if (action === "historyFork" || action === "historyRewind") {
		const rewind = action === "historyRewind";
		const entry = p.id === "" && !rewind ? branch.at(-1) : selected;
		if (!entry || (rewind ? type !== "request" : type === "request")) return { fault: STALE };
		return fork(session, entry, rewind, current);
	}
	const name = p.name?.trim();
	if (action === "historyCheckpoint") {
		if (!name || Buffer.byteLength(name) > 120 || /[\r\n]/.test(name)) return { fault: "Enter a one-line name up to 120 bytes." };
	} else if (action !== "historyForget" || type !== "checkpoint" || !selected) return { fault: STALE };
	await manager.appendEntriesAtomically(() => {
		if (!current()) throw new Error(STALE);
		manager.appendCustomEntry(action === "historyCheckpoint" ? CHECKPOINT : FORGET, action === "historyCheckpoint" ? name : p.id);
	});
	if (source !== manager.getSessionId() || !manager.isSessionConfirmedOnDisk()) return { fault: STALE };
	const updated = await history(session, "history", {}, _reload, digest);
	return { ...updated, note: action === "historyCheckpoint" ? "Checkpoint saved." : "Checkpoint removed." };
}
