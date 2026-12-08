/**
 * Code Studio Port & Adapters (`TauriCodeStudioAdapter` + `ExternalSeedCodeAdapter`).
 * Aligns Code Studio with `crates/studio-code` (`studio_call_tool` unified IPC)
 * and `t3code` worktree isolation / diff / single-file revert / PTY shell workflows.
 */
import type {
  CodeDiffFile,
  CodeProjectGroup,
  CodeShellResult,
  CodeWorktreeAction,
  CodeWorktreeStatus,
  ExecutionTrack,
  PoolEndpoint,
  RoleRoute,
  StudioSessionCtx,
  StudioToolCallResult,
} from '../../../contracts/os.ts';
import { buildExecutionTrack } from '../../../app/hooks/trackResolution.ts';
import { createThread, studioCallTool } from '../../../lib/bridge.ts';
import {
  loadCodeWorkspacesSeed,
  type CodeWorkspacesSeed,
  type WorktreeSeedContext,
} from '../../../lib/external-seeds.ts';

export interface CodeReadResult {
  path: string;
  content: string;
  total_lines: number;
  start_line: number;
  end_line: number;
  truncated: boolean;
}

export interface CodeRevertResult {
  path: string;
  outcome: string;
  trackedInBase: boolean;
}

export interface CodeCatalogSnapshot {
  projects: CodeProjectGroup[];
  contexts: Record<string, WorktreeSeedContext>;
  diffs: CodeDiffFile[];
}

export interface CodeWorktreeMergeResult {
  handle_id: string;
  source_branch: string;
  target_branch: string;
  merged_commit: string;
  before_commit: string;
  fast_forward: boolean;
  summary: string;
}

export interface CodeStudioPort {
  readonly mode: 'tauri' | 'standalone-seed' | 'unconnected';

  loadCatalog(): Promise<CodeCatalogSnapshot>;
  prepareWorktree(ctx: StudioSessionCtx): Promise<CodeWorktreeStatus>;
  getWorktreeStatus(ctx: StudioSessionCtx): Promise<CodeWorktreeStatus>;
  listWorktrees(ctx: StudioSessionCtx): Promise<CodeWorktreeStatus[]>;
  mergeCheck(ctx: StudioSessionCtx, targetBranch?: string): Promise<CodeWorktreeStatus>;
  mergeWorktree(ctx: StudioSessionCtx, targetBranch?: string): Promise<CodeWorktreeMergeResult>;
  releaseWorktree(ctx: StudioSessionCtx): Promise<{ outcome: string }>;

  getDiff(
    ctx: StudioSessionCtx,
    options?: { scope?: 'all' | 'worktree' | 'branch'; path?: string },
  ): Promise<CodeDiffFile[]>;
  revertFile(ctx: StudioSessionCtx, filePath: string): Promise<CodeRevertResult>;
  readFile(
    ctx: StudioSessionCtx,
    filePath: string,
    range?: { startLine?: number; endLine?: number; maxBytes?: number },
  ): Promise<CodeReadResult>;
  runShell(
    ctx: StudioSessionCtx,
    command: string,
    options?: { cwd?: string; timeoutSecs?: number },
  ): Promise<CodeShellResult>;
}

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === 'object' ? (value as Record<string, unknown>) : {};
}

function asString(value: unknown, fallback = ''): string {
  return typeof value === 'string' ? value : fallback;
}

function asNumber(value: unknown, fallback = 0): number {
  return typeof value === 'number' && Number.isFinite(value) ? value : fallback;
}

function asBoolean(value: unknown, fallback = false): boolean {
  return typeof value === 'boolean' ? value : fallback;
}

function asStringArray(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : [];
}

export interface TauriCodeAdapterOptions {
  defaultTrack?: ExecutionTrack;
  getDefaultTrack?: () => ExecutionTrack;
  endpoints?: readonly PoolEndpoint[];
  roleRoutes?: readonly RoleRoute[];
  onThreadCreated?: (threadId: string, ctx: StudioSessionCtx) => void;
}

export function resolveDefaultCodeTrack(
  options: TauriCodeAdapterOptions,
  roleId = 'rust_architect',
): ExecutionTrack {
  const fromHook = options.getDefaultTrack?.();
  if (fromHook) return fromHook;
  if (options.defaultTrack) return options.defaultTrack;
  if (options.endpoints && options.endpoints.length > 0) {
    return buildExecutionTrack({
      endpoints: options.endpoints,
      roleRoutes: options.roleRoutes ?? [],
      roleId,
      studioId: 'code',
      mode: 'adaptive',
      effort: 'high',
    }).track;
  }
  return {
    track: 'adaptive',
    pool_chain: [],
    model: null,
    reasoning_effort: 'high',
  };
}

export class TauriCodeStudioAdapter implements CodeStudioPort {
  readonly mode = 'tauri' as const;
  private readonly preparedThreads = new Set<string>();
  private readonly pendingThreads = new Map<string, Promise<string>>();
  private readonly options: TauriCodeAdapterOptions;

  constructor(options: TauriCodeAdapterOptions = {}) {
    this.options = options;
  }

  async loadCatalog(): Promise<CodeCatalogSnapshot> {
    return { projects: [], contexts: {}, diffs: [] };
  }

  private async ensureThreadCtx(ctx: StudioSessionCtx): Promise<StudioSessionCtx> {
    if (!ctx.workspace_id?.trim()) {
      throw new Error('缺少明确的代码工作区 ID，无法建立 Code 会话或执行 Git 工具');
    }
    const focusWs =
      typeof ctx.focus_json?.workspace_id === 'string' ? ctx.focus_json.workspace_id : undefined;
    if (focusWs && focusWs !== ctx.workspace_id) {
      throw new Error(`代码上下文工作区冲突 (${focusWs} !== ${ctx.workspace_id})`);
    }
    const existingId = ctx.thread_id.trim();
    if (existingId.length > 0) {
      return ctx;
    }

    const scopeKey = `${ctx.workspace_id}:${ctx.role_id}:${ctx.root_path}`;
    let pending = this.pendingThreads.get(scopeKey);
    if (!pending) {
      const track: ExecutionTrack = resolveDefaultCodeTrack(
        this.options,
        ctx.role_id || 'rust_architect',
      );
      pending = createThread({
        workspace_id: ctx.workspace_id,
        studio_id: 'code',
        role_id: ctx.role_id || 'rust_architect',
        title: `Code · ${ctx.workspace_id}`,
        track,
      }).then((handle) => {
        const nextCtx: StudioSessionCtx = { ...ctx, thread_id: handle.thread_id };
        this.options.onThreadCreated?.(handle.thread_id, nextCtx);
        return handle.thread_id;
      });
      this.pendingThreads.set(scopeKey, pending);
    }

    try {
      const threadId = await pending;
      return { ...ctx, thread_id: threadId };
    } finally {
      this.pendingThreads.delete(scopeKey);
    }
  }

  private async callTool(
    ctx: StudioSessionCtx,
    name: string,
    args: Record<string, unknown>,
  ): Promise<StudioToolCallResult> {
    return studioCallTool(
      'code',
      ctx,
      { name, arguments: args },
      () => {
        throw new Error(`Tauri 内核未连接，无法调用代码工具 ${name}`);
      },
    );
  }

  private assertOk(toolName: string, res: StudioToolCallResult): Record<string, unknown> {
    const first = asRecord(res.content[0]);
    if (!res.ok) {
      const msg =
        asString(first.error) ||
        asString(first.message) ||
        asString(first.reason) ||
        `代码工具 ${toolName} 执行失败`;
      throw new Error(msg);
    }
    if (typeof first.error === 'string' && first.error.trim().length > 0) {
      throw new Error(first.error);
    }
    return first;
  }

  private async ensurePrepared(ctx: StudioSessionCtx): Promise<StudioSessionCtx> {
    const resolved = await this.ensureThreadCtx(ctx);
    if (!this.preparedThreads.has(resolved.thread_id)) {
      await this.prepareWorktree(resolved);
    }
    return resolved;
  }

  private async callWorktreeAction(
    ctx: StudioSessionCtx,
    action: CodeWorktreeAction | 'merge',
    extra: Record<string, unknown> = {},
  ): Promise<StudioToolCallResult> {
    const resolved = await this.ensureThreadCtx(ctx);
    return this.callTool(resolved, 'code_worktree', { action, ...extra });
  }

  async prepareWorktree(ctx: StudioSessionCtx): Promise<CodeWorktreeStatus> {
    const resolved = await this.ensureThreadCtx(ctx);
    const res = await this.callTool(resolved, 'code_worktree', { action: 'prepare' });
    const first = this.assertOk('code_worktree(prepare)', res);
    this.preparedThreads.add(resolved.thread_id);
    return {
      worktree_id: asString(first.isolation_ref, `wt-${resolved.thread_id}`),
      branch: asString(first.branch, `meridian/wt-${resolved.thread_id}`),
      root_path: asString(first.effective_cwd, resolved.root_path),
      prepared: true,
      dirty_files: 0,
    };
  }

  async getWorktreeStatus(ctx: StudioSessionCtx): Promise<CodeWorktreeStatus> {
    const resolved = await this.ensurePrepared(ctx);
    const res = await this.callWorktreeAction(resolved, 'status');
    const first = this.assertOk('code_worktree(status)', res);
    const unstaged = asStringArray(first.unstaged);
    const staged = asStringArray(first.staged);
    const untracked = asStringArray(first.untracked);
    const conflicted = asStringArray(first.conflicted);
    return {
      worktree_id: asString(first.isolation_ref, `wt-${resolved.thread_id}`),
      branch: asString(first.branch, 'HEAD'),
      root_path: asString(first.worktree_path, resolved.root_path),
      prepared: true,
      dirty_files: unstaged.length + staged.length + untracked.length,
      conflicts: conflicted,
    };
  }

  async listWorktrees(ctx: StudioSessionCtx): Promise<CodeWorktreeStatus[]> {
    const res = await this.callWorktreeAction(ctx, 'list');
    const first = this.assertOk('code_worktree(list)', res);
    const items = Array.isArray(first.worktrees) ? first.worktrees : [];
    return items.map((raw) => {
      const rec = asRecord(raw);
      return {
        worktree_id: asString(rec.isolation_ref, asString(rec.handle_id)),
        branch: asString(rec.branch, 'HEAD'),
        root_path: asString(rec.worktree_path, ctx.root_path),
        prepared: true,
        dirty_files: 0,
      };
    });
  }

  async mergeCheck(ctx: StudioSessionCtx, targetBranch?: string): Promise<CodeWorktreeStatus> {
    const resolved = await this.ensurePrepared(ctx);
    const res = await this.callWorktreeAction(
      resolved,
      'merge_check',
      targetBranch ? { target_branch: targetBranch } : {},
    );
    const first = asRecord(res.content[0]);
    const state = asString(first.state, res.ok ? 'clean' : 'unknown');
    if (!res.ok && state !== 'conflicted') {
      const msg =
        asString(first.error) ||
        asString(first.message) ||
        asString(first.reason) ||
        `合入预检失败 (${state})`;
      throw new Error(msg);
    }
    const conflicts = asStringArray(first.conflicts);
    const target = asString(first.target_branch, targetBranch ?? 'main');
    return {
      worktree_id: `wt-${resolved.thread_id}`,
      branch: target,
      root_path: resolved.root_path,
      prepared: true,
      dirty_files: conflicts.length,
      merge_ready: state === 'clean',
      merge_summary:
        state === 'clean'
          ? `可无冲突合入目标分支 ${target}`
          : `检测到 ${conflicts.length} 个冲突文件，已写入待办确认`,
      conflicts,
    };
  }

  async mergeWorktree(
    ctx: StudioSessionCtx,
    targetBranch?: string,
  ): Promise<CodeWorktreeMergeResult> {
    const resolved = await this.ensurePrepared(ctx);
    const res = await this.callWorktreeAction(
      resolved,
      'merge',
      targetBranch ? { target_branch: targetBranch } : {},
    );
    const first = this.assertOk('code_worktree(merge)', res);
    const sourceBranch = asString(first.source_branch, `meridian/wt-${resolved.thread_id}`);
    const target = asString(first.target_branch, targetBranch ?? 'main');
    const mergedCommit = asString(first.merged_commit);
    const beforeCommit = asString(first.before_commit);
    const fastForward = asBoolean(first.fast_forward, false);
    return {
      handle_id: asString(first.handle_id, `code:${resolved.thread_id}`),
      source_branch: sourceBranch,
      target_branch: target,
      merged_commit: mergedCommit,
      before_commit: beforeCommit,
      fast_forward: fastForward,
      summary: `已将 ${sourceBranch} 合入 ${target}${mergedCommit ? ` (${mergedCommit.slice(0, 7)})` : ''}${fastForward ? ' · fast-forward' : ''}`,
    };
  }

  async releaseWorktree(ctx: StudioSessionCtx): Promise<{ outcome: string }> {
    const resolved = await this.ensureThreadCtx(ctx);
    const res = await this.callWorktreeAction(resolved, 'release');
    const first = this.assertOk('code_worktree(release)', res);
    this.preparedThreads.delete(resolved.thread_id);
    return { outcome: asString(first.outcome, 'released') };
  }

  async getDiff(
    ctx: StudioSessionCtx,
    options?: { scope?: 'all' | 'worktree' | 'branch'; path?: string },
  ): Promise<CodeDiffFile[]> {
    const resolved = await this.ensurePrepared(ctx);
    const args: Record<string, unknown> = {
      scope: options?.scope ?? 'all',
      ...(options?.path ? { path: options.path } : {}),
    };
    const res = await this.callTool(resolved, 'code_diff', args);
    const first = this.assertOk('code_diff', res);
    const rawFiles = Array.isArray(first.files) ? first.files : [];
    const fallbackWorktreeId = asString(first.worktree_id, `wt-${resolved.thread_id}`);
    const fallbackBranch = asString(first.branch, 'HEAD');
    return rawFiles.map((item) => {
      const f = asRecord(item);
      const rawStatus = asString(f.status, 'modified');
      const status: CodeDiffFile['status'] =
        rawStatus === 'added' || rawStatus === 'reverted' ? rawStatus : 'modified';
      return {
        worktree_id: asString(f.worktree_id, fallbackWorktreeId),
        branch: asString(f.branch, fallbackBranch),
        file_path: asString(f.file_path),
        additions: asNumber(f.additions, 0),
        deletions: asNumber(f.deletions, 0),
        status,
        hunk: asString(f.hunk),
      };
    });
  }

  async revertFile(ctx: StudioSessionCtx, filePath: string): Promise<CodeRevertResult> {
    const resolved = await this.ensurePrepared(ctx);
    const res = await this.callTool(resolved, 'code_revert', { path: filePath });
    const first = this.assertOk('code_revert', res);
    const revert = asRecord(first.revert);
    return {
      path: asString(revert.path, filePath),
      outcome: asString(revert.outcome, 'restored'),
      trackedInBase: asBoolean(revert.tracked_in_base, true),
    };
  }

  async readFile(
    ctx: StudioSessionCtx,
    filePath: string,
    range?: { startLine?: number; endLine?: number; maxBytes?: number },
  ): Promise<CodeReadResult> {
    const resolved = await this.ensurePrepared(ctx);
    const args: Record<string, unknown> = {
      path: filePath,
      ...(range?.startLine !== undefined ? { start_line: range.startLine } : {}),
      ...(range?.endLine !== undefined ? { end_line: range.endLine } : {}),
      ...(range?.maxBytes !== undefined ? { max_bytes: range.maxBytes } : {}),
    };
    const res = await this.callTool(resolved, 'code_read', args);
    const first = this.assertOk('code_read', res);
    return {
      path: asString(first.path, filePath),
      content: asString(first.content),
      total_lines: asNumber(first.total_lines, 0),
      start_line: asNumber(first.start_line, 1),
      end_line: asNumber(first.end_line, 0),
      truncated: asBoolean(first.truncated, false),
    };
  }

  async runShell(
    ctx: StudioSessionCtx,
    command: string,
    options?: { cwd?: string; timeoutSecs?: number },
  ): Promise<CodeShellResult> {
    const resolved = await this.ensurePrepared(ctx);
    const args: Record<string, unknown> = {
      command,
      ...(options?.cwd ? { cwd: options.cwd } : {}),
      ...(options?.timeoutSecs !== undefined ? { timeout_secs: options.timeoutSecs } : {}),
    };
    const res = await this.callTool(resolved, 'code_shell', args);
    const first = asRecord(res.content[0]);
    const code = typeof first.code === 'number' ? first.code : res.ok ? 0 : 1;
    return {
      command: asString(first.command, command),
      exit_code: code,
      stdout: asString(first.stdout),
      stderr: asString(first.stderr),
      pty_allocated: asBoolean(first.pty_allocated, false),
      duration_ms: asNumber(first.duration_ms, 0),
    };
  }
}

export class ExternalSeedCodeAdapter implements CodeStudioPort {
  readonly mode = 'standalone-seed' as const;
  private seedPromise: Promise<CodeWorkspacesSeed> | null = null;
  private readonly revertedByWorktree = new Map<string, Set<string>>();
  private readonly preparedWorktrees = new Set<string>();

  private loadSeed(): Promise<CodeWorkspacesSeed> {
    if (!this.seedPromise) {
      this.seedPromise = loadCodeWorkspacesSeed();
    }
    return this.seedPromise;
  }

  private worktreeKey(ctx: StudioSessionCtx): string {
    return ctx.thread_id || ctx.workspace_id || 'default';
  }

  async loadCatalog(): Promise<CodeCatalogSnapshot> {
    const seed = await this.loadSeed();
    return {
      projects: seed.codeProjects,
      contexts: seed.worktreeContexts,
      diffs: seed.diffs,
    };
  }

  async prepareWorktree(ctx: StudioSessionCtx): Promise<CodeWorktreeStatus> {
    const key = this.worktreeKey(ctx);
    this.preparedWorktrees.add(key);
    return this.getWorktreeStatus(ctx);
  }

  async getWorktreeStatus(ctx: StudioSessionCtx): Promise<CodeWorktreeStatus> {
    const seed = await this.loadSeed();
    const key = this.worktreeKey(ctx);
    const wtCtx = seed.worktreeContexts[key];
    const reverted = this.revertedByWorktree.get(key);
    const activeDiffs = seed.diffs.filter(
      (d) => d.worktree_id === key && !reverted?.has(d.file_path),
    );
    return {
      worktree_id: key,
      branch: wtCtx?.branch ?? `meridian/${key}`,
      root_path: wtCtx?.rootPath ?? ctx.root_path,
      prepared: true,
      dirty_files: activeDiffs.length,
    };
  }

  async listWorktrees(): Promise<CodeWorktreeStatus[]> {
    const seed = await this.loadSeed();
    return seed.codeProjects.flatMap((group) =>
      group.worktrees.map((wt) => ({
        worktree_id: wt.id,
        branch: wt.branch ?? `meridian/${wt.id}`,
        root_path: wt.rootPath ?? group.rootPath ?? '',
        prepared: true,
        dirty_files: (wt.additions ?? 0) + (wt.deletions ?? 0) > 0 ? 1 : 0,
      })),
    );
  }

  async mergeCheck(ctx: StudioSessionCtx, targetBranch = 'main'): Promise<CodeWorktreeStatus> {
    const status = await this.getWorktreeStatus(ctx);
    return {
      ...status,
      branch: targetBranch,
      merge_ready: true,
      merge_summary: `预检通过：分支 ${status.branch} 可无冲突合入 ${targetBranch}（浏览器演示模式）`,
      conflicts: [],
    };
  }

  async mergeWorktree(
    ctx: StudioSessionCtx,
    targetBranch = 'main',
  ): Promise<CodeWorktreeMergeResult> {
    const key = this.worktreeKey(ctx);
    const status = await this.getWorktreeStatus(ctx);
    const seed = await this.loadSeed();
    let set = this.revertedByWorktree.get(key);
    if (!set) {
      set = new Set<string>();
      this.revertedByWorktree.set(key, set);
    }
    for (const diff of seed.diffs) {
      if (diff.worktree_id === key) set.add(diff.file_path);
    }
    const mergedCommit = `preview_${Date.now().toString(36)}`;
    return {
      handle_id: `code:${key}`,
      source_branch: status.branch,
      target_branch: targetBranch,
      merged_commit: mergedCommit,
      before_commit: 'HEAD',
      fast_forward: true,
      summary: `已将 ${status.branch} 模拟合入 ${targetBranch} (${mergedCommit})`,
    };
  }

  async releaseWorktree(ctx: StudioSessionCtx): Promise<{ outcome: string }> {
    const key = this.worktreeKey(ctx);
    this.preparedWorktrees.delete(key);
    return { outcome: 'removed' };
  }

  async getDiff(
    ctx: StudioSessionCtx,
    options?: { scope?: 'all' | 'worktree' | 'branch'; path?: string },
  ): Promise<CodeDiffFile[]> {
    const seed = await this.loadSeed();
    const key = this.worktreeKey(ctx);
    const reverted = this.revertedByWorktree.get(key);
    return seed.diffs
      .filter((d) => d.worktree_id === key && (!options?.path || d.file_path === options.path))
      .map((d) => (reverted?.has(d.file_path) ? { ...d, status: 'reverted' as const } : d));
  }

  async revertFile(ctx: StudioSessionCtx, filePath: string): Promise<CodeRevertResult> {
    const key = this.worktreeKey(ctx);
    let set = this.revertedByWorktree.get(key);
    if (!set) {
      set = new Set<string>();
      this.revertedByWorktree.set(key, set);
    }
    set.add(filePath);
    return {
      path: filePath,
      outcome: 'restored',
      trackedInBase: true,
    };
  }

  restoreLocalFile(ctx: StudioSessionCtx, filePath: string): void {
    this.revertedByWorktree.get(this.worktreeKey(ctx))?.delete(filePath);
  }

  async readFile(
    ctx: StudioSessionCtx,
    filePath: string,
    range?: { startLine?: number; endLine?: number },
  ): Promise<CodeReadResult> {
    const seed = await this.loadSeed();
    const match = seed.diffs.find(
      (d) => d.worktree_id === this.worktreeKey(ctx) && d.file_path === filePath,
    );
    const content = match
      ? `// ${filePath} (${match.branch})\n${match.hunk}`
      : `// 浏览器演示模式：未连接桌面端文件句柄 (${filePath})`;
    const lines = content.split('\n');
    const start = Math.max(1, range?.startLine ?? 1);
    const end = Math.min(lines.length, range?.endLine ?? lines.length);
    return {
      path: filePath,
      content: lines.slice(start - 1, end).join('\n'),
      total_lines: lines.length,
      start_line: start,
      end_line: end,
      truncated: false,
    };
  }

  async runShell(ctx: StudioSessionCtx, command: string): Promise<CodeShellResult> {
    const started = performance.now();
    const trimmed = command.trim();
    const status = await this.getWorktreeStatus(ctx);
    let stdout = '';
    let stderr = '';
    let exitCode = 0;

    if (trimmed === 'git status' || trimmed === 'git status --short') {
      stdout =
        status.dirty_files > 0
          ? `[模拟预览] On branch ${status.branch}\n${status.dirty_files} modified file(s) in isolated worktree`
          : `[模拟预览] On branch ${status.branch}\nnothing to commit, working tree clean`;
    } else if (trimmed === 'pwd') {
      stdout = `[模拟预览] ${status.root_path || ctx.root_path}`;
    } else if (trimmed.startsWith('echo ')) {
      stdout = `[模拟预览] ${trimmed.slice(5)}`;
    } else {
      exitCode = 127;
      stderr = `[模拟预览] 浏览器预览模式未连接桌面内核终端，暂不支持执行命令: ${trimmed}（仅模拟 git status / pwd / echo）`;
    }
    return {
      command: trimmed,
      exit_code: exitCode,
      stdout,
      stderr,
      pty_allocated: false,
      duration_ms: Math.max(12, Math.round(performance.now() - started + 18)),
    };
  }
}

export function createCodeStudioPort(
  kernelConnected: boolean,
  options: TauriCodeAdapterOptions = {},
): CodeStudioPort {
  return kernelConnected
    ? new TauriCodeStudioAdapter(options)
    : new ExternalSeedCodeAdapter();
}
