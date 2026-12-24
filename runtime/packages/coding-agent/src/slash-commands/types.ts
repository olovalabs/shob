import type { Settings } from "../config/settings";
import type { SlashCommandIconName } from "../modes/view-model/theme/symbols";
import type { ShowStatusOptions } from "../modes/view-model/chrome/status-notice";
import type { MCPManager } from "../mcp/manager";
import type { MCPServerConfig } from "../mcp/types";
import type { AgentSession } from "../session/agent-session";
import type { SessionManager } from "../session/session-manager";

/** Declarative subcommand definition for commands like /mcp. */
export interface SubcommandDef {
	name: string;
	description: string;
	/** Usage hint shown as dim ghost text, e.g. "<name> [--scope project|user]". */
	usage?: string;
	/** The exact name, without any further arguments, is a reviewed mid-draft action. */
	inline?: true;
}

/** Declarative builtin slash command metadata used by autocomplete and help UI. */
export interface BuiltinSlashCommand {
	name: string;
	aliases?: string[];
	description: string;
	/** Autocomplete type-indicator icon. Defaults to "action" (generic terminal glyph). */
	icon?: SlashCommandIconName;
	/** Whether the command consumes text after the command name; the dispatcher refuses arguments otherwise. */
	allowArgs?: boolean;
	/** Subcommands for dropdown completion (e.g. /mcp add, /mcp list). */
	subcommands?: SubcommandDef[];
	/**
	 * The bare command is a complete invocation (`/fork`): subcommand completion waits for a typed
	 * prefix, so Enter on `/name ` submits the bare command instead of accepting the first subcommand.
	 */
	subcommandOptional?: boolean;
	/** Static inline hint when command takes a simple argument (no subcommands). */
	inlineHint?: string;
}

/** Parsed slash-command text after stripping the leading "/". */
export interface ParsedSlashCommand {
	name: string;
	args: string;
	text: string;
}

/**
 * Result returned by a slash-command handler: `undefined` (or a plain `return`) and
 * `{ consumed: true }` mean handled; `{ prompt }` passes `prompt` on as the new user input.
 */
export type SlashCommandResult =
	| undefined
	| { consumed: true; agentInvoked?: boolean; failed?: boolean }
	| { prompt: string };

/** Runtime for text/ACP-mode handlers; implementations MUST NOT depend on TUI-only state. */
export interface SlashCommandRuntime {
	session: AgentSession;
	sessionManager: SessionManager;
	settings: Settings;
	cwd: string;
	/** Cancellation of the host prompt/request, when supported. */
	signal?: AbortSignal;
	/** Emit text to the operator. Only the TUI uses the status presentation options. */
	output: (text: string, options?: ShowStatusOptions) => Promise<void> | void;
	/** Display a rejected command without a success indicator. Text-only hosts use `output`. */
	warn?: (text: string) => void;
	/** Show a titled read-only listing; absent where the host has no report surface (callers then use `output`). */
	report?: (title: string, text: string) => void;
	/** Host-owned persistent director mode. */
	vibe?: (args: string, output: SlashCommandRuntime["output"]) => Promise<SlashCommandResult>;
	/** Re-advertise the available command list (no-op outside ACP). */
	refreshCommands: () => Promise<void> | void;
	/** Reload plugin state (caches, skills, slash commands, project registries) and re-emit available commands. */
	reloadPlugins: () => Promise<void>;
	/**
	 * Keep the host's prompt turn open until the session goes idle. ACP only: its prompt turn owns
	 * the event subscription, so work a command merely schedules (`/retry`) would otherwise stream
	 * into a closed turn. RPC and TUI observe it through their own subscription, and blocking RPC's
	 * serialized queue would keep a client from aborting the turn it waits on.
	 */
	keepTurnOpenUntilIdle?: () => Promise<void>;
	/** Start a command operation without holding the host's prompt response (RPC: its prompt API returns immediately). */
	runCommandInBackground?: (task: () => Promise<void>) => void;
	/**
	 * Reconnect one live-manager MCP server after its credentials changed (`/mcp reauth`) and report
	 * its state; `undefined` when the host keeps no live manager for it. `selected` is the refreshed
	 * definition, matched against the manager entry so a name collision never reconnects another server.
	 */
	reconnectMcpServer?: (
		name: string,
		selected: MCPServerConfig,
	) => Promise<"connected" | "connecting" | "disconnected" | undefined>;
	/** The host's live MCP manager (ACP keeps one for client-declared servers that live in no config file). */
	mcpManager?: MCPManager | undefined;
	notifyTitleChanged?: () => Promise<void> | void;
	notifySessionPinChanged?: (sessionId: string, pinned: boolean) => Promise<void> | void;
	/**
	 * Push the host's view of the session config (model, thinking level, mode).
	 * `handledBySessionEvent` marks changes an `AgentSession` event already reports; ACP skips the
	 * push once subscribed to them, hosts without such a subscription (RPC) always push.
	 */
	notifyConfigChanged?: (options?: { handledBySessionEvent?: boolean }) => Promise<void> | void;
}

// Handlers are unions of a result-returning and a void-returning function type so a bare
// `return` typechecks under TS 5.x, which does not coerce `() => void` to `() => T | undefined`.
type SlashCommandHandler<Runtime> =
	| ((command: ParsedSlashCommand, runtime: Runtime) => SlashCommandResult | Promise<SlashCommandResult>)
	| ((command: ParsedSlashCommand, runtime: Runtime) => void | Promise<void>);

/** Slash commands available through the desktop RPC protocol. */
export interface SlashCommandSpec extends BuiltinSlashCommand {
	/** ACP-specific override for `description` in `available_commands_update`. */
	acpDescription?: string;
	/** ACP-specific override for the advertised input hint. */
	acpInputHint?: string;
	handle: SlashCommandHandler<SlashCommandRuntime>;
}

/** Result returned by `executeAcpBuiltinSlashCommand`. */
export type AcpBuiltinSlashCommandResult =
	| false
	| { consumed: true; agentInvoked?: boolean; failed?: boolean }
	| { prompt: string };
