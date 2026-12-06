import crypto from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { assertPathWithinRoot } from './path-guard.ts';

const SKIP_DIRS = new Set(['.git', 'node_modules', '.next', 'dist', 'target']);
const MAX_SCAN_ENTRIES = 2_000;
const MAX_SCAN_DEPTH = 10;

export interface WorkspaceScanSummary {
  root_path: string;
  has_canvas: boolean;
  total_files: number;
  truncated: boolean;
  by_extension: Record<string, number>;
  sample_files: string[];
  state_hash: string;
}

export interface CanvasSnapshotResult {
  exists: boolean;
  path?: string;
  canvas?: unknown;
  error?: string;
}

export interface LegacyHomeScanResult {
  home_dir: string;
  exists: boolean;
  assets_dir_exists: boolean;
  methods_dir_exists: boolean;
  asset_files: string[];
  method_files: string[];
}

/**
 * Pure read-only scanner for a Video Studio workspace directory.
 * Never creates `.meridian/` or `.vw/` metadata inside the user's project directory (Exit Gate #4).
 */
export function scanVideoWorkspace(rootPath: string): WorkspaceScanSummary {
  const realRoot = assertPathWithinRoot(rootPath, '.');
  const byExt: Record<string, number> = {};
  const files: string[] = [];
  let truncated = false;
  let hasCanvas = false;

  const walk = (dir: string, depth: number) => {
    if (depth > MAX_SCAN_DEPTH || truncated) return;
    let entries: fs.Dirent[];
    try {
      entries = fs.readdirSync(dir, { withFileTypes: true });
    } catch {
      return;
    }
    entries.sort((a, b) => a.name.localeCompare(b.name));

    for (const entry of entries) {
      if (files.length >= MAX_SCAN_ENTRIES) {
        truncated = true;
        return;
      }
      if (entry.isSymbolicLink()) continue;
      if (entry.isDirectory()) {
        if (SKIP_DIRS.has(entry.name)) continue;
        walk(path.join(dir, entry.name), depth + 1);
      } else if (entry.isFile()) {
        const abs = path.join(dir, entry.name);
        const rel = path.relative(realRoot, abs).replaceAll('\\', '/');
        if (rel === 'canvas.json') {
          hasCanvas = true;
        }
        files.push(rel);
        const ext = path.extname(entry.name).toLowerCase() || '(no_ext)';
        byExt[ext] = (byExt[ext] ?? 0) + 1;
      }
    }
  };

  walk(realRoot, 0);

  const hash = crypto.createHash('sha256');
  for (const rel of files) {
    hash.update(rel);
    hash.update('\n');
  }

  return {
    root_path: realRoot,
    has_canvas: hasCanvas,
    total_files: files.length,
    truncated,
    by_extension: byExt,
    sample_files: files.slice(0, 40),
    state_hash: hash.digest('hex').slice(0, 16),
  };
}

export function readCanvasSnapshot(rootPath: string): CanvasSnapshotResult {
  const canvasPath = assertPathWithinRoot(rootPath, 'canvas.json');
  if (!fs.existsSync(canvasPath)) {
    return { exists: false };
  }
  try {
    const raw = fs.readFileSync(canvasPath, 'utf8');
    return {
      exists: true,
      path: canvasPath,
      canvas: JSON.parse(raw),
    };
  } catch (err) {
    return {
      exists: true,
      path: canvasPath,
      error: err instanceof Error ? err.message : String(err),
    };
  }
}

function listRelativeFiles(dir: string, limit = 500): string[] {
  if (!fs.existsSync(dir)) return [];
  const results: string[] = [];
  const walk = (cursor: string) => {
    if (results.length >= limit) return;
    let entries: fs.Dirent[];
    try {
      entries = fs.readdirSync(cursor, { withFileTypes: true });
    } catch {
      return;
    }
    entries.sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      if (results.length >= limit) return;
      if (entry.isSymbolicLink()) continue;
      const full = path.join(cursor, entry.name);
      if (entry.isDirectory()) {
        walk(full);
      } else if (entry.isFile()) {
        results.push(path.relative(dir, full).replaceAll('\\', '/'));
      }
    }
  };
  walk(dir);
  return results;
}

export function scanLegacyVideoWorkbenchHome(homeOverride?: string): LegacyHomeScanResult {
  const homeDir = homeOverride?.trim()
    ? path.resolve(homeOverride)
    : path.join(os.homedir(), '.video-workbench');

  if (!fs.existsSync(homeDir)) {
    return {
      home_dir: homeDir,
      exists: false,
      assets_dir_exists: false,
      methods_dir_exists: false,
      asset_files: [],
      method_files: [],
    };
  }

  const assetsDir = path.join(homeDir, 'assets');
  const methodsDir = path.join(homeDir, 'methods');
  return {
    home_dir: homeDir,
    exists: true,
    assets_dir_exists: fs.existsSync(assetsDir),
    methods_dir_exists: fs.existsSync(methodsDir),
    asset_files: listRelativeFiles(assetsDir),
    method_files: listRelativeFiles(methodsDir),
  };
}
