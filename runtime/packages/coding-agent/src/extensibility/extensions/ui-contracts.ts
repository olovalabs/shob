import type { TspCommonProps, TspKind, TspPicture, TspProps } from "@shob/wire";
import type { Accessor } from "../../utils/reactive";

/** A key delivered to an extension; this contract does not decode terminal input. */
export interface KeyEvent {
	/** Canonical key id: modifiers in ctrl+alt+shift+super order, then the key. */
	readonly id: string;
	readonly text?: string;
	readonly kind: "press" | "repeat" | "release";
	readonly raw: string;
	/** The first key from the same input read immediately after a bracketed paste. */
	readonly afterPaste?: boolean;
}

/** Extension UI result, retained as a type contract without a JSX runtime. */
export type JSXNode = UiNode | readonly JSXNode[] | (() => JSXNode) | string | number | boolean | null | undefined;

interface PasteEvent {
	readonly text: string;
}

interface TextEdit {
	readonly from: number;
	readonly to: number;
	readonly text: string;
	readonly cursor: number;
	readonly len: number;
	readonly paste?: boolean;
}

type UiEvent =
	| { readonly type: "toggle"; readonly key: string; readonly collapsed: boolean; readonly item?: string }
	| { readonly type: "select"; readonly key: string; readonly item: string }
	| { readonly type: "activate"; readonly key: string; readonly item: string }
	| { readonly type: "range"; readonly key: string; readonly from: number; readonly to: number }
	| {
			readonly type: "action";
			readonly key: string;
			readonly act: string;
			readonly value?: string;
			readonly mods: readonly string[];
			readonly checked?: boolean;
	  }
	| {
			readonly type: "change";
			readonly key: string;
			readonly item: string;
			readonly value: boolean | number | string | readonly string[] | null;
	  }
	| { readonly type: "change"; readonly key: string; readonly value: TspPicture | string }
	| ({ readonly type: "edit"; readonly key: string } & TextEdit)
	| { readonly type: "undo"; readonly key: string }
	| { readonly type: "send"; readonly key: string; readonly text: string }
	| { readonly type: "hold"; readonly key: string; readonly held: string; readonly on: boolean }
	| { readonly type: "focus"; readonly key: string }
	| { readonly type: "docChange"; readonly key: string; readonly text: string }
	| {
			readonly type: "comment";
			readonly key: string;
			readonly quote: string;
			readonly at: number;
			readonly note: string;
	  }
	| { readonly type: "commentNote"; readonly key: string; readonly comment: string; readonly note: string }
	| { readonly type: "uncomment"; readonly key: string; readonly comment: string }
	| { readonly type: "editing"; readonly key: string; readonly on: boolean };

interface MouseEvent {
	readonly row: number;
	readonly col: number;
	readonly button: "left" | "middle" | "right" | "wheel-up" | "wheel-down" | "wheel-left" | "wheel-right" | "none";
	readonly action: "press" | "release" | "move" | "drag";
	readonly mods: readonly ("shift" | "alt" | "ctrl")[];
}

type UiKind = TspKind | "canvas";

interface CanvasProps extends TspCommonProps {
	paint: (width: number) => readonly string[];
	onMouse?: (event: MouseEvent) => boolean;
}

type UiProps<K extends UiKind> = K extends TspKind ? TspProps<K> : CanvasProps;

interface UiHandlers {
	onToggle?: (collapsed: boolean, event: Extract<UiEvent, { type: "toggle" }>) => void;
	onSelect?: (item: string, event: Extract<UiEvent, { type: "select" }>) => void;
	onActivate?: (item: string, event: Extract<UiEvent, { type: "activate" }>) => void;
	onRange?: (from: number, to: number, event: Extract<UiEvent, { type: "range" }>) => void;
	onAction?: (act: string, event: Extract<UiEvent, { type: "action" }>) => void;
	onChange?: (event: Extract<UiEvent, { type: "change" }>) => void;
	onEdit?: (event: Extract<UiEvent, { type: "edit" }>) => void;
	onUndo?: (event: Extract<UiEvent, { type: "undo" }>) => void;
	onSend?: (text: string, event: Extract<UiEvent, { type: "send" }>) => void;
	onHold?: (event: Extract<UiEvent, { type: "hold" }>) => void;
	onFocus?: (event: Extract<UiEvent, { type: "focus" }>) => void;
	onEvent?: (event: UiEvent) => void;
	onKey?: (key: KeyEvent) => boolean;
	onPaste?: (paste: PasteEvent) => boolean;
}

type RevealAt = "start" | "end" | "nearest";

interface Reveal {
	readonly at: RevealAt;
	readonly n: number;
}

interface ScrollRequest {
	readonly by: "line-up" | "line-down" | "page-up" | "page-down" | "start" | "end";
	readonly n: number;
}

interface FieldSelection {
	anchor: number | null;
	range(cursor: number): { from: number; to: number } | null;
}

/** Public structural shape only: no node construction, ownership or rendering implementation. */
interface UiNode<K extends UiKind = UiKind> {
	readonly id: number;
	readonly kind: K;
	readonly handlers: UiHandlers;
	readonly fieldSelection?: FieldSelection;
	readonly props: Accessor<Readonly<UiProps<K>>>;
	readonly children: Accessor<readonly UiNode[]>;
	readonly key: Accessor<string | undefined>;
	readonly reveal: Accessor<RevealAt | Reveal | undefined>;
	readonly scroll: Accessor<ScrollRequest | undefined>;
	readonly disposed: boolean;
	onDispose(fn: () => void): void;
	dispose(): void;
}
