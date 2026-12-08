import path from 'node:path';
import ts from 'typescript';
import {
  analyzeTransitionValueString, isAllowedKeyframeProp, isAllowedTransitionProp, isForbiddenLayoutProp,
} from './ui-feel-css-motion.mjs';
import { checkAnimationFrameWrites } from './ui-feel-frame-writes.mjs';

const WAAPI_METADATA_KEYS = new Set([
  'offset',
  'easing',
  'composite',
  'iteration-composite',
]);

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

export function lintTypeScriptAst(content, relPath, violations) {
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
  checkAnimationFrameWrites(sourceFile, relPath, violations);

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
