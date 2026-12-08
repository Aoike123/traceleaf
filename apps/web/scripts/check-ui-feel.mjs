#!/usr/bin/env node
/**
 * Automated UI Feel & Constitution Guardrail Checker (`apps/web/src` `.ts/.tsx/.css/.js`).
 * Uses a CSS tokenizer + AST parser for rules, shorthand transitions, and `@keyframes`
 * alongside TS/TSX inline style and boundary checks.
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

const HEX_RE = /#(?:[0-9a-fA-F]{3,4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})(?![0-9a-fA-F_-])/g;

export const FORBIDDEN_LAYOUT_PROPS = new Set([
  'all',
  'width',
  'height',
  'min-width',
  'max-width',
  'min-height',
  'max-height',
  'inline-size',
  'block-size',
  'min-inline-size',
  'max-inline-size',
  'min-block-size',
  'max-block-size',
  'left',
  'right',
  'top',
  'bottom',
  'inset',
  'inset-inline',
  'inset-block',
  'inset-inline-start',
  'inset-inline-end',
  'inset-block-start',
  'inset-block-end',
  'margin',
  'margin-top',
  'margin-right',
  'margin-bottom',
  'margin-left',
  'margin-inline',
  'margin-inline-start',
  'margin-inline-end',
  'margin-block',
  'margin-block-start',
  'margin-block-end',
  'padding',
  'padding-top',
  'padding-right',
  'padding-bottom',
  'padding-left',
  'padding-inline',
  'padding-inline-start',
  'padding-inline-end',
  'padding-block',
  'padding-block-start',
  'padding-block-end',
  'gap',
  'row-gap',
  'column-gap',
  'grid-gap',
  'grid-row-gap',
  'grid-column-gap',
  'grid-template',
  'grid-template-columns',
  'grid-template-rows',
  'grid-template-areas',
  'flex-basis',
  'font-size',
  'border-width',
  'border-inline-width',
  'border-inline-start-width',
  'border-inline-end-width',
  'border-block-width',
  'border-block-start-width',
  'border-block-end-width',
]);

export function isForbiddenLayoutProp(propName) {
  const lower = propName.trim().toLowerCase();
  if (!lower) return false;
  if (FORBIDDEN_LAYOUT_PROPS.has(lower)) return true;
  if (/^grid-template-[a-z-]+$/.test(lower)) return true;
  if (/^(?:min-|max-)?(?:inline|block)-size$/.test(lower)) return true;
  if (/^(?:inset|margin|padding)-(?:inline|block)(?:-(?:start|end))?$/.test(lower)) return true;
  return /^border-(?:inline|block)(?:-(?:start|end))?-width$/.test(lower);
}

function decodeCssEscapes(str) {
  return str.replace(/\\([0-9a-fA-F]{1,6})\s?|\\([^\r\n])/g, (_, hex, ch) => {
    if (ch) return ch;
    const cp = Number.parseInt(hex, 16);
    return Number.isFinite(cp) ? String.fromCodePoint(cp) : '';
  });
}

function stripCommentsPreserveLines(content, ext) {
  const withoutBlockComments = content.replace(/\/\*[\s\S]*?\*\//g, (match) =>
    match.replace(/[^\r\n]/g, ' '),
  );
  if (ext === '.css') {
    return withoutBlockComments;
  }
  return withoutBlockComments
    .split(/\r?\n/)
    .map((line) =>
      line.replace(/(^|\s)\/\/.*$/, (m, prefix) => prefix + ' '.repeat(m.length - prefix.length)),
    )
    .join('\n');
}

function tokenizeCss(css) {
  const tokens = [];
  let i = 0;
  let line = 1;
  const len = css.length;

  while (i < len) {
    const ch = css[i];
    if (ch === '\n') {
      line += 1;
      i += 1;
      continue;
    }
    if (/\s/.test(ch)) {
      i += 1;
      continue;
    }
    if (ch === '/' && css[i + 1] === '*') {
      const start = i;
      i += 2;
      while (i < len && !(css[i] === '*' && css[i + 1] === '/')) {
        if (css[i] === '\n') line += 1;
        i += 1;
      }
      i = Math.min(len, i + 2);
      void start;
      continue;
    }
    if (ch === '"' || ch === "'") {
      const quote = ch;
      const startLine = line;
      let val = ch;
      i += 1;
      while (i < len) {
        const c = css[i];
        val += c;
        if (c === '\n') line += 1;
        if (c === '\\' && i + 1 < len) {
          i += 1;
          val += css[i];
          if (css[i] === '\n') line += 1;
          i += 1;
          continue;
        }
        i += 1;
        if (c === quote) break;
      }
      tokens.push({ type: 'string', value: val, line: startLine });
      continue;
    }
    if (ch === '{' || ch === '}' || ch === ':' || ch === ';' || ch === ',' || ch === '(' || ch === ')') {
      tokens.push({ type: ch, value: ch, line });
      i += 1;
      continue;
    }
    if (ch === '@') {
      const startLine = line;
      let raw = '@';
      i += 1;
      while (i < len && !/[\s{};:,()"']/.test(css[i])) {
        raw += css[i];
        i += 1;
      }
      tokens.push({
        type: 'at',
        value: `@${decodeCssEscapes(raw.slice(1)).toLowerCase()}`,
        line: startLine,
      });
      continue;
    }

    const startLine = line;
    let raw = '';
    while (i < len && !/[\s{};:,()"']/.test(css[i])) {
      if (css[i] === '\\' && i + 1 < len) {
        if (/[0-9a-fA-F]/.test(css[i + 1])) {
          let hex = '\\';
          i += 1;
          let count = 0;
          while (i < len && count < 6 && /[0-9a-fA-F]/.test(css[i])) {
            hex += css[i];
            i += 1;
            count += 1;
          }
          if (i < len && /[ \t\r\n\f]/.test(css[i])) {
            if (css[i] === '\n') line += 1;
            hex += css[i];
            i += 1;
          }
          raw += hex;
        } else {
          raw += css[i] + css[i + 1];
          if (css[i + 1] === '\n') line += 1;
          i += 2;
        }
      } else {
        raw += css[i];
        i += 1;
      }
    }
    if (raw) {
      tokens.push({ type: 'word', value: decodeCssEscapes(raw), line: startLine });
    }
  }
  return tokens;
}

function tokensToString(tokens) {
  return tokens.map((t) => t.value).join(' ');
}

function parseCssBlock(tokens, startIdx) {
  const rules = [];
  const declarations = [];
  let i = startIdx;

  while (i < tokens.length) {
    const tok = tokens[i];
    if (tok.type === '}') {
      return { rules, declarations, nextIdx: i + 1 };
    }

    if (tok.type === 'at') {
      const atName = tok.value.slice(1).toLowerCase();
      const atLine = tok.line;
      const prelude = [];
      let parenDepth = 0;
      i += 1;
      while (i < tokens.length) {
        const cur = tokens[i];
        if (cur.type === '(') parenDepth += 1;
        else if (cur.type === ')' && parenDepth > 0) parenDepth -= 1;
        else if (parenDepth === 0 && (cur.type === ';' || cur.type === '{' || cur.type === '}')) {
          break;
        }
        prelude.push(cur);
        i += 1;
      }
      if (i < tokens.length && tokens[i].type === ';') {
        i += 1;
        rules.push({ type: 'at-rule', name: atName, prelude: tokensToString(prelude), line: atLine, rules: [], declarations: [] });
        continue;
      }
      if (i < tokens.length && tokens[i].type === '{') {
        const body = parseCssBlock(tokens, i + 1);
        i = body.nextIdx;
        rules.push({
          type: 'at-rule',
          name: atName,
          prelude: tokensToString(prelude),
          line: atLine,
          rules: body.rules,
          declarations: body.declarations,
        });
        continue;
      }
      continue;
    }

    // Collect until ';', '{', or '}' at parenDepth === 0
    const segment = [];
    let parenDepth = 0;
    const segLine = tok.line;
    while (i < tokens.length) {
      const cur = tokens[i];
      if (cur.type === '(') parenDepth += 1;
      else if (cur.type === ')' && parenDepth > 0) parenDepth -= 1;
      else if (parenDepth === 0 && (cur.type === ';' || cur.type === '{' || cur.type === '}')) {
        break;
      }
      segment.push(cur);
      i += 1;
    }

    if (i < tokens.length && tokens[i].type === '{') {
      const body = parseCssBlock(tokens, i + 1);
      i = body.nextIdx;
      rules.push({
        type: 'rule',
        selector: tokensToString(segment),
        line: segLine,
        rules: body.rules,
        declarations: body.declarations,
      });
      continue;
    }

    // Declaration (terminated by ';' or '}')
    const colonIdx = segment.findIndex((t) => t.type === ':');
    if (colonIdx > 0) {
      const prop = decodeCssEscapes(
        segment
          .slice(0, colonIdx)
          .map((t) => t.value)
          .join(''),
      )
        .trim()
        .toLowerCase();
      const valueTokens = segment.slice(colonIdx + 1);
      declarations.push({
        prop,
        valueTokens,
        value: tokensToString(valueTokens),
        line: segLine,
      });
    }

    if (i < tokens.length && tokens[i].type === ';') {
      i += 1;
    }
  }

  return { rules, declarations, nextIdx: i };
}

export function parseCssAst(css) {
  const tokens = tokenizeCss(css);
  return parseCssBlock(tokens, 0);
}

const TIMING_KEYWORDS = new Set([
  'ease',
  'ease-in',
  'ease-out',
  'ease-in-out',
  'linear',
  'step-start',
  'step-end',
  'normal',
  'allow-discrete',
]);
const GLOBAL_KEYWORDS = new Set(['inherit', 'initial', 'unset', 'revert', 'revert-layer']);
const TIME_VALUE_RE = /^[+-]?(?:\d+\.?\d*|\.\d+)(?:ms|s)?$/i;

function splitTopLevelCommas(tokens) {
  const groups = [];
  let current = [];
  let depth = 0;
  for (const tok of tokens) {
    if (tok.type === '(') depth += 1;
    else if (tok.type === ')' && depth > 0) depth -= 1;
    if (depth === 0 && tok.type === ',') {
      groups.push(current);
      current = [];
    } else {
      current.push(tok);
    }
  }
  groups.push(current);
  return groups;
}

function parseTransitionLayerItems(layer) {
  const items = [];
  let i = 0;
  while (i < layer.length) {
    const tok = layer[i];
    if (tok.type === 'word') {
      const val = tok.value.toLowerCase();
      if (val === '!important') {
        i += 1;
        continue;
      }
      if (layer[i + 1]?.type === '(') {
        const fnName = val;
        i += 2;
        let depth = 1;
        const args = [];
        while (i < layer.length && depth > 0) {
          const inner = layer[i];
          if (inner.type === '(') depth += 1;
          else if (inner.type === ')') {
            depth -= 1;
            if (depth === 0) {
              i += 1;
              break;
            }
          }
          args.push(inner);
          i += 1;
        }
        items.push({ kind: 'fn', name: fnName, args });
        continue;
      }
      items.push({ kind: 'word', value: val });
      i += 1;
      continue;
    }
    i += 1;
  }
  return items;
}

function isVarTokenItem(item) {
  return (
    (item.kind === 'fn' && item.name === 'var') ||
    (item.kind === 'word' && item.value.startsWith('--'))
  );
}

function isTransitionPropWord(item) {
  return (
    item.kind === 'word' &&
    !TIME_VALUE_RE.test(item.value) &&
    !TIMING_KEYWORDS.has(item.value) &&
    !GLOBAL_KEYWORDS.has(item.value) &&
    !item.value.startsWith('--')
  );
}

export function analyzeTransitionLayers(valueTokens, rawValueText) {
  const issues = [];
  const layers = splitTopLevelCommas(valueTokens);
  for (const layer of layers) {
    if (layer.length === 0) continue;
    const items = parseTransitionLayerItems(layer);
    if (items.length === 0) continue;
    if (
      items.length === 1 &&
      items[0].kind === 'word' &&
      (items[0].value === 'none' || GLOBAL_KEYWORDS.has(items[0].value))
    ) {
      continue;
    }

    const propItems = items.filter(isTransitionPropWord);
    const firstPropIdx = items.findIndex(isTransitionPropWord);
    const hasVar = items.some(isVarTokenItem);

    if (propItems.length === 0) {
      if (hasVar) {
        issues.push(
          `transition uses var(--*) without an explicit safe property name (${rawValueText})`,
        );
      } else {
        issues.push(`shorthand transition defaults to 'all' (${rawValueText})`);
      }
      continue;
    }

    if (hasVar && items.some((it, idx) => isVarTokenItem(it) && idx < firstPropIdx)) {
      issues.push(
        `transition uses var(--*) in property-name position (${rawValueText})`,
      );
    }

    for (const propItem of propItems) {
      const prop = propItem.value;
      if (prop === 'none') continue;
      if (isForbiddenLayoutProp(prop)) {
        issues.push(`forbidden layout transition '${prop}' (${rawValueText})`);
      }
    }
  }
  return issues;
}

export function analyzeTransitionValueString(rawStr) {
  const tokens = tokenizeCss(rawStr);
  return analyzeTransitionLayers(tokens, rawStr.trim());
}

function collectExpressionStringLiterals(expr) {
  const literals = [];
  let i = 0;
  const len = expr.length;
  while (i < len) {
    const ch = expr[i];
    if (ch === "'" || ch === '"') {
      const quote = ch;
      i += 1;
      let val = '';
      while (i < len) {
        const c = expr[i];
        if (c === '\\' && i + 1 < len) {
          val += expr[i + 1];
          i += 2;
          continue;
        }
        i += 1;
        if (c === quote) break;
        val += c;
      }
      literals.push(val);
      continue;
    }
    if (ch === '`') {
      i += 1;
      let val = '';
      while (i < len) {
        const c = expr[i];
        if (c === '\\' && i + 1 < len) {
          val += expr[i + 1];
          i += 2;
          continue;
        }
        if (c === '$' && expr[i + 1] === '{') {
          i += 2;
          let depth = 1;
          while (i < len && depth > 0) {
            if (expr[i] === '{') depth += 1;
            else if (expr[i] === '}') depth -= 1;
            i += 1;
          }
          val += '0ms';
          continue;
        }
        i += 1;
        if (c === '`') break;
        val += c;
      }
      literals.push(val);
      continue;
    }
    i += 1;
  }
  return literals;
}

function lintInlineTransitions(stripped, relPath, violations) {
  let i = 0;
  let line = 1;
  const len = stripped.length;
  const durationChecks = [];

  const skipQuoted = (quote) => {
    i += 1;
    while (i < len) {
      const c = stripped[i];
      if (c === '\n') line += 1;
      if (c === '\\' && i + 1 < len) {
        if (stripped[i + 1] === '\n') line += 1;
        i += 2;
        continue;
      }
      if (quote === '`' && c === '$' && stripped[i + 1] === '{') {
        i += 2;
        let depth = 1;
        while (i < len && depth > 0) {
          const inner = stripped[i];
          if (inner === '\n') line += 1;
          if (inner === "'" || inner === '"' || inner === '`') {
            skipQuoted(inner);
            continue;
          }
          if (inner === '{') depth += 1;
          else if (inner === '}') depth -= 1;
          i += 1;
        }
        continue;
      }
      i += 1;
      if (c === quote) break;
    }
  };

  while (i < len) {
    const ch = stripped[i];
    if (ch === '\n') {
      line += 1;
      i += 1;
      continue;
    }
    if (ch === "'" || ch === '"' || ch === '`') {
      skipQuoted(ch);
      continue;
    }
    if (/[a-zA-Z_$]/.test(ch)) {
      const prevCh = i > 0 ? stripped[i - 1] : '';
      const start = i;
      const startLine = line;
      while (i < len && /[a-zA-Z0-9_$]/.test(stripped[i])) {
        i += 1;
      }
      const word = stripped.slice(start, i);
      if (
        word !== 'transition' &&
        word !== 'transitionProperty' &&
        word !== 'transitionDuration'
      ) {
        continue;
      }

      const isStyleDotProp =
        prevCh === '.' && /\bstyle\.$/.test(stripped.slice(Math.max(0, start - 16), start));
      if (prevCh === '.' && !isStyleDotProp) {
        continue;
      }

      let j = i;
      let jLine = line;
      while (j < len && /\s/.test(stripped[j])) {
        if (stripped[j] === '\n') jLine += 1;
        j += 1;
      }
      const op = stripped[j];
      const isObjectProp = !isStyleDotProp && op === ':' && stripped[j + 1] !== ':';
      const isStyleAssign =
        isStyleDotProp && op === '=' && stripped[j + 1] !== '=' && stripped[j + 1] !== '>';
      if (!isObjectProp && !isStyleAssign) {
        continue;
      }

      j += 1;
      const exprStart = j;
      let parenDepth = 0;
      let bracketDepth = 0;
      let braceDepth = 0;
      while (j < len) {
        const cur = stripped[j];
        if (cur === '\n') jLine += 1;
        if (cur === "'" || cur === '"' || cur === '`') {
          const q = cur;
          j += 1;
          while (j < len) {
            if (stripped[j] === '\n') jLine += 1;
            if (stripped[j] === '\\' && j + 1 < len) {
              if (stripped[j + 1] === '\n') jLine += 1;
              j += 2;
              continue;
            }
            if (q === '`' && stripped[j] === '$' && stripped[j + 1] === '{') {
              j += 2;
              let tDepth = 1;
              while (j < len && tDepth > 0) {
                if (stripped[j] === '\n') jLine += 1;
                if (stripped[j] === '{') tDepth += 1;
                else if (stripped[j] === '}') tDepth -= 1;
                j += 1;
              }
              continue;
            }
            j += 1;
            if (stripped[j - 1] === q) break;
          }
          continue;
        }
        if (cur === '(') parenDepth += 1;
        else if (cur === ')' && parenDepth > 0) parenDepth -= 1;
        else if (cur === '[') bracketDepth += 1;
        else if (cur === ']' && bracketDepth > 0) bracketDepth -= 1;
        else if (cur === '{') braceDepth += 1;
        else if (cur === '}') {
          if (braceDepth === 0 && parenDepth === 0 && bracketDepth === 0) break;
          if (braceDepth > 0) braceDepth -= 1;
        } else if ((cur === ',' || cur === ';') && parenDepth === 0 && bracketDepth === 0 && braceDepth === 0) {
          break;
        }
        j += 1;
      }
      const expr = stripped.slice(exprStart, j);
      const literals = collectExpressionStringLiterals(expr);

      if (word === 'transitionDuration') {
        durationChecks.push({ start, end: j, startLine, expr: expr.trim(), isStyleAssign });
      } else if (literals.length === 0) {
        const trimmedExpr = expr.trim();
        if (isStyleAssign || (trimmedExpr && !/^(?:undefined|null|false)$/i.test(trimmedExpr))) {
          violations.push(
            `${relPath}:${startLine}: dynamic inline ${word} assignment (${trimmedExpr})`,
          );
        }
      } else {
        for (const lit of literals) {
          if (word === 'transitionProperty') {
            for (const p of lit.split(',').map((s) => s.trim().toLowerCase())) {
              if (p.includes('var(') || p.startsWith('--')) {
                violations.push(
                  `${relPath}:${startLine}: forbidden dynamic var(--*) in inline transitionProperty (${lit})`,
                );
              } else if (isForbiddenLayoutProp(p)) {
                violations.push(
                  `${relPath}:${startLine}: forbidden inline transitionProperty (${p})`,
                );
              }
            }
          } else {
            for (const issue of analyzeTransitionValueString(lit)) {
              violations.push(`${relPath}:${startLine}: inline ${issue}`);
            }
          }
        }
      }
      i = j;
      line = jLine;
      continue;
    }
    i += 1;
  }

  for (const dc of durationChecks) {
    const windowStart = Math.max(0, dc.start - 240);
    const windowEnd = Math.min(stripped.length, dc.end + 240);
    const nearby = stripped.slice(windowStart, windowEnd);
    const hasExplicitProp = dc.isStyleAssign
      ? /\bstyle\.transitionProperty\s*=/.test(nearby)
      : /\btransitionProperty\s*:/.test(nearby);
    if (!hasExplicitProp) {
      violations.push(
        `${relPath}:${dc.startLine}: standalone inline transitionDuration without explicit transitionProperty defaults to 'all' (${dc.expr})`,
      );
    }
  }
}

function checkCssAstNode(node, relPath, violations, insideKeyframes = false) {
  const inKf =
    insideKeyframes ||
    (node.type === 'at-rule' && /keyframes$/i.test(node.name));
  const declarations = node.declarations ?? [];
  const hasExplicitTransitionProperty = declarations.some(
    (d) => d.prop === 'transition-property',
  );

  for (const decl of declarations) {
    if (inKf) {
      if (decl.prop !== 'all' && isForbiddenLayoutProp(decl.prop)) {
        violations.push(
          `${relPath}:${decl.line}: forbidden layout property '${decl.prop}' in @keyframes`,
        );
      }
    }

    if (decl.prop === 'transition') {
      for (const issue of analyzeTransitionLayers(decl.valueTokens, decl.value)) {
        violations.push(`${relPath}:${decl.line}: ${issue}`);
      }
    } else if (decl.prop === 'transition-property') {
      const items = splitTopLevelCommas(decl.valueTokens);
      for (const item of items) {
        const layerItems = parseTransitionLayerItems(item);
        for (const li of layerItems) {
          if (isVarTokenItem(li)) {
            violations.push(
              `${relPath}:${decl.line}: forbidden dynamic var(--*) in transition-property (${decl.value})`,
            );
          } else if (li.kind === 'word' && isForbiddenLayoutProp(li.value)) {
            violations.push(
              `${relPath}:${decl.line}: forbidden transition-property '${li.value}' (${decl.value})`,
            );
          }
        }
      }
    } else if (decl.prop === 'transition-duration') {
      if (!hasExplicitTransitionProperty) {
        violations.push(
          `${relPath}:${decl.line}: standalone transition-duration without explicit transition-property defaults to 'all' (${decl.value})`,
        );
      }
    } else if (decl.prop === 'text-transform') {
      if (/\buppercase\b/i.test(decl.value)) {
        violations.push(`${relPath}:${decl.line}: forbidden text-transform: uppercase -> ${decl.value}`);
      }
    } else if (decl.prop === 'border-left') {
      if (/^[234]px\b/i.test(decl.value.trim())) {
        violations.push(
          `${relPath}:${decl.line}: forbidden single-sided accent stripe (border-left) -> ${decl.value}`,
        );
      }
    }
  }

  for (const child of node.rules ?? []) {
    checkCssAstNode(child, relPath, violations, inKf);
  }
}

export function lintUiFeelContent({ relPath, content }) {
  const normalizedRel = relPath.split(path.sep).join('/');
  const ext = path.extname(normalizedRel);
  const stripped = stripCommentsPreserveLines(content, ext);
  const lines = stripped.split(/\r?\n/);
  const violations = [];

  if (ext === '.css') {
    const ast = parseCssAst(stripped);
    checkCssAstNode(ast, normalizedRel, violations, false);
  } else {
    lintInlineTransitions(stripped, normalizedRel, violations);
  }

  lines.forEach((line, idx) => {
    const lineNo = idx + 1;
    const trimmed = line.trim();
    if (!trimmed) return;

    // 1. Hardcoded hexes outside design/tokens.css (and strict #4c8df6 telemetry allowlist)
    if (!ALLOW_HEX_TOKEN_FILES.has(normalizedRel)) {
      const hexMatches = line.match(HEX_RE);
      if (hexMatches) {
        for (const hex of hexMatches) {
          const isAllowedBlue =
            hex.toLowerCase() === '#4c8df6' && ALLOW_TELEMETRY_BLUE_FILES.has(normalizedRel);
          if (!isAllowedBlue) {
            violations.push(
              `${normalizedRel}:${lineNo}: hardcoded hex ${hex} forbidden outside design/tokens.css -> ${trimmed}`,
            );
          }
        }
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
    } else if (TARGET_EXTS.has(path.extname(entry.name))) {
      out.push(full);
    }
  }
  return out;
}

export function runCheckUiFeel(srcRoot = SRC_ROOT) {
  const allViolations = [];
  for (const absPath of walkFiles(srcRoot)) {
    const relPath = path.relative(srcRoot, absPath).split(path.sep).join('/');
    const rawContent = fs.readFileSync(absPath, 'utf8');
    allViolations.push(...lintUiFeelContent({ relPath, content: rawContent }));
  }
  return allViolations;
}

const isCliEntry =
  process.argv[1] &&
  path.resolve(process.argv[1]) === path.resolve(__filename);

if (isCliEntry) {
  const violations = runCheckUiFeel();
  if (violations.length > 0) {
    console.error(`\n[check:ui-feel] Failed with ${violations.length} violation(s):`);
    for (const v of violations) {
      console.error(`  - ${v}`);
    }
    process.exit(1);
  }
  console.log('[check:ui-feel] Passed all D65 optical darkroom & feel guardrail checks.');
}
