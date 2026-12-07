import fs from 'node:fs';
import path from 'node:path';
import readline from 'node:readline';
import { fileURLToPath } from 'node:url';
import { PathGuardError, resolveSafeWorkspacePath } from './path-guard.ts';
import { runtimeDiagnostics } from './host/export/remotion/runtime.ts';
import {
  RENDER_PROTOCOL_VERSION,
  readRenderOptions,
  type RenderJobRecord,
  type RenderJobSpec,
  type RenderQueueStats,
} from './protocol.ts';
import {
  defaultRemotionExecutor,
  createJobRecord,
  executeRecord,
  resolveEncoding,
  type RenderJobExecutor,
} from './render-queue.ts';

export interface RemotionRunnerRequest extends RenderJobSpec {
  protocol_version: typeof RENDER_PROTOCOL_VERSION;
}

export interface RemotionRunnerResult {
  protocol_version: typeof RENDER_PROTOCOL_VERSION;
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
  if (rec.protocol_version !== RENDER_PROTOCOL_VERSION) {
    throw new RunnerInputError(
      `unsupported protocol_version: expected ${RENDER_PROTOCOL_VERSION}, got ${String(rec.protocol_version)}`,
    );
  }
  const request: RemotionRunnerRequest = {
    protocol_version: RENDER_PROTOCOL_VERSION,
    job_id: optionalNonEmptyString(rec.job_id, 'job_id'),
    workspace_id: requireNonEmptyString(rec.workspace_id, 'workspace_id'),
    root_path: requireNonEmptyString(rec.root_path, 'root_path'),
    output_rel_path: requireNonEmptyString(rec.output_rel_path, 'output_rel_path'),
    composition_id: optionalNonEmptyString(rec.composition_id, 'composition_id'),
    deliverable_id: optionalNonEmptyString(rec.deliverable_id, 'deliverable_id'),
    staging_output_path: optionalNonEmptyString(rec.staging_output_path, 'staging_output_path'),
  };
  try {
    Object.assign(request, readRenderOptions(rec));
    resolveEncoding(request);
  } catch (error) {
    throw new RunnerInputError(error instanceof Error ? error.message : String(error));
  }
  return request;
}

/**
 * Prepares a host-owned staging file outside the workspace. The Rust bridge
 * owns publication to the final output and removes this file on failure.
 */
function prepareStagingOutput(raw: string | undefined): string | undefined {
  if (raw === undefined) return undefined;
  if (!path.isAbsolute(raw)) {
    throw new RunnerInputError('staging_output_path must be an absolute path');
  }
  const abs = path.resolve(raw);
  const parent = path.dirname(abs);
  const parentStat = fs.lstatSync(parent, { throwIfNoEntry: false });
  if (parentStat?.isSymbolicLink()) {
    throw new RunnerInputError(`staging_output_path parent must not be a symlink: ${parent}`);
  }
  if (parentStat && !parentStat.isDirectory()) {
    throw new RunnerInputError(`staging_output_path parent is not a directory: ${parent}`);
  }
  fs.mkdirSync(parent, { recursive: true });
  const leaf = fs.lstatSync(abs, { throwIfNoEntry: false });
  if (leaf?.isSymbolicLink()) {
    throw new RunnerInputError(`staging_output_path must not be a symlink: ${abs}`);
  }
  if (leaf && !leaf.isFile()) {
    throw new RunnerInputError(`staging_output_path is not a regular file: ${abs}`);
  }
  fs.rmSync(abs, { force: true });
  return abs;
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
 * Executes one render. The Rust host owns admission and output reservations.
 * Enforces workspace root containment, symlink checks, and `.meridian`/`.vw` guards.
 */
export async function runOneShotExport(
  rawRequest: unknown,
  options: RunOneShotExportOptions = {},
): Promise<RemotionRunnerResult> {
  const { protocol_version, ...spec } = parseRunnerRequest(rawRequest);
  const stats = { limit: 1, active: 0, queued: 0, completed: 0, failed: 0, peak_active: 0 };
  let stagingOutputPath: string | undefined;

  try {
    const { absPath, relPath } = resolveSafeWorkspacePath(spec.root_path, spec.output_rel_path, {
      allowRoot: false,
      allowSymlinkLeaf: false,
    });
    stagingOutputPath = prepareStagingOutput(spec.staging_output_path);
    const record = createJobRecord({ ...spec, staging_output_path: stagingOutputPath }, relPath);
    const finalJob = await executeRecord(
      record,
      absPath,
      options.executor ?? defaultRemotionExecutor,
    );
    stats.peak_active = 1;

    if (finalJob.status === 'completed') {
      stats.completed = 1;
      return { protocol_version, ok: true, job: finalJob, stats };
    }

    if (stagingOutputPath) {
      fs.rmSync(stagingOutputPath, { force: true });
    }
    stats.failed = 1;
    return {
      protocol_version,
      ok: false,
      job: finalJob,
      stats,
      error: finalJob.error ?? 'render job failed',
    };
  } catch (err) {
    if (stagingOutputPath) {
      fs.rmSync(stagingOutputPath, { force: true });
    }
    if (err instanceof PathGuardError || err instanceof RunnerInputError) {
      return {
        protocol_version,
        ok: false,
        job: null,
        stats,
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
    if (argv.length === 1 && argv[0] === '--preflight') {
      process.stdout.write(`${JSON.stringify(await runtimeDiagnostics())}\n`);
      return 0;
    }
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
      protocol_version: RENDER_PROTOCOL_VERSION,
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
