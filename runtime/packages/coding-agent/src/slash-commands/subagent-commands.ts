import { parseSubcommand } from "./helpers/parse";

/** Custom-message type carrying a subagent-run slash command's output into its transcript. */
export const SUBAGENT_COMMAND_OUTPUT_TYPE = "slash-command-output";

/**
 * Slash commands a subagent session runs against its own session, keyed by
 * canonical name to an argument check.
 *
 * Host-only commands (lifecycle, plugins, account, collab), workspace
 * relocation (`/move`, `/wt`, `/add-dir`), main modes (`/plan`, `/vibe`,
 * `/compact`), and mutating forms (such as `/usage reset`, which spends a saved
 * rate-limit reset, or `/jobs kill`, which cancels a running job) stay with the
 * main session.
 */
export interface SubagentCommandSpec {
	allow: (args: string) => boolean;
}

const anyArgs: SubagentCommandSpec["allow"] = () => true;

/** `""` or one of `on`/`off`; anything else is left to the handler's usage text. */
const onOff = (args: string) => {
	const arg = args.trim().toLowerCase();
	return arg === "" || arg === "on" || arg === "off";
};

export const SUBAGENT_COMMANDS: Readonly<Record<string, SubagentCommandSpec>> = {
	effort: { allow: anyArgs },
	export: { allow: anyArgs },
	jobs: {
		allow: args => {
			const { verb, rest } = parseSubcommand(args);
			return !verb || (verb === "full" && !rest);
		},
	},
	model: { allow: anyArgs },
	retry: { allow: anyArgs },
	switch: { allow: anyArgs },
	usage: {
		allow: args => {
			const { verb, rest } = parseSubcommand(args);
			return !verb || (verb === "show" && !rest);
		},
	},
	// Session reports and controls: text handler bound to the subagent session.
	advisor: {
		allow: args => {
			const { verb, rest } = parseSubcommand(args);
			return !verb || verb === "status" || verb === "dump" || ((verb === "on" || verb === "off") && !rest);
		},
	},
	changelog: { allow: anyArgs },
	computer: { allow: onOff },
	context: { allow: anyArgs },
	dirs: { allow: anyArgs },
	dump: {
		allow: args => {
			const { verb, rest } = parseSubcommand(args);
			return !verb || ((verb === "all" || verb === "anon") && !rest);
		},
	},
	"extended-context": { allow: anyArgs },
	fast: { allow: onOff },
	memory: {
		allow: args => {
			const { verb } = parseSubcommand(args);
			return !verb || verb === "view" || verb === "stats" || verb === "diagnose" || verb === "queue";
		},
	},
	rename: { allow: anyArgs },
	sampling: { allow: anyArgs },
	session: {
		allow: args => {
			const { verb, rest } = parseSubcommand(args);
			return !verb || (verb === "info" && !rest);
		},
	},
	share: { allow: anyArgs },
	skillful: { allow: anyArgs },
	slow: { allow: anyArgs },
	stats: { allow: anyArgs },
	todo: {
		allow: args => {
			const { verb } = parseSubcommand(args);
			return !verb;
		},
	},
	tools: { allow: anyArgs },
	trace: { allow: anyArgs },
	ultrafast: { allow: onOff },
};

/**
 * The command spec for a canonical name and its arguments, or `undefined` when
 * the command may not run against a subagent session (unknown name or a
 * main-only form).
 */
export function resolveSubagentCommand(name: string, args: string): SubagentCommandSpec | undefined {
	const spec = SUBAGENT_COMMANDS[name];
	return spec?.allow(args) ? spec : undefined;
}
