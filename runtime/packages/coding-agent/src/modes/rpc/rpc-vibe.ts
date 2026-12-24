import { formatModelStringWithRouting } from "../../config/model-resolver";
import type { AgentSession } from "../../session/agent-session";
import type { SlashCommandResult, SlashCommandRuntime } from "../../slash-commands/types";
import { VibeSessionRegistry, type VibeOwnerScope, type VibeParentSession } from "../../vibe/runtime";
import { VIBE_TOOL_NAMES, vibeIntent } from "../../vibe/state";

/** A worker roster belongs to a transcript, never to the desktop pane that opened it. */
export class RpcVibe {
	#active?: { scope: VibeOwnerScope; tools: string[] };
	readonly #parent: VibeParentSession;

	constructor(private readonly session: AgentSession) {
		this.#parent = {
			getAgentId: () => session.getAgentId(),
			getSessionId: () => session.sessionManager.getSessionId(),
			getSessionFile: () => session.sessionManager.getSessionFile() ?? null,
			sessionManager: session.sessionManager,
			asyncJobManager: session.asyncJobManager,
			settings: session.settings,
			getActiveModelString: () => session.model ? formatModelStringWithRouting(session.model) : undefined,
		};
	}

	/** Detach on navigation; only an explicit mode exit should tombstone the workers. */
	async detach(): Promise<void> {
		if (!this.#active) return;
		await VibeSessionRegistry.global().suspendScope(this.#active.scope, this.session.asyncJobManager);
		await this.#reset();
	}

	async restore(): Promise<boolean> {
		const latest = this.session.sessionManager.getBranchView().findLast(entry => entry.type === "mode_change");
		if (latest?.type !== "mode_change" || latest.mode !== "vibe" || this.session.restrictToolNames) return false;
		await this.#enter(true);
		return true;
	}

	async #enter(restoring: boolean): Promise<void> {
		const session = this.session;
		if (session.getPlanModeState()?.enabled || (!restoring && session.getGoalModeState()?.goal)) {
			throw new Error("Leave Plan mode and clear the current goal before entering Vibe mode.");
		}
		const tools = session.getEnabledToolNames();
		const enabled = (name: string) => tools.includes(name) && session.hasBuiltInTool(name);
		if (session.restrictToolNames || !session.asyncJobManager || !enabled("task") || !enabled("read")) {
			throw new Error("Vibe mode requires built-in read and task tools and background jobs.");
		}
		if (VIBE_TOOL_NAMES.some(name => session.getToolByName(name))) {
			throw new Error("A registered tool conflicts with the Vibe worker tools.");
		}
		const registry = VibeSessionRegistry.global();
		const scope = registry.ownerScope(this.#parent);
		this.#active = { scope, tools };
		session.disarmPrewalk();
		session.setVibeModeState({ enabled: true });
		try {
			await session.activateVibeTools(enabled("todo") ? ["read", "todo"] : ["read"]);
			registry.activateScope(scope);
			await registry.rehydrate(this.#parent);
			if (!restoring) {
				await session.sessionManager.appendEntriesAtomically(() => session.sessionManager.appendModeChange("vibe"));
			}
		} catch (error) {
			await this.detach();
			throw error;
		}
	}

	async #reset(): Promise<void> {
		if (!this.#active) return;
		await this.session.deactivateVibeTools(this.#active.tools);
		this.session.setVibeModeState(undefined);
		this.#active = undefined;
	}

	async command(args: string, output: SlashCommandRuntime["output"]): Promise<SlashCommandResult> {
		const { enable, prompt } = vibeIntent(args, !!this.#active);
		if (enable !== !!this.#active) {
			const session = this.session;
			if (session.isBusyForSnapshot || session.isRunActive || session.hasAdmittedSubmission ||
				session.isSessionTransitioning || session.agent.peekSteeringQueue().length ||
				session.agent.peekFollowUpQueue().length || session.heldQueuedMessages.size) {
				throw new Error("Wait for the turn and queued messages before changing Vibe mode.");
			}
			if (this.#active) {
				await VibeSessionRegistry.global().killAll(this.#parent, this.#active.scope);
				await this.#reset();
			} else {
				await this.#enter(false);
			}
		}
		await output(this.#active
			? "Vibe mode on. The director reads files and delegates work to fast and good workers. /vibe off stops the workers."
			: "Vibe mode off. Use /vibe <task> to start directing workers.");
		if (prompt) return { prompt };
	}
}
