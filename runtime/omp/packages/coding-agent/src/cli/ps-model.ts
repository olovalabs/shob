import type { DaemonState } from "../daemon/daemon-types";

/** Unit states without a running process or live uptime. */
export const TERMINAL_STATES: Partial<Record<DaemonState, true>> = { exited: true, failed: true };

/** Collapse a launch command to one display line (inline scripts embed newlines/tabs). */
export function collapseCommand(command: string | undefined): string {
	return command ? command.replaceAll(/\s+/gu, " ").trim() : "";
}
