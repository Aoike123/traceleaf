import { tokenizeCss } from './ui-feel-css-parser.mjs';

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
  'scale',
  'translate',
  'rotate',
]);

export const ALLOWED_COMPOSITED_KEYFRAME_PROPS = new Set([
  'transform',
  'opacity',
  'scale',
  'translate',
  'rotate',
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

export function collectCssCustomProperties(node, varMap = new Map(), registeredProps = new Set()) {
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

export function checkCssAstNode(node, relPath, violations, insideKeyframes = false, cssContext = null) {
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
