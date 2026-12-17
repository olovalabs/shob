import { expect, test } from "bun:test";
import { AsyncJobManager, type AsyncJobRunContext } from "../../async/job-manager";
import { LineJournal, runJobOutputs } from "../../async/job-output";
import { asyncJobTree } from "../../session/async-job-views";
import { RpcJobs } from "./rpc-jobs";

function inspector(manager: AsyncJobManager) {
	return new RpcJobs({
		asyncJobManager: manager,
		getAsyncJobTree: options => asyncJobTree(manager, "Inspector", options),
	});
}

function untilStopped({ signal }: AsyncJobRunContext): Promise<string> {
	const { promise, resolve } = Promise.withResolvers<string>();
	signal.addEventListener("abort", () => resolve("Stopped"), { once: true });
	return promise;
}

test("job controls ignore foreground work, other trees and keys from a prior connection or owner", async () => {
	const manager = new AsyncJobManager({});
	try {
		const ownerId = "Inspector";
		manager.register("bash", "foreground", untilStopped, { ownerId, foreground: true });
		manager.register("bash", "unrelated", untilStopped, { ownerId: "Another" });
		const id = manager.register("bash", "background", untilStopped, { ownerId });
		const jobs = inspector(manager);
		const snapshot = await jobs.snapshot();
		expect(snapshot.rows.map(row => row.id)).toEqual([id]);
		const key = snapshot.detail!.key;
		expect(inspector(manager).stop(key)).toBeFalse();
		manager.transferJobs(ownerId, "Another");
		expect(jobs.stop(key)).toBeFalse();
		expect(manager.getJob(id)?.abortController.signal.aborted).toBeFalse();
	} finally {
		await manager.dispose();
	}
});

test("reads the selected job's real stream without consuming it and stops only that job", async () => {
	const manager = new AsyncJobManager({});
	try {
		const ownerId = "Inspector";
		const first = manager.register("eval", "first", untilStopped, { ownerId });
		const journal = new LineJournal();
		journal.push(`old\n${"x".repeat(32_768)}\n\x1b[31mimportant\x1b[0m\n`);
		const second = manager.register("bash", "second", untilStopped, {
			ownerId,
			outputs: runJobOutputs(journal, undefined),
		});
		const jobs = inspector(manager);
		const key = (await jobs.snapshot()).rows.find(row => row.id === second)!.key;
		const { detail } = await jobs.snapshot(key);
		expect(detail?.log.endsWith("\nimportant")).toBeTrue();
		expect(detail?.log).not.toContain("old");
		expect(detail?.truncated).toBeTrue();
		const job = manager.getJob(second)!;
		const cursor = { readerId: ownerId, jobId: second, generation: job.generation, streamId: 0 };
		expect(manager.tailCursors.consumed(cursor)).toBe(0);
		expect(jobs.stop(key)).toBeTrue();
		await job.promise;
		expect(job.status).toBe("cancelled");
		expect(jobs.stop(key)).toBeFalse();
		expect(manager.getJob(first)?.status).toBe("running");
	} finally {
		await manager.dispose();
	}
});
