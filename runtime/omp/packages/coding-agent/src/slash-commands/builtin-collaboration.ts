import { errorMessage } from "@oh-my-pi/pi-utils";
import { settings } from "../config/settings";
import { parseExportArgs } from "../export/html/args";
import { shareSession } from "../export/share";
import type { AgentSession } from "../session/agent-session";
import { applyBrowserModeChange } from "../tools/browser";
import { sanitizeDisplayWarnings } from "../utils/render-utils";
import { parseSubcommand, usage } from "./helpers/parse";
import { inlineChoice, subcommands } from "./helpers/spec-handlers";
import { formatDumpArchiveReport } from "../session/session-dump-format";
import type { SlashCommandSpec } from "./types";

import { cfgBrowserEnabled, cfgBrowserHeadless } from "../tools/browser/settings";
import { cfgShareRedactSecrets, cfgShareServerUrl, cfgShareStore } from "../commands/settings";

/** `/advisor`, bare/`toggle`/`on`/`off`: apply the switch and return the reply; `warn` receives config warnings. */
async function toggleAdvisor(
	verb: string,
	session: AgentSession,
	warn: (text: string) => Promise<void> | void,
): Promise<string> {
	if (verb === "off" || (verb !== "on" && session.isAdvisorEnabled())) {
		session.setAdvisorEnabled(false);
		return "Advisor disabled.";
	}
	let active: boolean;
	if (session.isAdvisorEnabled()) {
		active = session.setAdvisorEnabled(true);
	} else {
		const { warnings } = await session.reloadAdvisorConfigs();
		active = session.setAdvisorEnabled(true);
		if (warnings.length > 0) await warn(`WATCHDOG.yml: ${sanitizeDisplayWarnings(warnings).join("; ")}`);
	}
	return active ? "Advisor enabled." : "Advisor setting enabled, but no model is assigned to the 'advisor' role.";
}

const ADVISOR_TOGGLES = ["", "toggle", "on", "off"];
const ADVISOR_USAGE = "Usage: /advisor [on|off|status|dump [raw]|configure]";

/** Next `browser.headless` value for a `/browser` argument, or `undefined` for an unknown one. */
function nextBrowserHeadless(arg: string, current: boolean): boolean | undefined {
	if (!arg) return !current;
	if (arg === "headless" || arg === "hidden") return true;
	if (arg === "visible" || arg === "show" || arg === "headful") return false;
}

export const BUILTIN_COLLABORATION_SLASH_COMMANDS: ReadonlyArray<SlashCommandSpec> = [
	{
		name: "advisor",
		icon: "advisor",
		description: "Toggle the advisor (a second model that reviews each turn and injects notes)",
		acpDescription: "Toggle advisor",
		acpInputHint: "[on|off|status|dump [raw]|configure]",
		subcommands: subcommands({
			on: inlineChoice("Enable the advisor"),
			off: inlineChoice("Disable the advisor"),
			status: inlineChoice("Show advisor status"),
			dump: inlineChoice("Copy the advisor's transcript to clipboard", "[raw]"),
			configure: inlineChoice("Open the advisor configuration editor (TUI)"),
		}),
		allowArgs: true,
		handle: async (command, runtime) => {
			const { session } = runtime;
			const { verb, rest } = parseSubcommand(command.args);
			if (ADVISOR_TOGGLES.includes(verb)) {
				await runtime.output(await toggleAdvisor(verb, session, text => runtime.output(text)));
			} else if (verb === "status") await runtime.output(session.formatAdvisorStatus());
			else if (verb === "dump") {
				const text = session.formatAdvisorHistoryAsText({ compact: rest.toLowerCase() !== "raw" });
				await runtime.output(text ?? "Advisor is not active for this session.");
			} else if (verb === "configure") {
				await runtime.output(
					"/advisor configure opens an interactive editor and is only available in the interactive TUI.",
				);
			} else return usage(ADVISOR_USAGE, runtime);
		},
	},
	{
		name: "export",
		icon: "export",
		description: "Export session to HTML file",
		inlineHint: "[--themes] [path]",
		allowArgs: true,
		handle: async (command, runtime) => {
			try {
				const { outputPath, useUserThemes } = parseExportArgs(command.args);
				if (outputPath === "--copy" || outputPath === "clipboard" || outputPath === "copy") {
					return usage("Use /dump to copy the session to clipboard.", runtime);
				}
				const filePath = await runtime.session.exportToHtml(outputPath, useUserThemes);
				await runtime.output(`Session exported to: ${filePath}`);
			} catch (err) {
				return usage(`Failed to export session: ${errorMessage(err)}`, runtime);
			}
		},
	},
	{
		name: "trace",
		icon: "stats",
		description: "Open this session's trace in the stats dashboard",
		handle: async (_command, runtime) => {
			const sessionFile = runtime.session.sessionFile;
			if (!sessionFile) {
				await runtime.output("No session file yet — send a message first.");
				return;
			}
			try {
				// Lazy: the stats dashboard (server + sqlite) loads on demand only,
				// matching src/cli/stats-cli.ts, to keep CLI startup fast.
				const { formatStatsDashboardUrl, startServer } = await import("@oh-my-pi/omp-stats");
				const { hostname, port } = await startServer();
				await runtime.output(
					`${formatStatsDashboardUrl(hostname, port)}/#/traces?s=${encodeURIComponent(sessionFile)}`,
				);
			} catch (err) {
				return usage(`Failed to open trace: ${errorMessage(err)}`, runtime);
			}
		},
	},
	{
		name: "dump",
		icon: "clipboard",
		description: "Copy session transcript to clipboard (and write LLM request JSON to tmp)",
		acpDescription: "Return full transcript as plain text, with LLM request JSON path",
		acpInputHint: "[all|anon]",
		subcommands: subcommands({
			all: "Write a zip with the main transcript, LLM request JSON, and one file per subagent",
			anon: "Write a zip of anonymized session JSONL (contents redacted, metadata kept) plus subagents",
		}),
		allowArgs: true,
		handle: async (command, runtime) => {
			const { session } = runtime;
			const { verb } = parseSubcommand(command.args);
			if (verb === "all" || verb === "anon") {
				const archive =
					verb === "all"
						? await session.dumpSessionArchiveToTmpDir()
						: await session.dumpAnonymizedArchiveToTmpDir();
				await runtime.output(archive ? formatDumpArchiveReport(archive).join("\n") : "No messages to dump yet.");
				return;
			}
			if (verb) return usage("Usage: /dump [all|anon]", runtime);
			const text = session.formatSessionAsText();
			if (!text) {
				await runtime.output("No messages to dump yet.");
				return;
			}
			// The sidecar is best-effort; the transcript is output regardless.
			const sidecarPath = await session.dumpLlmRequestToTmpDir().catch(() => undefined);
			const lines = [text];
			if (sidecarPath) {
				lines.push(
					"",
					`LLM request JSON: ${sidecarPath}`,
					"This file persists on disk and may contain raw context/secrets — treat accordingly.",
				);
			}
			await runtime.output(lines.join("\n"));
		},
	},
	{
		name: "share",
		icon: "share",
		description: "Share session via an encrypted link (share server or secret gist)",
		handle: async (_command, runtime) => {
			try {
				const result = await shareSession(runtime.sessionManager, {
					serverUrl: cfgShareServerUrl.get(runtime.settings),
					store: cfgShareStore.get(runtime.settings),
					state: runtime.session.state,
					obfuscator: cfgShareRedactSecrets.get(runtime.settings) ? runtime.session.obfuscator : undefined,
				});
				const lines = [`Share URL: ${result.url}`];
				if (result.gistUrl) lines.push(`Gist: ${result.gistUrl}`);
				if (result.truncated) lines.push("Note: large content was trimmed to fit the share size limit.");
				await runtime.output(lines.join("\n"));
			} catch (err) {
				return usage(`Failed to share session: ${errorMessage(err)}`, runtime);
			}
		},
	},
	{
		name: "browser",
		icon: "globe",
		description: "Toggle browser eval-prelude headless vs visible mode",
		acpInputHint: "[headless|visible]",
		subcommands: subcommands({
			headless: "Switch to headless mode",
			visible: "Switch to visible mode",
		}),
		allowArgs: true,
		handle: async (command, runtime) => {
			if (!cfgBrowserEnabled.get(runtime.settings)) {
				return usage("Browser capability is disabled (enable in settings).", runtime);
			}
			const next = nextBrowserHeadless(command.args.toLowerCase(), cfgBrowserHeadless.get(runtime.settings));
			if (next === undefined) return usage("Usage: /browser [headless|visible]", runtime);
			cfgBrowserHeadless.set(runtime.settings, next);
			try {
				await applyBrowserModeChange(next);
			} catch (err) {
				// Setting was already mutated; surface the failure so the
				// user knows the browser is in an inconsistent state.
				await runtime.output(
					`Browser mode set to ${next ? "headless" : "visible"}, but applying it failed: ${errorMessage(err)}`,
				);
				return;
			}
			await runtime.output(`Browser mode: ${next ? "headless" : "visible"}`);
		},
	},
];
