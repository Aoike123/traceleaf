#!/usr/bin/env node
/**
 * Automated UI Feel & Constitution Guardrail Checker (`apps/web/src` `.ts/.tsx/.css/.js`).
 * Uses a CSS tokenizer + AST parser with a strict composited-property allowlist
 * (expanding CSS custom properties & checking `@property` animated variables)
 * alongside TypeScript Compiler API AST checks for inline styles, DOM writes, and WAAPI.
 */
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseCssAst, stripCommentsPreserveLines } from './ui-feel-css-parser.mjs';
import { checkCssAstNode, collectCssCustomProperties } from './ui-feel-css-motion.mjs';
import { lintTypeScriptAst } from './ui-feel-typescript.mjs';
export { parseCssAst } from './ui-feel-css-parser.mjs';
export {
  ALLOWED_COMPOSITED_KEYFRAME_PROPS, ALLOWED_COMPOSITED_TRANSITION_PROPS, FORBIDDEN_LAYOUT_PROPS,
  analyzeTransitionLayers, analyzeTransitionValueString, isAllowedKeyframeProp,
  isAllowedTransitionProp, isForbiddenLayoutProp,
} from './ui-feel-css-motion.mjs';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const SRC_ROOT = path.resolve(__dirname, '..', 'src');

const TARGET_EXTS = new Set(['.ts', '.tsx', '.css', '.js']);
const ALLOW_HEX_TOKEN_FILES = new Set(['design/tokens.css']);
const ALLOW_TELEMETRY_BLUE_FILES = new Set(['design/telemetry.css']);

const REMOVED_PREVIEW_STACK = /preview-data|workspace-fixtures|external-seeds|previewVideoPort|ExternalSeedCodeAdapter|ExternalSeedVideoAdapter|getPreviewSession|getPreviewKernelState|configurePreviewSimulation|resetPreviewSimulation|lib[\\/]seeds[\\/]/i;

const HEX_RE = /#(?:[0-9a-fA-F]{3,4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})(?![0-9a-fA-F_-])/g;

export function lintUiFeelContent({ relPath, content, sharedCssContext = null }) {
  const normalizedRel = relPath.split(path.sep).join('/');
  const ext = path.extname(normalizedRel);
  const violations = [];
  const removed = normalizedRel.match(REMOVED_PREVIEW_STACK) ?? content.match(REMOVED_PREVIEW_STACK);
  if (removed) violations.push(`${normalizedRel}: forbidden preview stack reference "${removed[0]}"`);
  if (!TARGET_EXTS.has(ext)) return violations;
  const stripped = stripCommentsPreserveLines(content, ext);
  const lines = stripped.split(/\r?\n/);

  if (ext === '.css') {
    const ast = parseCssAst(stripped);
    const localCtx = collectCssCustomProperties(ast);
    const mergedVarMap = new Map(sharedCssContext?.varMap ?? []);
    for (const [k, v] of localCtx.varMap.entries()) {
      mergedVarMap.set(k, v);
    }
    const mergedRegistered = new Set([
      ...(sharedCssContext?.registeredProps ?? []),
      ...localCtx.registeredProps,
    ]);
    checkCssAstNode(ast, normalizedRel, violations, false, {
      varMap: mergedVarMap,
      registeredProps: mergedRegistered,
    });
  } else {
    lintTypeScriptAst(content, normalizedRel, violations);
  }

  lines.forEach((line, idx) => {
    const lineNo = idx + 1;
    const trimmed = line.trim();
    if (!trimmed) return;

    // 1. Hardcoded hexes outside design/tokens.css (and strict #4c8df6 telemetry allowlist)
    for (const hex of line.match(HEX_RE) ?? []) {
      const allowedFiles = hex.toLowerCase() === '#4c8df6'
        ? ALLOW_TELEMETRY_BLUE_FILES : ALLOW_HEX_TOKEN_FILES;
      if (!allowedFiles.has(normalizedRel)) {
        violations.push(
          `${normalizedRel}:${lineNo}: hardcoded hex ${hex} forbidden outside ${[...allowedFiles].join(', ')} -> ${trimmed}`,
        );
      }
    }

    // 2. Forbidden light theme / uppercase / border-left accent stripes (inline TS/TSX too)
    if (
      /light-dark\(/i.test(line) ||
      /data-theme\s*=\s*['"]light['"]/i.test(line) ||
      /data-color-scheme\s*=\s*['"]light['"]/i.test(line)
    ) {
      violations.push(`${normalizedRel}:${lineNo}: forbidden light theme token -> ${trimmed}`);
    }

    if (ext !== '.css') {
      if (/\bborder-left\s*:\s*[234]px\b/i.test(line)) {
        violations.push(
          `${normalizedRel}:${lineNo}: forbidden single-sided accent stripe (border-left) -> ${trimmed}`,
        );
      }
      if (/\btext-transform\s*:\s*uppercase\b/i.test(line)) {
        violations.push(
          `${normalizedRel}:${lineNo}: forbidden text-transform: uppercase -> ${trimmed}`,
        );
      }
    }

    // 3. IPC boundary enforcement: zero invokeKernel / __TAURI_INTERNALS__ outside lib/bridge/
    if (!normalizedRel.startsWith('lib/bridge/')) {
      if (/\binvokeKernel\b/.test(line) || /__TAURI_INTERNALS__/.test(line)) {
        violations.push(
          `${normalizedRel}:${lineNo}: invokeKernel / __TAURI_INTERNALS__ forbidden outside lib/bridge/ -> ${trimmed}`,
        );
      }
    }

    // 4. Legacy shims / removed stages
    if (
      /\/vw-api\/|@deepseek-ai\/|\bBrowserTakeoverStage\b|\bRolesStage\b|\bCleanupStage\b|\bCeoInboxStage\b|stages\/ceo\b/.test(
        line,
      )
    ) {
      violations.push(`${normalizedRel}:${lineNo}: forbidden legacy shim/stage reference -> ${trimmed}`);
    }

    // 5. Forbidden native controls in JS/TS/TSX (inline transitions checked via lintInlineTransitions)
    if (ext !== '.css') {
      if (/<select(?:\s|>|\/|$)/i.test(line)) {
        violations.push(
          `${normalizedRel}:${lineNo}: raw <select> forbidden on D65 surfaces -> use DarkroomSelect`,
        );
      }
      if (/<dialog(?:\s|>|\/|$)/i.test(line)) {
        violations.push(
          `${normalizedRel}:${lineNo}: raw <dialog> forbidden on D65 surfaces -> use Portal modal`,
        );
      }
    }

    if (ext === '.tsx') {
      if (/className\s*=\s*['"`][^'"`]*\bvw-topbar(?=['"`\s])/.test(line)) {
        violations.push(`${normalizedRel}:${lineNo}: duplicate .vw-topbar forbidden -> use unified TitleBar`);
      }
    }
  });

  return violations;
}

function walkFiles(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...walkFiles(full));
    } else if (entry.isFile()) {
      out.push(full);
    }
  }
  return out;
}

export function runCheckUiFeel(srcRoot = SRC_ROOT) {
  const allViolations = [];
  const files = walkFiles(srcRoot);
  const sharedVarMap = new Map();
  const sharedRegisteredProps = new Set();

  for (const absPath of files) {
    if (path.extname(absPath) !== '.css') continue;
    const rawContent = fs.readFileSync(absPath, 'utf8');
    const stripped = stripCommentsPreserveLines(rawContent, '.css');
    const ast = parseCssAst(stripped);
    collectCssCustomProperties(ast, sharedVarMap, sharedRegisteredProps);
  }

  const sharedCssContext = {
    varMap: sharedVarMap,
    registeredProps: sharedRegisteredProps,
  };

  for (const absPath of files) {
    const relPath = path.relative(srcRoot, absPath).split(path.sep).join('/');
    const rawContent = fs.readFileSync(absPath, 'utf8');
    allViolations.push(
      ...lintUiFeelContent({ relPath, content: rawContent, sharedCssContext }),
    );
  }
  return allViolations;
}

const isCliEntry =
  process.argv[1] &&
  path.resolve(process.argv[1]) === path.resolve(__filename);

if (isCliEntry) {
  const targetArg = process.argv[2];
  const targetRoot = targetArg ? path.resolve(targetArg) : SRC_ROOT;
  const violations = runCheckUiFeel(targetRoot);
  if (violations.length > 0) {
    console.error(`\n[check:ui-feel] Failed with ${violations.length} violation(s):`);
    for (const v of violations) {
      console.error(`  - ${v}`);
    }
    process.exit(1);
  }
  console.log('[check:ui-feel] Passed all D65 optical darkroom & feel guardrail checks.');
}
