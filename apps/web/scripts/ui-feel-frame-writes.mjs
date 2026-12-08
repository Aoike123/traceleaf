import ts from 'typescript';

const dimensions = new Set(['width', 'height', 'inlineSize', 'blockSize', 'inline-size', 'block-size']);

function member(expr) {
  if (!expr) return undefined;
  if (ts.isPropertyAccessExpression(expr)) return expr.name.text;
  if (ts.isElementAccessExpression(expr) && ts.isStringLiteralLike(expr.argumentExpression)) {
    return expr.argumentExpression.text;
  }
  return undefined;
}

function walk(node, visit) {
  visit(node);
  ts.forEachChild(node, child => walk(child, visit));
}

// Bind this file only. Symbols distinguish identically named setters and helpers
// in separate components without loading the application's dependency graph.
export function checkAnimationFrameWrites(file, relPath, violations) {
  if (!file.text.includes('requestAnimationFrame')) return;
  const options = { noLib: true, noResolve: true, allowJs: true, jsx: ts.JsxEmit.Preserve };
  const host = ts.createCompilerHost(options);
  host.getSourceFile = name => name === file.fileName ? file : undefined;
  const checker = ts.createProgram([file.fileName], options, host).getTypeChecker();
  const declaration = expr => {
    const symbol = ts.isShorthandPropertyAssignment(expr.parent)
      ? checker.getShorthandAssignmentValueSymbol(expr.parent)
      : checker.getSymbolAtLocation(expr);
    return symbol?.valueDeclaration;
  };
  const resolve = (expr, seen = new Set()) => {
    if (!expr || seen.has(expr)) return undefined;
    seen.add(expr);
    if (ts.isParenthesizedExpression(expr) || ts.isAsExpression(expr) || ts.isNonNullExpression(expr)) {
      return resolve(expr.expression, seen);
    }
    if (ts.isCallExpression(expr) && (ts.isIdentifier(expr.expression) ? expr.expression.text :
        member(expr.expression)) === 'useCallback') return resolve(expr.arguments[0], seen);
    if (ts.isIdentifier(expr)) {
      const decl = declaration(expr);
      if (decl && ts.isFunctionDeclaration(decl)) return decl;
      if (decl && ts.isVariableDeclaration(decl) && decl.initializer) return resolve(decl.initializer, seen);
    }
    return expr;
  };

  const frames = [];
  const sizeInputs = new Set();
  const setters = new Map();
  walk(file, node => {
    if (ts.isCallExpression(node)) {
      const fn = resolve(node.expression);
      if (fn && (ts.isIdentifier(fn) ? fn.text : member(fn)) === 'requestAnimationFrame') {
        frames.push(node.arguments[0]);
      }
    }
    if (ts.isVariableDeclaration(node) && ts.isArrayBindingPattern(node.name) &&
        node.initializer && ts.isCallExpression(node.initializer)) {
      const hook = node.initializer.expression;
      const [state, setter] = node.name.elements;
      if ((ts.isIdentifier(hook) ? hook.text : member(hook)) === 'useState' && state?.name && setter?.name) {
        setters.set(declaration(setter.name), declaration(state.name));
      }
    }
    if (ts.isJsxAttribute(node) && node.name.text === 'style' && node.initializer &&
        ts.isJsxExpression(node.initializer)) {
      const style = resolve(node.initializer.expression);
      if (!style) return;
      const collectInputs = expr => walk(expr, child => {
        if (ts.isIdentifier(child)) sizeInputs.add(declaration(resolve(child) ?? child));
      });
      if (ts.isObjectLiteralExpression(style)) {
        for (const prop of style.properties) {
          if (ts.isSpreadAssignment(prop)) collectInputs(prop.expression);
          else if (dimensions.has(prop.name?.text)) collectInputs(prop.initializer ?? prop.name);
        }
      } else {
        collectInputs(style);
      }
    }
  });

  const inspected = new Set();
  function inspectCallback(expr) {
    const fn = resolve(expr);
    if (!fn || !ts.isFunctionLike(fn) || !fn.body || inspected.has(fn)) return;
    inspected.add(fn);
    inspect(fn.body);
  }

  function inspect(node) {
    if (ts.isFunctionLike(node)) return;
    let property;
    if (ts.isBinaryExpression(node) && node.operatorToken.kind >= ts.SyntaxKind.FirstAssignment &&
        node.operatorToken.kind <= ts.SyntaxKind.LastAssignment) {
      const target = node.left;
      if (target.expression && member(resolve(target.expression)) === 'style') property = member(target);
    }
    if (ts.isCallExpression(node)) {
      const fn = node.expression;
      const arg = resolve(node.arguments[0]);
      if (member(fn) === 'setProperty' && member(resolve(fn.expression)) === 'style' &&
          arg && ts.isStringLiteralLike(arg)) property = arg.text;
      if (member(fn) === 'setAttribute' && arg && ts.isStringLiteralLike(arg)) property = arg.text;
      if (fn.getText(file) === 'Object.assign' && arg && member(arg) === 'style') {
        for (const source of node.arguments.slice(1).map(value => resolve(value))) {
          if (source && ts.isObjectLiteralExpression(source)) {
            property = source.properties.find(prop => dimensions.has(prop.name?.text))?.name.text;
            if (property) break;
          }
        }
      }
      const setter = declaration(resolve(fn) ?? fn);
      if (setters.has(setter) && sizeInputs.has(setters.get(setter))) property = 'width/height state';
      inspectCallback(fn);
    }
    if (property && (dimensions.has(property) || property === 'width/height state')) {
      const line = file.getLineAndCharacterOfPosition(node.getStart(file)).line + 1;
      violations.push(`${relPath}:${line}: forbidden animation frame layout write (${property})`);
    }
    ts.forEachChild(node, inspect);
  }
  for (const callback of frames) inspectCallback(callback);
}
