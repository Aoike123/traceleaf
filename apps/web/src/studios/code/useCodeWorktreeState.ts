import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type {
  CodeDiffFile,
  CodeShellResult,
  CodeWorktreeStatus,
  StudioSessionCtx,
} from '../../contracts/os.ts';
import type {
  CodeReadResult,
  CodeStudioPort,
  CodeWorktreeMergeResult,
} from './ports/codeStudioPort.ts';

export interface PtyHistoryEntry {
  id: string;
  command: string;
  exitCode: number | null;
  stdout: string;
  stderr: string;
  ptyAllocated: boolean;
  durationMs: number;
}

export function splitHunkLines(hunk: string) {
  return hunk.split('\n').map((line) => {
    if (line.startsWith('@@')) return { cls: 'dim', text: line };
    if (line.startsWith('+')) return { cls: 'add', text: line };
    if (line.startsWith('-')) return { cls: 'del', text: line };
    return { cls: '', text: line };
  });
}

export function assertCodeSessionCtxSafe(
  ctx: StudioSessionCtx,
  expectedWorktree?: string | null,
  expectedWorkspaceId?: string | null,
): void {
  if (!ctx.workspace_id?.trim()) {
    throw new Error('缺少明确的代码工作区 ID，已拦截 Git/Worktree 操作');
  }
  if (expectedWorkspaceId && ctx.workspace_id !== expectedWorkspaceId) {
    throw new Error(`目标工作区不一致（预期 ${expectedWorkspaceId}，实际 ${ctx.workspace_id}），已拦截 Git 操作`);
  }
  const focusWt =
    typeof ctx.focus_json?.worktree === 'string' ? ctx.focus_json.worktree : undefined;
  const focusWs =
    typeof ctx.focus_json?.workspace_id === 'string' ? ctx.focus_json.workspace_id : undefined;
  if (expectedWorktree && focusWt && focusWt !== expectedWorktree) {
    throw new Error(`目标 Worktree 不一致（预期 ${expectedWorktree}，实际 ${focusWt}），已拦截 Git 操作`);
  }
  if (focusWs && focusWs !== ctx.workspace_id) {
    throw new Error(`会话上下文工作区冲突（${focusWs} !== ${ctx.workspace_id}），已拦截 Git 操作`);
  }
}

export function useCodeWorktreeState({
  worktree,
  codePort,
  sessionCtx,
  onNotify,
}: {
  worktree: string;
  codePort: CodeStudioPort;
  sessionCtx: StudioSessionCtx;
  onNotify?: (text: string) => void;
}) {
  const [ptyOpen, setPtyOpen] = useState(false);
  const [ptyInput, setPtyInput] = useState('');
  const [ptyRunning, setPtyRunning] = useState(false);
  const [ptyHistory, setPtyHistory] = useState<PtyHistoryEntry[]>([]);
  const [ptyError, setPtyError] = useState('');

  const [diffs, setDiffs] = useState<CodeDiffFile[]>([]);
  const [diffLoading, setDiffLoading] = useState(false);
  const [diffError, setDiffError] = useState('');
  const [revertingPath, setRevertingPath] = useState<string | null>(null);
  const [readPreview, setReadPreview] = useState<CodeReadResult | null>(null);
  const [worktreeStatus, setWorktreeStatus] = useState<CodeWorktreeStatus | null>(null);
  const [mergeProbe, setMergeProbe] = useState<CodeWorktreeStatus | null>(null);
  const [mergeResult, setMergeResult] = useState<CodeWorktreeMergeResult | null>(null);
  const [worktreeBusy, setWorktreeBusy] = useState(false);
  const [worktreeListCount, setWorktreeListCount] = useState<number | null>(null);
  const [collapsedDiffs, setCollapsedDiffs] = useState<Record<string, boolean>>({});
  const requestIdRef = useRef(0);

  const loadWorktreeState = useCallback(async () => {
    const requestId = ++requestIdRef.current;
    setDiffLoading(true);
    setDiffError('');
    try {
      const [status, liveDiffs] = await Promise.all([
        codePort.getWorktreeStatus(sessionCtx).catch(() => null),
        codePort.getDiff(sessionCtx),
      ]);
      if (requestId !== requestIdRef.current) return;
      if (status) setWorktreeStatus(status);
      setDiffs(liveDiffs);
    } catch (err) {
      if (requestId !== requestIdRef.current) return;
      setDiffError(err instanceof Error ? err.message : String(err));
    } finally {
      if (requestId === requestIdRef.current) {
        setDiffLoading(false);
      }
    }
  }, [codePort, sessionCtx]);

  useEffect(() => {
    setMergeProbe(null);
    setMergeResult(null);
    setReadPreview(null);
    setPtyHistory([]);
    setPtyError('');
    // Status and diff reads prepare a kernel worktree and require its bound thread.
    if (sessionCtx.thread_id) {
      void loadWorktreeState();
    } else {
      requestIdRef.current += 1;
      setWorktreeStatus(null);
      setDiffs([]);
      setDiffError('');
      setDiffLoading(false);
    }
    return () => {
      requestIdRef.current += 1;
    };
  }, [loadWorktreeState, sessionCtx.thread_id, worktree]);

  const handlePrepareWorktree = async () => {
    setWorktreeBusy(true);
    setDiffError('');
    try {
      assertCodeSessionCtxSafe(sessionCtx, worktree, sessionCtx.workspace_id);
      const status = await codePort.prepareWorktree(sessionCtx);
      setWorktreeStatus(status);
      const list = await codePort.listWorktrees(sessionCtx).catch(() => []);
      if (list.length > 0) setWorktreeListCount(list.length);
      onNotify?.(`已就绪隔离副本 ${status.branch}`);
      await loadWorktreeState();
    } catch (err) {
      setDiffError(err instanceof Error ? err.message : String(err));
    } finally {
      setWorktreeBusy(false);
    }
  };

  const handleMergeCheck = async () => {
    setWorktreeBusy(true);
    setDiffError('');
    setMergeResult(null);
    try {
      assertCodeSessionCtxSafe(sessionCtx, worktree, sessionCtx.workspace_id);
      const probe = await codePort.mergeCheck(sessionCtx);
      setMergeProbe(probe);
      onNotify?.(probe.merge_summary ?? `合入预检：${probe.merge_ready ? '无冲突' : '存在冲突'}`);
    } catch (err) {
      setDiffError(err instanceof Error ? err.message : String(err));
    } finally {
      setWorktreeBusy(false);
    }
  };

  const handleMergeWorktree = async () => {
    if (!mergeProbe?.merge_ready) return;
    setWorktreeBusy(true);
    setDiffError('');
    try {
      assertCodeSessionCtxSafe(sessionCtx, worktree, sessionCtx.workspace_id);
      const merged = await codePort.mergeWorktree(sessionCtx, mergeProbe.branch);
      setMergeResult(merged);
      setMergeProbe(null);
      onNotify?.(merged.summary);
      await loadWorktreeState();
    } catch (err) {
      setDiffError(err instanceof Error ? err.message : String(err));
    } finally {
      setWorktreeBusy(false);
    }
  };

  const handleRevertFile = async (filePath: string) => {
    setRevertingPath(filePath);
    setDiffError('');
    try {
      assertCodeSessionCtxSafe(sessionCtx, worktree, sessionCtx.workspace_id);
      const result = await codePort.revertFile(sessionCtx, filePath);
      onNotify?.(`已还原 ${result.path} (${result.outcome})`);
      await loadWorktreeState();
    } catch (err) {
      setDiffError(err instanceof Error ? err.message : String(err));
    } finally {
      setRevertingPath(null);
    }
  };

  const handleInspectFile = async (filePath: string) => {
    setDiffError('');
    try {
      assertCodeSessionCtxSafe(sessionCtx, worktree, sessionCtx.workspace_id);
      const content = await codePort.readFile(sessionCtx, filePath, { startLine: 1, endLine: 120 });
      setReadPreview(content);
    } catch (err) {
      setDiffError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleRunShell = async (rawCommand: string) => {
    const command = rawCommand.trim();
    if (!command || ptyRunning) return;
    setPtyRunning(true);
    setPtyError('');
    setPtyOpen(true);
    try {
      assertCodeSessionCtxSafe(sessionCtx, worktree, sessionCtx.workspace_id);
      const res: CodeShellResult = await codePort.runShell(sessionCtx, command);
      setPtyHistory((prev) => [
        ...prev,
        {
          id: `pty_${Date.now().toString(36)}_${prev.length}`,
          command: res.command,
          exitCode: res.exit_code,
          stdout: res.stdout,
          stderr: res.stderr,
          ptyAllocated: res.pty_allocated,
          durationMs: res.duration_ms,
        },
      ]);
      setPtyInput('');
      await loadWorktreeState();
    } catch (err) {
      setPtyError(err instanceof Error ? err.message : String(err));
    } finally {
      setPtyRunning(false);
    }
  };

  const totals = useMemo(
    () =>
      diffs.reduce(
        (acc, d) => ({ add: acc.add + d.additions, del: acc.del + d.deletions }),
        { add: 0, del: 0 },
      ),
    [diffs],
  );

  const allDiffsCollapsed = diffs.length > 0 && diffs.every((d) => !!collapsedDiffs[d.file_path]);

  const toggleAllDiffs = () => {
    const nextState = !allDiffsCollapsed;
    const next: Record<string, boolean> = {};
    for (const d of diffs) next[d.file_path] = nextState;
    setCollapsedDiffs(next);
  };

  return {
    ptyOpen,
    setPtyOpen,
    ptyInput,
    setPtyInput,
    ptyRunning,
    ptyHistory,
    ptyError,
    diffs,
    diffLoading,
    diffError,
    revertingPath,
    readPreview,
    setReadPreview,
    worktreeStatus,
    mergeProbe,
    setMergeProbe,
    mergeResult,
    setMergeResult,
    worktreeBusy,
    worktreeListCount,
    collapsedDiffs,
    setCollapsedDiffs,
    totals,
    allDiffsCollapsed,
    toggleAllDiffs,
    loadWorktreeState,
    handlePrepareWorktree,
    handleMergeCheck,
    handleMergeWorktree,
    handleRevertFile,
    handleInspectFile,
    handleRunShell,
  };
}
