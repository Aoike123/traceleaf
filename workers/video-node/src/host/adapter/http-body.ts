import { readBodyBytes } from '../../shared/http-body-bytes.ts';
import type { HostHttpRequest } from './types.ts';

export const readRawBody = async (
  req: HostHttpRequest,
  maxBytes = 16 * 1024 * 1024,
): Promise<Buffer> => readBodyBytes(req, maxBytes);

export const readJsonBody = async (req: HostHttpRequest, maxBytes?: number): Promise<unknown> => {
  const raw = (await readRawBody(req, maxBytes)).toString('utf8');
  try {
    return JSON.parse(raw || '{}');
  } catch {
    throw Object.assign(new Error('请求体不是 JSON'), { status: 400 });
  }
};

export const readBody = async (
  req: HostHttpRequest,
  maxBytes?: number,
): Promise<Record<string, unknown>> => {
  const parsed = await readJsonBody(req, maxBytes);
  return parsed && typeof parsed === 'object' && !Array.isArray(parsed)
    ? (parsed as Record<string, unknown>)
    : {};
};
