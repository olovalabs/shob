import { expect, test } from "bun:test";
import { mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

test("Shob profiles use the new defaults and keep existing profiles and overrides", () => {
	const root = mkdtempSync(join(tmpdir(), "shob-dirs-test-"));
	try {
		const fresh = join(root, "fresh");
		const existing = join(root, "existing");
		const project = join(root, "project");
		for (const dir of [fresh, join(existing, ".shob", "agent"), join(existing, ".omp", "profiles", "saved", "agent"),
			join(project, ".omp"), join(project, ".shob", "sessions")]) mkdirSync(dir, { recursive: true });
		const source = 'import { APP_NAME, getAgentDir, getProjectAgentDir } from "@shob/utils/dirs"; console.log(JSON.stringify([APP_NAME, getAgentDir(), getProjectAgentDir(process.env.PROJECT)]));';
		const run = (home: string, env: Record<string, string> = {}) => {
			const result = Bun.spawnSync([process.execPath, "--no-install", "-e", source], {
				cwd: import.meta.dir, env: { HOME: home, USERPROFILE: home, PROJECT: project, ...env },
			});
			expect(result.stderr.toString()).toBe("");
			expect(result.exitCode).toBe(0);
			return JSON.parse(result.stdout.toString());
		};
		expect(run(fresh)).toEqual(["shob", join(fresh, ".shob", "agent"), join(project, ".omp")]);
		expect(run(existing, { OMP_PROFILE: "saved" })).toEqual([
			"shob", join(existing, ".omp", "profiles", "saved", "agent"), join(project, ".omp"),
		]);
		expect(run(existing, { OMP_PROFILE: "saved", SHOB_PROFILE: "", SHOB_CODING_AGENT_DIR: join(root, "new"),
			PI_CODING_AGENT_DIR: join(root, "old") })).toEqual(["shob", join(root, "new"), join(project, ".omp")]);
		expect(run(existing, { PI_CODING_AGENT_DIR: join(root, "old") })).toEqual([
			"shob", join(root, "old"), join(project, ".omp"),
		]);
	} finally {
		rmSync(root, { recursive: true, force: true });
	}
});
