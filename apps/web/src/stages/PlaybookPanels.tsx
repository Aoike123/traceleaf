import { useMemo, useState } from 'react';
import type { McnAccount, ProfileBinding, ProfileTierId, RoleProfile, ScopeBinding, UnifiedMethod } from '../contracts/os.ts';
import { detectBridgeMode, importLegacyAssets, requestMethodChange, scanLegacyAssets } from '../lib/bridge.ts';
import { diffMethodVersions, resolveRoleBinding, SOURCE_NAMES, TIER_NAMES } from '../lib/playbook-resolver.ts';
import { useBridgeAction, useBridgeQuery } from '../lib/use-playbooks.ts';
import { PlaybookSteps } from '../shell/PlaybookSteps.tsx';

interface CatalogProps { methods: UnifiedMethod[]; profiles: RoleProfile[]; accounts: McnAccount[] }

export function RoleProfilesPanel({ profiles, methods, accounts }: CatalogProps) {
  const [globalTier, setGlobalTier] = useState<ProfileTierId>('balanced');
  const [scopeId, setScopeId] = useState('');
  const [methodId, setMethodId] = useState('');
  const [stepId, setStepId] = useState('');
  const [methodTier, setMethodTier] = useState<ProfileTierId | 'saved' | ''>('saved');
  const [runTier, setRunTier] = useState<ProfileTierId | ''>('');
  const method = methods.find((m) => m.id === methodId) ?? methods[0];
  const version = method?.versions.find((v) => v.version === method.active_version);
  const step = version?.steps.find((s) => s.id === stepId) ?? version?.steps[0];
  const account = accounts.find((a) => a.id === scopeId);
  const bindingMatrix = useMemo(() => {
    const byProfile = new Map<ProfileTierId, Map<string, ProfileBinding>>();
    for (const p of profiles) {
      byProfile.set(p.id, new Map(p.bindings.map((b) => [b.role_id, b])));
    }
    return byProfile;
  }, [profiles]);
  function previewBinding() {
    if (!method || !version || !step || !profiles.length) return {};
    let scope: ScopeBinding | undefined;
    if (scopeId === 'workspace') scope = { kind: 'workspace', id: 'ws_code_meridian', tier_id: 'balanced' };
    else if (account) scope = { kind: 'account', id: account.id, tier_id: account.tier_id };
    const role_id = step.owner_role;
    const role_overrides = methodTier === 'saved' ? version.role_overrides
      : methodTier ? [{ role_id, tier_id: methodTier }] : [];
    try {
      const binding = resolveRoleBinding({
        role_id, global_tier: globalTier, scopes: scope ? [scope] : [],
        method: { id: method.id, version: version.version, role_overrides },
        run_override: runTier ? { role_id, tier_id: runTier } : undefined,
      }, profiles);
      return { binding };
    } catch (error) {
      return { error: String(error) };
    }
  }
  const { binding, error } = previewBinding();
  const tiers = profiles.map((p) => <option value={p.id} key={p.id}>{p.display_name}</option>);
  return <>
    <h3 className="section-title">职责分工</h3>
    <div className="table-scroll"><table className="ops-table"><thead><tr>
      <th>职责 / 权限</th>{profiles.map((p) => <th key={p.id}>{p.display_name}</th>)}
    </tr></thead><tbody>{profiles[0]?.bindings.map((role) => <tr key={role.role_id}>
      <th scope="row">{role.responsibility}<small>{role.role_id} · {role.sandbox}</small></th>
      {profiles.map((p) => {
        const b = bindingMatrix.get(p.id)?.get(role.role_id);
        return <td key={p.id} title={b?.primary_pool_id}>{b?.model ?? '—'}</td>;
      })}
    </tr>)}</tbody></table></div>
    <h3 className="section-title">绑定预览</h3>
    <div className="binding-form">
      <label>全局档位<select value={globalTier} onChange={(e) => setGlobalTier(e.target.value as ProfileTierId)}>{tiers}</select></label>
      <label>作用域<select value={scopeId} onChange={(e) => setScopeId(e.target.value)}>
        <option value="">继承全局</option><option value="workspace">Meridian 工作区 · Balanced</option>
        {accounts.map((a) => <option key={a.id} value={a.id}>{a.name} · {TIER_NAMES[a.tier_id]}</option>)}
      </select></label>
      <label>做法<select value={method?.id ?? ''} onChange={(e) => { setMethodId(e.target.value); setStepId(''); }}>
        {methods.map((m) => <option key={m.id} value={m.id}>{m.title} · v{m.active_version}</option>)}
      </select></label>
      <label>步骤职责<select value={step?.id ?? ''} onChange={(e) => setStepId(e.target.value)}>
        {version?.steps.map((s) => <option key={s.id} value={s.id}>{s.title} · {s.owner_role}</option>)}
      </select></label>
      <label>做法覆盖<select value={methodTier} onChange={(e) => setMethodTier(e.target.value as typeof methodTier)}>
        <option value="saved">使用版本配置</option><option value="">继承上级</option>{tiers}
      </select></label>
      <label>单次任务覆盖<select value={runTier} onChange={(e) => setRunTier(e.target.value as typeof runTier)}>
        <option value="">继承上级</option>{tiers}
      </select></label>
    </div>
    <output className="binding-result" aria-live="polite">{error ?? (binding ?
      <><strong>{TIER_NAMES[binding.tier_id]} · {binding.model ?? '由池分配模型'}</strong> · {SOURCE_NAMES[binding.source]}
        <small>{[binding.primary_pool_id, ...binding.fallback_pool_ids].join(' → ')} · {binding.sandbox}</small></> : '暂无绑定')}</output>
  </>;
}

export function MethodLibrary({ methods, onChange }: { methods: UnifiedMethod[]; onChange: () => void }) {
  const [methodId, setMethodId] = useState('');
  const [selectedVersion, setSelectedVersion] = useState<number>();
  const action = useBridgeAction();
  const method = methods.find((m) => m.id === methodId) ?? methods[0];
  const versions = useMemo(
    () => (method ? [...method.versions].sort((a, b) => a.version - b.version) : []),
    [method],
  );
  const snapshot = versions.find((v) => v.version === (selectedVersion ?? method?.active_version));
  const stepById = useMemo(
    () => new Map(snapshot?.steps.map((s) => [s.id, s]) ?? []),
    [snapshot],
  );
  if (!method) return <p className="dim">暂无统一做法</p>;
  if (!snapshot) return <p role="alert">缺少版本快照</p>;
  const previous = versions[versions.indexOf(snapshot) - 1];
  const diff = diffMethodVersions(previous, snapshot);
  const submit = (operation: 'canary' | 'rollback') => action.run(async () => {
    await requestMethodChange(method.id, operation, snapshot.version);
    onChange();
  });
  return <>
    <div className="binding-form">
      <label>统一做法<select value={method.id} onChange={(e) => { setMethodId(e.target.value); setSelectedVersion(undefined); }}>
        {methods.map((m) => <option key={m.id} value={m.id}>{m.scope === 'code' ? '代码' : '视频'} · {m.title}</option>)}
      </select></label>
      <label>版本快照<select value={snapshot.version} onChange={(e) => setSelectedVersion(Number(e.target.value))}>
        {versions.map((v) => <option key={v.version} value={v.version}>v{v.version}{v.version === method.active_version ? ' · 正式' : ''}</option>)}
      </select></label>
    </div>
    <h3 className="section-title">{method.title} · v{snapshot.version}</h3>
    <PlaybookSteps version={snapshot} />
    <h3 className="section-title">门禁</h3>
    {snapshot.gates.map((g, index) => <div className="ops-line" key={`${g.after_step}-${index}`}>
      <strong>{stepById.get(g.after_step)?.title}</strong>
      <span>{g.programmatic_checks.join(' · ')} · {g.human_confirm ? '人工确认' : '程序放行'}</span>
    </div>)}
    <h3 className="section-title">版本差异 <small>{previous ? `v${previous.version}` : '初版'} → v{snapshot.version}</small></h3>
    <div className="version-diff">{diff.map((d) => <div key={d.label}>
      <strong>{d.label}</strong>{d.before && <del>− {d.before}</del>}{d.after && <ins>+ {d.after}</ins>}
    </div>)}</div>
    <div className="ops-line"><span>正式 v{method.active_version}{method.canary && ` · 灰度 v${method.canary.version}（剩余 ${method.canary.remaining} 次）`}</span>
      <div className="action-row">
        <button className="btn-xs" disabled={action.busy || !!method.pending_change || !!method.canary || snapshot.version <= method.active_version} onClick={() => submit('canary')}>申请灰度 3 次</button>
        <button className="btn-xs" disabled={action.busy || !!method.pending_change || snapshot.version > method.active_version || (snapshot.version === method.active_version && !method.canary)} onClick={() => submit('rollback')}>申请回滚至 v{snapshot.version}</button>
      </div>
    </div>
    {method.pending_change && <p role="status">已送 CEO 收件箱 · {method.pending_change.action === 'canary' ? '灰度' : '回滚'} v{method.pending_change.version}</p>}
    {action.error && <p role="alert">{action.error}</p>}
  </>;
}

export function LegacyAssetsPanel({ readOnly = false }: { readOnly?: boolean }) {
  const [revision, setRevision] = useState(0);
  const [selected, setSelected] = useState<string[]>([]);
  const { data, error } = useBridgeQuery(scanLegacyAssets, revision);
  const action = useBridgeAction();
  const selectedSet = useMemo(() => new Set(selected), [selected]);
  const ids = useMemo(
    () => data?.entries.filter((e) => !e.imported && selectedSet.has(e.id)).map((e) => e.id) ?? [],
    [data, selectedSet],
  );
  const idSet = useMemo(() => new Set(ids), [ids]);
  return <section className="ops-section">
    <div className="ops-line"><h3 className="section-title">旧资产{readOnly ? '导入状态' : '扫描'}</h3>
      <button className="btn-xs" disabled={action.busy} onClick={() => setRevision((n) => n + 1)}>重新扫描</button></div>
    <small className="dim mono">{data?.source ?? '~/.video-workbench'} · 只读源目录{!detectBridgeMode().kernelConnected && ' · 浏览器预览'}</small>
    {data && <><ul className="plain-list">{data.entries.map((entry) => <li key={entry.id}>
      <label>{!readOnly && <input type="checkbox" checked={entry.imported || idSet.has(entry.id)} disabled={entry.imported || action.busy}
        onChange={(e) => setSelected(e.target.checked ? [...selected, entry.id] : selected.filter((id) => id !== entry.id))} />}
        <span className="mono">{entry.relative_path}</span></label>
      <span>{entry.kind === 'method' ? '做法' : '素材'} · {entry.imported ? '已导入' : '可导入'}</span>
    </li>)}</ul>
      {!data.entries.length && <p>未扫描到旧资产</p>}
      {!readOnly && <button className="btn-xs" disabled={!ids.length || action.busy} onClick={() => action.run(async () => {
        try {
          await importLegacyAssets(ids);
          setSelected([]);
        } finally {
          setRevision((n) => n + 1);
        }
      })}>导入所选（{ids.length}）</button>}
    </>}
    {(error || action.error) && <p role="alert">{error || action.error}</p>}
  </section>;
}
