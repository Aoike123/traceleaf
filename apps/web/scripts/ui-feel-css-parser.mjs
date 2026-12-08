function decodeCssEscapes(str) {
  return str.replace(/\\([0-9a-fA-F]{1,6})\s?|\\([^\r\n])/g, (_, hex, ch) => {
    if (ch) return ch;
    const cp = Number.parseInt(hex, 16);
    return Number.isFinite(cp) ? String.fromCodePoint(cp) : '';
  });
}

export function stripCommentsPreserveLines(content, ext) {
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

export function tokenizeCss(css) {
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
