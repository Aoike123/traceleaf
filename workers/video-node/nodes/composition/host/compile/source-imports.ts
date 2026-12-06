import path from 'node:path';
import ts from 'typescript';

export const sourceExtensions = new Set(['.ts', '.tsx', '.js', '.jsx', '.mjs']);

export function importCandidates(from: string, specifier: string): string[] {
  const rel = path.posix.normalize(path.posix.join(path.posix.dirname(from), specifier));
  return [
    rel,
    ...['.ts', '.tsx', '.js', '.jsx', '.json'].map((ext) => rel + ext),
    ...['.ts', '.tsx', '.js'].map((ext) => path.posix.join(rel, 'index' + ext)),
  ];
}

/** 在同一归属等级内保留扩展名候选顺序。 */
export function resolveImportCandidate(
  from: string,
  specifier: string,
  lookup: (candidate: string) => { path: string; tier: number } | null,
): string | null {
  let best: { path: string; tier: number } | null = null;
  for (const candidate of importCandidates(from, specifier)) {
    const match = lookup(candidate);
    if (!match) continue;
    if (match.tier === 0) return match.path;
    if (!best || match.tier < best.tier) best = match;
  }
  return best?.path ?? null;
}

interface ScanOptions {
  includeTypes?: boolean;
  onDynamic?: () => void;
}

export function scanImports(
  file: string,
  text: string,
  literal: (specifier: string, start: number, end: number) => void,
  options: ScanOptions = {},
) {
  const source = ts.createSourceFile(
    file,
    text,
    ts.ScriptTarget.Latest,
    true,
    /\.[jt]sx$/i.test(file) ? ts.ScriptKind.TSX : ts.ScriptKind.TS,
  );
  function visit(node: ts.Node) {
    let spec: ts.Expression | undefined;
    if (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) {
      const typeOnly = ts.isImportDeclaration(node)
        ? node.importClause?.isTypeOnly
        : node.isTypeOnly;
      if (!typeOnly || options.includeTypes) spec = node.moduleSpecifier;
    } else if (
      ts.isImportEqualsDeclaration(node) &&
      ts.isExternalModuleReference(node.moduleReference)
    ) {
      if (!node.isTypeOnly || options.includeTypes) spec = node.moduleReference.expression;
    } else if (
      ts.isCallExpression(node) &&
      (node.expression.kind === ts.SyntaxKind.ImportKeyword ||
        (ts.isIdentifier(node.expression) && node.expression.text === 'require'))
    ) {
      if (node.arguments.length === 1 && ts.isStringLiteral(node.arguments[0]))
        spec = node.arguments[0];
      else options.onDynamic?.();
    }
    if (spec && ts.isStringLiteral(spec)) literal(spec.text, spec.getStart(source), spec.getEnd());
    ts.forEachChild(node, visit);
  }
  visit(source);
}
