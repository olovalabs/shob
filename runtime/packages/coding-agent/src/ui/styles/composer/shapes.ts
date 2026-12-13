/** Extension registration contracts and reserved shape IDs; desktop has no terminal painter. */
import type { BoxGlyphs, Theme } from "@oh-my-pi/pi-tui/theme/contract";

/** Pre-styled status content a shape shows in its top chrome. */
export interface ComposerStatusContent {
	readonly content: string;
	/** Cells of `content`. */
	readonly width: number;
}

/** Where a shape's top chrome carries the status line. */
export type StatusAttachment = "top-border" | "top-band" | "top-rule-chip";

/** What every chrome row of a shape can use. */
export interface ComposerChromeContext {
	/** Cells the whole composer takes. */
	readonly width: number;
	/** Padding inside the side chrome. */
	readonly paddingX: number;
	readonly theme: Theme;
	/** The border color (the composer's state picks it). */
	border(text: string): string;
	/** The theme accent (field caps, rails). */
	accent(text: string): string;
	/** The composer surface: its background and text color, kept across the row's own resets. */
	surface(text: string): string;
	/** Rounded box glyphs. */
	readonly box: BoxGlyphs;
	/** Status content for the top chrome, if the composer shows one. */
	readonly status?: ComposerStatusContent;
}

/** One content row. */
export interface ComposerRowContext extends ComposerChromeContext {
	/** The styled text of the row (caret included), not padded. */
	readonly text: string;
	/** Blanks padding `text` to the content width. */
	readonly pad: string;
	/** The gutter cells of this row: the gutter on the first row, blanks after it, "" without one. */
	readonly gutter: string;
	readonly first: boolean;
	readonly last: boolean;
	/** Cells an end-of-row caret took from the right chrome's padding. */
	readonly overflow: number;
	/**
	 * The last row of a side-bordered shape when the IME-safe layout is on: nothing is drawn right of the
	 * text (the box moves its bottom border to its own row), so IME preedit cannot push chrome onto the next row.
	 */
	readonly imeSafeCursorTail?: boolean;
}

/** Terminal rows for one editor row; arrays place the text on their first row. */
export type ComposerRowRender =
	| string[]
	| {
			readonly rows: readonly string[];
			/** Zero-based index in `rows` of the row containing the editor text. */
			readonly textRow: number;
	  };

/** A composer shape (see the module docs). */
export interface ComposerShape {
	readonly id: string;
	/** Name in the shape picker. */
	readonly label?: string;
	/** One-line description in the shape picker. */
	readonly description?: string;
	/** Where the top chrome carries the status line; none when absent. */
	readonly statusAttachment?: StatusAttachment;
	/** The status bar under the composer: both groups, the left group only, or none (default). */
	readonly bottomBar?: "full" | "left" | "none";
	/** A blank row between the composer and its bottom bar. */
	readonly bottomBarGap?: boolean;
	/** Rows are filled with the composer surface (its text color comes with it). */
	readonly filled?: boolean;
	/** Rows carry side chrome with padding: an end-of-row caret may take a padding cell. */
	readonly sideBorders: boolean;
	/** Prompt gutter before the first row (blanks before the others). */
	readonly gutter?: string;
	/** Default padding inside the side chrome. */
	readonly paddingX: number;
	/** Cells the chrome takes on each side of a content row. */
	sideWidth(paddingX: number): number;
	/** Top chrome row, if any. */
	top?(cx: ComposerChromeContext): string | undefined;
	/** A content row in its chrome, with an explicit text position when chrome precedes it. */
	row(cx: ComposerRowContext): ComposerRowRender;
	/** Bottom chrome row, if any. */
	bottom?(cx: ComposerChromeContext): string | undefined;
}

/** Ids of the built-in shapes (extensions cannot replace them). */
const BUILTIN_SHAPE_IDS: Readonly<Record<string, true>> = {
	band: true,
	box: true,
	claude: true,
	pi: true,
	borderless: true,
	rule: true,
	field: true,
	rail: true,
};

/** Whether `id` names a built-in shape. */
export function isBuiltinComposerShape(id: string): boolean {
	// `=== true`: inherited keys such as `constructor` are not built-ins.
	return BUILTIN_SHAPE_IDS[id] === true;
}
