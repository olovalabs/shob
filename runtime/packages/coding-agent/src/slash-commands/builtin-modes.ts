import { feedback } from "../modes/view-model/chrome/status-notice";
import type { Api, Model } from "@shob/ai";
import { serviceTierFamily } from "@shob/ai/types";
import { errorMessage, prompt } from "@shob/utils";
import {
	formatModelString,
	getModelMatchPreferences,
	type ResolveCliModelResult,
	resolveCliModel,
	splitCliModelSpeed,
} from "../config/model-resolver";
import { type ModelSpeed, modelSpeedError, realizesServiceTierSetting } from "../config/service-tier";
import type { Settings } from "../config/settings";
import {
	applyModelPreset,
	deleteModelPreset,
	formatModelPresetSwitch,
	getModelPresetNames,
	isValidModelPresetName,
	type ModelPresetSession,
	saveSessionModelPreset,
} from "../config/model-presets";
import ratchetKickoffPrompt from "../prompts/ratchet-kickoff.md" with { type: "text" };
import type { AgentSession } from "../session/agent-session";
import { modelMentionSelector } from "../session/model-mention-syntax";
import type { SamplingParameter } from "../session/session-entries";
import { CLI_THINKING_LEVELS } from "../thinking/cli-levels";
import { getConfiguredThinkingLevelMetadata } from "../thinking/levels";
import { noThinkingMessage, resolveThinkingArgument } from "./helpers/effort";
import { parseSubcommand, usage } from "./helpers/parse";
import { handleSecurityCommand } from "./helpers/security";
import { inlineChoice, replyHandlers, subcommands, toggleTarget } from "./helpers/spec-handlers";
import type { SlashCommandResult, SlashCommandRuntime, SlashCommandSpec } from "./types";
import { cfgComputerEnabled, cfgRatchetEnabled } from "../tools/settings";
import { COMPUTER_PRELUDE, switchPrelude } from "../eval/mentionable-preludes";
import { cfgPrewalkFrom, cfgPrewalkInto, cfgSkillful } from "../session/settings";
import { formatSlowModeResetClock } from "../session/anthropic-slow-mode";
import { cfgExtendedContext } from "../session/context-settings";
import { formatKeyHint } from "../ui/keys/hints";

/**
 * Resolve a `/model` / `/switch` / `/prewalk` selector the way `omp bench` and
 * `--model` do: exact `provider/id`, fuzzy ids (`opus`), role aliases (`@smol`,
 * `smol`), and `:level` thinking suffixes. A leading `^` (the composer's model
 * mention completion) is accepted. Unqualified selectors prefer the session's
 * `--models` scope, else the authenticated set, before the full catalog.
 */
function resolveSessionModelSelector(
	selector: string,
	session: AgentSession,
	settings: Settings,
): ResolveCliModelResult {
	const scoped = session.scopedModels.map(entry => entry.model);
	return resolveCliModel({
		cliModel: modelMentionSelector(selector),
		modelRegistry: session.modelRegistry,
		availableModels: scoped.length > 0 ? scoped : undefined,
		settings,
		preferences: getModelMatchPreferences(settings),
	});
}

/** A `/model` or `/switch` selection: the resolved model plus its `:<speed>` suffix, if any. */
type ModelSwitch = ResolveCliModelResult & { speed?: ModelSpeed };

/** Resolve a `/model` / `/switch` selector, splitting a `:<speed>` suffix off it as `--model` does (`opus:high:fast`). */
function resolveModelSwitch(selector: string, session: AgentSession, settings: Settings): ModelSwitch {
	const { base, speed } = splitCliModelSpeed(modelMentionSelector(selector), session.modelRegistry.getAll());
	return { ...resolveSessionModelSelector(base, session, settings), speed };
}

type ResolvedModel = { model: Model<Api>; thinkingLevel: ResolveCliModelResult["thinkingLevel"] };

/** Resolve a `/prewalk` selector to a model with configured auth, or the reason it cannot be used. */
function resolveAuthedModel(selector: string, runtime: SlashCommandRuntime): ResolvedModel | string {
	const { model, thinkingLevel, error } = resolveSessionModelSelector(selector, runtime.session, runtime.settings);
	if (error || !model) return error ?? `Model "${selector}" not found`;
	if (!runtime.session.modelRegistry.hasConfiguredAuth(model)) return `No API key for ${model.provider}/${model.id}`;
	return { model, thinkingLevel };
}

async function outputCurrentModel(runtime: SlashCommandRuntime): Promise<void> {
	const model = runtime.session.model;
	await runtime.output(model ? `Current model: ${model.provider}/${model.id}` : "No model is currently selected.");
}

/** Apply a model change, report it, and notify the host; failures are reported as `<failure>: <error>`. */
async function changeModel(
	runtime: SlashCommandRuntime,
	failure: string,
	apply: () => Promise<string>,
): Promise<SlashCommandResult> {
	try {
		await runtime.output(await apply());
		await runtime.notifyTitleChanged?.();
		await runtime.notifyConfigChanged?.();
	} catch (err) {
		return usage(`${failure}: ${errorMessage(err)}`, runtime);
	}
}

/** Whether the session runs on the Ultrafast tier (`ultra`) or on Fast without Ultrafast, as `/fast` and `/ultrafast` report it. */
function speedTierEnabled(
	session: { isUltrafastModeEnabled(): boolean; isFastModeEnabled(): boolean },
	ultra: boolean,
): boolean {
	return ultra ? session.isUltrafastModeEnabled() : !session.isUltrafastModeEnabled() && session.isFastModeEnabled();
}

/** Fast and Ultrafast toggle their own tier; the legacy `/fast ultra` always enables Ultrafast. */
function speedToggle(name: "fast" | "ultrafast", description: string): SlashCommandSpec {
	const label = name === "ultrafast" ? "Ultrafast" : "Fast";
	return {
		name,
		icon: name === "ultrafast" ? "rocket" : "fast",
		description,
		allowArgs: true,
		...replyHandlers(
			`Usage: /${name} [on|off]\nCheck status with /session info.`,
			(args, session) => {
				const arg = args.toLowerCase();
				const legacyUltra = name === "fast" && arg === "ultra";
				const ultra = name === "ultrafast" || legacyUltra;
				const tier = legacyUltra ? "Ultrafast" : label;
				const model = session.model;
				const enabled = speedTierEnabled(session, ultra);
				const enable = toggleTarget(legacyUltra ? "on" : arg, enabled);
				if (enable === undefined) return undefined;
				const applied = ultra
					? (!enable && (!model || serviceTierFamily(model) !== "openai")) || session.setUltrafastMode(enable)
					: session.setFastMode(enable);
				if (!applied) {
					let error = `${tier} is unavailable for ${model?.id ?? "the current model"}.`;
					if (ultra && model && realizesServiceTierSetting("priority", model)) {
						error += session.isFastModeActive() ? " Fast is already on." : " Use /fast on.";
					}
					return { error };
				}
				if (ultra && enable && model && session.effectiveServiceTier(model) === "priority") {
					return { result: `Ultrafast is unavailable on ${model.id}; fell back to Fast.` };
				}
				return `${tier} mode ${enable ? "enabled" : "disabled"}.`;
			},
			feedback.state,
		),
	};
}

/**
 * `/slow [on|off]` for the active model: the `flex` service tier on
 * OpenAI/Google, subscription low priority (`providers.anthropic.slowMode`
 * `auto`/`off`) on Anthropic. Bare invocation toggles.
 */
function runSlowCommand(args: string, session: AgentSession): string | undefined {
	const enable = toggleTarget(args.toLowerCase(), session.isSlowModeEnabled());
	if (enable === undefined) return undefined;
	const anthropic = session.model?.provider === "anthropic";
	if (!session.setSlowMode(enable)) {
		return "The current model has no slow mode: /slow uses the flex tier on OpenAI/Google models and low priority on Anthropic subscriptions.";
	}
	if (!session.isSlowModeEnabled()) {
		return anthropic
			? "Slow mode off: at your Claude usage limit, requests may get a short wrap-up allowance, then wait for the limit to reset."
			: "Slow mode off.";
	}
	if (!anthropic) return "Slow mode on: requests use the flex tier (lower cost, higher latency).";
	const resetsAtSec = session.getAnthropicSlowModeLane()?.activeResetsAtSec();
	return resetsAtSec !== undefined
		? `Slow mode on: continuing at low priority until your limit resets at ${formatSlowModeResetClock(resetsAtSec)}. Your weekly limit still applies, and responses may pause while waiting for spare capacity.`
		: "Slow mode on: when your Claude subscription hits its session limit and Anthropic offers low priority, requests switch to it after any wrap-up allowance.";
}

/** Tools the ratchet loop needs: the eval kernel hosts `ratchet()`, `task` runs its analyzer. */
const RATCHET_REQUIRED_TOOLS = ["eval", "task"] as const;

/**
 * Arm `/ratchet`: enable the ratchet prelude for this session (override, never persisted) and
 * render the kickoff prompt carrying the user's request as data.
 */
function prepareRatchet(session: AgentSession, request: string): { kickoff: string } | { error: string } {
	const tools = session.getEnabledToolNames();
	const missing = RATCHET_REQUIRED_TOOLS.filter(tool => !tools.includes(tool));
	if (missing.length > 0) return { error: `/ratchet needs the ${missing.join(" and ")} tool active.` };
	const previous = cfgRatchetEnabled.get(session.settings);
	if (!previous) cfgRatchetEnabled.override(session.settings, true);
	if (!session.getEvalPreludes().some(definition => definition.name === "ratchet")) {
		if (!previous) cfgRatchetEnabled.override(session.settings, previous);
		return { error: "The ratchet eval prelude is unavailable in this session." };
	}
	return { kickoff: prompt.render(ratchetKickoffPrompt, { request: request.trim() || undefined, tools }).trim() };
}

const DECIMAL = /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i;
const SAMPLING_PARAMETERS = [
	{
		name: "temperature",
		key: "temperature",
		description: "a finite non-negative number",
		accepts: value => Number.isFinite(value) && value >= 0,
	},
	{ name: "top_p", key: "topP", description: "a number from 0 to 1", accepts: value => value >= 0 && value <= 1 },
	{
		name: "top_k",
		key: "topK",
		description: "a non-negative integer",
		accepts: value => Number.isSafeInteger(value) && value >= 0,
	},
] satisfies ReadonlyArray<{
	name: string;
	key: SamplingParameter;
	description: string;
	accepts: (value: number) => boolean;
}>;

export const BUILTIN_MODE_SLASH_COMMANDS: ReadonlyArray<SlashCommandSpec> = [
	{
		name: "vibe",
		description: "Direct persistent fast and good workers from a read-only session",
		allowArgs: true,
		acpInputHint: "[prompt|on|off|status]",
		handle: (command, runtime) => runtime.vibe
			? runtime.vibe(command.args, runtime.output)
			: usage("Vibe mode requires a desktop worker.", runtime),
	},
	{
		name: "security",
		icon: "shield",
		description: "Plan, run, inspect, import, and compare native security scans",
		allowArgs: true,
		acpInputHint: "<plan|scan|status|cancel|scans|cloud|show|import|export|validate|compare|disposition>",
		subcommands: subcommands({
			plan: "Create an immutable security scan plan",
			scan: "Start a planned or newly planned native scan",
			status: "Show native scan operation status",
			cancel: "Cancel a running native scan",
			scans: "List stored project security scans",
			cloud: "Manage cloud scans and import their results",
			show: "Render a scan or security:// resource",
			import: "Import SARIF or a Codex Security bundle",
			export: "Export a canonical bundle, SARIF, or report",
			validate: "Validate one finding with native tools",
			compare: "Compare finding lineage across two scans",
			disposition: "Set a finding disposition with rationale",
		}),
		handle: handleSecurityCommand,
	},
	{
		name: "model",
		aliases: ["models"],
		icon: "model",
		description: "Switch model for this session",
		acpDescription: "Show current model selection",
		inlineHint: "[model]",
		allowArgs: true,
		handle: async (command, runtime) => {
			if (!command.args) {
				await outputCurrentModel(runtime);
				return;
			}
			const selector = command.args.trim();
			const { model: match, thinkingLevel, speed } = resolveModelSwitch(selector, runtime.session, runtime.settings);
			if (!match) {
				return usage(
					`Unknown model: ${selector}. Use ACP \`session/setModel\` for picker-driven selection or list available models with /model.`,
					runtime,
				);
			}
			const speedError = speed && modelSpeedError(match, speed);
			if (speedError) return usage(speedError, runtime);
			return changeModel(runtime, "Failed to set model", async () => {
				await runtime.session.setModel(match);
				if (thinkingLevel !== undefined) runtime.session.setThinkingLevel(thinkingLevel);
				if (speed) runtime.session.setModelSpeed(speed);
				return `Model set to ${match.provider}/${match.id}.`;
			});
		},
	},
	{
		name: "switch",
		icon: "swap",
		get description() {
			return `Switch model for this session (same as ${formatKeyHint("alt+p")}); accepts fuzzy ids, provider/id, @role, :level, :speed`;
		},
		acpDescription: "Switch model for this session only",
		acpInputHint: "[model]",
		inlineHint: "[model]",
		allowArgs: true,
		handle: async (command, runtime) => {
			const selector = command.args.trim();
			if (!selector) {
				await outputCurrentModel(runtime);
				return;
			}
			const { model, thinkingLevel, speed } = resolveModelSwitch(selector, runtime.session, runtime.settings);
			if (!model) return usage(`Unknown model: ${selector}`, runtime);
			const speedError = speed && modelSpeedError(model, speed);
			if (speedError) return usage(speedError, runtime);
			return changeModel(runtime, "Failed to switch model", async () => {
				await runtime.session.setModelTemporary(model, thinkingLevel);
				if (speed) runtime.session.setModelSpeed(speed);
				return `Session-only model: ${formatModelString(model)}.`;
			});
		},
	},
	speedToggle("fast", "Toggle fast service (priority tier)"),
	speedToggle("ultrafast", "Toggle Ultrafast service on supported OpenAI-family models"),
	{
		name: "slow",
		icon: "fast",
		description:
			"Toggle slow mode: flex tier on OpenAI/Google; on Anthropic, continue at low priority after the Claude session limit",
		allowArgs: true,
		...replyHandlers("Usage: /slow [on|off]\nCheck status with /session info.", runSlowCommand),
	},
	{
		name: "skillful",
		icon: "compass",
		description: "Toggle listing available skills in the system prompt (session only)",
		acpDescription: "Toggle skill listing",
		acpInputHint: "[on|off|status]",
		subcommands: subcommands({
			on: inlineChoice("List skills in the prompt for this session"),
			off: inlineChoice("Omit the skills listing for this session"),
			status: inlineChoice("Show skill listing status"),
		}),
		allowArgs: true,
		...replyHandlers("Usage: /skillful [on|off|status]", async (args, session) => {
			const arg = args.trim().toLowerCase();
			if (arg === "status") {
				const state = cfgSkillful.get(session.settings) ? "on" : "off";
				return `Skill listing: ${state} (session override; default from the skillful setting).`;
			}
			let enabled: boolean;
			if (arg === "on" || arg === "off") enabled = await session.setSkillful(arg === "on");
			else if (!arg || arg === "toggle") enabled = await session.toggleSkillful();
			else return undefined;
			return `Skill listing ${enabled ? "enabled" : "disabled"} for this session.`;
		}),
	},
	{
		name: "extended-context",
		icon: "expand",
		description: "Toggle extended context windows",
		acpDescription: "Toggle extended context",
		acpInputHint: "[on|off|status]",
		subcommands: subcommands({
			on: inlineChoice("Enable larger context windows"),
			off: inlineChoice("Use default or standard-pricing context windows"),
			status: inlineChoice("Show extended context status"),
		}),
		allowArgs: true,
		...replyHandlers("Usage: /extended-context [on|off|status]", (args, _session, settings) => {
			const arg = args.trim().toLowerCase();
			const current = cfgExtendedContext.get(settings);
			if (arg === "status") return `Extended context is ${current ? "on" : "off"}.`;
			const enabled = toggleTarget(arg === "toggle" ? "" : arg, current);
			if (enabled === undefined) return undefined;
			cfgExtendedContext.set(settings, enabled);
			return `Extended context ${enabled ? "enabled" : "disabled"}.`;
		}),
	},
	{
		name: "computer",
		icon: "computer",
		description: "Toggle computer use for this session",
		allowArgs: true,
		// Session-scoped override, never persisted; the session's setting listener reconciles
		// the prompt without a mid-session cache-busting rebuild.
		handle: replyHandlers("Usage: /computer [on|off]\nCheck status with /session info.", (args, session) => {
			const enable = toggleTarget(args.toLowerCase(), cfgComputerEnabled.get(session.settings));
			if (enable === undefined) return undefined;
			if (!switchPrelude(session, COMPUTER_PRELUDE, enable)) return "Computer use is unavailable in this session.";
			return `Computer use ${enable ? "enabled" : "disabled"} for this session.`;
		}).handle,
	},
	{
		name: "ratchet",
		icon: "loop",
		description: "Build (or reuse) an eval for an LLM flow, then hillclimb it unattended",
		inlineHint: "[flow and goal]",
		allowArgs: true,
		handle: (command, runtime) => {
			const armed = prepareRatchet(runtime.session, command.args);
			if ("error" in armed) return usage(armed.error, runtime);
			return { prompt: armed.kickoff };
		},
	},
	{
		name: "prewalk",
		icon: "prewalk",
		description: "Arm, restart, or cancel a one-shot model handoff",
		allowArgs: true,
		acpDescription: "Arm, restart, or cancel prewalk",
		acpInputHint: "[into] | restart [from] [into] | off",
		subcommands: subcommands({
			restart: [
				"Return to the planning model and re-arm the handoff (default prewalk.from → prewalk.into)",
				"[from] [into]",
			],
			off: "Cancel this session's handoff without changing the active model",
		}),
		handle: async (command, runtime) => {
			const [verb, ...rest] = command.args.trim().split(/\s+/).filter(Boolean);
			const keyword = verb?.toLowerCase();
			const restart = keyword === "restart";
			const off = keyword === "off";
			const args = restart || off ? rest : verb ? [verb, ...rest] : [];
			if (args.length > (restart ? 2 : off ? 0 : 1)) {
				return usage("Usage: /prewalk [into] | restart [from] [into] | off", runtime);
			}
			const { session } = runtime;
			if (off) {
				const armed = session.getPrewalkState() !== undefined;
				session.disarmPrewalk();
				await runtime.output(
					armed
						? "Prewalk off: canceled this session's pending handoff; keeping the active model."
						: "Prewalk already off for this session; keeping the active model.",
				);
				return;
			}
			const into = (restart ? args[1] : args[0]) ?? cfgPrewalkInto.get(runtime.settings);
			const target = resolveAuthedModel(into, runtime);
			if (typeof target === "string") return usage(target, runtime);
			if (!restart) {
				if (session.armPrewalk(target.model, target.thinkingLevel)) {
					await runtime.output(
						`Prewalk on: switching to ${target.model.provider}/${target.model.id} at the next edit/write (todo-gated).`,
					);
				}
				return;
			}
			const from = args[0] ?? cfgPrewalkFrom.get(runtime.settings);
			const source = resolveAuthedModel(from, runtime);
			if (typeof source === "string") return usage(source, runtime);
			const result = await session.restartPrewalk(
				source.model,
				source.thinkingLevel,
				target.model,
				target.thinkingLevel,
			);
			if (result === "rejected") return;
			const sourceLabel = `${from} (${source.model.provider}/${source.model.id})`;
			const targetLabel = `${into} (${target.model.provider}/${target.model.id})`;
			await runtime.output(
				result === "armed"
					? `Prewalk restarted: using ${sourceLabel} for planning, then switching to ${targetLabel} at the next edit/write (todo-gated).`
					: `Prewalk reset: using ${sourceLabel}; ${into} resolves to the same model and thinking level, so no handoff was armed.`,
			);
		},
	},
	{
		name: "modelpreset",
		icon: "model",
		description: "Save and switch model presets (role models + thinking level)",
		acpDescription: "Manage model presets",
		acpInputHint: "[list|save|switch|clear|delete] [name]",
		inlineHint: "[save|switch|clear|delete|list] [name]",
		subcommands: subcommands({
			list: "List saved presets",
			save: ["Save the current role models and thinking level", "<name>"],
			switch: ["Apply a saved preset", "<name>"],
			clear: "Leave the current preset for the configured role models",
			delete: ["Delete a saved preset", "<name>"],
		}),
		allowArgs: true,
		handle: async (command, runtime) => {
			const outcome = await runPresetsCommand(command.args, runtime.settings, runtime.session);
			if (outcome.usage) return usage(outcome.message, runtime);
			await runtime.output(outcome.message);
			if (outcome.switched) await runtime.notifyTitleChanged?.();
			if (outcome.changedConfig) await runtime.notifyConfigChanged?.();
		},
	},
	{
		name: "sampling",
		icon: "gauge",
		description: "Show or set sampling overrides for this session (provider support varies)",
		inlineHint: "[parameter] [value|default]",
		allowArgs: true,
		subcommands: SAMPLING_PARAMETERS.map(({ name, description }) => ({
			name,
			description,
			usage: "[value|default]",
		})),
		handle: async (command, runtime) => {
			const { verb, rest } = parseSubcommand(command.args);
			const { session } = runtime;
			if (!verb) {
				await runtime.output(
					SAMPLING_PARAMETERS.map(({ name, key }) => formatSamplingParameter(name, session.agent[key])).join(", "),
				);
				return;
			}
			const parameter = SAMPLING_PARAMETERS.find(({ name }) => name === verb);
			if (!parameter) return usage("Usage: /sampling [temperature|top_p|top_k] [value|default]", runtime);

			if (rest) {
				if (rest.toLowerCase() === "default") {
					await session.setSamplingOverride(parameter.key, undefined);
				} else {
					const value = Number(rest);
					if (!DECIMAL.test(rest) || !parameter.accepts(value)) {
						return usage(`${parameter.name} expects ${parameter.description}, or default.`, runtime);
					}
					await session.setSamplingOverride(parameter.key, value);
				}
			}
			await runtime.output(formatSamplingParameter(parameter.name, session.agent[parameter.key]));
		},
	},
	{
		name: "effort",
		icon: "gauge",
		get description() {
			return `Set reasoning effort (thinking level, intelligence) for this session; ${formatKeyHint("shift+tab")} cycles levels`;
		},
		acpDescription: "Set or show reasoning effort (thinking level, intelligence)",
		acpInputHint: "[level]",
		inlineHint: "[level]",
		allowArgs: true,
		subcommands: CLI_THINKING_LEVELS.map(level => ({
			name: level,
			description: getConfiguredThinkingLevelMetadata(level).description,
		})),
		handle: async (command, runtime) => {
			const session = runtime.session;
			if (!command.args.trim()) {
				await runtime.output(
					session.model?.reasoning
						? `Thinking: ${session.configuredThinkingLevel() ?? "model default"}\nAvailable: ${session.getAvailableEffortSelectors().join(", ")}`
						: noThinkingMessage(session),
				);
				return;
			}
			const resolved = resolveThinkingArgument(session, command.args);
			if ("error" in resolved) return usage(resolved.error, runtime);
			session.setThinkingLevel(resolved.level);
			await runtime.output(`Thinking set to ${resolved.level}.`);
			// `setThinkingLevel` emits `thinking_level_changed`, which hosts with a
			// session-lifetime subscription (ACP) already turn into a config push.
			await runtime.notifyConfigChanged?.({ handledBySessionEvent: true });
		},
	},
];

function formatSamplingParameter(name: string, value: number | undefined): string {
	return `${name}: ${value ?? "provider default"}`;
}

const NO_PRESETS_MESSAGE = "No model presets saved. Use /modelpreset save <name> to create one.";

interface PresetsCommandOutcome {
	message: string;
	shadowed?: boolean;
	usage?: boolean;
	failed?: boolean;
	switched?: boolean;
	changedConfig?: boolean;
}

/** Shared by the ACP and TUI handlers of `/modelpreset`; `args` is everything after the command name. */
async function runPresetsCommand(
	args: string,
	settings: Settings,
	session: ModelPresetSession,
): Promise<PresetsCommandOutcome> {
	const [sub = "list", ...rest] = args.trim().split(/\s+/).filter(Boolean);
	const name = rest.join(" ");
	if (sub === "list") {
		const names = getModelPresetNames(settings);
		return { message: names.length > 0 ? `Model presets: ${names.join(", ")}` : NO_PRESETS_MESSAGE };
	}
	if (sub === "clear") {
		if (name) return { message: "Usage: /modelpreset clear", usage: true };
		const result = await applyModelPreset(settings, session, undefined);
		return {
			message: formatModelPresetSwitch(undefined, result),
			failed: result.kind !== "switched",
			switched: result.kind === "switched",
			changedConfig: result.kind === "switched" || result.kind === "failed",
		};
	}
	if (sub !== "save" && sub !== "switch" && sub !== "delete") {
		return {
			message: "Usage: /modelpreset [list | save <name> | switch <name> | clear | delete <name>]",
			usage: true,
		};
	}
	if (!name) return { message: `Usage: /modelpreset ${sub} <name>`, usage: true };
	if (sub === "save") {
		if (!isValidModelPresetName(name)) {
			return { message: `Invalid preset name "${name}": use a letter, then letters, digits, - or _`, usage: true };
		}
		return { ...saveSessionModelPreset(settings, session, name), changedConfig: true };
	}
	if (sub === "switch") {
		const result = await applyModelPreset(settings, session, name);
		return {
			message: formatModelPresetSwitch(name, result),
			failed: result.kind !== "switched",
			switched: result.kind === "switched",
			changedConfig: result.kind === "switched" || result.kind === "failed",
		};
	}
	const result = deleteModelPreset(settings, name);
	if (result === "deleted") return { message: `Deleted model preset "${name}"`, changedConfig: true };
	if (result === "project") {
		return { message: `Preset "${name}" is defined by a project or --config file; remove it there`, failed: true };
	}
	return { message: `Preset not found: ${name}`, failed: true };
}
