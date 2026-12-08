import { useUiCopy } from '../../lib/useUiCopy.ts';
import { useOptionalWorkbench } from '../../app/WorkbenchContext.tsx';
import { useEffect, useRef, useState } from 'react';
import type { LegacyInventory } from '../../contracts/os.ts';
import { importLegacyAssets, scanLegacyAssets } from '../../lib/bridge/video.ts';
import { CloseIcon } from '../../shell/Icons.tsx';

// The registered legacy importer handles assets and methods through the same inventory.
export function LegacySkillsDrawer({ onClose, onChange }: { onClose: () => void; onChange: () => void }) {
  const copy = useUiCopy();
  const wb = useOptionalWorkbench();
  const workspaceId = wb?.derived.activeVideoProject?.workspaceId;
  const threadId = wb?.derived.activeVideoThread?.id;
  const scope = JSON.stringify([workspaceId, threadId]);
  const currentScope = useRef(scope);
  currentScope.current = scope;
  const [inventory, setInventory] = useState<LegacyInventory | null>(null);
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState('');
  const [reload, setReload] = useState(0);
  const [previewId, setPreviewId] = useState<string | null>(null);

  useEffect(() => {
    let current = true;
    setError('');
    setInventory(null);
    setBusy(true);
    if (!workspaceId) {
      setError(copy('legacy.OpenWorkspace'));
      setBusy(false);
      return;
    }
    void scanLegacyAssets(workspaceId, threadId)
      .then((result) => { if (current) setInventory(result); })
      .catch((cause) => { if (current) setError(String(cause)); })
      .finally(() => { if (current) setBusy(false); });
    return () => { current = false; };
  }, [copy, reload, workspaceId, threadId]);

  async function importSkills(ids: string[]) {
    if (ids.length === 0) return;
    setBusy(true);
    setError('');
    try {
      const result = await importLegacyAssets(ids, workspaceId, threadId);
      if (currentScope.current !== scope) return;
      setInventory(result);
      onChange();
    } catch (cause) {
      if (currentScope.current === scope) setError(String(cause));
    } finally {
      if (currentScope.current === scope) setBusy(false);
    }
  }

  const skills = inventory?.entries.filter((entry) => entry.kind === 'method') ?? [];
  const pendingIds = skills.filter((s) => !s.imported).map((s) => s.id);

  return (
    <aside className="workshop-legacy-drawer" aria-label={copy('legacy.ImportSkills')} aria-busy={busy}>
      <header className="workshop-heading">
        <h3>{copy('legacy.ImportSkills')}</h3>
        <button type="button" className="icon-btn" aria-label={copy('legacy.CloseImport')} disabled={busy} onClick={onClose}>
          <CloseIcon />
        </button>
      </header>
      <div className="action-row">
        <button type="button" className="btn-inst" disabled={busy} onClick={() => setReload((n) => n + 1)}>
          {copy('legacy.Scan')}</button>
        {pendingIds.length > 1 && (
          <button type="button" className="btn-ink" disabled={busy} onClick={() => void importSkills(pendingIds)}>
            {copy('legacy.ImportAll')}{pendingIds.length})
          </button>
        )}
      </div>
      {busy && <p className="dim" role="status">{inventory ? copy('legacy.Processing') : copy('legacy.Scanning')}</p>}
      {error && (
        <div className="error-banner" role="alert">
          <span>{error}</span>
          <button type="button" className="btn-xs" onClick={() => setReload((n) => n + 1)}>{copy('legacy.Retry')}</button>
        </div>
      )}
      {inventory && !error && !skills.length && <p className="dim">{copy('legacy.NoSkills')}</p>}
      <ul>
        {skills.map((skill) => {
          const showingPreview = previewId === skill.id;
          return (
            <li className="workshop-legacy-item" key={skill.id} style={{ flexDirection: 'column', alignItems: 'stretch' }}>
              <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
                <span className="ellipsis">{skill.relative_path}</span>
                <div className="action-row" style={{ flex: 'none' }}>
                  <button
                    type="button"
                    className="quiet-btn"
                    onClick={() => setPreviewId((cur) => (cur === skill.id ? null : skill.id))}
                  >
                    {showingPreview ? copy('legacy.Collapse') : copy('legacy.Preview')}
                  </button>
                  <button
                    type="button"
                    className="btn-inst"
                    disabled={busy || skill.imported}
                    onClick={() => void importSkills([skill.id])}
                  >
                    {skill.imported ? copy('legacy.Imported') : copy('legacy.Convert')}
                  </button>
                </div>
              </div>
              {showingPreview && (
                <div className="dim mono" style={{ fontSize: 11, padding: '6px 8px', background: 'var(--surface-card)', borderRadius: 'var(--r-ctrl)' }}>
                  {copy('legacy.Path')}{skill.relative_path} {copy('legacy.Status')}{skill.imported ? copy('legacy.Converted') : copy('legacy.Pending')}
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </aside>
  );
}
