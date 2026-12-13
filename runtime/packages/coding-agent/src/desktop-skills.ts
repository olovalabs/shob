import * as path from "node:path";
import { parseArgs } from "node:util";
import { Settings } from "./config/settings";
import { initializeWithSettings } from "./discovery";
import { cfgDisabledExtensions, cfgExtensions, cfgSkills } from "./extensibility/settings";
import { loadSkills } from "./extensibility/skills";
import { expandTilde } from "./tools/path-utils";

export async function listSkills(args: string[]): Promise<void> {
	const { values } = parseArgs({ args, options: { skill: { type: "string" } } });
	const cwd = process.cwd();
	const settings = await Settings.init({ cwd });
	initializeWithSettings(settings);
	const configured = cfgSkills.get(settings);
	const customDirectories = configured.customDirectories.map(dir => path.resolve(cwd, expandTilde(dir)));
	if (values.skill) customDirectories.push(path.resolve(cwd, expandTilde(values.skill)));
	const { skills, warnings } = await loadSkills({
		...configured,
		cwd,
		customDirectories,
		disabledExtensions: [...cfgDisabledExtensions.get(settings)],
		extensionRoots: {
			explicit: [],
			mode: "merge",
			configured: cfgExtensions.get(settings),
			configuredLevel: settings.extensionsSourceLevel(),
		},
	});
	const result = {
		skills: skills.map(({ name, description, filePath, baseDir, source, hide }) => ({
			name, description, filePath, baseDir, source, hide: hide === true,
		})),
		warnings,
	};
	process.stdout.write(`${JSON.stringify(result)}\n`);
}
