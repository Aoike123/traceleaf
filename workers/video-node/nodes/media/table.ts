// 脚本节点示例：把 CSV / TSV 渲染成表格。
// 在沙箱 iframe 里运行，能用的全局变量见 window.vw（asset / text / options / node）。
interface VwTableRuntime {
  asset: string;
  text?: string;
  options?: { maxRows?: number };
}

interface SandboxElement {
  className: string;
  textContent: string | null;
  appendChild(child: SandboxElement): SandboxElement;
}

interface SandboxDocument {
  body: SandboxElement;
  createElement(tagName: string): SandboxElement;
}

declare const vw: VwTableRuntime;
declare const document: SandboxDocument;

(function () {
  const sep = /\.tsv$/i.test(vw.asset) ? '\t' : ',';
  // 支持双引号包裹的字段（字段里可以有分隔符、换行和 "" 转义）
  const rows: string[][] = [];
  let row: string[] = [];
  let cur = '',
    q = false;
  const s = vw.text || '';
  for (let i = 0; i < s.length; i++) {
    const c = s[i];
    if (q) {
      if (c === '"') {
        if (s[i + 1] === '"') {
          cur += '"';
          i++;
        } else q = false;
      } else cur += c;
      continue;
    }
    if (c === '"') q = true;
    else if (c === sep) {
      row.push(cur);
      cur = '';
    } else if (c === '\n' || c === '\r') {
      if (c === '\r' && s[i + 1] === '\n') i++;
      row.push(cur);
      rows.push(row);
      row = [];
      cur = '';
    } else cur += c;
  }
  if (cur || row.length) {
    row.push(cur);
    rows.push(row);
  }
  while (rows.length && rows[rows.length - 1].every((x) => !x.trim())) rows.pop();
  if (!rows.length) {
    document.body.textContent = '（空表）';
    return;
  }

  const max = vw.options?.maxRows || 500;
  const [head, ...body] = rows;
  const num = head.map((_, j) => body.length > 0 && body.every((r) => !r[j] || !isNaN(+r[j])));
  const table = document.createElement('table');
  const tr = (cells: string[], tag: 'th' | 'td') => {
    const r = document.createElement('tr');
    cells.forEach((v, j) => {
      const td = document.createElement(tag);
      td.textContent = v;
      if (num[j]) td.className = 'num';
      r.appendChild(td);
    });
    return r;
  };
  const thead = document.createElement('thead');
  thead.appendChild(tr(head, 'th'));
  table.appendChild(thead);
  const tbody = document.createElement('tbody');
  body.slice(0, max).forEach((r) =>
    tbody.appendChild(
      tr(
        head.map((_, j) => r[j] ?? ''),
        'td',
      ),
    ),
  );
  table.appendChild(tbody);
  document.body.appendChild(table);
  const info = document.createElement('div');
  info.className = 'info';
  info.textContent = `${body.length} 行 × ${head.length} 列${body.length > max ? `（只显示前 ${max} 行）` : ''}`;
  document.body.appendChild(info);
})();
