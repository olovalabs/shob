import { randomUUID } from "node:crypto";
import { getMCPConfigPath } from "@shob/utils";
import { expandEnvVarsDeep } from "./discovery/helpers";
import { isMcpServerEnabled, mcpServerOverrideLists } from "./mcp/config";
import {
	addMCPServer,
	readMCPConfigFile,
	removeMCPServer,
	setMcpServerEnabled,
	updateMCPServer,
	validateServerName,
} from "./mcp/config-writer";
import type { MCPManager } from "./mcp/manager";
import {
	hasMcpAuthorizationHeader,
	lookupMcpOAuthCredential,
	mcpOAuthCredentialIdsForServerUrl,
	removeManagedMcpOAuthCredentials,
} from "./mcp/oauth-credentials";
import {
	clearMcpClientAuthSurface,
	matchingManagerServerConfig,
	McpReauthRefusalError,
	probeMcpConnection,
	reauthorizeMcpServer,
	reconnectMcpManagerServer,
} from "./mcp/oauth-reauth";
import { cfgMcpEnableProjectConfig } from "./mcp/settings";
import type { MCPServerConfig } from "./mcp/types";
import { redactMemorySecrets } from "./memory-backend/redact";
import type { AgentSession } from "./session/agent-session";
import { openPath } from "./utils/open";

type Params = Record<string, string>;
type Digest = (value: unknown) => string;
type Entry = { scope: "project" | "user"; file: string; config: MCPServerConfig };
const PAGE = 32;
class Feedback extends Error {}

function check(condition: unknown, message: string): asserts condition {
	if (!condition) throw new Feedback(message);
}

function pageNumber(value?: string) {
	const page = Number(value ?? 1);
	check(Number.isSafeInteger(page) && page >= 1 && page <= 10_000, "Invalid page.");
	return page;
}

// Catalog metadata is untrusted. Never return raw config, resource URIs, auth URLs or diagnostics.
function text(value: string, limit = 512): string {
	const redacted = redactMemorySecrets(value.slice(0, limit + 512))
		.replace(/\b[\w+.-]+:\/\/\S+/gi, "[URL]")
		.replace(/\b(?:bearer|basic)\s+\S+|\b(?:[\w.-]*(?:password|token|secret|api[_-]?key|authorization))['"]?\s*[:=]\s*[^\n]+/gi, "[REDACTED]")
		.replace(/[\p{Cc}\p{Cf}]/gu, " ");
	return redacted.length > limit ? `${redacted.slice(0, limit)}…` : redacted;
}

function secureUrl(value: string): URL {
	const url = URL.parse(value);
	check(url && !url.username && !url.password && (url.protocol === "https:" ||
		(url.protocol === "http:" && ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname))),
		"Use HTTPS or local HTTP without credentials.");
	return url;
}

function serverConfig(p: Params, current?: MCPServerConfig): MCPServerConfig {
	check(!validateServerName(p.id) && !Object.hasOwn(Object.prototype, p.id) && text(p.id, 100) === p.id,
		"Use a unique server name with letters, numbers, spaces, dashes or dots.");
	const endpoint = p.endpoint?.trim();
	const extra = p.extra?.trim();
	const transport = p.transport;
	check(transport === "stdio" || transport === "http" || transport === "sse", "Choose HTTP, SSE or stdio.");
	// Switching destinations must never forward a previous server's headers, environment or OAuth binding.
	let config: MCPServerConfig;
	if (!endpoint) {
		check(current && (current.type ?? "stdio") === transport, "Enter a server executable or URL.");
		config = { ...current };
	} else {
		check(endpoint.length <= 2048 && !/[\r\n\0]|\$\{/.test(endpoint), "Enter a literal server executable or URL.");
		if (transport === "stdio") {
			check(text(endpoint, 2048) === endpoint, "Enter only the executable, without credentials.");
			config = { type: transport, command: endpoint };
		} else {
			const url = secureUrl(endpoint);
			check(!url.search && !url.hash, "Do not include a query or fragment in the server URL.");
			config = { type: transport, url: url.href };
		}
		config.enabled = current?.enabled;
		config.platforms = current?.platforms;
		config.timeout = current?.timeout;
	}
	if (config.type === "http" || config.type === "sse") {
		if (p.clearAuth === "true" || extra) {
			delete config.auth;
			delete config.oauth;
			const headers = { ...config.headers };
			for (const key of Object.keys(headers)) if (key.toLowerCase() === "authorization") delete headers[key];
			if (extra) {
				check(/^[A-Z_][A-Z_0-9]{0,127}$/.test(extra) && process.env[extra],
					"Enter an existing environment variable name for the full Authorization header, not a token.");
				headers.Authorization = extra;
			}
			config.headers = headers;
		}
		const clientId = p.clientId?.trim();
		const scope = p.scopes?.trim();
		if (clientId || scope) {
			check(!hasMcpAuthorizationHeader(config), "Clear the Authorization header before configuring OAuth.");
			check(!clientId || (/^[\w.:-]{1,256}$/.test(clientId) && text(clientId) === clientId), "Enter a public OAuth client ID, not a secret.");
			check(!scope || (scope.length <= 512 && /^[\x21\x23-\x5b\x5d-\x7e ]+$/.test(scope)), "Enter space-separated OAuth scopes.");
			if (clientId && clientId !== config.oauth?.clientId) {
				delete config.auth;
				config.oauth = { ...config.oauth, clientId, clientSecret: undefined };
			}
			if (scope) config.oauth = { ...config.oauth, scope };
		}
	} else if (extra) {
		let args: unknown;
		try {
			args = JSON.parse(extra);
		} catch {
			throw new Feedback('Use a JSON list of arguments, e.g. ["server.js"].');
		}
		check(extra.length <= 4096 && Array.isArray(args) && args.length <= 64 &&
			args.every(value => typeof value === "string" && !value.includes("\0")), "Enter at most 64 string arguments.");
		check(args.every(value => text(value, 4096) === value && !/\$\{|^--?(?:token|password|secret|api[_-]?key|authorization)(?:=|$)/i.test(value)),
			"Do not include credentials or URLs in command arguments.");
		config.args = args;
	}
	if (p.timeout?.trim()) {
		const timeout = Number(p.timeout);
		check(Number.isSafeInteger(timeout) && timeout >= 0 && timeout <= 3_600_000, "Enter a timeout from 0 to 3600000 milliseconds.");
		config.timeout = timeout;
	}
	if (p.instructions) config.instructions = p.instructions === "true";
	if (p.requestIds) config.requestIdFormat = p.requestIds === "string" ? "string" : "number";
	return config;
}

async function inventory(session: AgentSession, manager: MCPManager, digest: Digest) {
	const cwd = session.sessionManager.getCwd();
	const userPath = getMCPConfigPath("user", cwd);
	const projectPath = cfgMcpEnableProjectConfig.get(session.settings) ? getMCPConfigPath("project", cwd) : undefined;
	const [user, project] = await Promise.all([readMCPConfigFile(userPath), projectPath ? readMCPConfigFile(projectPath) : undefined]);
	const lists = mcpServerOverrideLists(user);
	const configured = new Map<string, Entry>();
	for (const [scope, file, path] of [["project", project, projectPath], ["user", user, userPath]] as const) {
		for (const [name, config] of Object.entries(file?.mcpServers ?? {})) {
			if (path && !configured.has(name)) configured.set(name, { scope, file: path, config });
		}
	}
	const names = new Set([...configured.keys(), ...manager.getAllServerNames(), ...lists.disabledServers]);
	function get(name: string) {
		const entry = configured.get(name);
		const server = manager.describeServer(name);
		const liveConfig = manager.getServerConfig(name);
		const config = entry?.config ?? liveConfig;
		const enabled = isMcpServerEnabled(name, config ?? {}, lists);
		const revision = digest([name, entry, liveConfig, server?.origin, enabled]);
		return { entry, server, config, enabled, revision };
	}
	return { cwd, userPath, projectPath, names, get };
}

type Inventory = Awaited<ReturnType<typeof inventory>>;
type Selection = ReturnType<Inventory["get"]>;

// A login may take minutes. Keep its callback and credentials in the worker, not in a pending RPC or chat log.
type Login = {
	id: string;
	name: string;
	sessionId: string;
	controller: AbortController;
	url?: string;
	message: string;
	finished: boolean;
	failed: boolean;
	saved: boolean;
};
const logins = new WeakMap<AgentSession, Login>();

async function authorize(session: AgentSession, manager: MCPManager, digest: Digest, login: Login, selected: Selection, cwd: string) {
	const { name, controller, sessionId } = login;
	const { entry, config } = selected;
	const signal = AbortSignal.any([controller.signal, AbortSignal.timeout(300_000)]);
	const active = () => !session.isDisposed && session.sessionId === sessionId && session.sessionManager.getCwd() === cwd;
	try {
		check(config && (config.type === "http" || config.type === "sse"), "OAuth requires HTTP or SSE.");
		secureUrl(expandEnvVarsDeep(config.url));
		if (config.oauth?.redirectUri) {
			const redirect = secureUrl(expandEnvVarsDeep(config.oauth.redirectUri));
			check(["localhost", "127.0.0.1"].includes(redirect.hostname), "Desktop sign-in requires a local OAuth callback.");
		}
		// Defer any write-back until we have rechecked the selected revision after the browser round-trip.
		await reauthorizeMcpServer(name, {
			config, filePath: entry?.file ?? getMCPConfigPath("user", cwd), scope: entry?.scope ?? "user",
			discovered: !entry, sessionOwned: true,
		}, {
			authStorage: session.modelRegistry.authStorage, mcpManager: manager, cwd, signal, flowOwner: session,
			onAuth: info => {
				signal.throwIfAborted();
				check(active(), "The chat changed. Start sign-in again.");
				login.url = secureUrl(info.url).href;
				login.message = "Complete sign-in in your browser within five minutes. Check the site and permissions before granting access.";
				openPath(login.url);
			},
			onFlowComplete: () => {
				login.saved = true;
				login.url = undefined;
				login.message = "Signed in. Reconnecting…";
			},
		});
		check(active(), "Signed in. Chat changed; reconnect from the new chat.");
		const current = await inventory(session, manager, digest);
		check(active() && current.get(name).revision === selected.revision,
			"Signed in. Server changed during authorization; refresh before reconnecting.");
		// The profile's URL-keyed grant is sufficient. Never write expanded client secrets to a shared config.
		if (entry && (config.auth || hasMcpAuthorizationHeader(config))) {
			await updateMCPServer(entry.file, name, clearMcpClientAuthSurface(config));
		}
		check(active() && !session.isStreaming && !session.isCompacting, "Signed in. Connect after this turn finishes.");
		if (selected.server) {
			const state = await reconnectMcpManagerServer(manager, name, config);
			check(state === "connected", "Signed in, but reconnection is incomplete. Refresh or reconnect manually.");
		} else {
			await manager.mountServer(name, undefined, { signal: AbortSignal.timeout(30_000) });
		}
		if (active()) await session.refreshMCPTools(manager.getTools());
		login.message = "Signed in and connected.";
	} catch (error) {
		login.failed = !controller.signal.aborted;
		login.message = error instanceof Feedback ? error.message
			: login.saved ? "Signed in, but the server could not be refreshed. Try reconnecting."
			: controller.signal.aborted ? "Sign-in cancelled."
			: signal.aborted ? "Sign-in timed out. Try again."
			: error instanceof McpReauthRefusalError ? "This server does not require OAuth. Try connecting directly."
			: "Sign-in failed. Check OAuth support, client ID, callback settings and browser access.";
	} finally {
		login.url = undefined;
		login.finished = true;
	}
}

function catalog(manager: MCPManager, p: Params, selected: Selection) {
	const { section, id } = p;
	if (!section || selected.server?.status !== "connected" || p.revision !== selected.revision) return;
	const page = pageNumber(p.catalogPage);
	const offset = (page - 1) * PAGE;
	const items: { name: string; description: string }[] = [];
	let total = 0;
	function append(name: string, description?: string) {
		if (total++ >= offset && items.length < PAGE) items.push({ name: text(name, 256), description: text(description ?? "") });
	}
	if (section === "tools") {
		for (const tool of manager.getTools()) {
			if (tool.mcpServerName === id) append(tool.name, tool.description);
		}
	} else if (section === "prompts") {
		for (const prompt of manager.getServerPrompts(id) ?? []) {
			if (total < offset || items.length >= PAGE) {
				total++;
				continue;
			}
			const args = prompt.arguments?.slice(0, 16).map(arg => `${text(arg.name, 64)}${arg.required ? "" : "?"}`).join(", ");
			append(args ? `${text(prompt.name, 160)} (${args})` : prompt.name, prompt.description ?? prompt.title);
		}
	} else if (section === "resources") {
		const resources = manager.getServerResources(id);
		for (const resource of resources?.resources ?? []) append(resource.name, resource.description ?? resource.title ?? resource.mimeType);
		for (const template of resources?.templates ?? []) append(`Template · ${text(template.name, 240)}`, template.description ?? template.title);
	} else throw new Feedback("Unknown catalog section.");
	return { name: text(id, 100), revision: selected.revision, section, items, total, page, more: total > offset + PAGE };
}

function panel(session: AgentSession, manager: MCPManager, inv: Inventory, p: Params, note?: string) {
	const page = Math.min(pageNumber(p.page), Math.max(1, Math.ceil(inv.names.size / PAGE)));
	const offset = (page - 1) * PAGE;
	const rows = Array.from(inv.names).sort().slice(offset, offset + PAGE).map(name => {
		const { entry, server, config, enabled, revision } = inv.get(name);
		const remote = config?.type === "http" || config?.type === "sse";
		const signedIn = remote && !!lookupMcpOAuthCredential(session.modelRegistry.authStorage, config);
		const target = remote ? URL.parse(config.url)?.host : config?.command;
		return {
			name: text(name, 100), scope: entry?.scope ?? server?.origin ?? "override", revision,
			transport: config?.type ?? server?.transport ?? "stdio", target: text(target ?? "", 180),
			instructions: config?.instructions !== false, requestIds: config?.requestIdFormat ?? "number", timeout: config?.timeout ?? 30_000,
			enabled, signedIn, auth: signedIn ? "OAuth login saved" : !remote ? "" : hasMcpAuthorizationHeader(config)
				? "Authorization header" : config.oauth || config.auth?.type === "oauth" ? "OAuth configured" : "No configured login",
			status: server?.status ?? "disconnected", failed: !!server?.error,
			tools: server?.tools.length ?? 0, prompts: server?.prompts ?? 0,
			resources: (server?.resources ?? 0) + (server?.resourceTemplates ?? 0),
		};
	});
	const login = logins.get(session);
	return {
		kind: "mcp", rows, note, project: !!inv.projectPath, total: inv.names.size, page, more: inv.names.size > offset + PAGE,
		catalog: p.section ? catalog(manager, p, inv.get(p.id)) : undefined,
		login: login && login.sessionId === session.sessionId ? {
			id: login.id, name: text(login.name, 100), message: login.message, failed: login.failed,
			finished: login.finished, cancel: !login.finished && !login.saved, reopen: !!login.url,
		} : undefined,
	};
}

export async function mcp(
	session: AgentSession, action: string, p: Params, _reloadPluginState: () => Promise<void>, digest: Digest, manager: MCPManager | undefined,
): Promise<Record<string, unknown>> {
	try {
		check(manager, "MCP is not enabled for this session.");
		const inv = await inventory(session, manager, digest);
		const login = logins.get(session);
		if (login && login.sessionId !== session.sessionId && !login.finished) login.controller.abort();
		if (action === "mcp") return panel(session, manager, inv, p);
		if (action === "mcpCancel" || action === "mcpReopen") {
			check(login && login.id === p.login && !login.finished && !login.saved, "This sign-in is no longer pending.");
			if (action === "mcpCancel") {
				login.controller.abort();
				login.url = undefined;
				login.message = "Cancelling sign-in…";
			} else {
				check(login.url, "The authorization page is no longer available.");
				openPath(login.url);
			}
			return panel(session, manager, inv, p);
		}
		check(!session.isStreaming && !session.isCompacting, "Wait for this turn to finish before making changes.");
		check(!login || login.finished, "Finish or cancel the pending sign-in first.");
		const name = p.id;
		let note: string;
		if (action === "mcpReload") {
			check(await session.reloadMCPServers(), "This session does not own server discovery.");
			note = "MCP configuration reloaded.";
		} else if (action === "mcpAdd") {
			const file = p.scope === "user" ? inv.userPath : p.scope === "project" ? inv.projectPath : undefined;
			check(file, "Select a permitted configuration scope.");
			check(!inv.names.has(name), "A server with this name already exists.");
			await addMCPServer(file, name, serverConfig(p));
			note = "Configuration saved. Connect now or start a new chat.";
		} else {
			const selected = inv.get(name);
			const { entry, server, config, enabled, revision } = selected;
			check(name && inv.names.has(name) && p.revision === revision, "Server changed. Refresh and try again.");
			if (action === "mcpDiscover") {
				check(server?.status === "connected", "Connect this server first.");
				if (p.section === "tools") {
					await manager.refreshServerTools(name);
					await session.refreshMCPTools(manager.getTools());
				} else if (p.section === "resources") await manager.refreshServerResources(name);
				else if (p.section === "prompts") await manager.refreshServerPrompts(name);
				else throw new Feedback("Unknown catalog section.");
				return panel(session, manager, inv, p);
			}
			if (action === "mcpAuth" || action === "mcpConnect" || action === "mcpTest") {
				check(enabled && config, "Enable this server first.");
				if (action === "mcpAuth") {
					check(!server || matchingManagerServerConfig(manager, name, config), "The live server differs from the saved endpoint. Reload first.");
					const next: Login = {
						id: randomUUID(), name, sessionId: session.sessionId, controller: new AbortController(),
						message: "Discovering OAuth endpoints…", finished: false, saved: false, failed: false,
					};
					if (!login) session.addDisposer(() => logins.get(session)?.controller.abort());
					logins.set(session, next);
					void authorize(session, manager, digest, next, selected, inv.cwd);
					return panel(session, manager, inv, p);
				}
				if (action === "mcpTest") {
					await probeMcpConnection(entry ? expandEnvVarsDeep(config) : config, {
						authStorage: session.modelRegistry.authStorage, mcpManager: manager, cwd: inv.cwd,
					});
					return panel(session, manager, inv, p, "Connection test succeeded. Live state unchanged.");
				}
				if (server) {
					check(matchingManagerServerConfig(manager, name, config), "The live server differs from the saved endpoint. Reload first.");
					await manager.restartServer(name);
				} else {
					await manager.mountServer(name, undefined, { signal: AbortSignal.timeout(30_000) });
				}
				note = "Connected.";
			} else if (action === "mcpDisconnect") {
				await manager.disconnectServer(name);
				note = "Disconnected for this session.";
			} else {
				if (action === "mcpRemove" || action === "mcpEdit") {
					check(entry, "Only native server configurations can be changed here.");
					if (action === "mcpRemove") {
						await removeMCPServer(entry.file, name);
						note = "Server removed.";
					} else {
						await updateMCPServer(entry.file, name, serverConfig(p, entry.config));
						note = "Configuration updated. Reload before connecting.";
					}
				} else if (action === "mcpLogout") {
					check(config && (config.type === "http" || config.type === "sse"), "This server has no managed login.");
					const storage = session.modelRegistry.authStorage;
					const credential = lookupMcpOAuthCredential(storage, config);
					check(credential && await removeManagedMcpOAuthCredentials(storage,
						[credential.credentialId, ...mcpOAuthCredentialIdsForServerUrl(config.url)]), "No managed login for this profile.");
					note = "Local OAuth login removed. Revoke access at the provider to end other sessions.";
				} else {
					check(action === "mcpEnable" || action === "mcpDisable", "Unknown server action.");
					const enable = action === "mcpEnable";
					await setMcpServerEnabled({ userPath: inv.userPath, projectPath: inv.projectPath, sourcePath: entry?.file, name, enabled: enable });
					note = enable ? "Enabled. Connect or reload to apply." : "Server disabled.";
				}
				if (server && action !== "mcpEnable") await manager.disconnectServer(name);
			}
			await session.refreshMCPTools(manager.getTools());
		}
		return panel(session, manager, await inventory(session, manager, digest), { page: p.page }, note);
	} catch (error) {
		if (error instanceof Feedback) return { fault: error.message };
		throw error;
	}
}
