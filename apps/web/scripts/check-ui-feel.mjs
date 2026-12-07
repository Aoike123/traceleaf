#!/usr/bin/env node
/**
 * Automated UI Feel & Constitution Guardrail Checker (`apps/web/src`).
 * Fails fast on D65 palette violations, forbidden layout transitions,
 * raw `<select>` controls, duplicate `.vw-topbar`, or legacy stage/glue regressions.
 */
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const SRC_ROOT = path.resolve(__dirname, '..', 'src');

const TARGET_EXTS = new Set(['.ts', '.tsx', '.css']);
const ALLOW_BLUE_FILES = new Set([
  'design/tokens.css',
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

const violations = [];

for (const absPath of walkFiles(SRC_ROOT)) {
  const relPath = path.relative(SRC_ROOT, absPath).split(path.sep).join('/');
  const ext = path.extname(absPath);
  const content = fs.readFileSync(absPath, 'utf8');
  const lines = content.split(/\r?\n/);

  lines.forEach((line, idx) => {
    const lineNo = idx + 1;
    const trimmed = line.trim();

    if (/light-dark\(/i.test(line) || /data-theme\s*=\s*['"]light['"]/i.test(line)) {
      violations.push(`${relPath}:${lineNo}: forbidden light theme token -> ${trimmed}`);
    }

    if (/#4c8df6/i.test(line) && !ALLOW_BLUE_FILES.has(relPath)) {
      violations.push(
        `${relPath}:${lineNo}: #4c8df6 reserved strictly for telemetry charts -> ${trimmed}`,
      );
    }

    if (/\/vw-api\/|@deepseek-ai\/|\bBrowserTakeoverStage\b|\bRolesStage\b|\bCleanupStage\b/.test(line)) {
      violations.push(`${relPath}:${lineNo}: forbidden legacy shim/stage reference -> ${trimmed}`);
    }

    if (ext === '.css') {
      const m = line.match(/transition\s*:\s*([^;]+)/i);
      if (m) {
        const val = m[1].toLowerCase();
        if (/\b(all|width|height|grid-template-columns|grid-template-rows)\b/.test(val)) {
          violations.push(
            `${relPath}:${lineNo}: forbidden layout transition (${m[1].trim()})`,
          );
        }
      }
    } else {
      const tsTrans = line.match(/transition\s*:\s*['"`]([^'"`]+)['"`]/i);
      if (tsTrans) {
        const val = tsTrans[1].toLowerCase();
        if (/\b(all|width|height|grid-template-columns|grid-template-rows)\b/.test(val)) {
          violations.push(
            `${relPath}:${lineNo}: forbidden inline layout transition (${tsTrans[1].trim()})`,
          );
        }
      }
    }

    if (ext === '.tsx') {
      const codeOnly = line.replace(/\/\/.*$/, '');
      if (/<select(?:\s|>|$)/i.test(codeOnly) && !/^\s*\*/.test(line)) {
        violations.push(`${relPath}:${lineNo}: raw <select> forbidden on D65 surfaces -> use DarkroomSelect`);
      }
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
