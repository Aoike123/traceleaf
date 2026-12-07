import { useEffect, useState } from 'react';
import type { LegacyInventory } from '../../contracts/os.ts';
import { importLegacyAssets, scanLegacyAssets } from '../../lib/bridge/video.ts';
import { CloseIcon } from '../../shell/Icons.tsx';

// The registered legacy importer handles assets and methods through the same inventory.
function scanLegacyWorkspaceSkills() {
  return scanLegacyAssets();
}

function importLegacySkillAssets(ids: string[]) {
  return importLegacyAssets(ids);
}

export function LegacySkillsDrawer({ onClose, onChange }: { onClose: () => void; onChange: () => void }) {
  const [inventory, setInventory] = useState<LegacyInventory | null>(null);
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState('');
  const [reload, setReload] = useState(0);
  const [previewId, setPreviewId] = useState<string | null>(null);

  useEffect(() => {
    let current = true;
    setError('');
    setBusy(true);
    void scanLegacyWorkspaceSkills()
      .then((result) => { if (current) setInventory(result); })
      .catch((cause) => { if (current) setError(String(cause)); })
      .finally(() => { if (current) setBusy(false); });
    return () => { current = false; };
  }, [reload]);

  async function importSkills(ids: string[]) {
    if (ids.length === 0) return;
    setBusy(true);
    setError('');
    try {
      setInventory(await importLegacySkillAssets(ids));
      onChange();
    } catch (cause) {
      setError(String(cause));
    } finally {
      setBusy(false);
    }
  }

  const skills = inventory?.entries.filter((entry) => entry.kind === 'method') ?? [];
  const pendingIds = skills.filter((s) => !s.imported).map((s) => s.id);

  return (
    <aside className="workshop-legacy-drawer" aria-label="旧 Skill 导入" aria-busy={busy}>
      <header className="workshop-heading">
        <h3>旧 Skill 导入</h3>
        <button type="button" className="icon-btn" aria-label="关闭旧 Skill 导入" disabled={busy} onClick={onClose}>
          <CloseIcon />
        </button>
      </header>
      <div className="action-row">
        <button type="button" className="btn-inst" disabled={busy} onClick={() => setReload((n) => n + 1)}>
          重新扫描
        </button>
        {pendingIds.length > 1 && (
          <button type="button" className="btn-ink" disabled={busy} onClick={() => void importSkills(pendingIds)}>
            批量导入 ({pendingIds.length})
          </button>
        )}
      </div>
      {busy && <p className="dim" role="status">{inventory ? '正在处理…' : '正在扫描旧 Skill…'}</p>}
      {error && (
        <div className="error-banner" role="alert">
          <span>{error}</span>
          <button type="button" className="btn-xs" onClick={() => setReload((n) => n + 1)}>重试</button>
        </div>
      )}
      {inventory && !error && !skills.length && <p className="dim">未发现可导入的旧 Skill。</p>}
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
                    {showingPreview ? '收起' : '预览'}
                  </button>
                  <button
                    type="button"
                    className="btn-inst"
                    disabled={busy || skill.imported}
                    onClick={() => void importSkills([skill.id])}
                  >
                    {skill.imported ? '已导入' : '清洗并导入'}
                  </button>
                </div>
              </div>
              {showingPreview && (
                <div className="dim mono" style={{ fontSize: 11, padding: '6px 8px', background: 'var(--surface-card)', borderRadius: 'var(--r-ctrl)' }}>
                  路径：{skill.relative_path} · 类型：工作流做法 · 状态：{skill.imported ? '已转换' : '待清洗为标准版本'}
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </aside>
  );
}
