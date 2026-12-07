import { useEffect, useState } from 'react';
import type { LegacyInventory } from '../../contracts/os.ts';
import { importLegacyAssets, scanLegacyAssets } from '../../lib/bridge/video.ts';
import { CloseIcon } from '../../shell/Icons.tsx';

// The registered legacy importer handles assets and methods through the same inventory.
function scanLegacyWorkspaceSkills() {
  return scanLegacyAssets();
}

function importLegacySkillAsset(id: string) {
  return importLegacyAssets([id]);
}

export function LegacySkillsDrawer({ onClose, onChange }: { onClose: () => void; onChange: () => void }) {
  const [inventory, setInventory] = useState<LegacyInventory | null>(null);
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState('');
  const [reload, setReload] = useState(0);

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

  async function importSkill(id: string) {
    setBusy(true);
    setError('');
    try {
      setInventory(await importLegacySkillAsset(id));
      onChange();
    } catch (cause) {
      setError(String(cause));
    } finally {
      setBusy(false);
    }
  }

  const skills = inventory?.entries.filter((entry) => entry.kind === 'method') ?? [];
  return (
    <aside className="workshop-legacy-drawer" aria-label="旧 Skill 导入" aria-busy={busy}>
      <header className="workshop-heading">
        <h3>旧 Skill 导入</h3>
        <button type="button" className="btn-ghost" aria-label="关闭旧 Skill 导入" disabled={busy} onClick={onClose}>
          <CloseIcon />
        </button>
      </header>
      <button type="button" className="btn-inst" disabled={busy} onClick={() => setReload((n) => n + 1)}>重新扫描</button>
      {busy && <p className="dim" role="status">{inventory ? '正在处理…' : '正在扫描旧 Skill…'}</p>}
      {error && <p className="workshop-error" role="alert">{error}</p>}
      {inventory && !error && !skills.length && <p className="dim">未发现可导入的旧 Skill。</p>}
      <ul>
        {skills.map((skill) => (
          <li className="workshop-legacy-item" key={skill.id}>
            <span>{skill.relative_path}</span>
            <button type="button" className="btn-inst" disabled={busy || skill.imported} onClick={() => void importSkill(skill.id)}>
              {skill.imported ? '已导入' : '清洗并导入'}
            </button>
          </li>
        ))}
      </ul>
    </aside>
  );
}
