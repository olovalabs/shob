/**
 * The tool half of plan mode, shared by the hosts that swap tools for it (TUI, RPC, plan-yolo): publish the
 * plan state, swap in the plan tool set, and later restore the selection plan mode replaced.
 */
import { logger } from "@shob/utils";
import { isMCPToolName } from "../tools/builtin-names";
import { isDesktopPlanTool } from "./desktop";
import type { PlanModeState } from "./state";

/** The session surface the plan tool swap drives. */
export interface PlanToolHost {
	getEnabledToolNames(): string[];
	getMountedToolCommandNames(): string[];
	getAllToolNames(): string[];
	hasBuiltInTool(name: string): boolean;
	setActiveToolsByName(names: string[]): Promise<void>;
	restoreNonMCPToolPresentation(
		nonMCPToolNames: string[],
		nonMCPMountedToolNames: string[],
		registeredToolNames: readonly string[],
		options?: { leavingPlanMode?: boolean },
	): Promise<void>;
	getPlanModeState(): PlanModeState | undefined;
	setPlanModeState(state: PlanModeState | undefined): void;
	proposeHeadRefresh(): Promise<void>;
}

/** Tools plan mode replaced. Desktop also suspends MCP, so it must remember those tools too. */
export interface PlanToolSnapshot {
	enabled: string[];
	mounted: string[];
	registered: string[];
}

/** Non-desktop hosts keep MCP tools live instead of restoring an old selection. */
export function snapshotPlanTools(host: PlanToolHost, state?: PlanModeState): PlanToolSnapshot {
	const enabled = host.getEnabledToolNames();
	const mounted = host.getMountedToolCommandNames();
	return {
		enabled: state?.desktopReadOnly ? enabled : enabled.filter(name => !isMCPToolName(name)),
		mounted: state?.desktopReadOnly ? mounted : mounted.filter(name => !isMCPToolName(name)),
		registered: host.getAllToolNames(),
	};
}

/**
 * Desktop permits only selected, trusted plan tools. Other hosts retain the current tools plus built-in
 * `write`, which plan mode confines to the plan file. State lands first because it decides how `propose`
 * is presented; a failed switch restores the previous state.
 *
 * @param snapshot the selection to restore later; a caller that must record it before the switch passes its own
 * @returns the selection to hand back to {@link leavePlanTools}
 */
export async function enterPlanTools(
	host: PlanToolHost,
	state: PlanModeState,
	snapshot: PlanToolSnapshot = snapshotPlanTools(host, state),
): Promise<PlanToolSnapshot> {
	const enabled = state.desktopReadOnly
		? snapshot.enabled.filter(name => isDesktopPlanTool(name) && host.hasBuiltInTool(name))
		: host.getEnabledToolNames().filter(name => name !== "write");
	if (!state.desktopReadOnly && host.hasBuiltInTool("write")) enabled.push("write");
	const previousState = host.getPlanModeState();
	host.setPlanModeState(state);
	try {
		await host.setActiveToolsByName([...new Set(enabled)]);
	} catch (error) {
		host.setPlanModeState(previousState);
		throw error;
	}
	return snapshot;
}

/**
 * Restores `snapshot` and clears plan state. Plan state, and with it the guard on the plan-granted `write`,
 * stays until the plan tools are gone; a failed restore leaves both in place so leaving can be retried.
 * Tool descriptions that read plan state were rendered as planning during the restore, so the head is
 * refreshed once the state is gone even when the roster itself did not change. Plan mode is already left by
 * then, so a failed refresh is logged rather than reported as a failed exit.
 */
export async function leavePlanTools(
	host: PlanToolHost,
	snapshot: PlanToolSnapshot,
	beforeClear?: () => Promise<void>,
): Promise<void> {
	await host.restoreNonMCPToolPresentation(snapshot.enabled, snapshot.mounted, snapshot.registered, {
		leavingPlanMode: true,
	});
	if (beforeClear) await beforeClear();
	host.setPlanModeState(undefined);
	await host.proposeHeadRefresh().catch(error => {
		logger.warn("Failed to refresh the head after leaving plan mode", { error: String(error) });
	});
}
