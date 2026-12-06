import readline from 'node:readline';
import { JSONRPC_VERSION, RPC_ERR_PARSE } from './protocol.ts';
import { createWorkerDispatcher } from './rpc.ts';

function writeResponse(payload: unknown): void {
  process.stdout.write(`${JSON.stringify(payload)}\n`);
}

function main(): void {
  const renderLimitEnv = process.env.MERIDIAN_RENDER_LIMIT
    ? Number(process.env.MERIDIAN_RENDER_LIMIT)
    : undefined;
  const dispatcher = createWorkerDispatcher({
    renderLimit: Number.isFinite(renderLimitEnv) ? renderLimitEnv : 2,
    legacyHome: process.env.MERIDIAN_LEGACY_VW_HOME,
  });

  const rl = readline.createInterface({
    input: process.stdin,
    crlfDelay: Infinity,
  });

  let closed = false;
  let inFlight = 0;

  const maybeExit = () => {
    if (closed && inFlight === 0) {
      process.exitCode = 0;
    }
  };

  rl.on('line', (line) => {
    const trimmed = line.trim();
    if (!trimmed) return;

    let parsed: unknown;
    try {
      parsed = JSON.parse(trimmed);
    } catch {
      inFlight += 1;
      queueMicrotask(() => {
        writeResponse({
          jsonrpc: JSONRPC_VERSION,
          id: null,
          error: { code: RPC_ERR_PARSE, message: 'parse error: invalid JSON' },
        });
        inFlight -= 1;
        maybeExit();
      });
      return;
    }

    inFlight += 1;
    void dispatcher
      .handleRequest(parsed)
      .then((res) => writeResponse(res))
      .catch((err) => {
        process.stderr.write(`[video-node] unhandled dispatch error: ${String(err)}\n`);
      })
      .finally(() => {
        inFlight -= 1;
        maybeExit();
      });
  });

  rl.on('close', () => {
    closed = true;
    maybeExit();
  });
}

main();
