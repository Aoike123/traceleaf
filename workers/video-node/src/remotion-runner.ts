import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';
import { PathGuardError, resolveSafeWorkspacePath } from './path-guard.ts';
import type { RenderJobRecord, RenderJobSpec, RenderQueueStats } from './protocol.ts';
import {
  defaultRemotionExecutor,
  RenderOutputConflictError,
  RenderQueue,
  type RenderJobExecutor,
} from './render-queue.ts';

export interface RemotionRunnerRequest {
  job_id?: string;
  workspace_id: string;
  root_path: string;
  output_rel_path: string;
  composition_id?: string;
  deliverable_id?: string;
}

export interface RemotionRunnerResult {
  ok: boolean;
  job: RenderJobRecord | null;
  stats?: RenderQueueStats;
  error?: string;
}

export interface RunOneShotExportOptions {
  executor?: RenderJobExecutor;
}

export class RunnerInputError extends Error {
  readonly code = 'RUNNER_INPUT_ERROR';

  constructor(message: string) {
    super(message);
    this.name = 'RunnerInputError';
  }
}

function requireNonEmptyString(value: unknown, field: string): string {
  if (typeof value !== 'string' || value.trim().length === 0) {
    throw new RunnerInputError(`expected non-empty string for \`${field}\``);
  }
  return value;
}

function optionalNonEmptyString(value: unknown, field: string): string | undefined {
  if (value === undefined) return undefined;
  if (typeof value !== 'string' || value.trim().length === 0) {
    throw new RunnerInputError(`expected non-empty string for optional \`${field}\``);
  }
  return value;
}

export function parseRunnerRequest(raw: unknown): RemotionRunnerRequest {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) {
    throw new RunnerInputError('request payload must be a JSON object');
  }
  const rec = raw as Record<string, unknown>;
  return {
    job_id: optionalNonEmptyString(rec.job_id, 'job_id'),
    workspace_id: requireNonEmptyString(rec.workspace_id, 'workspace_id'),
    root_path: requireNonEmptyString(rec.root_path, 'root_path'),
    output_rel_path: requireNonEmptyString(rec.output_rel_path, 'output_rel_path'),
    composition_id: optionalNonEmptyString(rec.composition_id, 'composition_id'),
    deliverable_id: optionalNonEmptyString(rec.deliverable_id, 'deliverable_id'),
  };
}

export function parseRunnerCliArgs(
  argv: string[],
): { mode: 'arg'; rawJson: string } | { mode: 'stdin' } {
  if (argv.length === 0) {
    return { mode: 'stdin' };
  }
  if (argv.length === 1 && argv[0].startsWith('--request=')) {
    const rawJson = argv[0].slice('--request='.length);
    if (!rawJson.trim()) {
      throw new RunnerInputError('--request requires a non-empty JSON argument');
    }
    return { mode: 'arg', rawJson };
  }
  if (argv.length === 2 && argv[0] === '--request') {
    const rawJson = argv[1];
    if (!rawJson || !rawJson.trim()) {
      throw new RunnerInputError('--request requires a non-empty JSON argument');
    }
    return { mode: 'arg', rawJson };
  }
  throw new RunnerInputError(
    'invalid arguments: expected `--request <json>` or no arguments with one NDJSON line on stdin',
  );
}

async function readSingleStdinLine(): Promise<string> {
  return new Promise<string>((resolve, reject) => {
    const rl = readline.createInterface({
      input: process.stdin,
      crlfDelay: Infinity,
    });
    let settled = false;

    const cleanup = () => {
      rl.close();
      if (typeof process.stdin.pause === 'function') {
        process.stdin.pause();
      }
      if (typeof process.stdin.unref === 'function') {
        process.stdin.unref();
      }
    };

    rl.on('line', (line) => {
      if (settled) return;
      const trimmed = line.trim();
      if (!trimmed) return;
      settled = true;
      cleanup();
      resolve(trimmed);
    });

    rl.on('close', () => {
      if (settled) return;
      settled = true;
      cleanup();
      reject(new RunnerInputError('empty stdin: expected one NDJSON request line'));
    });

    rl.on('error', (err) => {
      if (settled) return;
      settled = true;
      cleanup();
      reject(err);
    });
  });
}

/**
 * Executes a single on-demand Remotion render job on an isolated RenderQueue(limit = 1).
 * Enforces workspace root containment, symlink checks, and `.meridian`/`.vw` guards.
 */
export async function runOneShotExport(
  rawRequest: unknown,
  options: RunOneShotExportOptions = {},
): Promise<RemotionRunnerResult> {
  const req = parseRunnerRequest(rawRequest);
  const queue = new RenderQueue(1, options.executor ?? defaultRemotionExecutor);

  try {
    const { relPath } = resolveSafeWorkspacePath(req.root_path, req.output_rel_path, {
      allowRoot: false,
      allowSymlinkLeaf: false,
    });

    const spec: RenderJobSpec = {
      job_id: req.job_id,
      workspace_id: req.workspace_id,
      root_path: req.root_path,
      composition_id: req.composition_id,
      output_rel_path: relPath,
      deliverable_id: req.deliverable_id,
    };

    const { completion } = queue.enqueue(spec);
    const finalJob = await completion;

    if (finalJob.status === 'completed') {
      return {
        ok: true,
        job: finalJob,
        stats: queue.stats(),
      };
    }

    return {
      ok: false,
      job: finalJob,
      stats: queue.stats(),
      error: finalJob.error ?? 'render job failed',
    };
  } catch (err) {
    if (err instanceof PathGuardError || err instanceof RenderOutputConflictError) {
      return {
        ok: false,
        job: null,
        stats: queue.stats(),
        error: err.message,
      };
    }
    throw err;
  }
}

export async function runCli(argv: string[] = process.argv.slice(2)): Promise<number> {
  const writeLine = (payload: RemotionRunnerResult) => {
    process.stdout.write(`${JSON.stringify(payload)}\n`);
  };

  try {
    const source = parseRunnerCliArgs(argv);
    const rawText = source.mode === 'arg' ? source.rawJson : await readSingleStdinLine();
    let parsed: unknown;
    try {
      parsed = JSON.parse(rawText);
    } catch (err) {
      throw new RunnerInputError(
        `invalid JSON request: ${err instanceof Error ? err.message : String(err)}`,
      );
    }

    const result = await runOneShotExport(parsed);
    writeLine(result);
    return 0;
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    writeLine({
      ok: false,
      job: null,
      error: message,
    });
    return 1;
  }
}

function isMainModule(): boolean {
  const entry = process.argv[1];
  if (!entry) return false;
  try {
    return (
      fs.realpathSync.native(path.resolve(entry)) ===
      fs.realpathSync.native(fileURLToPath(import.meta.url))
    );
  } catch {
    return path.resolve(entry) === path.resolve(fileURLToPath(import.meta.url));
  }
}

if (isMainModule()) {
  void runCli().then((code) => {
    process.exitCode = code;
  });
}
