---
name: skill-creator
description: Create or update a reusable Agent Skill for Shob.
disable-model-invocation: true
---
Ask what the skill should do if the request does not say. Identify when it should be used, the steps the agent should follow, and how to verify the result. Prefer concise instructions; put substantial examples or templates in separate files and link to them with relative paths.

Use the installed skill directory beside this one (the parent of `skill-creator`). Create `<name>/SKILL.md` there. Use a lowercase hyphenated name and YAML frontmatter with `name` and `description`; the name must match its folder. Describe what the skill does and when to use it. Do not modify an existing skill unless the user asked you to update it.

Check that the new file and any referenced files are readable. Tell the user what you created and how to invoke it (`/skill:<name>` in Shob). Never add credentials or other secrets to a skill.
