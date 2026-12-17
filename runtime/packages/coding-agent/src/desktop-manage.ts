import { createHmac, randomBytes } from "node:crypto";
import { getMCPConfigPath } from "@oh-my-pi/pi-utils";
import { SKILL_LIMITS } from "@oh-my-pi/pi-wire/skillshare";
import { cfgSkillsRegistryUrl } from "./extensibility/settings";
import { isMcpServerEnabled, mcpServerOverrideLists } from "./mcp/config";
import {
	addMCPServer,
	readMCPConfigFile,
	removeMCPServer,
	setMcpServerEnabled,
	validateServerName,
} from "./mcp/config-writer";
import type { MCPManager } from "./mcp/manager";
import { cfgMcpEnableProjectConfig } from "./mcp/settings";
import type { MCPServerConfig } from "./mcp/types";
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
function text(value: string, limit = 512): string {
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
			await session.refreshBaseSystemPrompt();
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
			await reload();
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

function newServer(p: Params): MCPServerConfig {
	check(!validateServerName(p.id) && !Object.hasOwn(Object.prototype, p.id), "Use a unique server name with letters, numbers, spaces, dashes or dots.");
	const endpoint = p.endpoint?.trim();
	check(endpoint && !/[\r\n\0]/.test(endpoint), "Enter a server executable or URL.");
	if (p.transport === "stdio") {
		let args: unknown;
		try {
			args = JSON.parse(p.extra?.trim() || "[]");
		} catch {
			throw new Feedback('Use a JSON list of arguments, e.g. ["server.js"].');
		}
		check(Array.isArray(args) && args.length <= 64 && args.every(value => typeof value === "string" && !value.includes("\0")),
			"Enter at most 64 string arguments.");
		check(args.every(value => text(value, 4096) === value && !/^--?(?:token|password|secret|api[_-]?key|authorization)(?:=|$)/i.test(value)),
			"Do not include credentials or URLs in command arguments.");
		return { type: "stdio", command: endpoint, args };
	}
	check(p.transport === "http" || p.transport === "sse", "Choose HTTP, SSE or stdio.");
	const url = URL.parse(endpoint);
	check(url && (url.protocol === "https:" || (url.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname))) &&
		!url.username && !url.password && !url.search && !url.hash, "Use HTTPS or local HTTP with no credentials, query or fragment.");
	const auth = p.extra?.trim();
	check(!auth || (/^[A-Z_][A-Z_0-9]*$/.test(auth) && process.env[auth]), "Enter an existing environment variable name for the full Authorization header, not a token.");
	return { type: p.transport, url: url.href, headers: auth ? { Authorization: auth } : undefined };
}

async function servers(session: AgentSession, manager: MCPManager | undefined, action: string, p: Params): Promise<Record<string, unknown>> {
	check(manager, "MCP is not enabled for this session.");
	const cwd = session.sessionManager.getCwd();
	const userPath = getMCPConfigPath("user", cwd);
	const projectPath = cfgMcpEnableProjectConfig.get(session.settings) ? getMCPConfigPath("project", cwd) : undefined;
	const [user, project] = await Promise.all([readMCPConfigFile(userPath), projectPath ? readMCPConfigFile(projectPath) : undefined]);
	const lists = mcpServerOverrideLists(user);
	const configured = new Map<string, { scope: string; config: MCPServerConfig }>();
	for (const [scope, file] of [["project", project], ["user", user]] as const) {
		for (const [name, config] of Object.entries(file?.mcpServers ?? {})) {
			if (!configured.has(name)) configured.set(name, { scope, config });
		}
	}
	const live = new Map(manager.listServers().map(server => [server.name, server]));
	const name = p.id;
	const entry = configured.get(name);
	const server = live.get(name);
	if (action !== "mcp") {
		idle(session);
		let note: string;
		if (action === "mcpReload") {
			check(await session.reloadMCPServers(), "This session does not own server discovery.");
			note = "MCP configuration reloaded.";
		} else if (action === "mcpAdd") {
			const scope = scopeOf(p);
			const file = scope === "user" ? userPath : projectPath;
			check(file, "Project MCP configuration is disabled.");
			check(!entry && !server, "A server with this name already exists.");
			await addMCPServer(file, name, newServer(p));
			note = "Configuration saved. Connect now or start a new chat.";
		} else {
			check(name && (entry || server) && p.revision === digest([name, entry, server?.origin]), "Server changed. Refresh and try again.");
			if (action === "mcpConnect") {
				check(!entry || isMcpServerEnabled(name, entry.config, lists), "Enable this server first.");
				if (server) await manager.restartServer(name);
				else await manager.mountServer(name, undefined, { signal: AbortSignal.timeout(30_000) });
				note = "Connected.";
			} else if (action === "mcpDisconnect") {
				await manager.disconnectServer(name);
				note = "Disconnected for this session.";
			} else {
				const file = entry?.scope === "project" ? projectPath : userPath;
				check(entry && file, "Only native server configurations can be changed here.");
				if (action === "mcpRemove") {
					await removeMCPServer(file, name);
					note = "Server removed.";
				} else {
					check(action === "mcpEnable" || action === "mcpDisable", "Unknown server action.");
					const enabled = action === "mcpEnable";
					await setMcpServerEnabled({ userPath, projectPath, sourcePath: file, name, enabled });
					note = enabled ? "Enabled. Connect now or start a new chat." : "Server disabled.";
				}
				if (server && action !== "mcpEnable") await manager.disconnectServer(name);
			}
			await session.refreshMCPTools(manager.getTools());
		}
		return { ...(await servers(session, manager, "mcp", {})), note };
	}
	const names = new Set([...configured.keys(), ...live.keys()]);
	const page = pageNumber(p.page);
	const offset = (page - 1) * PAGE;
	const rows = Array.from(names).sort().slice(offset, offset + PAGE).map(name => {
		const server = live.get(name);
		const entry = configured.get(name);
		const detail = manager.describeServer(name);
		return {
			name: text(name, 100), scope: entry?.scope ?? server?.origin, revision: digest([name, entry, server?.origin]),
			transport: server?.transport ?? entry?.config.type ?? "stdio",
			enabled: !entry || isMcpServerEnabled(name, entry.config, lists),
			status: server?.status ?? "disconnected", failed: !!server?.error,
			tools: server?.tools.length ?? 0, prompts: detail?.prompts ?? 0, resources: detail?.resources ?? 0,
		};
	});
	return { kind: "mcp", rows, project: !!projectPath, total: names.size, page, more: names.size > offset + PAGE };
}

export async function manage(
	session: AgentSession, manager: MCPManager | undefined, action: string, params: Params, reloadPluginState: () => Promise<void>,
): Promise<Record<string, unknown>> {
	try {
		const cwd = session.sessionManager.getCwd();
		const context = digest([cwd, session.settings.getAgentDir(), session.sessionId]);
		check(["memory", "skills", "mcp"].includes(action) || params.context === context, "This chat changed. Refresh first.");
		const result = action.startsWith("memory") ? await memory(session, action, params)
			: action.startsWith("skill") ? await skills(session, action, params, reloadPluginState)
			: await servers(session, manager, action, params);
		return { context, ...result };
	} catch (error) {
		if (error instanceof Feedback) return { fault: error.message };
		if (action.startsWith("skill")) return { fault: "Could not complete the skill request. Check the registry, package version, integrity and install permissions." };
		if (action.startsWith("memory")) return { fault: "Could not complete the memory request. Check the configured backend and refresh." };
		return { fault: "MCP request failed. Check the server configuration, access and credentials, then refresh." };
	}
}
