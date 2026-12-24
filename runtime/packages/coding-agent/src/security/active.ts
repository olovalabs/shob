import * as path from "node:path";
import type { SecurityCoordinator } from "./coordinator";

// Reading the desktop history must not initialize the scanner, allocate a session coordinator or run recovery.
const coordinators = new Map<string, SecurityCoordinator>();

export function sessionSecurityCoordinator(cwd: string, sessionId?: string, create?: () => SecurityCoordinator): SecurityCoordinator | undefined {
	const key = `${path.resolve(cwd)}\u0000${sessionId ?? "sessionless"}`;
	const existing = coordinators.get(key);
	if (existing || !create) return existing;
	const coordinator = create();
	coordinators.set(key, coordinator);
	return coordinator;
}
