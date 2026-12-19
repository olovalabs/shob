import * as fs from "node:fs/promises";
import * as path from "node:path";
import {
	getPluginsDir, getPluginsLockfile, getPluginsNodeModules, getProjectPluginOverridesPath,
	isEnoent, normalizePathForComparison, withFileLock,
} from "@shob/utils";
import { cfgDisabledProviders } from "./config/model-settings";
import { getAllProvidersInfo, getCapability, listCapabilities, loadCapability } from "./discovery";
import { clearPluginRootsAndCaches, getExtensionNameFromPath, resolveOrDefaultProjectRegistryPath } from "./discovery/helpers";
import { listPackageExtensionModules } from "./extensibility/extensions/loader";
import type { Extension } from "./extensibility/extensions/types";
import { PluginManager, parseSettingValue, validateSetting } from "./extensibility/plugins/manager";
import {
	assertRuntimePackageName, buildPluginId, classifySource, getCachedPluginPath, getInstalledPluginsRegistryPath,
	getMarketplacesCacheDir, getMarketplacesRegistryPath, getPluginsCacheDir, isValidNameSegment, MarketplaceManager,
	parsePluginId, type InstalledPluginSummary, type MarketplacePluginEntry,
} from "./extensibility/plugins/marketplace";
import { extractPackageName, parsePluginSpec } from "./extensibility/plugins/parser";
import { normalizePluginRuntimeConfig } from "./extensibility/plugins/runtime-config";
import type { InstalledPlugin, PluginRuntimeConfig, PluginSettingSchema, ProjectPluginOverrides } from "./extensibility/plugins/types";
import { cfgDisabledExtensionList, cfgDisabledExtensions, cfgEnabledExtensions } from "./extensibility/settings";
import { redactMemorySecrets } from "./memory-backend/redact";
import type { AgentSession } from "./session/agent-session";
import { replaceFileAtomically } from "./utils/atomic-file";

const PAGE = 20;
const TRUST = "Only trust code you have reviewed. Plugins can read files and credentials, run commands and change agent behavior.";
const RELOAD = "Skills and commands refresh here. Start a new chat to replace loaded extension hooks and tools.";
const STALE = "Plugin state changed. Refresh and review the operation again.";
class PluginFeedback extends Error {}
function check(condition: unknown, message: string): asserts condition {
	if (!condition) throw new PluginFeedback(message);
}

type Params = Record<string, string>;
type Scope = "user" | "project";
type Action = { label: string; input?: string; secret?: boolean } & (
	| { view: string; target: string }
	| { ticket: string; warning: string; action: string }
);
type Row = { name: string; info: string; actions?: Action[] };
type Entry = { id: string; scope: Scope; market?: InstalledPluginSummary; pkg?: InstalledPlugin };
type Apply = (value: string) => Promise<unknown>;

function open(label: string, view: string, target = "", input?: string): Action {
	return { label, view, target, input };
}

// Never forward a config object, module error, command arguments or raw registry URL.
function text(value: unknown, limit = 240): string {
	if (typeof value !== "string") return "";
	const clean = redactMemorySecrets(value.slice(0, limit + 512))
		.replace(/[\p{Cc}\p{Cf}]/gu, " ")
		.replace(/\b(?:\w+:\/\/|(?:bearer|basic)\s+|[\w.-]*(?:password|secret|token|authorization|api[_-]?key)\s*[:=]\s*)\S+/gi, "[hidden]");
	return clean.length > limit ? `${clean.slice(0, limit)}…` : clean;
}

function sourceName(source: string): string {
	if (URL.canParse(source)) return text(new URL(source).host) || "local";
	return /^[\w.-]+\/[\w.-]+$/.test(source) ? text(source) : text(path.basename(source));
}

function catalogSource(entry: MarketplacePluginEntry): string {
	const source = entry.source;
	if (typeof source === "string") return `catalog path: ${text(source)}`;
	switch (source.source) {
		case "github": return `GitHub: ${text(source.repo)}`;
		case "npm": return `npm: ${text(source.package)}`;
		case "url": case "git-subdir": return `git: ${sourceName(source.url)}`;
	}
}

function specForReview(raw: string, source: boolean): string {
	const spec = raw.trim();
	check(spec && spec.length <= 512 && redactMemorySecrets(spec) === spec && !/[\p{Cc}\p{Cf}?]/u.test(spec),
		"Enter a source without credentials, control characters or query parameters.");
	if (source) {
		const url = URL.canParse(spec) ? new URL(spec) : undefined;
		check(path.isAbsolute(spec) || classifySource(spec) === "github" ||
			(url?.protocol === "https:" && !url.username && !url.password && !url.hash),
			"Use owner/repo, an HTTPS source without credentials, or an absolute local path.");
	} else {
		check(/^(?:(?:@[\w.~-]+\/)?[\w.~-]+(?:@[\w.~-]+)?|(?:github|gitlab|bitbucket|codeberg):[\w.-]+\/[\w.-]+(?:#[\w./-]+)?)(?:\[(?:\*|[\w.,-]*)\])?$/.test(spec),
			"Use an npm package, optionally @version, or github:owner/repo#ref. Features use [name,other].");
		const { packageName } = parsePluginSpec(spec);
		if (!packageName.includes(":")) assertRuntimePackageName(extractPackageName(packageName));
	}
	return spec;
}

async function readConfig<T extends object>(file: string, missing: T): Promise<T> {
	try {
		const data = await Bun.file(file).json();
		check(data && typeof data === "object" && !Array.isArray(data), "Repair the plugin configuration before editing.");
		return data;
	} catch (error) {
		if (isEnoent(error)) return missing;
		throw error;
	}
}

async function saveOverrides(file: string, overrides: ProjectPluginOverrides) {
	const dir = path.dirname(file);
	await fs.mkdir(dir, { recursive: true, mode: 0o700 });
	check(!(await fs.lstat(dir)).isSymbolicLink(), "Project overrides cannot be written through a linked directory.");
	const tmp = `${file}.${crypto.randomUUID()}.tmp`;
	try {
		await fs.writeFile(tmp, JSON.stringify(overrides, null, 2), { flag: "wx", mode: 0o600 });
		await replaceFileAtomically(tmp, file);
	} finally {
		await fs.rm(tmp, { force: true });
	}
}

function settingValue(value: string, schema: PluginSettingSchema): unknown {
	check(value.length <= 4096, "Settings accept at most 4,096 characters.");
	if (schema.type === "boolean") check(/^(true|false)$/.test(value), "Enter true or false.");
	if (schema.type === "number") check(value.trim() && Number.isFinite(Number(value)), "Enter a finite number.");
	const parsed = parseSettingValue(value, schema);
	check(validateSetting(parsed, schema).valid, "Value does not match the declared type, range or choices.");
	return parsed;
}

function interfaces(ext: Extension): string {
	const parts: string[] = [];
	for (const [kind, entries] of Object.entries({
		Tools: ext.tools, Commands: ext.commands, Events: ext.handlers, Flags: ext.flags, Shortcuts: ext.shortcuts,
		Messages: ext.messageRenderers, Composer: ext.composerShapes, Todos: ext.todoBackends,
	})) {
		if (!entries?.size) continue;
		const names: string[] = [];
		for (const name of entries.keys()) {
			if (names.length === 24) break;
			names.push(text(name, 64));
		}
		parts.push(`${kind} (${entries.size}): ${names.join(", ")}${entries.size > names.length ? " …" : ""}`);
	}
	if (ext.registersProviders) parts.push("Model providers");
	if (ext.linkSchemes.length) parts.push(`Link schemes: ${ext.linkSchemes.slice(0, 16).map(s => text(s, 32)).join(", ")}`);
	const renderers = ext.assistantTextRenderers.length + ext.assistantThinkingRenderers.length + ext.transcriptPresenters.length;
	if (renderers) parts.push(`${renderers} renderer registrations`);
	if (ext.fileWriteFallbackHandlers.length || ext.fileDeleteFallbackHandlers.length) parts.push("File fallback handlers");
	return parts.join("\n").slice(0, 3000) || "No registered interfaces";
}

async function panel(
	session: AgentSession, action: string, p: Params, digest: (value: unknown) => string,
) {
	const cwd = session.sessionManager.getCwd();
	const { settings } = session;
	const view = p.view || "installed";
	const target = p.target ?? "";
	const page = Number(p.page ?? 1);
	const filter = (p.filter ?? "").trim().toLowerCase();
	check(Number.isSafeInteger(page) && page >= 1 && page <= 10000 && filter.length <= 128 && target.length <= 512, "Invalid plugin page.");
	const rows: Row[] = [];
	let total = 0;
	let description = "";
	let apply: Apply | undefined;
	function include(name: string) {
		if (filter && !name.toLowerCase().includes(filter)) return false;
		const index = total++;
		return index >= (page - 1) * PAGE && index < page * PAGE;
	}
	// Rebuild the reviewed page under the write lock. Resolve actions from its live rows,
	// never from a path, setting schema, registry id or enabled flag supplied by the client.
	function change(label: string, revision: unknown, warning: string, run: Apply, options: {
		action?: string; input?: string; secret?: boolean;
	} = {}): Action {
		const command = options.action ?? "pluginsChange";
		const ticket = digest([session.sessionId, cwd, view, target, label, command, warning, revision]);
		if (action === command && p.ticket === ticket) apply = run;
		return { label, warning, ticket, action: command, input: options.input, secret: options.secret };
	}
	const result = () => ({ kind: "plugins", view, target, page, filter, more: total > page * PAGE, total, description, rows, apply });
	if (view === "interfaces") {
		const runner = session.extensionRunner;
		const ui = runner?.hasUI() ? runner.getUIContext() : undefined;
		const dialogs = ui ? ["select", "confirm", "input", ui.supportsEditor && "editor", ui.askDialog && "ask", ui.formDialog && "form"].filter(Boolean).join(", ") : "unavailable";
		description = `Live registrations · Desktop dialogs: ${dialogs}. Terminal-only UI and shortcuts are not mounted.`;
		if (session.hasPendingDeferredExtensions) description += " Some extensions are deferred until first use.";
		for (const ext of runner?.getLoadedExtensions() ?? []) {
			const name = text(ext.label || getExtensionNameFromPath(ext.path));
			if (include(name)) rows.push({ name, info: `${text(ext.path)}\n${interfaces(ext)}` });
		}
		for (const ext of session.preparedExtensions ?? []) {
			if (ext.error && include(text(ext.path))) rows.push({ name: text(ext.path), info: "Could not load this extension." });
		}
		return result();
	}
	if (view === "discovery" || view === "capability") {
		const providers = getAllProvidersInfo();
		const disabledProviders = new Set(cfgDisabledProviders.get(settings));
		const enabledIds = new Set(cfgEnabledExtensions.get(settings));
		const disabledIds = cfgDisabledExtensions.get(settings);
		const disabled = new Set(disabledIds);
		const blocked = settings.listReplacedBy(cfgDisabledExtensionList);
		const global = settings.getGlobalSettings();
		const globalIds = new Set(Array.isArray(global.disabledExtensions) ? global.disabledExtensions : []);
		const providerLayer = cfgDisabledProviders.provenance(settings);
		const toggle = (id: string, provider: boolean, off: boolean, revision: unknown) => {
			const label = off ? "Enable" : "Disable";
			return change(label, [id, revision, settings.revision], `${label} ${text(id)} in user discovery settings? This affects all matching ${provider ? "sources and their capabilities" : "IDs across projects"}. ${TRUST}`, async () => {
				(provider ? cfgDisabledProviders : cfgDisabledExtensionList).setMember(settings, id, { member: !off });
				await settings.flush();
			});
		};
		if (view === "discovery") {
			description = "Inspect discovered files without running them. Provider switches affect every capability listed, not just plugins.";
			for (const id of listCapabilities()) {
				const cap = getCapability(id)!;
				if (cap.toExtensionId && include(cap.displayName)) rows.push({ name: cap.displayName, info: cap.description, actions: [open("Inspect", "capability", id)] });
			}
			for (const item of providers) {
				if (!include(`${item.id} ${item.displayName}`)) continue;
				const off = disabledProviders.has(item.id);
				const locked = !["default", "global"].includes(providerLayer) || (global.disabledProviders != null && !Array.isArray(global.disabledProviders));
				rows.push({ name: `${item.displayName} · ${off ? "Disabled" : "Enabled"}`,
					info: `${item.capabilities.join(", ")}${locked ? " · controlled by layered settings" : ""}`,
					actions: locked ? [] : [toggle(item.id, true, off, item.capabilities)] });
			}
			return result();
		}
		const cap = getCapability(target);
		check(cap?.toExtensionId, "Unknown extension capability.");
		const roots = session.effectiveExtensionRoots;
		const modules = target === "extension-modules";
		const found = await loadCapability(target, {
			cwd, extensionRoots: roots, agentDir: settings.getAgentDir(), includeDisabled: true, includeDisabledProviders: true,
			providers: modules ? (roots.mode === "merge" ? ["native"] : []) : undefined,
			isSourceDisabled: source => disabledProviders.has(source.provider), disabledExtensions: disabledIds,
		});
		description = `${cap.displayName} · discovery, not live registrations. ${found.warnings.length} warnings. ${target === "mcps" ? "Use MCP servers to manage connections." : ""}`;
		const add = (id: string, file: string, source: string, block?: string) => {
			if (!include(`${text(id)} ${source}`)) return;
			const off = disabled.has(id);
			const reason = block ?? (blocked || enabledIds.has(id) || (off && !globalIds.has(id)) ? "controlled by higher settings" : undefined);
			rows.push({ name: text(id), info: `${source} · ${reason ?? (off ? "disabled" : "enabled")}\n${text(file)}`,
				actions: reason || target === "mcps" ? [] : [toggle(id, false, off, [source, file])] });
		};
		for (const item of found.all) {
			const id = cap.toExtensionId(item);
			if (!id) continue;
			const meta = item._source;
			add(id, meta.path, `${text(meta.providerName)} · ${meta.level}`, item._shadowed ? "shadowed" : disabledProviders.has(meta.provider) ? "provider disabled" : cap.validate?.(item) ? "invalid" : undefined);
		}
		if (modules) {
			const append = async (paths: readonly string[], plugins: boolean, configuredLevel: Scope) => {
				for (const entry of await listPackageExtensionModules(paths, cwd, { plugins, configuredLevel })) {
					add(`extension-module:${getExtensionNameFromPath(entry.path)}`, entry.path, `Package · ${entry.level}`,
						entry.toggleable && roots.mode === "merge" ? undefined : "explicit path");
				}
			};
			await append(roots.explicit, roots.mode === "merge", "user");
			if (roots.mode === "merge") await append(roots.configured, false, roots.configuredLevel);
		}
		return result();
	}

	const project = await resolveOrDefaultProjectRegistryPath(cwd);
	const manager = new PluginManager(cwd);
	const market = new MarketplaceManager({
		marketplacesRegistryPath: getMarketplacesRegistryPath(), installedRegistryPath: getInstalledPluginsRegistryPath(),
		projectInstalledRegistryPath: project, marketplacesCacheDir: getMarketplacesCacheDir(), pluginsCacheDir: getPluginsCacheDir(),
		clearPluginRootsCache: clearPluginRootsAndCaches,
	});
	if (view === "sources") {
		description = "Choose a marketplace to browse its cached catalog, or install an npm or Git package for your user. Never enter credentials.";
		rows.push({ name: "Install from source", info: TRUST, actions: [
			open("Install package", "package", "", "@scope/name@version or github:owner/repo#ref"),
			open("Add marketplace", "source", "", "owner/repo, HTTPS URL or absolute local path"),
		] });
		for (const source of await market.listMarketplaces()) {
			if (!isValidNameSegment(source.name) || !include(source.name)) continue;
			const info = `${source.sourceType} · ${sourceName(source.sourceUri)}`;
			rows.push({ name: text(source.name), info, actions: [
				open("Browse", "catalog", source.name),
				change("Update", source, `Fetch a new catalog for ${source.name} (${info})? This contacts the configured source.`, () => market.updateMarketplace(source.name)),
				change("Remove", source, `Remove ${source.name} and its cached catalog? Installed plugins are retained.`, () => market.removeMarketplace(source.name), { action: "pluginsSourceRemove" }),
			] });
		}
		return result();
	}
	if (view === "package" || view === "source") {
		const source = view === "source";
		const spec = specForReview(target, source);
		if (!source) await manager.install(spec, { dryRun: true });
		const info = source ? "Add this user marketplace and fetch its catalog?" : `Install this user package, replacing any existing version? Installation executes extension code immediately. ${TRUST}`;
		description = "Review the source. Unpinned versions and references can change between review and installation.";
		total = 1;
		rows.push({ name: spec, info, actions: [change(source ? "Add marketplace" : "Install package", spec, `${info}\n${spec}`,
			source ? () => market.addMarketplace(spec) : () => manager.install(spec))] });
		return result();
	}
	const installed = await market.listInstalledPlugins();
	if (view === "catalog") {
		const source = (await market.listMarketplaces()).find(entry => entry.name === target);
		check(source && isValidNameSegment(target), STALE);
		description = `${target} · ${sourceName(source.sourceUri)}. Project installations can shadow user plugins. ${TRUST}`;
		for (const item of await market.listAvailablePlugins(target)) {
			if (!isValidNameSegment(item.name) || !include(item.name)) continue;
			const id = buildPluginId(item.name, target);
			const origin = catalogSource(item);
			const version = text(item.version) || "unversioned";
			const exposes = ["commands", "agents", "hooks", "mcpServers", "lspServers", "dapAdapters"].filter(k => Object.hasOwn(item, k));
			const actions: Action[] = [];
			for (const scope of ["user", "project"] as const) {
				if (scope === "project" && !project) continue;
				const existing = installed.find(e => e.scope === scope && e.id === id);
				const label = `${existing ? "Reinstall" : "Install"} · ${scope}`;
				actions.push(change(label, [source, item, existing, project], `${label}: ${id} (${version}, ${origin})? The cached package is shared between scopes. ${TRUST}`,
					() => market.installPlugin(item.name, target, { scope, force: !!existing })));
			}
			rows.push({ name: `${text(id)} · ${version}`, info: [origin, exposes.join(", "), text(item.description)].filter(Boolean).join("\n"), actions });
		}
		return result();
	}
	check(view === "installed" || view === "configure", "Unknown plugin view.");
	const overrideFile = getProjectPluginOverridesPath(cwd);
	const projectConfig = project && normalizePathForComparison(path.dirname(path.dirname(project))) === normalizePathForComparison(path.dirname(overrideFile));
	const [packages, runtime, overrides] = await Promise.all([
		manager.list(), readConfig<Partial<PluginRuntimeConfig>>(getPluginsLockfile(), {}).then(normalizePluginRuntimeConfig),
		readConfig<ProjectPluginOverrides>(overrideFile, {}),
	]);
	const entries: Entry[] = packages.map(pkg => ({ id: pkg.name, scope: "user", pkg }));
	for (const entry of installed) entries.push({ id: entry.id, scope: entry.scope, market: entry });
	for (const entry of entries) {
		const { id, scope, market: record } = entry;
		const key = digest([id, scope, !!record]);
		if (view === "configure" ? target !== key : !include(text(id))) continue;
		const parsed = parsePluginId(id);
		const first = record?.entries[0];
		if (record && (!parsed || !first || !record.entries.every(e => e.installPath === getCachedPluginPath(getPluginsCacheDir(), parsed.marketplace, parsed.name, e.version)))) {
			rows.push({ name: text(id), info: "Unexpected marketplace cache location. Inspect the registry before making changes." });
			continue;
		}
		const pkg = entry.pkg ?? (first && parsed ? await manager.getPlugin(parsed.name, { path: first.installPath }) : undefined);
		const name = pkg?.name ?? parsed?.name ?? id;
		assertRuntimePackageName(name);
		check(!Object.hasOwn(Object.prototype, name), "Reserved package name.");
		const state = runtime.plugins[name];
		const version = text(first?.version ?? pkg?.version) || "unversioned";
		const enabled = record ? first?.enabled !== false : state?.enabled ?? true;
		const projectDisabled = !!overrides.disabled?.includes(name);
		const revision = digest([entry, pkg, project, state, runtime.settings[name], overrides]);
		const title = `${text(id)} · ${scope} · ${version}`;
		const manifest = pkg?.manifest;
		const features = manifest?.features ?? {};
		const schema = manifest?.settings ?? {};
		if (view === "installed") {
			const actions: Action[] = [];
			const linked = !record && pkg && normalizePathForComparison(pkg.path) !== normalizePathForComparison(path.join(getPluginsNodeModules(), name));
			const label = enabled ? "Disable" : "Enable";
			if (record || state) actions.push(change(label, revision, `${label} ${title}? ${TRUST}`, () => record ? market.setPluginEnabled(id, !enabled, scope) : manager.setEnabled(name, !enabled)));
			if (manifest && (Object.keys(features).length || Object.keys(schema).length || (!record && projectConfig))) actions.push(open("Configure", "configure", key));
			if (!linked) actions.push(change("Remove", revision, `Remove ${title} and its stored package state? This cannot be undone. Project overrides are retained.`,
				() => record ? market.uninstallPlugin(id, scope) : manager.uninstall(name), { action: "pluginsRemove" }));
			const info = [record ? "Marketplace" : "npm / linked", enabled ? "enabled" : "disabled", record?.shadowedBy && "shadowed by project", projectDisabled && "blocked in project"].filter(Boolean).join(" · ");
			rows.push({ name: title, info: `${info}\n${text(manifest?.description)}`, actions });
			continue;
		}
		description = `${title} · Settings follow package ${text(name)}. Project overrides win. Secrets are write-only and stay in the user lockfile.`;
		if (!record && projectConfig) {
			const label = projectDisabled ? "Allow in project" : "Block in project";
			rows.push({ name: "Project override", info: "Allowing a package does not enable a disabled user installation.", actions: [
				change(label, revision, `${label}: ${title}? ${TRUST}`, async () => {
					overrides.disabled = projectDisabled ? overrides.disabled!.filter(n => n !== name) : [...(overrides.disabled ?? []), name];
					await saveOverrides(overrideFile, overrides);
				}),
			] });
		}
		const defaults = Object.keys(features).filter(k => features[k]?.default);
		const projectFeatures = overrides.features?.[name];
		for (const layer of ["user", "project"] as const) {
			if ((layer === "user" && (scope !== "user" || !state)) || (layer === "project" && !projectConfig)) continue;
			const selection = layer === "user" ? state.enabledFeatures : projectFeatures;
			const selected = selection ?? (scope === "user" ? state?.enabledFeatures : pkg?.enabledFeatures) ?? defaults;
			const set = async (next: string[] | null) => {
				if (layer === "user") return manager.setEnabledFeatures(name, next);
				const values = overrides.features ??= {};
				if (next) values[name] = next;
				else delete values[name];
				await saveOverrides(overrideFile, overrides);
			};
			if (selection && include(`features ${layer}`)) rows.push({ name: `Features · ${layer}`, info: "Replace the custom selection with inherited defaults.",
				actions: [change("Reset features", [revision, layer], `Reset ${layer} features for ${title}? ${TRUST}`, () => set(null))] });
			for (const [feature, def] of Object.entries(features)) {
				if (!include(`${layer} ${text(feature)}`)) continue;
				const on = selected.includes(feature);
				const label = on ? "Disable" : "Enable";
				rows.push({ name: `${text(feature)} · ${layer} · ${on ? "on" : "off"}`, info: text(def.description), actions: [
					change(label, [revision, layer, feature], `${label} feature ${text(feature)} for ${title} (${layer})? ${TRUST}`,
						() => set(on ? selected.filter(k => k !== feature) : [...selected, feature])),
				] });
			}
		}
		for (const [field, def] of Object.entries(schema)) {
			if (!include(text(field)) || Object.hasOwn(Object.prototype, field) || !def || !["string", "number", "boolean", "enum"].includes(def.type)) continue;
			const secret = !!def.secret || /secret|passw|token|credential|api[_-]?key|authorization|private[_-]?key/i.test(field);
			const choices = def.type === "enum" && !secret ? def.values.slice(0, 64).map(v => text(v, 64)).join(" / ") : undefined;
			const range = def.type === "number" ? `${def.min ?? "−∞"} to ${def.max ?? "∞"}` : undefined;
			const info = [text(def.description), choices, range];
			const actions: Action[] = [];
			for (const layer of ["user", "project"] as const) {
				if (layer === "project" && !projectConfig) continue;
				const values = (layer === "user" ? runtime.settings : overrides.settings)?.[name];
				const exists = !!values && Object.hasOwn(values, field);
				const current = exists ? values[field] : undefined;
				const display = typeof current === "boolean" || typeof current === "number" || def.type === "enum" ? text(String(current)) : "configured";
				info.push(`${layer}: ${exists ? (secret ? "masked" : display) : "inherited"}`);
				const update = async (value?: string) => {
					const next = value === undefined ? undefined : settingValue(value, def);
					if (layer === "user") return next === undefined ? manager.deletePluginSetting(name, field) : manager.setPluginSetting(name, field, next);
					const projectValues = (overrides.settings ??= {})[name] ??= {};
					if (next === undefined) delete projectValues[field];
					else projectValues[field] = next;
					await saveOverrides(overrideFile, overrides);
				};
				const subject = `${text(field)} for ${title} (${layer})`;
				if (!secret || layer === "user") actions.push(change(`Set · ${layer}`, [revision, field, layer], `Save ${subject}? ${secret ? "Stored locally as plaintext in the private user lockfile." : layer === "project" ? "Project configuration may be shared with others." : ""} ${TRUST}`, update,
					{ input: secret ? "New secret" : def.type === "boolean" ? "true or false" : `New ${def.type} value`, secret }));
				if (exists) actions.push(change(`Reset · ${layer}`, [revision, field, layer], `Remove ${subject} and use the inherited value?`, () => update()));
			}
			rows.push({ name: `${text(field)} · ${def.type}${secret ? " · secret" : ""}`, info: info.filter(Boolean).join("\n"), actions });
		}
		return result();
	}
	check(view === "installed", STALE);
	description = RELOAD;
	return result();
}

export async function plugins(
	session: AgentSession, action: string, p: Params, reloadPluginState: () => Promise<void>, digest: (value: unknown) => string,
): Promise<Record<string, unknown>> {
	try {
		let note: string | undefined;
		if (action !== "plugins") {
			const idle = () => check(!session.isStreaming && !session.isCompacting, "Wait for the active turn to finish before changing plugins.");
			idle();
			if (action !== "pluginsReload") {
				await fs.mkdir(getPluginsDir(), { recursive: true, mode: 0o700 });
				await withFileLock(getPluginsLockfile(), async () => {
					const { apply } = await panel(session, action, p, digest);
					check(apply, STALE);
					idle();
					await apply(p.value ?? "");
				});
			}
			try {
				await reloadPluginState();
				note = `${action === "pluginsReload" ? "Reloaded." : "Change saved."} ${RELOAD}`;
			} catch {
				note = `${action === "pluginsReload" ? "" : "Change saved. "}Reload failed. Refresh the inventory and try Reload again.`;
			}
			if (p.view === "package" || p.view === "source") p = { view: p.view === "package" ? "installed" : "sources" };
		}
		const { apply: _apply, ...data } = await panel(session, "plugins", p, digest);
		return { ...data, note };
	} catch (error) {
		return { fault: error instanceof PluginFeedback ? error.message : "Plugin request failed. Check the package, marketplace source and file permissions, then refresh before retrying." };
	}
}
