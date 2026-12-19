import { orderedSettings } from "./config/all-settings";
import { type AnySetting, settingValuesEqual } from "./config/registry";
import type { Settings } from "./config/settings";
import type { SubmenuOption } from "./config/settings-defs";
import { redactMemorySecrets } from "./memory-backend/redact";
import type { AgentSession } from "./session/agent-session";

const PAGE = 12;
const MAX_BYTES = 8192;
type Digest = (value: unknown) => string;

// Never offer a second path around desktop grants, operator policy, or extension trust checks.
const POLICY: Record<string, true> = {
	"tools.approval": true, "tools.approvalMode": true, "tools.approvalKeys": true, "tools.restrictedFolders": true,
	"bash.patterns": true, "bash.allowedEnvVars": true, "bash.gitGuard": true, "bash.allowCompoundCommands": true,
	"bashInterceptor.enabled": true, "bashInterceptor.patterns": true, "toolInterceptor.enabled": true, "toolInterceptor.rules": true,
	"eval.envPassthrough.names": true, "eval.envPassthrough.prefixes": true, "task.perCallModel": true, "task.perCallModelAllow": true,
	"task.agentMcp": true, "mcp.allowedServers": true, "mcp.enableProjectConfig": true, "workspace.additionalDirectories": true,
	modelRoles: true, modelPresets: true, modelPreset: true, "security.enabled": true, "secrets.enabled": true, "share.redactSecrets": true,
	extensions: true, enabledExtensions: true, disabledExtensions: true, "computer.enabled": true, "computer.takeover": true,
	"dev.autoqaConsent": true,
	"lsp.projectConfig": true, "lsp.localBinaries": true, "lsp.workspaceDiagnostics": true, "task.crossInstance": true,
	"task.peerMessaging": true, "task.agentModelOverrides": true, "task.agentAccountPools": true,
};

function privateSetting(setting: AnySetting): boolean {
	if (setting.isCredential || (POLICY[setting.id] && (setting.type === "array" || setting.type === "record"))) return true;
	return /^(?:auth\.broker\.|auth\.accountPolicies$|images\.urls\.(?:options|command)$|stream\.redactPatterns$|searxng\.basicUsername$|shellCommandPrefix$)/.test(setting.id);
}

// Bound traversal before serializing mixed records, including YAML aliases. Never partially
// redact an editable value: saving a placeholder would overwrite the original secret.
function safeValue(value: unknown): boolean {
	let left = MAX_BYTES;
	function inspect(item: unknown, depth: number): boolean {
		if (--left < 0 || depth > 16) return false;
		if (typeof item === "string") {
			left -= item.length;
			return left >= 0 && redactMemorySecrets(item) === item &&
				!/(?:\b(?:bearer|basic)\s+\S+|-----BEGIN [^\n]*PRIVATE KEY|:\/\/[^/\s]*@|(?:api[_-]?key|authorization|password|secret|token)\s*[:=])/i.test(item);
		}
		if (typeof item === "number") return Number.isFinite(item);
		if (!item || typeof item !== "object") return true;
		for (const key in item) {
			if (!Object.hasOwn(item, key) || /^(?:__proto__|constructor|prototype)$|(?:password|secret|credential|authorization|api[_-]?key|token)$/i.test(key)) return false;
			left -= key.length;
			if (left < 0 || !inspect((item as Record<string, unknown>)[key], depth + 1)) return false;
		}
		return true;
	}
	return inspect(value, 0) && (value === undefined || Buffer.byteLength(JSON.stringify(value)) <= MAX_BYTES);
}

function globalValue(global: unknown, setting: AnySetting): unknown {
	for (const part of setting.segments) {
		if (!global || typeof global !== "object" || !Object.hasOwn(global, part)) return undefined;
		global = (global as Record<string, unknown>)[part];
	}
	return global;
}

function choices(setting: AnySetting): readonly SubmenuOption[] {
	if (setting.type === "boolean") return [{ value: "true", label: "On" }, { value: "false", label: "Off" }];
	const options = setting.ui?.options;
	if (setting.enumValues) {
		return setting.enumValues.map(value => {
			const option = options !== "runtime" && options?.find(item => item.value === value);
			return option || { value, label: value };
		});
	}
	if (options && options !== "runtime") {
		if (setting.type !== "number") return options;
		return options.flatMap(option => {
			const value = option.value === "default" ? setting.definition.default : Number(option.value);
			return typeof value === "number" && Number.isFinite(value) ? [{ ...option, value: String(value) }] : [];
		});
	}
	return [];
}

function preview(value: unknown): string {
	if (value === undefined) return "Unset";
	const text = JSON.stringify(value);
	return text.length > 240 ? `${text.slice(0, 240).toWellFormed()}…` : text;
}

function describe(store: Settings, global: unknown, setting: AnySetting, digest: Digest) {
	const { id, type, ui } = setting;
	const saved = globalValue(global, setting);
	const source = setting.provenance(store);
	const row = {
		id, type, source, saved: saved !== undefined,
		label: ui?.label, section: ui ? [ui.tab, ui.group].filter(Boolean).join(" · ") : "Advanced",
		description: ui?.description, warning: ui?.warning,
	};
	if (privateSetting(setting)) return { ...row, blocked: "Private setting. Values are never sent to the desktop." };
	const effective = setting.get(store);
	const fallback = setting.definition.default;
	if (!safeValue(saved) || !safeValue(effective) || !safeValue(fallback)) {
		return { ...row, blocked: "Sensitive or oversized value. Edit in the runtime configuration file." };
	}
	const values = {
		...row, effective: preview(effective), fallback: preview(fallback),
		global: saved === undefined ? undefined : preview(saved),
	};
	if (POLICY[id] || id.startsWith("auth.")) return { ...values, blocked: "Read-only here: access or trust policy." };
	if (source === "project" && ui?.condition?.endsWith("NotProject")) {
		return { ...values, blocked: "Read-only while supplied by this project." };
	}
	if (store.sessionPresetDecides(setting)) return { ...values, blocked: "This session’s model preset controls this setting." };
	if (!store.getStorage() || store.isMirror) return { ...values, blocked: "No writable global configuration in this session." };
	// Never promote a project, environment, or runtime override into global configuration.
	const initial = saved ?? fallback;
	return {
		...values, revision: digest([id, source, saved !== undefined, saved, effective]),
		initial: typeof initial === "string" ? initial : JSON.stringify(initial) ?? "",
		choices: choices(setting), ordered: ui?.ordered === true,
	};
}

function parse(setting: AnySetting, input: string): unknown {
	if (Buffer.byteLength(input) > MAX_BYTES) throw new Error("Too large");
	const value: unknown = setting.type === "string" ? input
		: setting.type === "record" || setting.type === "array" ? JSON.parse(input)
		: setting.parse(input);
	if (!safeValue(value)) throw new Error("Private or oversized value");
	if (Array.isArray(value)) {
		const options = choices(setting);
		if (options.length && (new Set(value).size !== value.length || value.some(item => !options.some(o => o.value === item)))) {
			throw new Error("Invalid selection");
		}
		if (!setting.definition.pathScoped && value.some(item => typeof item !== "string")) throw new Error("Expected strings");
	}
	setting.checkRaw(value);
	setting.assertWritable(value);
	return value;
}

function matches(setting: AnySetting, query: string): boolean {
	if (!query) return true;
	const ui = setting.ui;
	const text = [setting.id, setting.type, ui?.tab ?? "advanced", ui?.group, ui?.label, ui?.description, ui?.warning];
	if (text.some(value => value?.toLowerCase().includes(query))) return true;
	return !privateSetting(setting) && choices(setting).some(option =>
		option.label.toLowerCase().includes(query) || option.value.toLowerCase().includes(query));
}

export async function settings(
	session: AgentSession, action: string, p: Record<string, string>, _reloadPluginState: () => Promise<void>, digest: Digest,
) {
	const store = session.settings;
	const registry = orderedSettings();
	const query = (p.query ?? "").trim();
	if (Buffer.byteLength(query) > 256) return { fault: "Use a shorter settings search." };
	const savedOnly = p.filter === "saved";
	let note: string | undefined;
	if (action !== "settings") {
		if (action !== "settingsSet" && action !== "settingsReset") return { fault: "Unknown settings action." };
		const setting = registry.find(item => item.id === p.id);
		if (!setting || privateSetting(setting)) return { fault: "This setting cannot be changed here." };
		if (session.isStreaming || session.isCompacting) return { fault: "Wait for this turn to finish before changing settings." };
		const sessionId = session.sessionId;
		const cwd = store.getCwd();
		await store.reloadFromDisk();
		if (session.isStreaming || session.isCompacting || session.sessionId !== sessionId || session.settings !== store || store.getCwd() !== cwd) {
			return { fault: "This chat changed. Refresh before editing." };
		}
		const row = describe(store, store.getGlobalSettings(), setting, digest);
		if ("blocked" in row) return { fault: row.blocked };
		if (p.revision !== row.revision) return { fault: "This setting changed. Refresh before editing." };
		const reset = action === "settingsReset";
		if (reset) {
			if (!row.saved) return { fault: "This setting already inherits its value." };
			setting.unset(store);
		} else {
			if (p.value === undefined) return { fault: "Enter a value." };
			try {
				setting.set(store, parse(setting, p.value));
			} catch {
				return { fault: `Invalid ${setting.type} for ${setting.id}. Check the allowed values, format and size (8 KiB). Never enter secrets.` };
			}
		}
		const staged = globalValue(store.getGlobalSettings(), setting);
		try {
			await store.flush();
		} catch {
			return { fault: "The change is pending but could not be saved. Check configuration file permissions and refresh." };
		}
		if (!settingValuesEqual(staged, globalValue(store.getPersistedGlobalSettings(), setting))) {
			return { fault: "Another edit won. Refresh to see the saved configuration." };
		}
		note = `${reset ? "Removed global value for" : "Saved"} ${setting.id}. Effective source: ${setting.provenance(store)}.`;
	}
	const global = store.getGlobalSettings();
	const needle = query.toLowerCase();
	const filtered = registry.filter(item => (!savedOnly || globalValue(global, item) !== undefined) && matches(item, needle));
	const page = Math.max(1, Math.min(Math.ceil(filtered.length / PAGE), Math.floor(Number(p.page)) || 1));
	const offset = (page - 1) * PAGE;
	return {
		kind: "settings", query, savedOnly, note, page, total: filtered.length, more: offset + PAGE < filtered.length,
		rows: filtered.slice(offset, offset + PAGE).map(item => describe(store, global, item, digest)),
	};
}
