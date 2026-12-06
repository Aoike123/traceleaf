import path from 'node:path';
import ts from 'typescript';
import {
  parseComposition,
  type Composition,
  type CompositionLayer,
  type JsonValue,
} from '../../shared/document.ts';
import {
  bindExposedParamValues,
  coerceLayerPropValue,
  validateExposedParams,
  type LayerExposedParam,
} from '../../shared/exposed-params.ts';
import { contentPath, readBytes } from '../storage/files.ts';
import type { CompositionAccess } from '../storage/files.ts';

const MAX_SOURCE_BYTES = 4 * 1024 * 1024;
const MAX_NESTED_DEPTH = 16;
const normalizePosix = (p: string) =>
  String(p || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^\.\//, '');
const assetKey = (p: string) => {
  const norm = normalizePosix(p);
  return process.platform === 'win32' ? norm.toLowerCase() : norm;
};

const CANONICAL_TYPES = new Set(['number', 'string', 'boolean', 'color', 'select']);

const TYPE_ALIASES: Record<string, string> = {
  text: 'string',
  textarea: 'string',
  str: 'string',
  input: 'string',
  slider: 'number',
  float: 'number',
  int: 'number',
  integer: 'number',
  range: 'number',
  num: 'number',
  toggle: 'boolean',
  checkbox: 'boolean',
  switch: 'boolean',
  bool: 'boolean',
  hex: 'color',
  colour: 'color',
  dropdown: 'select',
  enum: 'select',
  radio: 'select',
};

function normalizeTypeOrControl(raw: unknown): string | undefined {
  if (typeof raw !== 'string') return undefined;
  const lower = raw.trim().toLowerCase();
  if (CANONICAL_TYPES.has(lower)) return lower;
  return TYPE_ALIASES[lower];
}

function normalizeRawExposedParams(raw: unknown): unknown {
  if (!Array.isArray(raw)) return raw;
  return raw.map((entry) => {
    if (!entry || typeof entry !== 'object' || Array.isArray(entry)) return entry;
    const item = entry as Record<string, unknown>;
    if (typeof item.type === 'string') {
      const mapped = normalizeTypeOrControl(item.type);
      return mapped && mapped !== item.type ? { ...item, type: mapped } : entry;
    }
    if (item.type === undefined && typeof item.control === 'string') {
      const mapped = normalizeTypeOrControl(item.control);
      return mapped ? { ...item, type: mapped } : entry;
    }
    return entry;
  });
}

function unwrapExpr(node: ts.Expression): ts.Expression {
  let cur = node;
  for (;;) {
    if (ts.isParenthesizedExpression(cur)) {
      cur = cur.expression;
    } else if (ts.isAsExpression(cur)) {
      cur = cur.expression;
    } else if (ts.isTypeAssertionExpression(cur)) {
      cur = cur.expression;
    } else if (ts.isSatisfiesExpression(cur)) {
      cur = cur.expression;
    } else {
      return cur;
    }
  }
}

function evalStaticLiteral(node: ts.Expression): unknown {
  const cur = unwrapExpr(node);
  if (ts.isStringLiteral(cur) || ts.isNoSubstitutionTemplateLiteral(cur)) {
    return cur.text;
  }
  if (ts.isNumericLiteral(cur)) {
    const n = Number(cur.text);
    return Number.isFinite(n) ? n : undefined;
  }
  if (cur.kind === ts.SyntaxKind.TrueKeyword) return true;
  if (cur.kind === ts.SyntaxKind.FalseKeyword) return false;
  if (cur.kind === ts.SyntaxKind.NullKeyword) return null;
  if (ts.isPrefixUnaryExpression(cur)) {
    const val = evalStaticLiteral(cur.operand);
    if (typeof val === 'number') {
      if (cur.operator === ts.SyntaxKind.MinusToken) return -val;
      if (cur.operator === ts.SyntaxKind.PlusToken) return val;
    }
    if (typeof val === 'boolean' && cur.operator === ts.SyntaxKind.ExclamationToken) {
      return !val;
    }
    return undefined;
  }
  if (ts.isArrayLiteralExpression(cur)) {
    const out: unknown[] = [];
    for (const el of cur.elements) {
      if (ts.isSpreadElement(el) || ts.isOmittedExpression(el)) return undefined;
      const v = evalStaticLiteral(el);
      if (v === undefined) return undefined;
      out.push(v);
    }
    return out;
  }
  if (ts.isObjectLiteralExpression(cur)) {
    const obj: Record<string, unknown> = {};
    for (const prop of cur.properties) {
      if (!ts.isPropertyAssignment(prop)) return undefined;
      let key: string | null = null;
      if (
        ts.isIdentifier(prop.name) ||
        ts.isStringLiteral(prop.name) ||
        ts.isNumericLiteral(prop.name)
      ) {
        key = prop.name.text;
      }
      if (!key || key === '__proto__' || key === 'prototype' || key === 'constructor') continue;
      const val = evalStaticLiteral(prop.initializer);
      if (val !== undefined) obj[key] = val;
    }
    return obj;
  }
  return undefined;
}

function parseDirectiveLine(rawLine: string): Record<string, unknown> | null {
  const s = rawLine.trim();
  if (!s) return null;
  if (s.startsWith('{')) {
    try {
      const parsed = JSON.parse(s);
      return parsed && typeof parsed === 'object' && !Array.isArray(parsed) ? parsed : null;
    } catch {
      return null;
    }
  }

  // key=value 形式：key=speed label="速度" type=number min=0 max=10 step=0.1 default=1
  if (/\bkey\s*=/.test(s)) {
    const obj: Record<string, unknown> = {};
    const tokenRe = /([a-zA-Z_][\w]*)\s*=\s*(?:"([^"]*)"|'([^']*)'|(\S+))/g;
    let m: RegExpExecArray | null;
    while ((m = tokenRe.exec(s)) !== null) {
      const k = m[1];
      const vStr = m[2] ?? m[3] ?? m[4] ?? '';
      if (vStr === 'true') obj[k] = true;
      else if (vStr === 'false') obj[k] = false;
      else if (
        /^-?\d+(?:\.\d+)?$/.test(vStr) &&
        ['min', 'max', 'step', 'default', 'defaultValue'].includes(k)
      ) {
        obj[k] = Number(vStr);
      } else {
        obj[k] = vStr;
      }
    }
    return obj.key ? obj : null;
  }

  // 位置参数形式：@vw-param <key> <label> <type> [default] [min] [max] [step] [unit]
  const parts: string[] = [];
  const partRe = /"([^"]*)"|'([^']*)'|(\S+)/g;
  let pm: RegExpExecArray | null;
  while ((pm = partRe.exec(s)) !== null) {
    parts.push(pm[1] ?? pm[2] ?? pm[3] ?? '');
  }
  if (parts.length < 2) return null;
  const [key, label, rawType = 'string', rawDefault, rawMin, rawMax, rawStep, unit] = parts;
  const parseNumOrScalar = (v: string | undefined) => {
    if (v === undefined || v === '') return undefined;
    if (v === 'true') return true;
    if (v === 'false') return false;
    if (/^-?\d+(?:\.\d+)?$/.test(v)) return Number(v);
    return v;
  };
  const out: Record<string, unknown> = {
    key,
    label,
    control: rawType,
    type: normalizeTypeOrControl(rawType),
  };
  const def = parseNumOrScalar(rawDefault);
  if (def !== undefined) out.defaultValue = def;
  if (rawMin !== undefined && Number.isFinite(Number(rawMin))) out.min = Number(rawMin);
  if (rawMax !== undefined && Number.isFinite(Number(rawMax))) out.max = Number(rawMax);
  if (rawStep !== undefined && Number.isFinite(Number(rawStep))) out.step = Number(rawStep);
  if (unit) out.unit = unit;
  return out;
}

function commentDirectives(sf: ts.SourceFile): unknown[] {
  const params: unknown[] = [];
  let previousEnd = 0;
  const visit = (node: ts.Node) => {
    if (ts.isJSDoc(node)) return;
    if (node.kind <= ts.SyntaxKind.LastToken) {
      const start = node.kind === ts.SyntaxKind.JsxText ? node.pos : node.getStart(sf);
      for (const [comment] of sf.text
        .slice(previousEnd, start)
        .matchAll(/\/\/[^\r\n]*|\/\*[\s\S]*?\*\//g)) {
        params.push(...extractDirectiveParams(comment));
      }
      previousEnd = node.end;
      return;
    }
    node.getChildren(sf).forEach(visit);
  };
  visit(sf);
  return params;
}

function extractDirectiveParams(sourceText: string): unknown[] {
  const items: unknown[] = [];
  const re = /@vw-param\s+([^\r\n*]+)/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(sourceText)) !== null) {
    const line = m[1].replace(/\*\/\s*$/, '').trim();
    const parsed = parseDirectiveLine(line);
    if (parsed) items.push(parsed);
  }
  return items;
}

export function extractExposedParamsFromSource(
  filePath: string,
  sourceText: string,
): LayerExposedParam[] {
  if (!sourceText || typeof sourceText !== 'string') return [];
  const ext = path.posix.extname(normalizePosix(filePath)).toLowerCase();
  const isTsLike = ['.ts', '.tsx', '.js', '.jsx', '.mjs'].includes(ext);

  if (isTsLike) {
    const scriptKind =
      ext === '.tsx'
        ? ts.ScriptKind.TSX
        : ext === '.jsx'
          ? ts.ScriptKind.JSX
          : ext === '.js' || ext === '.mjs'
            ? ts.ScriptKind.JS
            : ts.ScriptKind.TS;
    const sf = ts.createSourceFile(filePath, sourceText, ts.ScriptTarget.ES2022, false, scriptKind);
    const localVars = new Map<string, ts.Expression>();
    let exportedLocalName: string | null = null;

    for (const stmt of sf.statements) {
      if (ts.isVariableStatement(stmt)) {
        const isExported = !!stmt.modifiers?.some((m) => m.kind === ts.SyntaxKind.ExportKeyword);
        for (const decl of stmt.declarationList.declarations) {
          if (!ts.isIdentifier(decl.name) || !decl.initializer) continue;
          if (!localVars.has(decl.name.text)) {
            localVars.set(decl.name.text, decl.initializer);
          }
          if (isExported && decl.name.text === 'exposedParams') {
            const val = evalStaticLiteral(decl.initializer);
            const validated = validateExposedParams(normalizeRawExposedParams(val));
            if (validated.length) return validated;
          }
        }
      } else if (
        ts.isExportDeclaration(stmt) &&
        !stmt.moduleSpecifier &&
        !stmt.isTypeOnly &&
        stmt.exportClause &&
        ts.isNamedExports(stmt.exportClause)
      ) {
        for (const spec of stmt.exportClause.elements) {
          if (!spec.isTypeOnly && spec.name.text === 'exposedParams') {
            exportedLocalName = (spec.propertyName ?? spec.name).text;
          }
        }
      }
    }

    if (exportedLocalName) {
      const localInit = localVars.get(exportedLocalName);
      if (localInit) {
        const val = evalStaticLiteral(localInit);
        const validated = validateExposedParams(normalizeRawExposedParams(val));
        if (validated.length) return validated;
      }
    }
    if (!sourceText.includes('@vw-param')) return [];
    return validateExposedParams(normalizeRawExposedParams(commentDirectives(sf)));
  }

  const directives: unknown[] = [];
  const scanner = ts.createScanner(
    ts.ScriptTarget.Latest,
    false,
    ts.LanguageVariant.Standard,
    sourceText,
  );
  for (let token = scanner.scan(); token !== ts.SyntaxKind.EndOfFileToken; token = scanner.scan()) {
    if (
      token === ts.SyntaxKind.SingleLineCommentTrivia ||
      token === ts.SyntaxKind.MultiLineCommentTrivia
    )
      directives.push(...extractDirectiveParams(scanner.getTokenText()));
  }
  return validateExposedParams(normalizeRawExposedParams(directives));
}

function hasNamedPropsType(typeNode: ts.TypeNode | undefined): boolean {
  if (!typeNode) return false;
  if (ts.isTypeLiteralNode(typeNode)) return typeNode.members.length > 0;
  if (ts.isTypeReferenceNode(typeNode) && ts.isIdentifier(typeNode.typeName)) {
    return /Props$/.test(typeNode.typeName.text);
  }
  return false;
}

function hasComponentPropsParam(fn: ts.FunctionLikeDeclarationBase | undefined): boolean {
  if (!fn || fn.parameters.length === 0) return false;
  const first = fn.parameters[0];
  if (ts.isObjectBindingPattern(first.name)) return first.name.elements.length > 0;
  if (ts.isIdentifier(first.name)) {
    if (first.name.text === 'props' || first.name.text === '_props') return true;
    return hasNamedPropsType(first.type);
  }
  return false;
}

function isHocWrapperCall(expr: ts.CallExpression): boolean {
  const callee = unwrapExpr(expr.expression);
  if (ts.isIdentifier(callee)) {
    return callee.text === 'memo' || callee.text === 'forwardRef';
  }
  if (ts.isPropertyAccessExpression(callee)) {
    return (
      (callee.name.text === 'memo' || callee.name.text === 'forwardRef') &&
      ts.isIdentifier(callee.expression) &&
      callee.expression.text === 'React'
    );
  }
  return false;
}

function hasComponentPropsExpr(expr: ts.Expression): boolean {
  const init = unwrapExpr(expr);
  if (ts.isArrowFunction(init) || ts.isFunctionExpression(init)) {
    return hasComponentPropsParam(init);
  }
  if (ts.isCallExpression(init) && isHocWrapperCall(init) && init.arguments.length > 0) {
    return hasComponentPropsExpr(init.arguments[0]);
  }
  return false;
}

export function detectUndeclaredPropsHint(filePath: string, sourceText: string): boolean {
  if (!sourceText || typeof sourceText !== 'string') return false;
  const ext = path.posix.extname(normalizePosix(filePath)).toLowerCase();
  if (!['.ts', '.tsx', '.js', '.jsx', '.mjs'].includes(ext)) return false;
  if (extractExposedParamsFromSource(filePath, sourceText).length > 0) return false;

  const scriptKind =
    ext === '.tsx'
      ? ts.ScriptKind.TSX
      : ext === '.jsx'
        ? ts.ScriptKind.JSX
        : ext === '.js' || ext === '.mjs'
          ? ts.ScriptKind.JS
          : ts.ScriptKind.TS;
  const sf = ts.createSourceFile(filePath, sourceText, ts.ScriptTarget.ES2022, false, scriptKind);

  for (const stmt of sf.statements) {
    if (
      ts.isInterfaceDeclaration(stmt) &&
      /Props$/.test(stmt.name.text) &&
      stmt.members.length > 0
    ) {
      return true;
    }
    if (ts.isTypeAliasDeclaration(stmt) && /Props$/.test(stmt.name.text)) {
      if (ts.isTypeLiteralNode(stmt.type) ? stmt.type.members.length > 0 : true) return true;
    }
    if (ts.isFunctionDeclaration(stmt) && hasComponentPropsParam(stmt)) {
      return true;
    }
    if (ts.isExportAssignment(stmt) && hasComponentPropsExpr(stmt.expression)) {
      return true;
    }
    if (ts.isVariableStatement(stmt)) {
      for (const decl of stmt.declarationList.declarations) {
        if (!ts.isIdentifier(decl.name) || !decl.initializer) continue;
        if (decl.name.text === 'defaultProps') {
          const init = unwrapExpr(decl.initializer);
          if (!ts.isObjectLiteralExpression(init) || init.properties.length > 0) return true;
        }
        if (hasComponentPropsExpr(decl.initializer)) {
          return true;
        }
      }
    }
  }
  return false;
}

export interface NestedExposedParamTarget {
  compositionPath: string;
  compositionName: string;
  layerId: string;
  layerName: string;
  sourceId: string;
  sourcePath: string;
  instancePath: Array<{ composition: string; layer: string }>;
  params: LayerExposedParam[];
}

export function extractExposedParamsForDocument(
  projectRoot: string,
  doc: Composition,
  authorize: CompositionAccess,
): { bySource: Record<string, LayerExposedParam[]>; byLayer: Record<string, LayerExposedParam[]> } {
  const bySource: Record<string, LayerExposedParam[]> = {};
  for (const [sid, src] of Object.entries(doc.sources || {})) {
    if (src.kind !== 'code') continue;
    try {
      const rel = normalizePosix(src.path);
      const abs = contentPath(projectRoot, rel, 'read', authorize);
      const bytes = readBytes(abs, MAX_SOURCE_BYTES);
      if (!bytes) continue;
      const params = extractExposedParamsFromSource(rel, bytes.toString('utf8'));
      if (params.length) bySource[sid] = params;
    } catch {
      /* 无法读取的源码不阻塞其它图层参数提取 */
    }
  }

  const byLayer: Record<string, LayerExposedParam[]> = {};
  const visit = (layers: Composition['layers']) => {
    for (const layer of layers) {
      if (layer.source && bySource[layer.source]?.length) {
        byLayer[layer.id] = bindExposedParamValues(bySource[layer.source], layer.props);
      }
      if (layer.children?.length) visit(layer.children);
    }
  };
  visit(doc.layers || []);

  return { bySource, byLayer };
}

export function extractNestedExposedParamsForDocument(
  projectRoot: string,
  entryPath: string,
  doc: Composition,
  authorize: CompositionAccess,
): {
  bySource: Record<string, NestedExposedParamTarget[]>;
  byLayer: Record<string, NestedExposedParamTarget[]>;
} {
  const docCache = new Map<string, Composition | null>();
  const directCache = new Map<
    string,
    { bySource: Record<string, LayerExposedParam[]>; byLayer: Record<string, LayerExposedParam[]> }
  >();

  const readSubDoc = (relPath: string): Composition | null => {
    const norm = normalizePosix(relPath);
    const k = assetKey(norm);
    if (docCache.has(k)) return docCache.get(k)!;
    try {
      const abs = contentPath(projectRoot, norm, 'read', authorize);
      const bytes = readBytes(abs, MAX_SOURCE_BYTES);
      if (!bytes) {
        docCache.set(k, null);
        return null;
      }
      const parsed = parseComposition(JSON.parse(bytes.toString('utf8')));
      docCache.set(k, parsed);
      return parsed;
    } catch {
      docCache.set(k, null);
      return null;
    }
  };

  const getDirectParams = (compRel: string, compDoc: Composition) => {
    const k = assetKey(compRel);
    const cached = directCache.get(k);
    if (cached) return cached;
    const extracted = extractExposedParamsForDocument(projectRoot, compDoc, authorize);
    directCache.set(k, extracted);
    return extracted;
  };

  const collectFromSubDoc = (
    compRel: string,
    compDoc: Composition,
    prefixSteps: Array<{ composition: string; layer: string }>,
    visitedKeys: Set<string>,
    depth: number,
  ): NestedExposedParamTarget[] => {
    if (depth > MAX_NESTED_DEPTH) return [];
    const direct = getDirectParams(compRel, compDoc);
    const compName = compDoc.name || path.posix.basename(compRel, '.composition.json') || compRel;
    const out: NestedExposedParamTarget[] = [];

    const visitLayers = (
      layers: CompositionLayer[],
      innerPrefix: Array<{ composition: string; layer: string }>,
    ) => {
      for (const layer of layers) {
        const nextSteps = [...innerPrefix, { composition: compRel, layer: layer.id }];
        if (layer.children?.length) {
          visitLayers(layer.children, nextSteps);
          continue;
        }
        if (!layer.source) continue;
        const src = compDoc.sources?.[layer.source];
        if (!src) continue;
        if (src.kind === 'code') {
          const params = direct.byLayer[layer.id];
          if (params?.length) {
            out.push({
              compositionPath: compRel,
              compositionName: compName,
              layerId: layer.id,
              layerName: layer.name,
              sourceId: layer.source,
              sourcePath: normalizePosix(src.path),
              instancePath: nextSteps,
              params,
            });
          }
        } else if (src.kind === 'composition') {
          const childRel = normalizePosix(src.path);
          const childKey = assetKey(childRel);
          if (visitedKeys.has(childKey) || depth >= MAX_NESTED_DEPTH) continue;
          const childDoc = readSubDoc(childRel);
          if (!childDoc) continue;
          const nextVisited = new Set(visitedKeys);
          nextVisited.add(childKey);
          out.push(...collectFromSubDoc(childRel, childDoc, nextSteps, nextVisited, depth + 1));
        }
      }
    };

    visitLayers(compDoc.layers || [], prefixSteps);
    return out;
  };

  const rootRel = normalizePosix(entryPath) || 'main.composition.json';
  const rootVisited = new Set<string>([assetKey(rootRel)]);
  const byLayer: Record<string, NestedExposedParamTarget[]> = {};
  const bySource: Record<string, NestedExposedParamTarget[]> = {};

  const visitRootLayers = (
    layers: CompositionLayer[],
    prefixSteps: Array<{ composition: string; layer: string }>,
  ) => {
    for (const layer of layers) {
      const step = { composition: rootRel, layer: layer.id };
      if (layer.children?.length) {
        visitRootLayers(layer.children, [...prefixSteps, step]);
        continue;
      }
      if (!layer.source) continue;
      const src = doc.sources?.[layer.source];
      if (!src || src.kind !== 'composition') continue;
      const childRel = normalizePosix(src.path);
      const childKey = assetKey(childRel);
      if (rootVisited.has(childKey)) continue;
      const childDoc = readSubDoc(childRel);
      if (!childDoc) continue;
      const branchVisited = new Set(rootVisited);
      branchVisited.add(childKey);
      const targets = collectFromSubDoc(
        childRel,
        childDoc,
        [...prefixSteps, step],
        branchVisited,
        1,
      );
      if (targets.length) {
        byLayer[layer.id] = targets;
        if (!bySource[layer.source]) bySource[layer.source] = targets;
      }
    }
  };

  visitRootLayers(doc.layers || [], []);
  return { bySource, byLayer };
}

export function validateLayerPropsAgainstParams(
  params: LayerExposedParam[],
  props: Record<string, JsonValue>,
): string | null {
  if (!params.length) return null;
  const byKey = new Map(params.map((p) => [p.key, p]));
  for (const [k, v] of Object.entries(props)) {
    const param = byKey.get(k);
    if (!param) continue;
    const coerced = coerceLayerPropValue(param, v);
    if (coerced === undefined) {
      return `参数「${param.label || k}」的值无效（期望 ${param.type}）`;
    }
  }
  return null;
}
