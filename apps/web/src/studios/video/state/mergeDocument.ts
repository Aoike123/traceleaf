// Arrays are edited as a unit. Overlapping edits require a human decision.
export function mergeDocument<T>(base: T, local: T, disk: T): T {
  const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
  const object = (v: unknown): v is Record<string, unknown> =>
    v !== null && typeof v === 'object' && !Array.isArray(v);
  function merge(old: unknown, left: unknown, right: unknown, path: string): unknown {
    if (same(left, right) || same(old, right)) return left;
    if (same(old, left)) return right;
    if (object(old) && object(left) && object(right)) {
      const entries = [];
      for (const key of new Set([...Object.keys(old), ...Object.keys(left), ...Object.keys(right)])) {
        const value = merge(old[key], left[key], right[key], path + '/' + key);
        if (value !== undefined) entries.push([key, value]);
      }
      return Object.fromEntries(entries);
    }
    throw new Error('Overlapping edits at ' + path);
  }
  return merge(base, local, disk, '') as T;
}
