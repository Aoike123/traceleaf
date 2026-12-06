/** Read Node HTTP bodies across native byte streams and host adapters that yield strings. */
export async function readBodyBytes(req: unknown, maxBytes: number): Promise<Buffer> {
  type Chunk = Buffer | Uint8Array | string;
  const stream = req as Partial<AsyncIterable<Chunk>> & {
    headers?: Record<string, string | string[] | undefined>;
    iterator?(options: { destroyOnReturn: boolean }): AsyncIterable<Chunk>;
    resume?(): void;
  };
  const tooLarge = () => Object.assign(new Error('请求过大'), { status: 413 });
  if (Number(stream?.headers?.['content-length']) > maxBytes) {
    stream.resume?.();
    throw tooLarge();
  }
  const chunks: Buffer[] = [];
  let total = 0;
  let highSurrogate = '';
  const append = (chunk: Chunk) => {
    const length = typeof chunk === 'string' ? Buffer.byteLength(chunk) : chunk.byteLength;
    total += length;
    if (total > maxBytes) throw tooLarge();
    if (length) chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
  };
  try {
    const iter = stream?.[Symbol.asyncIterator];
    if (typeof iter === 'function') {
      const source =
        !Object.hasOwn(stream, Symbol.asyncIterator) && typeof stream.iterator === 'function'
          ? stream.iterator({ destroyOnReturn: false })
          : (req as AsyncIterable<Chunk>);
      for await (const chunk of source) {
        if (typeof chunk === 'string') {
          const text = highSurrogate + chunk;
          const last = text.charCodeAt(text.length - 1);
          highSurrogate = last >= 0xd800 && last <= 0xdbff ? text.slice(-1) : '';
          append(highSurrogate ? text.slice(0, -1) : text);
        } else if (chunk.length) {
          if (highSurrogate) append(highSurrogate);
          highSurrogate = '';
          append(chunk);
        }
      }
    }
    if (highSurrogate) append(highSurrogate);
  } catch (error) {
    // Resume after the non-destructive iterator has removed its listeners.
    if ((error as { status?: number })?.status === 413) stream.resume?.();
    throw error;
  }
  return Buffer.concat(chunks, total);
}
