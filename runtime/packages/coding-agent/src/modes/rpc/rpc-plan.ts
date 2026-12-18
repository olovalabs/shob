import { createHash } from "node:crypto";
import { isDesktopPlanTool } from "../../plan-mode/desktop";
import type { AgentSession } from "../../session/agent-session";
import { ToolError } from "../../tools/tool-errors";

const DEFAULT_ARTIFACT = "local://PLAN.md";
const MAX_PLAN_BYTES = 16_384;
const IMPLEMENT = "Implement the approved plan now. Follow its scope and run its verification steps.";
type Review = { planFilePath: string; revision: string };

function revisionFor(session: string, path: string, bytes: string): string {
	return `shob-plan-${createHash("sha256").update(JSON.stringify([session, path, bytes])).digest("hex")}`;
}

/** Transport adapter only: the Shob agent session owns Plan context, tools, and approved artifact references. */
export class RpcPlan {
	#sessionId: string | undefined;
	#review: Review | undefined;
	#buildTools: { names: string[]; mounted: string[] } | undefined;

	constructor(private readonly session: AgentSession, private readonly output: (frame: object) => void) {}

	get enabled(): boolean {
		return this.session.getPlanModeState()?.desktopReadOnly === true;
	}

	report(): { enabled: boolean } {
		const state = { enabled: this.enabled };
		this.output({ type: "shob_plan_state", ...state });
		return state;
	}

	#syncing: Promise<void> | undefined;

	sync(): Promise<void> {
		if (this.#sessionId === this.session.sessionId) return Promise.resolve();
		return this.#syncing ??= this.#restore().finally(() => { this.#syncing = undefined; });
	}

	async #restore(): Promise<void> {
		const sessionId = this.session.sessionId;
		if (this.#sessionId === sessionId) return;
		if (this.#buildTools) {
			this.session.setPlanProposalHandler(null);
			this.session.setPlanModeState(undefined);
			await this.session.setActiveToolPresentation(this.#buildTools.names, this.#buildTools.mounted);
			this.#buildTools = undefined;
		}
		this.#review = undefined;
		const saved = this.session.sessionManager.getBranchView().findLast(
			entry => entry.type === "mode_change" && entry.data?.shobRpcPlan === true,
		);
		if (saved?.type === "mode_change" && saved.mode === "plan") {
			const path = typeof saved.data?.planFilePath === "string" ? saved.data.planFilePath : DEFAULT_ARTIFACT;
			await this.#enter(path);
			if (typeof saved.data?.revision === "string") {
				this.#review = { planFilePath: path, revision: saved.data.revision };
				this.#setReviewPending(path, true);
			}
		}
		this.#sessionId = sessionId;
		if (saved || this.enabled) this.report();
	}

	#setReviewPending(planFilePath: string, pending: boolean): void {
		const state = this.session.getPlanModeState();
		if (state?.desktopReadOnly) {
			this.session.setPlanModeState({ ...state, planFilePath, reentry: true, desktopReviewPending: pending });
		}
	}

	async #enter(path: string): Promise<void> {
		this.session.disarmPrewalk();
		this.#buildTools ??= {
			names: this.session.getEnabledToolNames(),
			mounted: this.session.getMountedToolCommandNames(),
		};
		this.session.setPlanModeState({ enabled: true, planFilePath: path, desktopReadOnly: true, workflow: "iterative" });
		this.session.setPlanProposalHandler(async title => {
			const result = await this.session.preparePlanForReview(title);
			if (!result.details) throw new ToolError("Shob did not return a plan artifact.");
			const { planFilePath, title: planTitle } = result.details;
			const raw = await this.session.readDesktopPlanArtifact(planFilePath, MAX_PLAN_BYTES);
			if (!raw?.trim()) throw new ToolError("The plan is empty or exceeds 16 KiB. Update it and propose again.");
			const revision = revisionFor(this.session.sessionId, planFilePath, raw);
			const markdown = /^#\s+\S/.test(raw.trimStart()) ? raw.trim() : `# ${planTitle}\n\n${raw.trim()}`;
			if (Buffer.byteLength(markdown) > MAX_PLAN_BYTES) throw new ToolError("Keep the plan below 16 KiB.");
			this.session.sessionManager.appendModeChange("plan", { shobRpcPlan: true, planFilePath, revision });
			await this.session.sessionManager.flush();
			this.#review = { planFilePath, revision };
			this.#setReviewPending(planFilePath, true);
			this.output({ type: "shob_plan_review", revision, markdown });
			return result;
		});
		await this.session.setActiveToolsByName(
			this.#buildTools.names.filter(name => isDesktopPlanTool(name) && this.session.hasBuiltInTool(name)),
		);
	}

	#assertIdle(): void {
		if (this.session.isBusyForSnapshot || this.session.agent.peekSteeringQueue().length ||
			this.session.agent.peekFollowUpQueue().length || this.session.heldQueuedMessages.size) {
			throw new Error("Wait for the current turn and its queued messages before changing Plan mode.");
		}
	}

	async set(enabled: boolean): Promise<void> {
		await this.sync();
		if (this.enabled === enabled) return;
		this.#assertIdle();
		if (enabled) {
			await this.#enter(DEFAULT_ARTIFACT);
			this.session.sessionManager.appendModeChange("plan", { shobRpcPlan: true, planFilePath: DEFAULT_ARTIFACT });
			// A user can enable Plan before the first model response. The runtime normally
			// opens its lazy session journal on that response; our mode ack must
			// be durable even before then.
			await this.session.sessionManager.ensureOnDisk();
			await this.session.sessionManager.flush();
		} else {
			await this.#leave();
		}
	}

	async #leave(approvedPlanFilePath?: string): Promise<void> {
		// Keep the active guard and the review until the journal and tool roster have been restored.
		// The ordered RPC queue cannot admit another prompt halfway through this transition.
		if (this.#buildTools) {
			await this.session.setActiveToolPresentation(this.#buildTools.names, this.#buildTools.mounted);
		}
		this.session.sessionManager.appendModeChange("none", { shobRpcPlan: true, approvedPlanFilePath });
		await this.session.sessionManager.flush();
		this.session.setPlanProposalHandler(null);
		this.session.setPlanModeState(undefined);
		if (approvedPlanFilePath) this.session.setPlanReferencePath(approvedPlanFilePath);
		this.#review = undefined;
		this.#buildTools = undefined;
	}

	async prepare(
		mode: "plan" | "approve",
		message: string,
		revision: string | undefined,
		isCurrent: () => Promise<boolean>,
	): Promise<string> {
		await this.sync();
		if (!(await isCurrent())) return message;
		this.#assertIdle();
		if (mode === "approve") {
			const review = this.#review;
			if (!this.enabled || !review || review.revision !== revision) {
				throw new Error("This Plan revision is no longer awaiting approval. Ask Shob to propose it again.");
			}
			const raw = await this.session.readDesktopPlanArtifact(review.planFilePath, MAX_PLAN_BYTES);
			if (raw === null || revisionFor(this.session.sessionId, review.planFilePath, raw) !== review.revision.replace(/^omp-plan-/, "shob-plan-")) {
				throw new Error("The Plan artifact has changed. Review a new proposal before implementing it.");
			}
			if (!(await isCurrent())) return message;
			await this.#leave(review.planFilePath);
			this.report();
			return IMPLEMENT;
		}
		if (/^\s*[!/]/.test(message)) throw new Error("Shell and slash commands are disabled during Plan Mode.");
		await this.set(true);
		if (this.#review) {
			const { planFilePath } = this.#review;
			this.session.sessionManager.appendModeChange("plan", { shobRpcPlan: true, planFilePath });
			await this.session.sessionManager.flush();
			this.#review = undefined;
			this.#setReviewPending(planFilePath, false);
		}
		this.report();
		return message;
	}
}
