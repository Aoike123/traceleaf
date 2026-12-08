import type { useVideoWorkspace } from './state/useVideoWorkspace.ts';

export function VideoSaveConflict({ ws, isEn }: { ws: ReturnType<typeof useVideoWorkspace>; isEn: boolean }) {
  if (!ws.casConflict) return null;
  return (
    <div className="error-banner" role="alert" style={{ margin: '6px 12px 0', flexWrap: 'wrap', gap: 8 }}>
            <div style={{ display: 'flex', flexDirection: 'column', gap: 2, flex: '1 1 240px' }}>
              <span>{ws.casConflict.message}</span>
              {(ws.casConflict.localSummary || ws.casConflict.serverSummary) && (
                <pre className="conflict-comparison">
                  {isEn ? 'Local edits' : '本地修改'}{'\n'}{ws.casConflict.localSummary}{'\n\n'}
                  {isEn ? 'On disk' : '磁盘版本'}{'\n'}{ws.casConflict.serverSummary}
                </pre>
              )}
              {ws.casConflict.reloadError && (
                <small style={{ color: 'var(--vw-err)' }}>
                  {isEn ? 'Local edits preserved. ' : '本地暂存已保留：'}{ws.casConflict.reloadError}
                </small>
              )}
            </div>
            <div className="action-row" style={{ flex: 'none' }}>
              <button
                type="button"
                className="btn-ghost is-compact"
                disabled={ws.casConflict.comparing}
                onClick={() => void ws.compareConflictedDocument()}
              >
                {ws.casConflict.comparing
                  ? isEn
                    ? 'Comparing…'
                    : '对比中…'
                  : isEn
                    ? 'Compare Versions'
                    : '对比版本'}
              </button>
              <button
                type="button"
                className="btn-inst is-compact"
                onClick={() => void ws.mergeConflictedDocument()}
              >
                {isEn ? 'Merge independent edits' : '合并独立修改'}
              </button>
              <button type="button" className="btn-inst is-compact"
                onClick={() => void ws.saveConflictedCopy()}
              >
                {isEn ? 'Save Copy' : '另存副本'}
              </button>
              <button
                type="button"
                className="btn-inst is-compact"
                onClick={() => void ws.reloadConflictedDocument()}
              >
                {isEn ? 'Reload This File' : '仅重载此文档'}
              </button>
              <button
                type="button"
                className="btn-ghost is-compact"
                onClick={() => void ws.discardConflictedDocument()}
              >
                {isEn ? 'Discard Local Edits' : '放弃本地修改'}
              </button>
            </div>
          </div>
  );
}
