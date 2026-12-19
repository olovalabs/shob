import type * as Native from "./index.js";

export function loadNative(): typeof Native;

export interface NativeAddonStatus {
	path: string;
	version: string;
	packageVersion: string;
}

export function nativeAddonStatus(): NativeAddonStatus | null;
