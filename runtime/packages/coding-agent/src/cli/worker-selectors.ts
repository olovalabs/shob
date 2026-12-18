/**
 * Keep the desktop entrypoint independent of the worker protocol graphs
 * until it has selected a host.
 */
/** Computer-worker selector shared by the desktop dispatcher and worker launcher. */
export const COMPUTER_WORKER_ARG = "__shob_worker_computer";
/** Parent-death watchdog thread selector shared by the desktop dispatcher and `startParentWatchdog`. */
export const PARENT_WATCHDOG_WORKER_ARG = "__shob_worker_parent_watchdog";
/** Subagent host worker selector shared by the desktop dispatcher and `SubagentWorker`. */
export const SUBAGENT_WORKER_ARG = "__shob_worker_subagent";
/** Background judgment cache migration and compaction. */
export const JUDGMENT_CACHE_WORKER_ARG = "__shob_worker_judgment_cache";
/** Mnemopi store worker selector shared by the desktop dispatcher and `mnemopi/bank.ts`. */
export const MNEMOPI_STORE_WORKER_ARG = "__shob_worker_mnemopi_store";
/** Transcript-index worker selector shared by the desktop dispatcher and `transcript-index-client.ts`. */
export const TRANSCRIPT_INDEX_WORKER_ARG = "__shob_worker_transcript_index";
/** Probe-only session ownership and move-control daemon bridge. */
export const SESSION_LEASE_WORKER_ARG = "__shob_worker_session_lease";
