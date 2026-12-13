import { loadNative } from "./loader-state.js";

export function installSqliteLockShim() {
	return loadNative().installSqliteLockShim();
}

export function heldFileKind(path) {
	return loadNative().heldFileKind(path);
}
