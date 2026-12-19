import { readSync, writeSync } from "node:fs";
import * as path from "node:path";
import { parseArgs } from "node:util";
import { logger, postmortem } from "@shob/utils";
import { cfgOffline } from "./config/auxiliary-model-policy";
import { Settings } from "./config/settings";
import type { ExtensionUIContext } from "./extensibility/extensions/types";
import type { RpcSubagentHost } from "./modes/runtime-init";
import { claimRpcInput } from "./modes/rpc/rpc-input";
import { runRpcMode } from "./modes/rpc/rpc-mode";
import { AgentLifecycleManager } from "./registry/agent-lifecycle";
import { createAgentSession } from "./sdk";
import { cfgWorkspaceAdditionalDirectories } from "./session/context-settings";
import { recordSessionActivation } from "./session/exit-diagnostics";
import { SessionModelRestoreError } from "./session/model-restore-error";
import { findSessionContinuation } from "./session/session-listing";
import { SessionManager } from "./session/session-manager";
import { forkIfMovedAway } from "./session/session-transfer";
import { createPersistedSubagentReviverFactory } from "./task/persisted-revive";
import { cfgTaskAgentIdleTtlMs } from "./task/settings";
import { parseConfiguredThinkingLevel } from "./thinking/levels";
import { cfgToolsApprovalMode } from "./tools/settings";

async function openSession(cwd: string, directory?: string, file?: string): Promise<SessionManager> {
	if (!file) return SessionManager.create(cwd, directory);
	const continuation = await findSessionContinuation(file);
	const manager = await SessionManager.open(continuation?.session.path ?? file, directory, undefined, {
		throwIfMissing: true,
	});
	return forkIfMovedAway(manager, directory);
}

// The parent may load this module before the user submits a prompt. Wait
// before any session/store or extension initialization; a raw one-byte read
// leaves any JSON frames already queued behind the activation byte intact.
function waitForDesktopActivation(): boolean {
	if (process.env.SHOB_RUNTIME_PREWARM_TRACE === "1") {
		writeSync(2, "[startup] desktop.rpc:waiting-for-activation\n");
	}
	const byte = Buffer.alloc(1);
	if (readSync(0, byte, 0, 1, null) === 0) return false;
	if (byte[0] !== 0x0a) throw new Error("Invalid desktop RPC activation byte");
	return true;
}

export async function rpc(args: string[]): Promise<void> {
	const { values } = parseArgs({
		args,
		options: {
			model: { type: "string" },
			prewarm: { type: "boolean" },
			thinking: { type: "string" },
			"session-dir": { type: "string" },
			session: { type: "string" },
			"no-session": { type: "boolean" },
			"no-context-files": { type: "boolean" },
			"no-extensions": { type: "boolean" },
			"no-lsp": { type: "boolean" },
			"no-tools": { type: "boolean" },
			tools: { type: "string" },
			"approval-mode": { type: "string" },
			offline: { type: "boolean" },
			extension: { type: "string", multiple: true },
			skill: { type: "string", multiple: true },
		},
	});
	const thinkingLevel = parseConfiguredThinkingLevel(values.thinking);
	if (values.thinking !== undefined && !thinkingLevel) throw new Error("Invalid thinking level");
	if (values["no-session"] && values.session) throw new Error("Cannot resume an in-memory session");
	if (values.prewarm && !waitForDesktopActivation()) return;
	const input = claimRpcInput();
	const cwd = process.cwd();
	// RPC is only the desktop transport; inherit the interactive Shob settings layers.
	const settings = await Settings.init({ cwd });
	const approvalMode = values["approval-mode"];
	if (approvalMode !== undefined) {
		if (approvalMode !== "write" && approvalMode !== "yolo") throw new Error("Invalid approval mode");
		cfgToolsApprovalMode.override(settings, approvalMode);
	}
	if (values.offline) cfgOffline.override(settings, true);
	const sessionManager = values["no-session"]
		? SessionManager.inMemory()
		: await openSession(cwd, values["session-dir"], values.session);
	const enableLsp = !values["no-lsp"] && !values["no-tools"];
	// runRpcMode attaches the transport before initializing extensions or accepting prompts.
	let ui: ExtensionUIContext;
	const subagentHost: RpcSubagentHost = {
		requiredExtensions: (values.extension ?? []).map(file => path.resolve(file)),
		dialogs: {
			input: (...args) => ui.input(...args),
			select: (...args) => ui.select(...args),
			confirm: (...args) => ui.confirm(...args),
			editor: (...args) => ui.editor(...args),
			formDialog: (...args) => ui.formDialog!(...args),
		},
	};
	const created = await createAgentSession({
		cwd,
		subagentHost,
		settings,
		sessionManager,
		modelPattern: values.model,
		thinkingLevel,
		scopedModelsFromSettings: true,
		additionalDirectories: [...cfgWorkspaceAdditionalDirectories.get(settings)],
		enableLsp,
		toolNames: values["no-tools"] ? [] : values.tools?.split(","),
		restrictToolNames: values["no-tools"],
		disableExtensionDiscovery: values["no-extensions"] || values["no-tools"],
		additionalExtensionPaths: values.extension,
		skillPaths: values.skill,
		noContextFiles: values["no-context-files"],
		promptFiles: values["no-context-files"] ? undefined : {},
		hasUI: true,
		allowSessionModelFallback: false,
		settingsApproval: false,
		backgroundLifecycle: "externalHost",
		// Shob owns both initial titles and later title refreshes.
		autoTitle: false,
		showsTitle: false,
	}).catch(async error => {
		if (error instanceof SessionModelRestoreError) {
			const notice = { type: "notice", level: "error", message: error.message, source: "session-model-restore" };
			const { promise, resolve } = Promise.withResolvers<void>();
			process.stdout.write(`${JSON.stringify(notice)}\n`, () => resolve());
			await promise;
		}
		throw error;
	});
	const { session, eventBus, subagentEventBus, mcpManager, setToolUIContext } = created;
	if (values.model && !session.model) {
		await session.dispose();
		throw new Error(created.modelFallbackMessage ?? "Unknown model");
	}
	// LSP is mounted into bash by the default tool configuration. Keep
	// it top-level in desktop chat so both Build and Plan emit its typed result,
	// without altering the rest of the tool command configuration.
	const mounted = session.getMountedToolCommandNames();
	if (mounted.includes("lsp") && session.hasBuiltInTool("lsp")) {
		await session.setActiveToolPresentation(
			session.getEnabledToolNames(),
			mounted.filter(name => name !== "lsp"),
		);
	}
	recordSessionActivation(session.sessionManager);
	const { modelRegistry } = session;
	AgentLifecycleManager.global().setPersistedSubagentReviverFactory(
		createPersistedSubagentReviverFactory({
			session,
			settings,
			modelRegistry,
			authStorage: modelRegistry.authStorage,
			enableLsp,
			eventBus,
			subagentEventBus,
			subagentHost,
		}),
		() => Math.trunc(Number(cfgTaskAgentIdleTtlMs.get(settings)) || 0),
	);
	settings.startWatching();
	postmortem.register("settings-file-watcher", () => settings.stopWatching(), { exitOnly: true });
	logger.endTiming();
	return runRpcMode(session, {
		input,
		setToolUIContext(context, hasUI) {
			ui = context;
			setToolUIContext(context, hasUI);
		},
		subagentEventBus,
		mcpManager,
		liveUsage: true,
		desktopPlan: true,
	});
}
