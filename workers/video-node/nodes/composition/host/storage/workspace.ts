import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

export interface VoiceRevisionFile {
  path: string;
  text: string;
  expected: string;
}

export const voiceEpochFile = 'voice-revision.epoch';

export function voiceHash(text: string): string {
  return createHash('sha1').update(text).digest('hex');
}

function defaultStateDirFor(project: string): string {
  const base =
    process.env.MERIDIAN_STATE_DIR?.trim() ||
    path.join(os.tmpdir(), 'meridian-video-node-state');
  const resolved = path.resolve(project);
  const norm = process.platform === 'win32' ? resolved.toLowerCase() : resolved;
  const key = createHash('sha256').update(norm).digest('hex').slice(0, 16);
  return path.join(base, key);
}

/** Pure-Node fallback state dir lookup (never writes `.meridian/` or `.vw/` inside user projects). */
export function defaultLookupStateDir(project: string): string | null {
  const target = defaultStateDirFor(project);
  return fs.existsSync(target) ? target : null;
}

/** Pure-Node fallback state dir resolver (never writes `.meridian/` or `.vw/` inside user projects). */
export function defaultResolveStateDir(project: string): string {
  const target = defaultStateDirFor(project);
  fs.mkdirSync(target, { recursive: true });
  return target;
}

export function defaultRefreshWorkspaceAnchors(_project: string): void {}

export function defaultHasPendingVoiceRevision(state: string): boolean {
  return fs.existsSync(path.join(state, 'voice-revision.pending.json'));
}

export function defaultRecoverVoiceRevision(_project: string, _state: string | null): void {}

export function defaultWithVoicePublication<T>(_project: string, _state: string, fn: () => T): T {
  return fn();
}

/** The host binds these operations to its machine root. Standalone callers use the shared root. */
export interface WorkspaceStoragePort {
  lookupStateDir?(project: string): string | null;
  resolveStateDir?(project: string): string;
  refreshWorkspaceAnchors?(project: string): void;
  hasPendingVoiceRevision?(state: string): boolean;
  recoverVoiceRevision?(project: string, state: string | null): void;
  withVoicePublication?<T>(project: string, state: string, fn: () => T): T;
}

export function workspaceStorage(port?: WorkspaceStoragePort) {
  return {
    lookupStateDir: port?.lookupStateDir ?? defaultLookupStateDir,
    resolveStateDir: port?.resolveStateDir ?? defaultResolveStateDir,
    refreshWorkspaceAnchors: port?.refreshWorkspaceAnchors ?? defaultRefreshWorkspaceAnchors,
    hasPendingVoiceRevision: port?.hasPendingVoiceRevision ?? defaultHasPendingVoiceRevision,
    recoverVoiceRevision: port?.recoverVoiceRevision ?? defaultRecoverVoiceRevision,
    withVoicePublication: port?.withVoicePublication ?? defaultWithVoicePublication,
    voiceEpochFile,
  };
}

const probeCache = new Map<string, { dur: number | null; expiresAt?: number }>();

/** Pure-Node ffprobe duration probe (returns seconds or null on failure). */
export function probeDuration(abs: string): number | null {
  let st: fs.Stats;
  try {
    st = fs.statSync(abs);
  } catch {
    return null;
  }
  if (!st.isFile()) return null;
  const key = `${abs}|${st.size}|${Math.round(st.mtimeMs)}`;
  const hit = probeCache.get(key);
  if (hit && (hit.expiresAt === undefined || Date.now() < hit.expiresAt)) return hit.dur;
  let dur: number | null = null;
  try {
    const raw = execFileSync(
      'ffprobe',
      ['-v', 'error', '-show_entries', 'format=duration', '-of', 'json', abs],
      { timeout: 15000, encoding: 'utf8', maxBuffer: 1 << 20, windowsHide: true },
    );
    const j = JSON.parse(raw) as { format?: { duration?: unknown } };
    const v = Number(j?.format?.duration);
    dur = Number.isFinite(v) && v > 0 ? Math.round(v * 1000) / 1000 : null;
  } catch {
    dur = null;
  }
  probeCache.set(key, dur !== null ? { dur } : { dur, expiresAt: Date.now() + 10_000 });
  while (probeCache.size > 500) {
    const first = probeCache.keys().next().value;
    if (first === undefined) break;
    probeCache.delete(first);
  }
  return dur;
}
