import { sanitizeText } from "@oh-my-pi/pi-utils";
import type { AsyncJob } from "../../async/job-manager";
import { jobOutputSources, primaryOutputSource } from "../../async/job-output";
import type { AgentSession } from "../../session/agent-session";

const PAGE_SIZE = 32;
const LOG_LINES = 100;
const LOG_CHARS = 16 * 1024;

type JobSession = Pick<AgentSession, "asyncJobManager" | "getAsyncJobTree">;

export interface RpcJobsSnapshot {
	running: number;
	total: number;
	offset: number;
	rows: {
		key: string;
		id: string;
		label: string;
		owner?: string;
		type: AsyncJob["type"];
		status: AsyncJob["status"] | "queued" | "stopping";
		elapsed: number;
	}[];
	detail?: {
		key: string;
		command?: string;
		cwd?: string;
		pids: number[];
		exitCode?: number;
		source: string;
		log: string;
		truncated: boolean;
		warning?: string;
	};
}

function head(text: string, limit: number): string {
	return sanitizeText(text.length > limit ? `${text.slice(0, limit)}…` : text);
}

// Keep the newest text without joining an entire retained stream, even for a single huge line.
function tail(lines: readonly string[]): string {
	let start = lines.length;
	let remaining = LOG_CHARS;
	while (start && remaining > 0) {
		const line = lines[--start]!;
		if (line.length >= remaining) return [line.slice(-remaining).toWellFormed(), ...lines.slice(start + 1)].join("\n");
		remaining -= line.length + 1;
	}
	return (start ? lines.slice(start) : lines).join("\n");
}

/** A read-only tail: never advance a wait cursor, consume a result or mark a widget seen. */
async function inspect(job: AsyncJob, key: string): Promise<NonNullable<RpcJobsSnapshot["detail"]>> {
	const process = job.process;
	const reported = job.latestDetails?.exitCode;
	let source = "Output";
	let log = "";
	let truncated = false;
	let warning: string | undefined;
	if (job.outputs) {
		try {
			const sources = await jobOutputSources(job);
			const primary = primaryOutputSource(sources, () => 0);
			if (primary) {
				const page = await primary.readLines(1, LOG_LINES, { newest: true });
				if (page?.lines.length) {
					source = head(primary.label, 128);
					log = tail(page.lines);
					truncated = page.from > 1 || page.clipped.length > 0 || log.length === LOG_CHARS;
				}
			} else if (sources.some(stream => stream.binary)) {
				warning = "Binary output omitted";
			}
		} catch (error) {
			warning = head(`Cannot read output: ${String(error)}`, 256);
		}
	}
	if (!log && job.resultTail) {
		log = tail(job.resultTail.lines);
		truncated = job.resultTail.from > 1 || log.length === LOG_CHARS;
	}
	if (!log) {
		const text = job.resultText || job.errorText || job.progressText || "";
		truncated = text.length > LOG_CHARS;
		log = sanitizeText(text.slice(-LOG_CHARS));
	} else if (job.errorText) {
		warning = head(job.errorText, 256);
	}
	return {
		key,
		command: process && head(process.command, 4096),
		cwd: process && head(process.cwd, 1024),
		pids: job.endTime === undefined && process ? process.pids().slice(0, 64) : [],
		exitCode:
			typeof reported === "number" ? reported : job.type === "bash" && job.status === "completed" ? 0 : undefined,
		source,
		log,
		truncated,
		warning,
	};
}

/** One RPC connection. A key from before worker replacement or id reuse cannot stop a new process. */
export class RpcJobs {
	readonly #scope = crypto.randomUUID();

	constructor(private readonly session: JobSession) {}

	#key(generation: number): string {
		return `${this.#scope}:${generation}`;
	}

	stop(key: string): boolean {
		const manager = this.session.asyncJobManager;
		const tree = this.session.getAsyncJobTree({ recentLimit: 0 });
		if (!manager || !tree) return false;
		for (const item of tree.running) {
			const job = manager.getJob(item.id);
			if (job && this.#key(job.generation) === key) return manager.cancel(job.id, { ownerId: item.ownerId });
		}
		return false;
	}

	async snapshot(selected?: string, offset = 0): Promise<RpcJobsSnapshot> {
		if (!Number.isSafeInteger(offset) || offset < 0) throw new Error("Invalid jobs offset");
		const manager = this.session.asyncJobManager;
		const tree = this.session.getAsyncJobTree({ recentLimit: 20 });
		if (!manager || !tree) throw new Error("This session has no background job manager");
		const total = tree.running.length + tree.recent.length;
		const start = Math.floor(Math.min(offset, Math.max(0, total - 1)) / PAGE_SIZE) * PAGE_SIZE;
		const rows: RpcJobsSnapshot["rows"] = [];
		const now = Date.now();
		let focus: AsyncJob | undefined;
		for (let i = start; i < Math.min(start + PAGE_SIZE, total); i++) {
			const item = tree.running[i] ?? tree.recent[i - tree.running.length]!;
			const job = manager.getJob(item.id)!;
			const key = this.#key(job.generation);
			if (!focus || key === selected) focus = job;
			let status: RpcJobsSnapshot["rows"][number]["status"] = job.status;
			if (status === "running" && job.queued) status = "queued";
			if (status === "cancelled" && job.endTime === undefined) status = "stopping";
			rows.push({
				key,
				id: head(item.id, 128),
				label: head(item.intent || item.label, 192),
				owner: item.ownerId && head(item.ownerId, 128),
				type: job.type,
				status,
				elapsed: Math.max(0, Math.trunc((job.endTime ?? now) - job.startTime)),
			});
		}
		const detail = focus && (await inspect(focus, this.#key(focus.generation)));
		return { running: tree.running.length, total, offset: start, rows, detail };
	}
}
