#!/usr/bin/env node
/**
 * Automated UI Feel & Constitution Guardrail Checker (`apps/web/src` `.ts/.tsx/.css/.js`).
 * Fails fast on hardcoded hexes outside `design/tokens.css`, forbidden layout transitions,
 * raw `<select>` / `<dialog>` controls, `invokeKernel` / `__TAURI_INTERNALS__` boundary leaks,
 * duplicate `.vw-topbar`, `border-left: [234]px`, `text-transform: uppercase`, or light-theme leaks.
 */
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const SRC_ROOT = path.resolve(__dirname, '..', 'src');

const TARGET_EXTS = new Set(['.ts', '.tsx', '.css', '.js']);
const ALLOW_HEX_TOKEN_FILES = new Set(['design/tokens.css']);
const ALLOW_TELEMETRY_BLUE_FILES = new Set([
  'design/telemetry.css',
  'lib/workspace-fixtures/quota-fixtures.ts',
]);

function walkFiles(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...walkFiles(full));
    } else if (TARGET_EXTS.has(path.extname(entry.name))) {
      out.push(full);
    }
  }
  return out;
}

/**
 * Replaces comments with spaces while preserving newline characters so line numbers remain exact.
 */
function stripCommentsPreserveLines(content, ext) {
  const withoutBlockComments = content.replace(/\/\*[\s\S]*?\*\//g, (match) =>
    match.replace(/[^\r\n]/g, ' '),
  );
  if (ext === '.css') {
    return withoutBlockComments;
  }
  return withoutBlockComments
    .split(/\r?\n/)
    .map((line) => line.replace(/(^|\s)\/\/.*$/, (m, prefix) => prefix + ' '.repeat(m.length - prefix.length)))
    .join('\n');
}

function lineNumberAt(content, index) {
  let line = 1;
  for (let i = 0; i < index; i += 1) {
    if (content.charCodeAt(i) === 10) line += 1;
  }
  return line;
}

const HEX_RE = /#(?:[0-9a-fA-F]{3,4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})(?![0-9a-fA-F_-])/g;
const FORBIDDEN_TRANSITION_PROP_RE = /\b(all|width|height|left|top|grid-template-[a-z-]+)\b/i;

const violations = [];

for (const absPath of walkFiles(SRC_ROOT)) {
  const relPath = path.relative(SRC_ROOT, absPath).split(path.sep).join('/');
  const ext = path.extname(absPath);
  const rawContent = fs.readFileSync(absPath, 'utf8');
  const stripped = stripCommentsPreserveLines(rawContent, ext);
  const lines = stripped.split(/\r?\n/);

  if (ext === '.css') {
    const cssTransRe = /\btransition(?:-property)?\s*:\s*([^;{}]+)/gi;
    let match;
    while ((match = cssTransRe.exec(stripped)) !== null) {
      const val = match[1].trim();
      if (FORBIDDEN_TRANSITION_PROP_RE.test(val)) {
        const lineNo = lineNumberAt(stripped, match.index);
        violations.push(`${relPath}:${lineNo}: forbidden layout transition (${val})`);
      }
    }
  }

  lines.forEach((line, idx) => {
    const lineNo = idx + 1;
    const trimmed = line.trim();
    if (!trimmed) return;

    // 1. Hardcoded hexes outside design/tokens.css (and strict #4c8df6 telemetry allowlist)
    if (!ALLOW_HEX_TOKEN_FILES.has(relPath)) {
      const hexMatches = line.match(HEX_RE);
      if (hexMatches) {
        for (const hex of hexMatches) {
          const isAllowedBlue =
            hex.toLowerCase() === '#4c8df6' && ALLOW_TELEMETRY_BLUE_FILES.has(relPath);
          if (!isAllowedBlue) {
            violations.push(
              `${relPath}:${lineNo}: hardcoded hex ${hex} forbidden outside design/tokens.css -> ${trimmed}`,
            );
          }
        }
      }
    }

    // 2. Forbidden light theme / uppercase / border-left accent stripes
    if (
      /light-dark\(/i.test(line) ||
      /data-theme\s*=\s*['"]light['"]/i.test(line) ||
      /data-color-scheme\s*=\s*['"]light['"]/i.test(line)
    ) {
      violations.push(`${relPath}:${lineNo}: forbidden light theme token -> ${trimmed}`);
    }

    if (/\bborder-left\s*:\s*[234]px\b/i.test(line)) {
      violations.push(`${relPath}:${lineNo}: forbidden single-sided accent stripe (border-left) -> ${trimmed}`);
    }

    if (/\btext-transform\s*:\s*uppercase\b/i.test(line)) {
      violations.push(`${relPath}:${lineNo}: forbidden text-transform: uppercase -> ${trimmed}`);
    }

    // 3. IPC boundary enforcement: zero invokeKernel / __TAURI_INTERNALS__ outside lib/bridge/
    if (!relPath.startsWith('lib/bridge/')) {
      if (/\binvokeKernel\b/.test(line) || /__TAURI_INTERNALS__/.test(line)) {
        violations.push(
          `${relPath}:${lineNo}: invokeKernel / __TAURI_INTERNALS__ forbidden outside lib/bridge/ -> ${trimmed}`,
        );
      }
    }

    // 4. Legacy shims / removed stages
    if (/\/vw-api\/|@deepseek-ai\/|\bBrowserTakeoverStage\b|\bRolesStage\b|\bCleanupStage\b|\bCeoInboxStage\b|stages\/ceo\b/.test(line)) {
      violations.push(`${relPath}:${lineNo}: forbidden legacy shim/stage reference -> ${trimmed}`);
    }

    // 5. Inline transitions & forbidden native controls in JS/TS/TSX
    if (ext !== '.css') {
      const tsTrans = line.match(/\btransition(?:Property)?\s*:\s*['"`]([^'"`]+)['"`]/i);
      if (tsTrans && FORBIDDEN_TRANSITION_PROP_RE.test(tsTrans[1])) {
        violations.push(
          `${relPath}:${lineNo}: forbidden inline layout transition (${tsTrans[1].trim()})`,
        );
      }
      if (/<select(?:\s|>|\/|$)/i.test(line)) {
        violations.push(`${relPath}:${lineNo}: raw <select> forbidden on D65 surfaces -> use DarkroomSelect`);
      }
      if (/<dialog(?:\s|>|\/|$)/i.test(line)) {
        violations.push(`${relPath}:${lineNo}: raw <dialog> forbidden on D65 surfaces -> use Portal modal`);
      }
    }

    if (ext === '.tsx') {
      if (/className\s*=\s*['"`][^'"`]*\bvw-topbar(?=['"`\s])/.test(line)) {
        violations.push(`${relPath}:${lineNo}: duplicate .vw-topbar forbidden -> use unified TitleBar`);
      }
    }
  });
}

if (violations.length > 0) {
  console.error(`\n[check:ui-feel] Failed with ${violations.length} violation(s):`);
  for (const v of violations) {
    console.error(`  - ${v}`);
  }
  process.exit(1);
}

console.log('[check:ui-feel] Passed all D65 optical darkroom & feel guardrail checks.');
