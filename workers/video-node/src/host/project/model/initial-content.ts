import path from 'node:path';
import { randomUUID } from 'node:crypto';
import { resolveType } from '../../shared/nodetypes.ts';

export function initialFileText(file: string, text: string | undefined, types: unknown) {
  if (text !== undefined) return text;
  const type = resolveType(types, file);
  if (!type.initialDocument) return '';
  const filename = path.basename(file);
  const suffix = type.match.find(
    (pattern) =>
      pattern.startsWith('*.') && filename.toLowerCase().endsWith(pattern.slice(1).toLowerCase()),
  );
  const name = suffix ? filename.slice(0, 1 - suffix.length) : path.parse(filename).name;
  return (
    JSON.stringify(
      type.initialDocument,
      (_key, value) => (value === '{{uuid}}' ? randomUUID() : value === '{{name}}' ? name : value),
      2,
    ) + '\n'
  );
}
