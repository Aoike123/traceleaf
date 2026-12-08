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
import ts from 'typescript';

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);
const SRC_ROOT = path.resolve(__dirname, '..', 'src');

const TARGET_EXTS = new Set(['.ts', '.tsx', '.css', '.js']);
const ALLOW_HEX_TOKEN_FILES = new Set(['design/tokens.css']);
const ALLOW_TELEMETRY_BLUE_FILES = new Set(['design/telemetry.css']);

const REMOVED_PREVIEW_STACK = /preview-data|workspace-fixtures|external-seeds|previewVideoPort|ExternalSeedCodeAdapter|ExternalSeedVideoAdapter|getPreviewSession|getPreviewKernelState|configurePreviewSimulation|resetPreviewSimulation|lib[\\/]seeds[\\/]/i;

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

export const ALLOWED_COMPOSITED_TRANSITION_PROPS = new Set([
  'none',
  'transform',
  'opacity',
  'clip-path',
  'filter',
  'backdrop-filter',
  'visibility',
  'scale',
  'translate',
  'rotate',
  'border-color',
]);

export const ALLOWED_COMPOSITED_KEYFRAME_PROPS = new Set([
  'transform',
  'opacity',
  'clip-path',
  'filter',
  'backdrop-filter',
  'visibility',
  'scale',
  'translate',
  'rotate',
]);

const WAAPI_METADATA_KEYS = new Set([
  'offset',
  'easing',
  'composite',
  'iteration-composite',
]);

export function isAllowedTransitionProp(propName) {
  const lower = propName.trim().toLowerCase();
  return ALLOWED_COMPOSITED_TRANSITION_PROPS.has(lower);
}

export function isAllowedKeyframeProp(propName) {
  const lower = propName.trim().toLowerCase();
  return ALLOWED_COMPOSITED_KEYFRAME_PROPS.has(lower);
}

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

function extractVarNameFromFn(fnItem) {
  if (!fnItem || fnItem.kind !== 'fn' || fnItem.name !== 'var') return null;
  const firstComma = fnItem.args.findIndex((t) => t.type === ',');
  const nameTokens = firstComma >= 0 ? fnItem.args.slice(0, firstComma) : fnItem.args;
  const fallbackTokens = firstComma >= 0 ? fnItem.args.slice(firstComma + 1) : [];
  const varNameTok = nameTokens.find((t) => t.type === 'word' && t.value.startsWith('--'));
  return {
    name: varNameTok ? varNameTok.value.toLowerCase() : null,
    fallbackTokens,
  };
}

function collectCssCustomProperties(node, varMap = new Map(), registeredProps = new Set()) {
  if (node.type === 'at-rule' && node.name === 'property') {
    const match = node.prelude.match(/--[a-zA-Z0-9_-]+/);
    if (match) registeredProps.add(match[0].toLowerCase());
  }
  for (const decl of node.declarations ?? []) {
    if (decl.prop.startsWith('--')) {
      const existing = varMap.get(decl.prop) ?? [];
      existing.push(decl.valueTokens);
      varMap.set(decl.prop, existing);
    }
  }
  for (const child of node.rules ?? []) {
    collectCssCustomProperties(child, varMap, registeredProps);
  }
  return { varMap, registeredProps };
}

function expandVarTokens(tokens, varMap, depth = 0, visited = new Set()) {
  if (depth > 8) return { tokens, hasMultiLayer: false, cyclic: true };
  const out = [];
  let hasMultiLayer = false;
  let cyclic = false;
  let i = 0;
  while (i < tokens.length) {
    const tok = tokens[i];
    if (tok.type === 'word' && tok.value.toLowerCase() === 'var' && tokens[i + 1]?.type === '(') {
      let d = 1;
      let j = i + 2;
      const args = [];
      while (j < tokens.length && d > 0) {
        if (tokens[j].type === '(') d += 1;
        else if (tokens[j].type === ')') {
          d -= 1;
          if (d === 0) break;
        }
        args.push(tokens[j]);
        j += 1;
      }
      const firstComma = args.findIndex((t) => t.type === ',');
      const nameTok = (firstComma >= 0 ? args.slice(0, firstComma) : args).find(
        (t) => t.type === 'word' && t.value.startsWith('--'),
      );
      const fallback = firstComma >= 0 ? args.slice(firstComma + 1) : [];
      const varName = nameTok ? nameTok.value.toLowerCase() : null;
      const defs = varName ? varMap?.get(varName) : undefined;
      if (varName && defs && defs.length > 0) {
        if (visited.has(varName)) {
          cyclic = true;
        } else {
          const nextVisited = new Set(visited);
          nextVisited.add(varName);
          for (const defTokens of defs) {
            const inner = expandVarTokens(defTokens, varMap, depth + 1, nextVisited);
            if (inner.hasMultiLayer || splitTopLevelCommas(inner.tokens).length > 1) {
              hasMultiLayer = true;
            }
            if (inner.cyclic) cyclic = true;
            out.push(...inner.tokens);
          }
        }
      } else if (fallback.length > 0) {
        const inner = expandVarTokens(fallback, varMap, depth + 1, visited);
        if (inner.hasMultiLayer || splitTopLevelCommas(inner.tokens).length > 1) {
          hasMultiLayer = true;
        }
        if (inner.cyclic) cyclic = true;
        out.push(...inner.tokens);
      } else {
        out.push(...tokens.slice(i, j + 1));
      }
      i = j + 1;
      continue;
    }
    out.push(tok);
    i += 1;
  }
  return { tokens: out, hasMultiLayer, cyclic };
}

function classifyDisallowedPropIssue(prop, rawValueText, kind = 'transition') {
  if (isForbiddenLayoutProp(prop)) {
    if (kind === 'transition-property') {
      return `forbidden transition-property '${prop}' (${rawValueText})`;
    }
    if (kind === 'keyframes') {
      return `forbidden layout property '${prop}' in @keyframes`;
    }
    return `forbidden layout transition '${prop}' (${rawValueText})`;
  }
  if (kind === 'transition-property') {
    return `forbidden non-composited transition-property '${prop}' (${rawValueText})`;
  }
  if (kind === 'keyframes') {
    return `forbidden non-composited property '${prop}' in @keyframes`;
  }
  return `forbidden non-composited transition '${prop}' (${rawValueText})`;
}

export function analyzeTransitionLayers(valueTokens, rawValueText, cssContext = null) {
  const issues = [];
  const varMap = cssContext?.varMap ?? null;
  const registeredProps = cssContext?.registeredProps ?? null;

  const rawLayers = splitTopLevelCommas(valueTokens);
  for (const rawLayer of rawLayers) {
    if (rawLayer.length === 0) continue;

    // Check if any var(--*) inside this layer expands to a multi-value list or disallowed property
    if (varMap) {
      const expanded = expandVarTokens(rawLayer, varMap);
      if (expanded.hasMultiLayer) {
        issues.push(
          `transition uses multi-value CSS variable expansion (${rawValueText})`,
        );
      }
      const expandedLayers = splitTopLevelCommas(expanded.tokens);
      if (expandedLayers.length > 1) {
        issues.push(
          `transition uses multi-value CSS variable expansion (${rawValueText})`,
        );
      }
      for (const expLayer of expandedLayers) {
        const expItems = parseTransitionLayerItems(expLayer);
        for (const it of expItems) {
          if (isTransitionPropWord(it) && !isAllowedTransitionProp(it.value)) {
            issues.push(classifyDisallowedPropIssue(it.value, rawValueText, 'transition'));
          }
        }
      }
    }

    const items = parseTransitionLayerItems(rawLayer);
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

    for (const it of items) {
      if (it.kind === 'word' && it.value.startsWith('--')) {
        if (registeredProps?.has(it.value)) {
          issues.push(
            `forbidden transition on registered @property variable '${it.value}' (${rawValueText})`,
          );
        } else {
          issues.push(
            `forbidden transition on CSS custom property '${it.value}' (${rawValueText})`,
          );
        }
      } else if (it.kind === 'fn' && it.name === 'var') {
        const info = extractVarNameFromFn(it);
        if (info?.name && registeredProps?.has(info.name)) {
          issues.push(
            `transition references registered @property variable '${info.name}' (${rawValueText})`,
          );
        }
        if (info?.fallbackTokens?.length) {
          const fbItems = parseTransitionLayerItems(info.fallbackTokens);
          for (const fb of fbItems) {
            if (isTransitionPropWord(fb) && !isAllowedTransitionProp(fb.value)) {
              issues.push(classifyDisallowedPropIssue(fb.value, rawValueText, 'transition'));
            }
          }
        }
      }
    }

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
      if (!isAllowedTransitionProp(prop)) {
        issues.push(classifyDisallowedPropIssue(prop, rawValueText, 'transition'));
      }
    }
  }
  return Array.from(new Set(issues));
}

export function analyzeTransitionValueString(rawStr, cssContext = null) {
  const tokens = tokenizeCss(rawStr);
  return analyzeTransitionLayers(tokens, rawStr.trim(), cssContext);
}

function normalizeCssPropKey(rawKey) {
  const trimmed = rawKey.trim();
  if (!trimmed) return '';
  if (trimmed.startsWith('--')) return trimmed.toLowerCase();
  return trimmed
    .replace(/([a-z0-9])([A-Z])/g, '$1-$2')
    .toLowerCase();
}

function getPropertyNameText(propNode) {
  if (!propNode) return null;
  if (ts.isIdentifier(propNode) || ts.isStringLiteral(propNode) || ts.isNoSubstitutionTemplateLiteral(propNode)) {
    return propNode.text;
  }
  if (ts.isComputedPropertyName(propNode)) {
    const expr = propNode.expression;
    if (ts.isStringLiteral(expr) || ts.isNoSubstitutionTemplateLiteral(expr)) {
      return expr.text;
    }
  }
  return null;
}

function unwrapTsExpression(expr) {
  let cur = expr;
  while (cur) {
    if (
      ts.isParenthesizedExpression(cur) ||
      ts.isAsExpression(cur) ||
      ts.isSatisfiesExpression(cur) ||
      ts.isTypeAssertionExpression(cur) ||
      ts.isNonNullExpression(cur)
    ) {
      cur = cur.expression;
    } else {
      break;
    }
  }
  return cur;
}

function extractTsStringValues(expr, constMap, visited = new Set()) {
  const node = unwrapTsExpression(expr);
  if (!node) return { strings: [], hasDynamicNonNull: false };
  if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) {
    return { strings: [node.text], hasDynamicNonNull: false };
  }
  if (ts.isTemplateExpression(node)) {
    let text = node.head.text;
    for (const span of node.templateSpans) {
      const inner = extractTsStringValues(span.expression, constMap, visited);
      text += inner.strings.length === 1 ? inner.strings[0] : '0ms';
      text += span.literal.text;
    }
    return { strings: [text], hasDynamicNonNull: false };
  }
  if (ts.isConditionalExpression(node)) {
    const a = extractTsStringValues(node.whenTrue, constMap, visited);
    const b = extractTsStringValues(node.whenFalse, constMap, visited);
    return {
      strings: [...a.strings, ...b.strings],
      hasDynamicNonNull: a.hasDynamicNonNull || b.hasDynamicNonNull,
    };
  }
  if (ts.isBinaryExpression(node)) {
    if (node.operatorToken.kind === ts.SyntaxKind.PlusToken) {
      const left = extractTsStringValues(node.left, constMap, visited);
      const right = extractTsStringValues(node.right, constMap, visited);
      if (left.strings.length > 0 && right.strings.length > 0) {
        const combined = [];
        for (const l of left.strings) {
          for (const r of right.strings) combined.push(l + r);
        }
        return { strings: combined, hasDynamicNonNull: false };
      }
      return {
        strings: [...left.strings, ...right.strings],
        hasDynamicNonNull: left.hasDynamicNonNull || right.hasDynamicNonNull || left.strings.length === 0 || right.strings.length === 0,
      };
    }
    const left = extractTsStringValues(node.left, constMap, visited);
    const right = extractTsStringValues(node.right, constMap, visited);
    return {
      strings: [...left.strings, ...right.strings],
      hasDynamicNonNull: left.hasDynamicNonNull || right.hasDynamicNonNull,
    };
  }
  if (ts.isIdentifier(node)) {
    const name = node.text;
    if (name === 'undefined') return { strings: [], hasDynamicNonNull: false };
    if (constMap.has(name) && !visited.has(name)) {
      const nextVisited = new Set(visited);
      nextVisited.add(name);
      return extractTsStringValues(constMap.get(name), constMap, nextVisited);
    }
    return { strings: [], hasDynamicNonNull: true };
  }
  if (
    node.kind === ts.SyntaxKind.NullKeyword ||
    node.kind === ts.SyntaxKind.FalseKeyword
  ) {
    return { strings: [], hasDynamicNonNull: false };
  }
  return { strings: [], hasDynamicNonNull: true };
}

function checkTransitionPropertyList(lit, relPath, startLine, violations) {
  for (const rawPart of lit.split(',')) {
    const p = rawPart.trim().toLowerCase();
    if (!p) continue;
    if (p.includes('var(') || p.startsWith('--')) {
      violations.push(
        `${relPath}:${startLine}: forbidden dynamic var(--*) in inline transitionProperty (${lit})`,
      );
    } else if (!isAllowedTransitionProp(p)) {
      violations.push(
        `${relPath}:${startLine}: forbidden inline transitionProperty (${p})`,
      );
    }
  }
}

function checkWaapiKeyframesArg(argExpr, relPath, callLine, constMap, violations, visited = new Set()) {
  const node = unwrapTsExpression(argExpr);
  if (!node) return;
  if (ts.isIdentifier(node) && constMap.has(node.text) && !visited.has(node.text)) {
    const nextVisited = new Set(visited);
    nextVisited.add(node.text);
    checkWaapiKeyframesArg(constMap.get(node.text), relPath, callLine, constMap, violations, nextVisited);
    return;
  }
  const inspectFrameObj = (objLit) => {
    for (const prop of objLit.properties) {
      if (!ts.isPropertyAssignment(prop) && !ts.isShorthandPropertyAssignment(prop)) continue;
      const rawKey = getPropertyNameText(prop.name);
      if (!rawKey) continue;
      const norm = normalizeCssPropKey(rawKey);
      if (!norm || WAAPI_METADATA_KEYS.has(norm)) continue;
      if (!isAllowedKeyframeProp(norm)) {
        violations.push(
          `${relPath}:${callLine}: forbidden non-composited WAAPI keyframe property '${norm}'`,
        );
      }
    }
  };
  if (ts.isArrayLiteralExpression(node)) {
    for (const elem of node.elements) {
      const unwrapped = unwrapTsExpression(elem);
      if (unwrapped && ts.isObjectLiteralExpression(unwrapped)) {
        inspectFrameObj(unwrapped);
      }
    }
  } else if (ts.isObjectLiteralExpression(node)) {
    inspectFrameObj(node);
  }
}

function isStyleAccessExpr(expr) {
  const node = unwrapTsExpression(expr);
  if (!node) return false;
  if (ts.isPropertyAccessExpression(node) && node.name.text === 'style') return true;
  if (ts.isElementAccessExpression(node)) {
    const arg = unwrapTsExpression(node.argumentExpression);
    if (arg && (ts.isStringLiteral(arg) || ts.isNoSubstitutionTemplateLiteral(arg)) && arg.text === 'style') {
      return true;
    }
  }
  return false;
}

function getStyleMemberAccess(expr) {
  const node = unwrapTsExpression(expr);
  if (!node) return null;
  if (ts.isPropertyAccessExpression(node) && isStyleAccessExpr(node.expression)) {
    return node.name.text;
  }
  if (ts.isElementAccessExpression(node) && isStyleAccessExpr(node.expression)) {
    const arg = unwrapTsExpression(node.argumentExpression);
    if (arg && (ts.isStringLiteral(arg) || ts.isNoSubstitutionTemplateLiteral(arg))) {
      return arg.text;
    }
  }
  return null;
}

function lintTypeScriptAst(content, relPath, violations) {
  const ext = path.extname(relPath);
  const scriptKind =
    ext === '.tsx' ? ts.ScriptKind.TSX : ext === '.js' ? ts.ScriptKind.JS : ts.ScriptKind.TS;
  const sourceFile = ts.createSourceFile(relPath, content, ts.ScriptTarget.Latest, true, scriptKind);
  const constMap = new Map();
  const styleAssignDurationChecks = [];
  const styleTransitionPropPositions = [];

  const getLine = (node) =>
    sourceFile.getLineAndCharacterOfPosition(node.getStart(sourceFile)).line + 1;

  const collectConsts = (node) => {
    if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name) && node.initializer) {
      constMap.set(node.name.text, node.initializer);
    }
    ts.forEachChild(node, collectConsts);
  };
  collectConsts(sourceFile);

  const visit = (node) => {
    // 1. Object literals (JSX style={{ ... }}, React CSSProperties, quoted keys)
    if (ts.isObjectLiteralExpression(node)) {
      let hasTransitionPropertySibling = false;
      const pendingDurations = [];
      let hasExplicitTransition = false;
      const quotedLayoutKeys = [];

      for (const prop of node.properties) {
        if (!ts.isPropertyAssignment(prop) && !ts.isShorthandPropertyAssignment(prop)) continue;
        const rawKey = getPropertyNameText(prop.name);
        if (!rawKey) continue;
        const norm = normalizeCssPropKey(rawKey);
        if (norm === 'transition-property') {
          hasTransitionPropertySibling = true;
        } else if (norm === 'transition') {
          hasExplicitTransition = true;
        }
        if (
          ts.isStringLiteral(prop.name) &&
          isForbiddenLayoutProp(norm) &&
          norm !== 'all'
        ) {
          quotedLayoutKeys.push({ rawKey, norm, line: getLine(prop) });
        }
      }

      for (const prop of node.properties) {
        if (!ts.isPropertyAssignment(prop) && !ts.isShorthandPropertyAssignment(prop)) continue;
        const rawKey = getPropertyNameText(prop.name);
        if (!rawKey) continue;
        const norm = normalizeCssPropKey(rawKey);
        if (norm !== 'transition' && norm !== 'transition-property' && norm !== 'transition-duration') {
          continue;
        }
        const propLine = getLine(prop);
        const initExpr = ts.isPropertyAssignment(prop) ? prop.initializer : prop.name;
        const { strings, hasDynamicNonNull } = extractTsStringValues(initExpr, constMap);

        if (norm === 'transition-duration') {
          pendingDurations.push({ line: propLine, expr: initExpr.getText(sourceFile) });
          continue;
        }

        if (strings.length === 0) {
          if (hasDynamicNonNull) {
            violations.push(
              `${relPath}:${propLine}: dynamic inline ${rawKey} assignment (${initExpr.getText(sourceFile)})`,
            );
          }
          continue;
        }

        for (const lit of strings) {
          if (norm === 'transition-property') {
            checkTransitionPropertyList(lit, relPath, propLine, violations);
          } else {
            for (const issue of analyzeTransitionValueString(lit)) {
              violations.push(`${relPath}:${propLine}: inline ${issue}`);
            }
          }
        }
      }

      if (!hasTransitionPropertySibling) {
        for (const dc of pendingDurations) {
          violations.push(
            `${relPath}:${dc.line}: standalone inline transitionDuration without explicit transitionProperty defaults to 'all' (${dc.expr})`,
          );
        }
      }

      // If quoted layout style key (e.g. 'width') appears inside a JSX style object alongside transition/animation
      if (quotedLayoutKeys.length > 0 && (hasExplicitTransition || hasTransitionPropertySibling || pendingDurations.length > 0)) {
        for (const qk of quotedLayoutKeys) {
          violations.push(
            `${relPath}:${qk.line}: quoted layout style key '${qk.rawKey}' combined with transition`,
          );
        }
      }
    }

    // 2. DOM `el.style.transition = ...` / `el.style['transition'] = ...`
    if (
      ts.isBinaryExpression(node) &&
      node.operatorToken.kind === ts.SyntaxKind.EqualsToken
    ) {
      const styleMember = getStyleMemberAccess(node.left);
      if (styleMember) {
        const norm = normalizeCssPropKey(styleMember);
        const line = getLine(node);
        if (norm === 'transition-property') {
          styleTransitionPropPositions.push(node.getStart(sourceFile));
          const { strings, hasDynamicNonNull } = extractTsStringValues(node.right, constMap);
          if (strings.length === 0 && hasDynamicNonNull) {
            violations.push(
              `${relPath}:${line}: dynamic inline ${styleMember} assignment (${node.right.getText(sourceFile)})`,
            );
          } else {
            for (const lit of strings) {
              checkTransitionPropertyList(lit, relPath, line, violations);
            }
          }
        } else if (norm === 'transition') {
          const { strings, hasDynamicNonNull } = extractTsStringValues(node.right, constMap);
          if (strings.length === 0 && hasDynamicNonNull) {
            violations.push(
              `${relPath}:${line}: dynamic inline ${styleMember} assignment (${node.right.getText(sourceFile)})`,
            );
          } else {
            for (const lit of strings) {
              for (const issue of analyzeTransitionValueString(lit)) {
                violations.push(`${relPath}:${line}: inline ${issue}`);
              }
            }
          }
        } else if (norm === 'transition-duration') {
          styleAssignDurationChecks.push({
            pos: node.getStart(sourceFile),
            line,
            expr: node.right.getText(sourceFile),
          });
        }
      }
    }

    // 3. `el.style.setProperty(prop, value)` & WAAPI `el.animate(keyframes, ...)`
    if (ts.isCallExpression(node)) {
      const callee = unwrapTsExpression(node.expression);
      if (callee && ts.isPropertyAccessExpression(callee)) {
        if (callee.name.text === 'setProperty' && isStyleAccessExpr(callee.expression)) {
          const line = getLine(node);
          const propArg = node.arguments[0];
          const valArg = node.arguments[1];
          const propExtracted = extractTsStringValues(propArg, constMap);
          if (propExtracted.strings.length === 0) {
            violations.push(
              `${relPath}:${line}: dynamic style.setProperty(${propArg?.getText(sourceFile) ?? ''})`,
            );
          } else {
            for (const rawProp of propExtracted.strings) {
              const norm = normalizeCssPropKey(rawProp);
              if (norm === 'transition-property') {
                styleTransitionPropPositions.push(node.getStart(sourceFile));
                const valExt = extractTsStringValues(valArg, constMap);
                if (valExt.strings.length === 0 && valExt.hasDynamicNonNull) {
                  violations.push(`${relPath}:${line}: dynamic style.setProperty('transition-property', ...)`);
                } else {
                  for (const lit of valExt.strings) {
                    checkTransitionPropertyList(lit, relPath, line, violations);
                  }
                }
              } else if (norm === 'transition') {
                const valExt = extractTsStringValues(valArg, constMap);
                if (valExt.strings.length === 0 && valExt.hasDynamicNonNull) {
                  violations.push(`${relPath}:${line}: dynamic style.setProperty('transition', ...)`);
                } else {
                  for (const lit of valExt.strings) {
                    for (const issue of analyzeTransitionValueString(lit)) {
                      violations.push(`${relPath}:${line}: inline ${issue}`);
                    }
                  }
                }
              } else if (norm === 'transition-duration') {
                styleAssignDurationChecks.push({
                  pos: node.getStart(sourceFile),
                  line,
                  expr: valArg?.getText(sourceFile) ?? '',
                });
              } else if (norm.startsWith('--')) {
                violations.push(
                  `${relPath}:${line}: forbidden style.setProperty('${norm}') custom property write (causes style recalc)`,
                );
              } else if (!isAllowedTransitionProp(norm)) {
                violations.push(
                  `${relPath}:${line}: forbidden non-composited style.setProperty('${norm}')`,
                );
              }
            }
          }
        } else if (callee.name.text === 'animate' && node.arguments.length >= 1) {
          checkWaapiKeyframesArg(node.arguments[0], relPath, getLine(node), constMap, violations);
        }
      }
    }

    // 4. `new KeyframeEffect(target, keyframes, options)`
    if (
      ts.isNewExpression(node) &&
      ts.isIdentifier(node.expression) &&
      node.expression.text === 'KeyframeEffect' &&
      node.arguments &&
      node.arguments.length >= 2
    ) {
      checkWaapiKeyframesArg(node.arguments[1], relPath, getLine(node), constMap, violations);
    }

    ts.forEachChild(node, visit);
  };

  visit(sourceFile);

  for (const dc of styleAssignDurationChecks) {
    const hasNearbyProp = styleTransitionPropPositions.some((p) => Math.abs(p - dc.pos) <= 240);
    if (!hasNearbyProp) {
      violations.push(
        `${relPath}:${dc.line}: standalone inline transitionDuration without explicit transitionProperty defaults to 'all' (${dc.expr})`,
      );
    }
  }
}

function checkCssAstNode(node, relPath, violations, insideKeyframes = false, cssContext = null) {
  const inKf =
    insideKeyframes ||
    (node.type === 'at-rule' && /keyframes$/i.test(node.name));
  const declarations = node.declarations ?? [];
  const hasExplicitTransitionProperty = declarations.some(
    (d) => d.prop === 'transition-property',
  );
  const selectorText = node.type === 'rule' ? node.selector : '';
  const isDetailsContentRule = /::details-content\b/i.test(selectorText);

  for (const decl of declarations) {
    if (inKf) {
      if (decl.prop.startsWith('--')) {
        const isRegistered = cssContext?.registeredProps?.has(decl.prop);
        violations.push(
          isRegistered
            ? `${relPath}:${decl.line}: forbidden animated @property variable '${decl.prop}' in @keyframes`
            : `${relPath}:${decl.line}: forbidden animated custom property '${decl.prop}' in @keyframes`,
        );
      } else if (!isAllowedKeyframeProp(decl.prop)) {
        violations.push(
          `${relPath}:${decl.line}: ${classifyDisallowedPropIssue(decl.prop, decl.value, 'keyframes')}`,
        );
      }
    }

    if (decl.prop === 'transition') {
      const transitionTokens = isDetailsContentRule
        ? decl.valueTokens
        : decl.valueTokens;
      for (const issue of analyzeTransitionLayers(transitionTokens, decl.value, cssContext)) {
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
          } else if (li.kind === 'word' && !isAllowedTransitionProp(li.value)) {
            violations.push(
              `${relPath}:${decl.line}: ${classifyDisallowedPropIssue(li.value, decl.value, 'transition-property')}`,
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
    checkCssAstNode(child, relPath, violations, inKf, cssContext);
  }
}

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
