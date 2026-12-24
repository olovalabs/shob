import { expect, test } from "bun:test";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { SecurityStore } from "./security/store";

test("security history pages newest first without loading broken evidence from other scans", async () => {
	const root = await mkdtemp(join(tmpdir(), "shob-security-"));
	try {
		const store = await SecurityStore.open(root, { stateRoot: root });
		const producer = { kind: "sarif-import", name: "Local import" } as const;
		const createdAt = "2026-01-01T00:00:00Z";
		for (const id of ["secscan_a", "secscan_b", "secscan_c"]) {
			await store.putBundle({
				scan: {
					id, documentType: "omp-security.scan", schemaVersion: "1.0", createdAt, producer,
					projectKey: store.projectKey, status: "completed", provenance: { producer, createdAt },
					target: {
						kind: "imported", repositoryRoot: root, displayName: id, includePaths: [], excludePaths: [], treeDigest: id,
					},
					findingIds: [], coverage: {
						mode: "imported", completeness: "unknown", inventoryStrategy: "imported", includePaths: [],
						excludePaths: [], surfaces: [], explicitExclusions: [], deferred: [],
					},
				},
				findings: [],
			});
		}
		await writeFile(join(store.projectDirectory, "scans", "secscan_b", "findings.json"), "{");
		const first = await store.scanHeaders(0, 2);
		expect(first.total).toBe(3);
		expect(first.scans.map(scan => scan.id)).toEqual(["secscan_c", "secscan_b"]);
		expect((await store.scanHeaders(2, 2)).scans.map(scan => scan.id)).toEqual(["secscan_a"]);
		expect((await store.scanHeaders(4, 2)).scans).toEqual([]);
	} finally {
		await rm(root, { recursive: true, force: true });
	}
});
