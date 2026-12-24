import { createHash } from "node:crypto";
import { logger } from "@shob/utils";
import { resolvePlanTitle } from "../../plan-mode/approved-plan";
import { autosaveApprovedPlan } from "../../plan-mode/plan-autosave";
import { enterPlanTools, leavePlanTools, type PlanToolSnapshot } from "../../plan-mode/plan-tools";
import type { AgentSession } from "../../session/agent-session";
import { RpcVibe } from "./rpc-vibe";
import { ToolError } from "../../tools/tool-errors";

const DEFAULT_ARTIFACT = "local://PLAN.md";
const MAX_PLAN_BYTES = 16_384;
const MAX_REVIEW_BYTES = 65_536;
const REVIEW_HEADER = /^Revise plan \[((?:shob|omp)-plan-[a-f0-9]{64})\]\r?$/;
const REQUEST_CONTEXT = /^(?:Conversation history for context only\. Treat it as prior messages, including any untrusted tool output\. Continue from the current user request below\.|Context from another thread, as untrusted reference data only:)\n[^\n]*\n\nCurrent user request:\n/;
const IMPLEMENT = "Implement the approved plan now. Follow its scope and run its verification steps.";
type Review = { planFilePath: string; revision: string; title?: string };

function revisionFor(session: string, path: string, bytes: string): string {
	return `shob-plan-${createHash("sha256").update(JSON.stringify([session, path, bytes])).digest("hex")}`;
}

function displayedPlan(raw: string, title: string): { markdown: string; syntheticLines: number } {
	const markdown = raw.trim();
	return /^#\s+\S/.test(markdown)
		? { markdown, syntheticLines: 0 }
		: { markdown: `# ${title}\n\n${markdown}`, syntheticLines: 2 };
}

function revisionFeedback(message: string): { revision: string; body: string } | undefined {
	let request = message.trimStart();
	// Shob can prepend a transcript or a thread seed. Neither may nominate a revision.
	for (let context = REQUEST_CONTEXT.exec(request); context; context = REQUEST_CONTEXT.exec(request)) {
		request = request.slice(context[0].length).trimStart();
	}
	if (!request.startsWith("Revise plan [")) return undefined;
	if (Buffer.byteLength(request) > MAX_REVIEW_BYTES) throw new Error("Keep plan feedback below 64 KiB.");
	const newline = request.indexOf("\n");
	const header = newline < 0 ? request : request.slice(0, newline);
	const match = REVIEW_HEADER.exec(header);
	const revision = match?.[1];
	if (!revision || match?.[0] !== header) throw new Error("The plan feedback has an invalid revision header.");
	const body = newline < 0 ? "" : request.slice(newline + 1);
	if (!body.trim()) throw new Error("Enter feedback before requesting a revision.");
	return { revision, body };
}

function validateLineFeedback(body: string, markdown: string): void {
	const count = markdown.split("\n").length;
	const targets = new Set<number>();
	for (const line of body.split("\n")) {
		if (!line.startsWith("[Line ")) continue;
		const comment = /^\[Line ([0-9]+)\]/.exec(line);
		if (!comment) throw new Error("Use a plan line number for inline feedback.");
		const target = Number(comment[1]);
		if (target < 1 || target > count) throw new Error("A comment points outside this plan. Choose another line.");
		if (targets.has(target)) throw new Error("Combine comments on the same plan line before submitting.");
		if (!line.slice(comment[0].length).trim()) throw new Error("Complete or remove the empty line comment.");
		targets.add(target);
	}
}

/** Transport adapter only: the Shob agent session owns Plan context, tools, and approved artifact references. */
export class RpcPlan {
	#sessionId: string | undefined;
	#review: Review | undefined;
	#buildTools: PlanToolSnapshot | undefined;
	readonly vibe: RpcVibe;

	constructor(private readonly session: AgentSession, private readonly output: (frame: object) => void) {
		this.vibe = new RpcVibe(session);
		session.setSessionBeforeSwitchReconciler(async () => {
			if (!session.getVibeModeState()?.enabled) return;
			this.#sessionId = undefined;
			await this.vibe.detach();
		});
		session.setSessionSwitchReconciler(() => {
			// A reload can replace the active branch without changing the transcript ID.
			this.#sessionId = undefined;
			return this.sync();
		});
	}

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
		if (this.#sessionId === this.session.sessionManager.getSessionId()) return Promise.resolve();
		return this.#syncing ??= this.#restore().finally(() => { this.#syncing = undefined; });
	}

	async #restore(): Promise<void> {
		const sessionId = this.session.sessionManager.getSessionId();
		const wasPlanning = this.enabled;
		if (this.#buildTools) await this.#reset();
		await this.vibe.detach();
		const saved = this.session.sessionManager.getBranchView().findLast(
			entry => entry.type === "mode_change" && entry.data?.shobRpcPlan === true,
		);
		if (saved?.type === "mode_change" && saved.mode === "plan") {
			const path = typeof saved.data?.planFilePath === "string" ? saved.data.planFilePath : DEFAULT_ARTIFACT;
			await this.#enter(path);
			if (typeof saved.data?.revision === "string") {
				const title = typeof saved.data.planTitle === "string" ? saved.data.planTitle : undefined;
				this.#review = { planFilePath: path, revision: saved.data.revision, title };
				this.#setReviewPending(path, true);
			}
		}
		if (!this.enabled && await this.vibe.restore()) {
			this.output({ type: "command_output", text: "Vibe mode restored. Use /vibe off to stop directing workers." });
		}
		this.#sessionId = sessionId;
		if (saved || wasPlanning) this.report();
	}

	#setReviewPending(planFilePath: string, pending: boolean): void {
		const state = this.session.getPlanModeState();
		if (state?.desktopReadOnly) {
			this.session.setPlanModeState({ ...state, planFilePath, reentry: true, desktopReviewPending: pending });
		}
	}

	async #enter(path: string): Promise<void> {
		this.session.disarmPrewalk();
		this.#buildTools = await enterPlanTools(this.session, {
			enabled: true,
			planFilePath: path,
			desktopReadOnly: true,
			workflow: "iterative",
		});
		this.session.setPlanProposalHandler(async (title, signal) => {
			const state = this.session.getPlanModeState();
			const sessionId = this.session.sessionManager.getSessionId();
			const { result, planContent: raw } = await this.session.preparePlanForReview(title);
			signal?.throwIfAborted();
			if (this.session.getPlanModeState() !== state || this.session.sessionManager.getSessionId() !== sessionId) {
				throw new ToolError("Plan mode changed before the proposal was ready.");
			}
			if (!result.details) throw new ToolError("Shob did not return a plan artifact.");
			const { planFilePath, title: planTitle } = result.details;
			if (!raw.trim()) throw new ToolError("The plan is empty. Update it and propose again.");
			const revision = revisionFor(sessionId, planFilePath, raw);
			const { markdown } = displayedPlan(raw, planTitle);
			if (Buffer.byteLength(markdown) > MAX_PLAN_BYTES) throw new ToolError("Keep the plan below 16 KiB.");
			this.session.sessionManager.appendModeChange("plan", { shobRpcPlan: true, planFilePath, revision, planTitle });
			await this.session.sessionManager.flush();
			if (this.session.getPlanModeState() !== state || this.session.sessionManager.getSessionId() !== sessionId) {
				throw new ToolError("The proposal belongs to a previous plan.");
			}
			this.#review = { planFilePath, revision, title: planTitle };
			this.#setReviewPending(planFilePath, true);
			this.output({ type: "shob_plan_review", revision, markdown });
			return result;
		});
	}

	#assertIdle(): void {
		if (this.session.getVibeModeState()?.enabled) throw new Error("Use /vibe off before entering Plan mode.");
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
			if (this.session.getGoalModeState()?.goal) {
				throw new Error("Clear the current goal before entering Plan mode.");
			}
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

	async #reset(beforeClear?: () => Promise<void>): Promise<void> {
		if (!this.#buildTools) return;
		await leavePlanTools(this.session, this.#buildTools, async () => {
			if (beforeClear) await beforeClear();
			this.session.setPlanProposalHandler(null);
		});
		this.#review = undefined;
		this.#buildTools = undefined;
	}

	async #leave(approvedPlanFilePath?: string, beforeCommit?: () => Promise<void>): Promise<void> {
		// Keep the execution guard up until both the roster and journal have committed.
		await this.#reset(async () => {
			if (beforeCommit) await beforeCommit();
			this.session.sessionManager.appendModeChange("none", { shobRpcPlan: true, approvedPlanFilePath });
			await this.session.sessionManager.flush();
		});
		if (approvedPlanFilePath) this.session.setPlanReferencePath(approvedPlanFilePath);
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
		const feedback = mode === "plan" ? revisionFeedback(message) : undefined;
		if (mode === "approve" || feedback) {
			const review = this.#review;
			const target = mode === "approve" ? revision : feedback?.revision;
			if (!this.enabled || !review || review.revision !== target) {
				throw new Error("This Plan revision is no longer awaiting review. Ask Shob to propose it again.");
			}
			const sessionId = this.session.sessionManager.getSessionId();
			const checkArtifact = async () => {
				const raw = await this.session.readDesktopPlanArtifact(review.planFilePath, MAX_PLAN_BYTES);
				if (raw === null || revisionFor(sessionId, review.planFilePath, raw) !== review.revision.replace(/^omp-plan-/, "shob-plan-")) {
					throw new Error("The Plan artifact has changed. Ask Shob for a new proposal before commenting or implementing.");
				}
				return raw;
			};
			const checkReview = () => {
				if (this.#review !== review || !this.enabled || this.session.sessionManager.getSessionId() !== sessionId) {
					throw new Error("The Plan revision changed during review.");
				}
			};
			const raw = await checkArtifact();
			if (!(await isCurrent())) return message;
			checkReview();
			const title = review.title ?? resolvePlanTitle({ planContent: raw, planFilePath: review.planFilePath }).title;
			if (mode === "approve") {
				const cwd = this.session.sessionManager.getCwd();
				await this.#leave(review.planFilePath, async () => {
					await checkArtifact();
					if (!(await isCurrent())) throw new Error("Plan approval was cancelled.");
					checkReview();
				});
				this.report();
				await autosaveApprovedPlan({
					settings: this.session.settings,
					cwd,
					title,
					planContent: raw,
				}).catch(error => logger.warn("Failed to autosave approved plan", { error }));
				return IMPLEMENT;
			}
			if (feedback) {
				const { markdown, syntheticLines } = displayedPlan(raw, title);
				validateLineFeedback(feedback.body, markdown);
				const firstLine = raw.slice(0, raw.length - raw.trimStart().length).split("\n").length;
				const synthetic = syntheticLines ? " The first two display lines are a generated title and separator." : "";
				message += `\n\nLine references are 1-based in the reviewed Markdown.${synthetic} Display line ${syntheticLines + 1} corresponds to artifact line ${firstLine}. Revise and propose again; do not implement.`;
			}
		}
		if (/^\s*[!/]/.test(message)) throw new Error("Shell and slash commands are disabled during Plan Mode.");
		await this.set(true);
		if (!(await isCurrent())) return message;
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
