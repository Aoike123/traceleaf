export const FORBIDDEN_LAYOUT_PROPS: Set<string>;
export function isForbiddenLayoutProp(propName: string): boolean;
export function parseCssAst(css: string): unknown;
export function lintUiFeelContent(input: { relPath: string; content: string }): string[];
export function runCheckUiFeel(srcRoot?: string): string[];
