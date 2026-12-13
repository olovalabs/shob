import * as fs from "node:fs";
import * as path from "node:path";
import { isEnoent } from "@oh-my-pi/pi-utils";
import { ANNOTATION_DRAFTS_DIR } from "../../../../session/artifacts-dir-entries";

const DRAFT_FILE = /^draft-([0-9a-f]{64})\.json$/;

function hash(value: string): string {
	return new Bun.CryptoHasher("sha256").update(value).digest("hex");
}

function draftDirectory(artifactsDir: string, sessionId: string): string {
	// Keyed by session id, so the copy a fork makes of the artifacts directory stays inert.
	return path.join(artifactsDir, ANNOTATION_DRAFTS_DIR, /^[\w-]+$/.test(sessionId) ? sessionId : hash(sessionId));
}

/** Preserve sessions with saved annotations, even if they contain no messages. */
export function hasAnnotationDraftsSync(artifactsDir: string, sessionId: string): boolean {
	const directory = draftDirectory(artifactsDir, sessionId);
	try {
		return fs.readdirSync(directory).some(name => DRAFT_FILE.test(name));
	} catch (error) {
		if (isEnoent(error)) return false;
		throw error;
	}
}
