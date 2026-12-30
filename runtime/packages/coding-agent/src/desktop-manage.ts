import { createHmac, randomBytes } from "node:crypto";
import { desktop } from "./desktop-panel";
import { goals } from "./desktop-goals";
import { history } from "./desktop-history";
import { mcp } from "./desktop-mcp";
import { plugins } from "./desktop-plugins";
import { security } from "./desktop-security";
import { settings } from "./desktop-settings";
import { usage } from "./desktop-usage";
import { type VoiceControllers, voice } from "./desktop-voice";
import type { RpcGoalController } from "./modes/rpc/rpc-goal";
import { SKILL_LIMITS } from "@shob/wire/skillshare";
import { cfgSkillsRegistryUrl } from "./extensibility/settings";
import type { MCPManager } from "./mcp/manager";
import { redactMemorySecrets } from "./memory-backend/redact";
import { resolveMemoryBackend } from "./memory-backend/resolve";
import { cfgMemoryBackend } from "./memory-backend/settings";
import type { AgentSession } from "./session/agent-session";
import { parseSkillSpec, SkillshareClient } from "./skillshare/client";
import {
	installSkillPackages,
	listInstalledSkills,
	resolveSkillVersion,
	uninstallSkillPackages,
} from "./skillshare/installer";
import { formatSkillId, getProjectSkillsInstallPaths, parseSkillId } from "./skillshare/manifest";

type Params = Record<string, string>;
const PAGE = 32;
class Feedback extends Error {}

function check(condition: unknown, message: string): asserts condition {
	if (!condition) throw new Feedback(message);
}

// Revisions also cover private config. A plain digest would permit offline guesses at auth fields.
const revisionKey = randomBytes(32);

function digest(value: unknown): string {
	return createHmac("sha256", revisionKey).update(JSON.stringify(value)).digest("hex");
}

// No config objects, server diagnostics, registry error bodies or raw credentials cross the RPC boundary.
export function text(value: string, limit = 512): string {
	const redacted = redactMemorySecrets(value.slice(0, limit + 512))
		.replace(/\b(?:https?|wss?):\/\/[^\s]+/gi, "[URL]")
		.replace(/\b(?:bearer|basic)\s+\S+|\b(?:[\w.-]*(?:password|token|secret|api[_-]?key|authorization))['"]?\s*[:=]\s*[^\n]+/gi, "[REDACTED]");
	return redacted.length > limit ? `${redacted.slice(0, limit)}…` : redacted;
}

function idle(session: AgentSession) {
	check(!session.isStreaming && !session.isCompacting, "Wait for this turn to finish before making changes.");
}

function scopeOf(p: Params) {
	check(p.scope === "project" || p.scope === "user", "Choose a project or user scope.");
	return p.scope;
}

async function memory(session: AgentSession, action: string, p: Params) {
	const { settings } = session;
	const agentDir = settings.getAgentDir();
	const cwd = session.sessionManager.getCwd();
	const context = { session, agentDir, cwd };
	await session.settleMemoryBackend();
	let backend = await resolveMemoryBackend(settings);
	let note: string | undefined;
	let report: string | undefined;
	if (action !== "memory") {
		check(p.backend === backend.id, "Memory settings changed. Refresh before continuing.");
		if (action !== "memorySearch" && action !== "memoryStats" && action !== "memoryQueue") idle(session);
	}
	switch (action) {
		case "memory": break;
		case "memorySet": {
			const mode = p.mode;
			check(mode === "off" || mode === "local" || mode === "mnemopi", "Choose a supported memory backend.");
			cfgMemoryBackend.set(settings, mode);
			await settings.flush();
			await session.settleMemoryBackend();
			backend = await resolveMemoryBackend(settings);
			note = backend.id === mode ? "User preference saved." : "User preference saved. Another settings layer overrides it here.";
			break;
		}
		case "memorySave": {
			const content = p.value?.trim();
			check(backend.save && content && content.length <= 2000, "Enter a lesson of up to 2,000 characters.");
			check(text(content, 2000) === content, "Remove URLs and credential-like values before saving.");
			const result = await backend.save(context, { content, source: "shob" });
			check(result.stored || result.queued, "The active memory backend could not save this lesson.");
			note = result.queued ? "Lesson queued." : backend.id === "local" ? "Saved for future chats. This chat keeps its prompt snapshot." : "Lesson saved.";
			break;
		}
		case "memorySearch": {
			check(backend.search && p.value?.trim(), "Enter a memory search.");
			const result = await backend.search(context, p.value.trim(), { limit: 16 });
			report = result.items.slice(0, 16).map(item => text(item.content, 2000)).join("\n\n") || "No matching memories.";
			break;
		}
		case "memoryStats": report = await backend.stats?.(agentDir, cwd, session) || "No statistics yet."; break;
		case "memoryQueue": report = await backend.queuePreview?.(context) || "No queued work."; break;
		case "memorySync":
			check(backend.id !== "off", "Memory is off.");
			await backend.enqueue(agentDir, cwd, session);
			note = "Consolidation requested.";
			break;
		case "memoryClear":
			check(backend.id !== "off", "Memory is off.");
			if (backend.id === "local") session.cancelLocalMemoryStartup();
			await backend.clear(agentDir, cwd, session);
			await session.forceHeadFold();
			note = backend.id === "hindsight" ? "Local recall cache cleared. Remote bank unchanged." : "Memory cleared.";
			break;
		default: throw new Feedback("Unknown memory action.");
	}
	const status = await backend.status?.(context);
	// Local chats intentionally pin the injected snapshot. Inspect what a new chat would receive instead.
	const body = report ?? (backend.id !== "off" ? await backend.buildDeveloperInstructions(
		agentDir, cwd, settings, backend.id === "local" ? undefined : session,
	) : undefined);
	return {
		kind: "memory", backend: backend.id, note,
		active: status?.active ?? (backend.id === "hindsight" && !!session.getHindsightSessionState()),
		writable: !!backend.save && !!status?.writable, searchable: !!backend.search && !!status?.searchable,
		stats: !!backend.stats, queue: !!backend.queuePreview,
		detail: text([status?.scope, status?.message].filter(Boolean).join(" · ")),
		body: text(body ?? "", 32_000),
	};
}

function pageNumber(value?: string) {
	const page = Number(value ?? 1);
	check(Number.isSafeInteger(page) && page >= 1 && page <= 10000, "Invalid page.");
	return page;
}

async function skills(session: AgentSession, action: string, p: Params, reload: () => Promise<void>) {
	const cwd = session.sessionManager.getCwd();
	const page = pageNumber(p.page);
	const offset = (page - 1) * PAGE;
	let note: string | undefined;
	if (action === "skillSearch" || action === "skillReview" || action === "skillInstall") {
		const client = await SkillshareClient.create({ registryUrl: cfgSkillsRegistryUrl.get(session.settings) });
		using connection = { [Symbol.dispose]: () => client.close() };
		const registry = new URL(client.registryUrl).origin;
		if (action === "skillSearch") {
			const query = p.value?.trim() ?? "";
			const result = await client.search(query, { page, sort: query ? "relevance" : "downloads" });
			return {
				kind: "search", registry, page, total: result.total, more: page * result.perPage < result.total,
				hits: result.hits.slice(0, 100).map(hit => ({
					id: text(formatSkillId(hit.scope, hit.name), 100), version: text(hit.version, 100),
					description: text(hit.description), weekly: hit.weeklyDownloads,
				})),
			};
		}
		const spec = parseSkillSpec(p.id ?? "");
		check(spec, "Use @scope/name or @scope/name@version.");
		const { scope, name } = spec;
		const id = formatSkillId(scope, name);
		const pack = await client.packument(scope, name);
		const { version, summary, warnings } = resolveSkillVersion(pack, spec.range ?? "latest");
		const manifest = await client.version(scope, name, version);
		check(manifest.integrity === summary.integrity && manifest.version === version && !summary.yanked,
			"The package is withdrawn or the registry records disagree.");
		check(summary.size <= SKILL_LIMITS.tarballBytes && summary.unpackedSize <= SKILL_LIMITS.unpackedBytes &&
			manifest.files.length <= SKILL_LIMITS.files, "The package exceeds the registry size limit.");
		const scripts = manifest.files.filter(file => file.executable || file.path.startsWith("scripts/"));
		check(summary.hasScripts === (scripts.length > 0), "The package's script list disagrees with the registry.");
		const review = digest([client.registryUrl, id, version, manifest.integrity, scripts, warnings]);
		if (action === "skillReview") {
			const project = await getProjectSkillsInstallPaths(cwd).catch(() => undefined);
			return {
				kind: "review", id, version, registry, review, project: !!project,
				description: text(manifest.description, 1024), publisher: text(manifest.publisher.username, 64),
				files: manifest.files.length, scripts: scripts.map(file => text(file.path, 255)),
				warning: text(warnings.join("\n")),
			};
		}
		check(review === p.review, "The package changed. Review it again before installing.");
		const global = scopeOf(p) === "user";
		idle(session);
		const changes = await installSkillPackages(client, { cwd, global, specs: [`${id}@${version}`], yes: false }, {
			confirmScripts: async request => request.id === id && request.version === version && Bun.deepEquals(request.files, scripts),
			warn: message => check(warnings.includes(message), "Package warnings changed. Review again."),
		});
		note = changes.length ? `Installed ${id}@${version}.` : "Version already installed.";
	} else if (action === "skillRemove") {
		idle(session);
		check(parseSkillId(p.id ?? ""), "Invalid package name.");
		const scope = scopeOf(p);
		const installed = (await listInstalledSkills(cwd)).find(entry => entry.id === p.id && entry.scope === scope);
		check(installed && (installed.version ?? "") === p.version, "Installed version changed. Refresh first.");
		await uninstallSkillPackages({ cwd, global: scope === "user", names: [p.id] });
		note = `Removed ${p.id}.`;
	} else if (action === "skillReload") {
		idle(session);
		note = "Refreshed skills and commands.";
	} else check(action === "skills", "Unknown skills action.");
	if (note) {
		try {
			await session.foldHead(reload);
		} catch {
			throw new Feedback("Could not refresh the live catalog. Check installed packages and start a new chat.");
		}
	}
	const installed = await listInstalledSkills(cwd);
	const live = session.skills;
	const start = Math.max(0, offset - installed.length);
	const end = Math.max(0, offset + PAGE - installed.length);
	return {
		kind: "skills", note, page, more: offset + PAGE < installed.length + live.length,
		installed: installed.slice(offset, offset + PAGE).map(({ id, scope, version, stored }) => ({ id, scope, version: version ?? "", stored })),
		live: live.slice(start, end).map(skill => ({ name: text(skill.name, 256), description: text(skill.description), source: text(skill.source, 80) })),
		total: installed.length, available: live.length,
	};
}

const panels = { desktop, plugins, settings, history, usage, security };

export async function manage(
	session: AgentSession, manager: MCPManager | undefined, action: string, params: Params, reloadPluginState: () => Promise<void>,
	goalController: RpcGoalController, audio: VoiceControllers,
): Promise<Record<string, unknown>> {
	try {
		const cwd = session.sessionManager.getCwd();
		const context = digest([cwd, session.settings.getAgentDir(), session.sessionId]);
		check(["memory", "skills", "mcp", "goals", "voice", "historyTravel"].includes(action) || Object.hasOwn(panels, action)
			|| params.context === context, "This chat changed. Refresh first.");
		const prefix = /^[a-z]+/.exec(action)?.[0] ?? "";
		const result = prefix === "memory" ? await memory(session, action, params)
			: prefix === "skill" || prefix === "skills" ? await skills(session, action, params, reloadPluginState)
			: prefix === "mcp" ? await mcp(session, action, params, reloadPluginState, digest, manager)
			: prefix === "goals" ? await goals(session, action, params, reloadPluginState, digest, goalController)
			: prefix === "voice" ? await voice(session, action, params, reloadPluginState, digest, audio)
			: Object.hasOwn(panels, prefix) ? await panels[prefix as keyof typeof panels](session, action, params, reloadPluginState, digest)
			: { fault: "Unknown management action." };
		return { context, ...result };
	} catch (error) {
		if (error instanceof Feedback) return { fault: error.message };
		if (action.startsWith("skill")) return { fault: "Could not complete the skill request. Check the registry, package version, integrity and install permissions." };
		if (action.startsWith("memory")) return { fault: "Could not complete the memory request. Check the configured backend and refresh." };
		if (action.startsWith("mcp")) return { fault: "MCP request failed. Check the server configuration, access and credentials, then refresh." };
		return { fault: "The agent could not complete this action. Refresh to check the current state." };
	}
}
