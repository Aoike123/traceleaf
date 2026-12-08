import type { VideoCanvasDocument } from '../../../contracts/video-studio.ts';

const record = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);
const strings = (row: Record<string, unknown>, fields: string[]) =>
  fields.every(field => typeof row[field] === 'string');
const numbers = (row: Record<string, unknown>, fields: string[]) =>
  fields.every(field => Number.isFinite(row[field]));
const rows = (value: unknown, valid: (row: Record<string, unknown>) => boolean) =>
  Array.isArray(value) && value.every(row => record(row) && valid(row));
const stringList = (v: unknown) => Array.isArray(v) && v.every(item => typeof item === 'string');

export function isCanvasDocument(doc: unknown): doc is VideoCanvasDocument {
  return record(doc) && doc.version === 1 && strings(doc, ['projectId', 'title', 'rootComposition']) &&
    record(doc.viewport) && numbers(doc.viewport, ['x', 'y', 'k']) &&
    rows(doc.nodes, node => strings(node, ['id', 'kind', 'asset', 'label']) && numbers(node, ['x', 'y', 'w', 'h'])) &&
    rows(doc.edges, edge => strings(edge, ['id', 'from', 'to', 'kind'])) &&
    rows(doc.groups, group => strings(group, ['id', 'label']) && stringList(group.members)) &&
    rows(doc.comments, comment => strings(comment, ['id', 'text']) &&
      rows(comment.targets, target => strings(target, ['id'])) &&
      rows(comment.replies, reply => strings(reply, ['id', 'text']))) &&
    rows(doc.references, reference => strings(reference, ['node', 'status', 'category'])) &&
    record(doc.productSources) && rows(Object.values(doc.productSources), source =>
      strings(source, ['productNodeId', 'compositionPath']) && stringList(source.sourceNodeIds));
}
