import type { ImageContent, TextContent } from "@oh-my-pi/pi-ai";
import { flattenRichText, type RichTextPart } from "@oh-my-pi/pi-wire";
import type { BuiltSkillPromptMessage } from "../extensibility/skills";
import { type CustomMessage, SKILL_PROMPT_MESSAGE_TYPE, type SkillPromptDetails } from "../session/messages";

type SkillPromptMessage = Pick<
	CustomMessage<SkillPromptDetails>,
	"customType" | "content" | "display" | "details" | "attribution"
> & {
	customType: typeof SKILL_PROMPT_MESSAGE_TYPE;
	content: string | (TextContent | ImageContent)[];
	display: true;
	details: SkillPromptDetails;
	attribution: "user";
};

/** Keep attachment atoms in the draft even when images arrived through an out-of-band input. */
export function createSkillPromptMessage(built: BuiltSkillPromptMessage, images?: ImageContent[]): SkillPromptMessage {
	let details = built.details;
	if (images?.length && details.richText) {
		const slots = new Set<number>();
		const collect = (parts: readonly RichTextPart[]): void => {
			for (const part of parts) {
				if (typeof part === "string") continue;
				if (part.type === "paste") collect(flattenRichText(part.content));
				else if (part.type === "image" || part.type === "video") slots.add(part.n);
			}
		};
		collect(details.richText);
		let richText: RichTextPart[] | undefined;
		for (let n = 1; n <= images.length; n++) {
			if (slots.has(n)) continue;
			richText ??= [...details.richText];
			if (richText.length) richText.push(" ");
			richText.push({ type: "image", n });
		}
		if (richText) details = { ...details, richText };
	}
	const content: SkillPromptMessage["content"] = images?.length
		? built.message
			? [{ type: "text", text: built.message }, ...images]
			: images
		: built.message;
	return { customType: SKILL_PROMPT_MESSAGE_TYPE, content, display: true, details, attribution: "user" };
}
