import { randomBytes } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { resolveDataDir } from './data-dir.ts';
import { acquireFileLock, atomicWrite } from './store.ts';
import { voiceIntentRebindPin } from './voice-revision.ts';

export interface WorkspaceAnchorFingerprint {
  compositionIds: string[];
  voiceTitles: string[];
  rootFiles: string[];
}

export interface WorkspaceIndexEntry {
  workspaceId: string;
  dir: string;
  normalizedDir: string;
  previousDir?: string;
  /** Invariant payload digest across both representations during a voice handoff. */
  rebindingVoiceHash?: string;
  /** Pin the original bytes and inode until its binding header is replaced. */
  rebindingVoiceSourceHash?: string;
  createdAt: number;
  updatedAt: number;
  /** Absent in version-1 entries created before generation tracking. */
  generation?: number;
  anchors: WorkspaceAnchorFingerprint;
}

export interface WorkspaceIndexFile {
  version: 1;
  workspaces: WorkspaceIndexEntry[];
  /** Present between publishing a new path and finishing host cache/session handoff. */
  pendingRebinds?: PendingRebind[];
}

interface PendingRebind {
  workspaceId: string;
  oldDir: string;
  oldNormalizedDir: string;
  newNormalizedDir: string;
  token: string;
}

interface AnchorMatch {
  workspaceId: string;
  dir: string;
  score: number;
  sourceStillExists: boolean;
}

export interface RebindCandidate extends AnchorMatch {
  conflict?: 'source_still_exists' | 'multiple_candidates';
  candidates: AnchorMatch[];
}

const idPattern = /^ws_[0-9a-f]{12}$/;
const scanLimit = 200;
const rootFilesLimit = 64;
const ignored = new Set(['node_modules', 'dist']);
const missing = (error: unknown) => (error as NodeJS.ErrnoException).code === 'ENOENT';
const foldCase = (dir: string) => (process.platform === 'win32' ? dir.toLowerCase() : dir);

export function normalizeWorkspaceDir(dir: string): string {
  try {
    return foldCase(fs.realpathSync.native(dir));
  } catch (error) {
    if (!missing(error)) throw error;
    return foldCase(path.resolve(dir));
  }
}

// Also resolve the existing ancestors of a yet-to-be-created machine root.
function physicalPath(dir: string): string {
  if (fs.lstatSync(dir, { throwIfNoEntry: false })) return fs.realpathSync.native(dir);
  const parent = path.dirname(dir);
  return parent === dir ? dir : path.join(physicalPath(parent), path.basename(dir));
}

function contains(parent: string, child: string): boolean {
  const rel = path.relative(parent, child);
  return rel !== '..' && !rel.startsWith('..' + path.sep) && !path.isAbsolute(rel);
}

function overlaps(a: string, b: string): boolean {
  return contains(a, b) || contains(b, a);
}

function storagePaths(projectDir: string, dataDir?: string) {
  const dir = path.resolve(projectDir);
  const machine = resolveDataDir(dataDir);
  if (overlaps(dir, machine) || overlaps(physicalPath(dir), physicalPath(machine))) {
    throw Object.assign(
      new Error(`Workspace and machine data directories overlap: ${dir}, ${machine}`),
      {
        code: 'workspace_root_overlap',
        status: 400,
      },
    );
  }
  const root = path.join(machine, 'workspaces');
  const stat = fs.lstatSync(root, { throwIfNoEntry: false });
  if (stat && !stat.isDirectory()) throw new Error('Unsafe workspace index directory: ' + root);
  return {
    dir,
    normalizedDir: normalizeWorkspaceDir(dir),
    root,
    file: path.join(root, 'index.json'),
  };
}
export function assertWorkspaceLocation(dir: string, dataDir?: string): void {
  storagePaths(dir, dataDir);
}

type StoragePaths = ReturnType<typeof storagePaths>;

function validStrings(value: unknown, limit: number): value is string[] {
  return (
    Array.isArray(value) &&
    value.length <= limit &&
    value.every(
      (item, i) => typeof item === 'string' && item.length > 0 && (i === 0 || value[i - 1] < item),
    )
  );
}

function validEntry(entry: WorkspaceIndexEntry): boolean {
  return (
    entry &&
    typeof entry.workspaceId === 'string' &&
    idPattern.test(entry.workspaceId) &&
    [entry.dir, entry.normalizedDir].every(
      (dir) =>
        typeof dir === 'string' &&
        path.isAbsolute(dir) &&
        path.resolve(dir) === dir &&
        !dir.includes('\0'),
    ) &&
    entry.normalizedDir === foldCase(entry.normalizedDir) &&
    (entry.previousDir === undefined ||
      (typeof entry.previousDir === 'string' &&
        path.isAbsolute(entry.previousDir) &&
        path.resolve(entry.previousDir) === entry.previousDir &&
        !entry.previousDir.includes('\0'))) &&
    Number.isFinite(entry.createdAt) &&
    (entry.rebindingVoiceSourceHash === undefined ||
      (entry.rebindingVoiceHash !== undefined &&
        typeof entry.rebindingVoiceSourceHash === 'string' &&
        /^[0-9a-f]{64}$/.test(entry.rebindingVoiceSourceHash))) &&
    (entry.rebindingVoiceHash === undefined ||
      (typeof entry.rebindingVoiceHash === 'string' &&
        /^[0-9a-f]{64}$/.test(entry.rebindingVoiceHash) &&
        entry.previousDir !== undefined &&
        (entry.generation ?? 0) > 0)) &&
    Number.isFinite(entry.updatedAt) &&
    (entry.generation === undefined ||
      (Number.isSafeInteger(entry.generation) && entry.generation >= 0)) &&
    validStrings(entry.anchors?.compositionIds, scanLimit) &&
    validStrings(entry.anchors?.voiceTitles, scanLimit) &&
    validStrings(entry.anchors?.rootFiles, rootFilesLimit)
  );
}

function validPendingMoves(index: WorkspaceIndexFile): boolean {
  const moves = index.pendingRebinds;
  if (moves === undefined) return true;
  return (
    Array.isArray(moves) &&
    moves.every(
      (move) =>
        move &&
        /^[0-9a-f]{32}$/.test(move.token) &&
        [move.oldDir, move.oldNormalizedDir].every(
          (dir) =>
            typeof dir === 'string' &&
            !dir.includes('\0') &&
            path.isAbsolute(dir) &&
            path.resolve(dir) === dir,
        ) &&
        move.oldNormalizedDir === foldCase(move.oldNormalizedDir) &&
        index.workspaces.some(
          (entry) =>
            entry.workspaceId === move.workspaceId && entry.normalizedDir === move.newNormalizedDir,
        ),
    ) &&
    new Set(moves.map((move) => move.workspaceId)).size === moves.length
  );
}

function readIndex(file: string): WorkspaceIndexFile {
  const stat = fs.lstatSync(file, { throwIfNoEntry: false });
  if (!stat) return { version: 1, workspaces: [] };
  if (!stat.isFile()) throw new Error('Invalid workspace index file: ' + file);
  const raw = fs.readFileSync(file, 'utf8');
  try {
    const index = JSON.parse(raw) as WorkspaceIndexFile;
    const entries = index?.workspaces;
    if (
      index?.version !== 1 ||
      !Array.isArray(entries) ||
      !entries.every(validEntry) ||
      !validPendingMoves(index) ||
      new Set(entries.map((e) => e.workspaceId)).size !== entries.length ||
      new Set(entries.map((e) => e.normalizedDir)).size !== entries.length
    ) {
      throw new Error('invalid schema or duplicate workspace');
    }
    return index;
  } catch (cause) {
    throw new Error(`Invalid workspace index at ${file}: ${cause}`, { cause });
  }
}

function locked<T>(
  paths: StoragePaths,
  update: (index: WorkspaceIndexFile, publish: () => void) => T,
): T {
  fs.mkdirSync(paths.root, { recursive: true });
  const release = acquireFileLock(
    path.join(paths.root, '.index.json.lock'),
    () => new Error('Workspace index is busy: ' + paths.file),
  );
  try {
    const index = readIndex(paths.file);
    return update(index, () => {
      atomicWrite(paths.file, JSON.stringify(index), release.assertOwned);
    });
  } finally {
    release();
  }
}

/** The caller holds the workspace publication lock throughout voice migration/recovery. */
export function updateVoiceRebindPin(
  state: string,
  binding: WorkspaceIndexEntry,
  pin?: { hash: string; source: string },
) {
  const paths = storagePaths(binding.dir, path.dirname(path.dirname(state)));
  locked(paths, (index, publish) => {
    const current = index.workspaces.find((e) => e.workspaceId === binding.workspaceId);
    if (
      !current ||
      !sameWorkspaceBinding(binding, current) ||
      current.rebindingVoiceHash !== binding.rebindingVoiceHash ||
      current.rebindingVoiceSourceHash !== binding.rebindingVoiceSourceHash
    )
      throw staleBinding();
    const apply = (entry: WorkspaceIndexEntry) => {
      if (pin) {
        entry.rebindingVoiceHash = pin.hash;
        entry.rebindingVoiceSourceHash = pin.source;
      } else {
        delete entry.rebindingVoiceHash;
        delete entry.rebindingVoiceSourceHash;
      }
    };
    apply(current);
    publish();
    apply(binding);
  });
}

function statePath(root: string, entry: WorkspaceIndexEntry): string {
  const dir = path.join(root, entry.workspaceId);
  const stat = fs.lstatSync(dir, { throwIfNoEntry: false });
  if (stat && !stat.isDirectory()) throw new Error('Unsafe workspace state directory: ' + dir);
  return dir;
}

function requireDirectory(dir: string) {
  if (!fs.statSync(dir, { throwIfNoEntry: false })?.isDirectory()) {
    throw new Error('Workspace directory does not exist or is not a directory: ' + dir);
  }
}

function readAnchor(file: string, key: 'id' | 'title', limit: number): string | undefined {
  let fd: number | undefined;
  try {
    fd = fs.openSync(
      file,
      fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0) | (fs.constants.O_NONBLOCK ?? 0),
    );
    const stat = fs.fstatSync(fd);
    if (!stat.isFile() || stat.size > limit) return;
    // A file can grow during probing. Read at most its observed size.
    const buffer = Buffer.alloc(stat.size);
    let offset = 0;
    while (offset < buffer.length) {
      const count = fs.readSync(fd, buffer, offset, buffer.length - offset, null);
      if (!count) return;
      offset += count;
    }
    if (fs.fstatSync(fd).size !== stat.size) return;
    const value = JSON.parse(buffer.toString('utf8'))?.[key];
    if (typeof value === 'string' && value.trim()) return value;
  } catch (error) {
    // Partial JSON and files disappearing while a project is being edited are not anchors.
    if (
      !(error instanceof SyntaxError) &&
      !missing(error) &&
      (error as NodeJS.ErrnoException).code !== 'ELOOP'
    )
      throw error;
  } finally {
    if (fd !== undefined) fs.closeSync(fd);
  }
}

export function scanWorkspaceAnchors(dir: string): WorkspaceAnchorFingerprint {
  const compositionIds = new Set<string>();
  const voiceTitles = new Set<string>();
  const rootFiles: string[] = [];
  const directories = [dir];
  let remaining = scanLimit;
  for (const folder of directories) {
    if (!remaining) break;
    if (folder !== dir && !fs.lstatSync(folder, { throwIfNoEntry: false })?.isDirectory()) continue;
    const stream = fs.opendirSync(folder);
    try {
      while (remaining > 0) {
        const entry = stream.readSync();
        if (!entry) break;
        remaining--;
        const name = entry.name;
        if (name.startsWith('.') || ignored.has(name) || entry.isSymbolicLink()) continue;
        const file = path.join(folder, name);
        if (folder === dir && entry.isDirectory()) directories.push(file);
        if (!entry.isFile()) continue;
        if (folder === dir) rootFiles.push(name);
        if (name.endsWith('.composition.json')) {
          const id = readAnchor(file, 'id', 2 * 1024 * 1024);
          if (id) compositionIds.add(id);
        } else if (name.endsWith('.voice.json')) {
          const title = readAnchor(file, 'title', 1024 * 1024);
          if (title) voiceTitles.add(title);
        }
      }
    } finally {
      stream.closeSync();
    }
  }
  return {
    compositionIds: [...compositionIds].sort(),
    voiceTitles: [...voiceTitles].sort(),
    rootFiles: rootFiles.sort().slice(0, rootFilesLimit),
  };
}

export function lookupWorkspaceStateDir(dir: string, dataDir?: string): string | null {
  const paths = storagePaths(dir, dataDir);
  const entry = readIndex(paths.file).workspaces.find(
    (e) => e.normalizedDir === paths.normalizedDir,
  );
  return entry ? statePath(paths.root, entry) : null;
}

export function readWorkspaceIndex(dataDir?: string): WorkspaceIndexFile {
  const root = path.join(resolveDataDir(dataDir), 'workspaces');
  const stat = fs.lstatSync(root, { throwIfNoEntry: false });
  if (stat && !stat.isDirectory()) throw new Error('Unsafe workspace index directory: ' + root);
  return readIndex(path.join(root, 'index.json'));
}

export function lookupWorkspaceEntry(
  dir: string,
  dataDir?: string,
): WorkspaceIndexEntry | undefined {
  const paths = storagePaths(dir, dataDir);
  const entry = readIndex(paths.file).workspaces.find(
    (e) => e.normalizedDir === paths.normalizedDir,
  );
  if (entry) statePath(paths.root, entry);
  return entry;
}

export function sameWorkspaceBinding(a: WorkspaceIndexEntry, b?: WorkspaceIndexEntry): boolean {
  return (
    a.workspaceId === b?.workspaceId &&
    a.normalizedDir === b.normalizedDir &&
    (a.generation ?? 0) === (b.generation ?? 0)
  );
}

// Host discovery can see the machine's own isolated task directories as agent cwd.
function lookupProject(dir: string, dataDir?: string): string | null {
  if (!dir) return null;
  try {
    return lookupWorkspaceStateDir(dir, dataDir);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'workspace_root_overlap') return null;
    throw error;
  }
}

export function hasWorkspaceCanvas(dir: string, dataDir?: string): boolean {
  const state = lookupProject(dir, dataDir);
  return (
    !!state && !!fs.lstatSync(path.join(state, 'canvas.json'), { throwIfNoEntry: false })?.isFile()
  );
}

export function hasWorkspace(dir: string, dataDir?: string): boolean {
  return lookupProject(dir, dataDir) !== null;
}

export interface WorkbenchContextMatch {
  workspaceId: string;
  root: string;
  stateDir: string;
  rebinding: boolean;
}

/**
 * Read-only detection of a containing workbench for `dir`, including descendant
 * subdirectories and active `pendingRebinds` transitions in `workspaces/index.json`.
 */
export function resolveWorkbenchContext(
  dir: string,
  dataDir?: string,
): WorkbenchContextMatch | null {
  if (!dir) return null;
  let paths: StoragePaths;
  try {
    paths = storagePaths(dir, dataDir);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === 'workspace_root_overlap') return null;
    throw error;
  }
  const index = readIndex(paths.file);
  const target = paths.normalizedDir;
  let best: (WorkbenchContextMatch & { depth: number }) | undefined;
  const consider = (baseNorm: string, candidate: WorkbenchContextMatch) => {
    if (!contains(baseNorm, target)) return;
    if (!best || baseNorm.length > best.depth) {
      best = { ...candidate, depth: baseNorm.length };
    }
  };
  for (const entry of index.workspaces) {
    consider(entry.normalizedDir, {
      workspaceId: entry.workspaceId,
      root: entry.dir,
      stateDir: statePath(paths.root, entry),
      rebinding: false,
    });
  }
  for (const move of index.pendingRebinds ?? []) {
    const stateDir = path.join(paths.root, move.workspaceId);
    const stat = fs.lstatSync(stateDir, { throwIfNoEntry: false });
    if (stat && !stat.isDirectory())
      throw new Error('Unsafe workspace state directory: ' + stateDir);
    consider(move.oldNormalizedDir, {
      workspaceId: move.workspaceId,
      root: move.oldDir,
      stateDir,
      rebinding: true,
    });
    consider(move.newNormalizedDir, {
      workspaceId: move.workspaceId,
      root: index.workspaces.find((e) => e.workspaceId === move.workspaceId)?.dir ?? move.oldDir,
      stateDir,
      rebinding: true,
    });
  }
  if (!best) return null;
  return {
    workspaceId: best.workspaceId,
    root: best.root,
    stateDir: best.stateDir,
    rebinding: best.rebinding,
  };
}

function staleBinding() {
  return Object.assign(new Error('Workspace binding changed'), {
    status: 409,
    code: 'WORKSPACE_BINDING_STALE',
  });
}

export function resolveWorkspaceEntry(
  dir: string,
  dataDir?: string,
  preferredId?: string,
): WorkspaceIndexEntry {
  if (preferredId !== undefined && !idPattern.test(preferredId))
    throw new Error('Invalid preferred workspace ID');
  const initial = storagePaths(dir, dataDir);
  requireDirectory(initial.dir);
  fs.mkdirSync(initial.root, { recursive: true });
  for (;;) {
    const observed = readIndex(initial.file).workspaces.find(
      (e) => e.normalizedDir === initial.normalizedDir,
    );
    const workspaceId =
      observed?.workspaceId ?? preferredId ?? 'ws_' + randomBytes(6).toString('hex');
    const registered = withWorkspacePublication(dataDir, workspaceId, (assertOwned) => {
      const anchors = observed?.anchors ?? scanWorkspaceAnchors(initial.dir);
      return locked(initial, (index, publish) => {
        const paths = storagePaths(initial.dir, dataDir);
        requireDirectory(paths.dir);
        const existing = index.workspaces.find((e) => e.normalizedDir === paths.normalizedDir);
        if (observed && !sameWorkspaceBinding(observed, existing)) throw staleBinding();
        if (existing) {
          if (existing.workspaceId !== workspaceId) return;
          fs.mkdirSync(statePath(paths.root, existing), { recursive: true });
          return existing;
        }
        const state = path.join(paths.root, workspaceId);
        if (
          index.workspaces.some((e) => e.workspaceId === workspaceId) ||
          fs.lstatSync(state, { throwIfNoEntry: false })
        )
          return;
        const now = Date.now();
        const entry = {
          workspaceId,
          dir: paths.dir,
          normalizedDir: paths.normalizedDir,
          anchors,
          createdAt: now,
          updatedAt: now,
          generation: 0,
        };
        index.workspaces.push(entry);
        fs.mkdirSync(state);
        try {
          assertOwned();
          publish();
        } catch (error) {
          fs.rmdirSync(state);
          throw error;
        }
        return entry;
      });
    });
    if (registered) return registered;
    preferredId = undefined;
  }
}

export function resolveWorkspaceStateDir(
  dir: string,
  dataDir?: string,
  preferredId?: string,
): string {
  const entry = resolveWorkspaceEntry(dir, dataDir, preferredId);
  return path.join(resolveDataDir(dataDir), 'workspaces', entry.workspaceId);
}

export const workspaceStateDir = resolveWorkspaceStateDir;

function scoreMatch(a: WorkspaceAnchorFingerprint, b: WorkspaceAnchorFingerprint): number {
  const overlap = (left: string[], right: string[]) =>
    left.filter((item) => right.includes(item)).length;
  const files = overlap(a.rootFiles, b.rootFiles);
  const ratio = files / Math.max(a.rootFiles.length, b.rootFiles.length, 1);
  const score =
    100 * overlap(a.compositionIds, b.compositionIds) +
    40 * overlap(a.voiceTitles, b.voiceTitles) +
    (files >= 2 && ratio >= 0.5 ? 10 * files : 0);
  const onlyFiles = !(
    a.compositionIds.length ||
    b.compositionIds.length ||
    a.voiceTitles.length ||
    b.voiceTitles.length
  );
  return score >= 40 || (onlyFiles && files >= 3 && ratio >= 0.7) ? score : 0;
}

function findCandidate(
  index: WorkspaceIndexFile,
  anchors: WorkspaceAnchorFingerprint,
  dataDir?: string,
): RebindCandidate | null {
  const candidates: AnchorMatch[] = [];
  for (const entry of index.workspaces) {
    const score = scoreMatch(entry.anchors, anchors);
    if (!score) continue;
    let sourceStillExists = false;
    if (fs.statSync(entry.dir, { throwIfNoEntry: false })?.isDirectory()) {
      storagePaths(entry.dir, dataDir);
      const source = scanWorkspaceAnchors(entry.dir);
      sourceStillExists = entry.anchors.compositionIds.some((id) =>
        source.compositionIds.includes(id),
      );
    }
    candidates.push({ workspaceId: entry.workspaceId, dir: entry.dir, score, sourceStillExists });
  }
  candidates.sort((a, b) => b.score - a.score || a.workspaceId.localeCompare(b.workspaceId));
  const [best, second] = candidates;
  if (!best) return null;
  const result: RebindCandidate = { ...best, candidates };
  if (second && best.score - second.score <= 20) result.conflict = 'multiple_candidates';
  else if (best.sourceStillExists) result.conflict = 'source_still_exists';
  return result;
}

export function resolveWorkspaceCandidate(dir: string, dataDir?: string): RebindCandidate | null {
  const paths = storagePaths(dir, dataDir);
  const index = readIndex(paths.file);
  if (
    !index.workspaces.length ||
    index.workspaces.some((e) => e.normalizedDir === paths.normalizedDir) ||
    !fs.statSync(paths.dir, { throwIfNoEntry: false })?.isDirectory()
  )
    return null;
  return findCandidate(index, scanWorkspaceAnchors(paths.dir), dataDir);
}

// Nested synchronous calls share the same lease. Never retain it across an await.
const publications = new Map<string, ReturnType<typeof acquireFileLock>>();

function publicationPath(dataDir: string | undefined, workspaceId: string) {
  if (!idPattern.test(workspaceId)) throw new Error('Invalid workspace ID');
  const root = path.join(resolveDataDir(dataDir), 'workspaces');
  return path.join(normalizeWorkspaceDir(root), '.' + workspaceId + '.publication.lock');
}

export function withWorkspacePublication<T>(
  dataDir: string | undefined,
  workspaceId: string,
  work: (assertOwned: () => void) => T,
): T {
  const file = publicationPath(dataDir, workspaceId);
  const active = publications.get(file);
  if (active) {
    active.assertOwned();
    return work(active.assertOwned);
  }
  const release = acquireFileLock(file, () =>
    Object.assign(new Error('Workspace publication is busy'), { status: 409 }),
  );
  publications.set(file, release);
  try {
    return work(release.assertOwned);
  } finally {
    publications.delete(file);
    release();
  }
}

export function rebindWorkspace(
  {
    newDir,
    workspaceId,
    oldWorkspaceId,
  }: { newDir: string; workspaceId?: string; oldWorkspaceId?: string },
  dataDir?: string,
  onMoved?: (oldDir: string, entry: WorkspaceIndexEntry, oldNormalizedDir: string) => void,
): WorkspaceIndexEntry {
  const id = workspaceId ?? oldWorkspaceId;
  if (
    (id !== undefined && !idPattern.test(id)) ||
    (workspaceId !== undefined && oldWorkspaceId !== undefined && workspaceId !== oldWorkspaceId)
  ) {
    throw new Error('Invalid or inconsistent workspace ID');
  }
  const initial = storagePaths(newDir, dataDir);
  requireDirectory(initial.dir);
  function select(index: WorkspaceIndexFile, paths: StoragePaths) {
    const occupied = index.workspaces.find((e) => e.normalizedDir === paths.normalizedDir);
    if (occupied) {
      if (id && id !== occupied.workspaceId)
        throw Object.assign(new Error('Workspace target already occupied'), { status: 409 });
      return { entry: occupied, anchors: occupied.anchors };
    }
    const anchors = scanWorkspaceAnchors(paths.dir);
    const match = findCandidate(index, anchors, dataDir);
    if (!match) throw Object.assign(new Error('No matching workspace anchors'), { status: 409 });
    if (!id && match.conflict)
      throw Object.assign(new Error('Workspace rebind conflict: ' + match.conflict), {
        status: 409,
      });
    const selected = id ? match.candidates.find((c) => c.workspaceId === id) : match;
    if (!selected)
      throw Object.assign(new Error('Workspace ID does not match the target anchors'), {
        status: 409,
      });
    if (selected.sourceStillExists)
      throw Object.assign(new Error('Workspace rebind conflict: source_still_exists'), {
        status: 409,
      });
    return {
      entry: index.workspaces.find((e) => e.workspaceId === selected.workspaceId)!,
      anchors,
    };
  }
  const expected = select(readIndex(initial.file), initial).entry;
  if (publications.has(publicationPath(dataDir, expected.workspaceId)))
    throw Object.assign(new Error('Cannot rebind during workspace publication'), { status: 409 });
  return withWorkspacePublication(dataDir, expected.workspaceId, (assertPublication) => {
    const observed = readIndex(initial.file);
    const proposed = select(observed, initial);
    if (expected.workspaceId !== proposed.entry.workspaceId) throw staleBinding();
    const state = statePath(initial.root, proposed.entry);
    const voicePin = voiceIntentRebindPin(state, proposed.entry, assertPublication);
    const moved = locked(initial, (index, publish) => {
      const paths = storagePaths(initial.dir, dataDir);
      requireDirectory(paths.dir);
      const occupied = index.workspaces.find((e) => e.normalizedDir === paths.normalizedDir);
      if (occupied) {
        if (expected.workspaceId !== occupied.workspaceId || (id && id !== occupied.workspaceId))
          throw Object.assign(new Error('Workspace target already occupied'), { status: 409 });
        return {
          entry: occupied,
          pending: index.pendingRebinds?.find((move) => move.workspaceId === occupied.workspaceId),
        };
      }
      // Scanning project files can perform slow I/O. Only compare the evidence and
      // publish while holding the shared index lock; a changing candidate set is retryable.
      if (
        paths.normalizedDir !== initial.normalizedDir ||
        JSON.stringify(index.workspaces) !== JSON.stringify(observed.workspaces)
      )
        throw staleBinding();
      const { anchors } = proposed;
      const entry = index.workspaces.find((e) => e.workspaceId === expected.workspaceId);
      if (!entry || !sameWorkspaceBinding(expected, entry)) throw staleBinding();
      if (index.pendingRebinds?.some((move) => move.workspaceId === entry.workspaceId)) {
        throw Object.assign(new Error('Workspace still has an unfinished rebind at ' + entry.dir), {
          status: 409,
        });
      }
      const pending = onMoved
        ? {
            workspaceId: entry.workspaceId,
            oldDir: entry.dir,
            oldNormalizedDir: entry.normalizedDir,
            newNormalizedDir: paths.normalizedDir,
            token: randomBytes(16).toString('hex'),
          }
        : undefined;
      if (pending) (index.pendingRebinds ??= []).push(pending);
      if (voicePin) {
        entry.rebindingVoiceHash = voicePin.hash;
        entry.rebindingVoiceSourceHash = voicePin.source;
      } else {
        delete entry.rebindingVoiceHash;
        delete entry.rebindingVoiceSourceHash;
      }
      Object.assign(entry, {
        previousDir: entry.dir,
        dir: paths.dir,
        normalizedDir: paths.normalizedDir,
        anchors,
        updatedAt: Date.now(),
        generation: (entry.generation ?? 0) + 1,
      });
      assertPublication();
      publish();
      return { entry, pending };
    });
    const { pending } = moved;
    if (moved.entry.rebindingVoiceHash) {
      // Finish migration before notifying hosts. An interrupted handoff is replayable
      // either here or on the next access to the authorized voice revision.
      voiceIntentRebindPin(state, moved.entry, assertPublication);
      assertPublication();
      updateVoiceRebindPin(state, moved.entry);
    }
    if (pending && onMoved) {
      // Handlers may need the index themselves. Serialize retries per workspace outside the index lock.
      const release = acquireFileLock(
        path.join(initial.root, '.' + pending.workspaceId + '.rebind.lock'),
        () => Object.assign(new Error('Workspace rebind is busy'), { status: 409 }),
      );
      try {
        if (readIndex(initial.file).pendingRebinds?.some((move) => move.token === pending.token)) {
          onMoved(pending.oldDir, moved.entry, pending.oldNormalizedDir);
          locked(initial, (index, publish) => {
            index.pendingRebinds = index.pendingRebinds?.filter(
              (move) => move.token !== pending.token,
            );
            if (!index.pendingRebinds?.length) delete index.pendingRebinds;
            release.assertOwned();
            assertPublication();
            publish();
          });
        }
      } finally {
        release();
      }
    }
    return moved.entry;
  });
}

export function refreshWorkspaceAnchors(dir: string, dataDir?: string): void {
  const paths = storagePaths(dir, dataDir);
  const observed = lookupWorkspaceEntry(dir, dataDir);
  if (!observed) return;
  withWorkspacePublication(dataDir, observed.workspaceId, (assertOwned) => {
    const current = lookupWorkspaceEntry(dir, dataDir);
    if (!sameWorkspaceBinding(observed, current)) throw staleBinding();
    const anchors = scanWorkspaceAnchors(paths.dir);
    if (JSON.stringify(current!.anchors) === JSON.stringify(anchors)) return;
    locked(paths, (index, publish) => {
      const entry = index.workspaces.find((e) => e.workspaceId === observed.workspaceId);
      if (!entry || !sameWorkspaceBinding(observed, entry)) throw staleBinding();
      entry.anchors = anchors;
      entry.updatedAt = Date.now();
      assertOwned();
      publish();
    });
  });
}
