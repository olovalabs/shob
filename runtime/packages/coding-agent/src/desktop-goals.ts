import { isRecord } from "@shob/utils";
import { text } from "./desktop-manage";
import { cfgGoalEnabled } from "./goals/settings";
import type { RpcGoalCommand, RpcGoalController } from "./modes/rpc/rpc-goal";
import type { AgentSession } from "./session/agent-session";
import type { Goal } from "./tools/details/goal";

const MAX_OBJECTIVE = 4096;
const STALE = "This chat or goal changed. Refresh and review the change again.";
const BUSY = "Finish or stop the current turn and pending work before changing the goal.";

class GoalFeedback extends Error {}

function check(condition: unknown, message: string): asserts condition {
	if (!condition) throw new GoalFeedback(message);
}

function budget(value?: string): number | undefined {
	if (!value?.trim()) return undefined;
	const amount = Number(value);
	check(/^\d+$/.test(value) && Number.isSafeInteger(amount) && amount > 0, "Enter a positive whole-number token budget, or leave it blank.");
	return amount;
}

function summary(goal: Pick<Goal, "objective" | "status" | "tokensUsed" | "timeUsedSeconds" | "tokenBudget">) {
	return {
		objective: text(goal.objective, MAX_OBJECTIVE),
		status: goal.status,
		tokensUsed: goal.tokensUsed,
		timeUsedSeconds: goal.timeUsedSeconds,
		tokenBudget: goal.tokenBudget,
	};
}

function completedGoal(session: AgentSession) {
	const entry = session.sessionManager.getBranchView().findLast(
		item => item.type === "mode_change" || (item.type === "custom" && item.customType === "goal-completed"),
	);
	if (entry?.type !== "custom" || !isRecord(entry.data)) return undefined;
	const { objective, tokensUsed, timeUsedSeconds, tokenBudget } = entry.data;
	if (typeof objective !== "string" || typeof tokensUsed !== "number" || typeof timeUsedSeconds !== "number") {
		return undefined;
	}
	return summary({
		objective, tokensUsed, timeUsedSeconds, status: "complete",
		tokenBudget: typeof tokenBudget === "number" ? tokenBudget : undefined,
	});
}

export async function goals(
	session: AgentSession,
	action: string,
	p: Record<string, string>,
	_reload: () => Promise<void>,
	digest: (value: unknown) => string,
	controller: RpcGoalController,
): Promise<Record<string, unknown>> {
	if (!controller.desktopAvailable) return { fault: "Desktop goal management is unavailable." };
	const mode = () => session.getGoalModeState();
	const revision = () => {
		const state = mode();
		const goal = state?.goal;
		return digest([
			session.sessionManager.getSessionId(), session.sessionManager.getSessionFile(), controller.desktopRevision,
			state?.enabled, goal?.id, goal?.status, goal?.objective, goal?.tokenBudget,
		]);
	};
	const unavailable = () => {
		if (!cfgGoalEnabled.get(session.settings)) return "Goal mode is disabled in runtime settings.";
		if (session.restrictToolNames) return "Goal mode is unavailable in this no-tools chat.";
		if (session.getPlanModeState()?.enabled) return "Exit Plan mode before starting or resuming a goal.";
		if (session.getVibeModeState()?.enabled) return "Use /vibe off before starting or resuming a goal.";
		return undefined;
	};
	const panel = (note?: string) => {
		const state = mode();
		const busy = controller.desktopBusy;
		return {
			kind: "goals", revision: revision(), busy, unavailable: unavailable(),
			goal: state ? summary(state.goal) : completedGoal(session),
			tracking: state?.enabled === true,
			continuation: controller.desktopContinuation,
			continuationLimit: controller.desktopContinuationLimit,
			monitor: busy || state?.enabled === true,
			note,
		};
	};
	const checkCurrent = () => {
		check(!controller.desktopChanging && p.revision === revision(), STALE);
	};
	const checkIdle = () => {
		checkCurrent();
		check(!controller.desktopBusy, BUSY);
	};
	const checkAvailable = () => {
		const reason = unavailable();
		check(!reason, reason ?? "Goal mode is unavailable.");
	};
	const change = async (command: RpcGoalCommand, validate: () => void) => controller.handle(command, () => {
		checkIdle();
		validate();
	});
	try {
		if (action === "goals") {
			await controller.settled();
			return panel();
		}
		switch (action) {
			case "goalsCreate": {
				const objective = p.objective?.trim();
				check(objective && Buffer.byteLength(objective) <= MAX_OBJECTIVE, "Enter a goal objective of up to 4096 bytes.");
				await change({ op: "create", objective, token_budget: budget(p.budget) }, () => {
					checkAvailable();
					const state = mode();
					check(!state || state.goal.status === "complete" || state.goal.status === "dropped", "Drop the existing goal before creating another.");
				});
				return panel("Goal created. Send a message to start working on it.");
			}
			case "goalsResume":
				await change({ op: "resume" }, () => {
					checkAvailable();
					check(mode()?.goal.status === "paused", "No paused goal to resume.");
				});
				return panel("Goal resumed. Automatic continuation is off.");
			case "goalsPause":
				await change({ op: "pause" }, () => check(mode()?.enabled, "No active goal to pause."));
				return panel("Goal paused.");
			case "goalsDrop":
				await change({ op: "drop" }, () => check(mode()?.goal, "No goal to drop."));
				return panel("Goal dropped. Chat history is unchanged.");
			case "goalsBudget": {
				const amount = budget(p.budget);
				await controller.settled();
				checkIdle();
				const state = mode();
				check(state && state.goal.status !== "complete" && state.goal.status !== "dropped", "No goal to update.");
				check(amount === undefined || amount > state.goal.tokensUsed, "Set a budget above the tokens already used.");
				controller.setDesktopContinuation(false);
				await session.goalRuntime.onBudgetMutated(amount);
				return panel("Token budget updated. Automatic continuation is off.");
			}
			case "goalsContinue": {
				await controller.settled();
				checkIdle();
				checkAvailable();
				check(!controller.desktopContinuation, "Automatic continuation is already allowed for this goal.");
				const state = mode();
				check(state?.enabled && state.goal.status === "active", "Resume the goal before allowing continuation.");
				const { tokenBudget, tokensUsed } = state.goal;
				check(tokenBudget !== undefined && Number.isSafeInteger(tokenBudget) && tokenBudget > tokensUsed,
					"Set a token budget with tokens remaining before allowing continuation.");
				controller.setDesktopContinuation(true);
				return panel("Automatic continuation is ready for the next chat message you send.");
			}
			case "goalsStop":
				await controller.settled();
				checkCurrent();
				controller.setDesktopContinuation(false);
				return panel("No more automatic turns will start. Use Stop in the composer to interrupt a turn already in progress.");
			default:
				return { fault: "Unknown goal management action." };
		}
	} catch (error) {
		if (error instanceof GoalFeedback) return { fault: error.message };
		throw error;
	}
}
