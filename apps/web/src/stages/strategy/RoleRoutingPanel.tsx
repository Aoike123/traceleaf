import { useEffect, useMemo, useRef, useState } from 'react';
import type { RoleProfile, RoleRoute, RoleViewData, StudioId } from '../../contracts/os.ts';
import { detectBridgeMode, formatBridgeError, listRoleRoutes } from '../../lib/bridge.ts';
import { humanizePoolId, humanizeRoleId, humanizeTier } from '../../lib/humanize.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';

interface RoutingProps {
  profiles: RoleProfile[];
  routes: RoleRoute[];
  roles: RoleViewData[];
  poolOptions: string[];
  onChangeRoute: (roleId: string, poolId: string, studioId?: StudioId) => void | Promise<void>;
  onChange: () => void;
  onDirtyChange?: (dirty: boolean) => void;
  error?: string;
}
type DraftRoutes = Record<string, string>;

interface RouteRow {
  key: string;
  roleId: string;
  studioId: StudioId;
  title: string;
  committed?: RoleRoute;
}

function routeKey(studioId: StudioId, roleId: string): string {
  return `${studioId}:${roleId}`;
}

function inferStudioForRole(roleId: string): StudioId {
  return roleId === 'video_director' ||
    roleId === 'voice_actor' ||
    roleId === 'voice_worker' ||
    roleId === 'writer' ||
    roleId === 'media_producer' ||
    roleId.startsWith('video')
    ? 'video'
    : 'code';
}

function humanizeStudioLabel(studioId: StudioId): string {
  if (studioId === 'video') return '视频工坊';
  if (studioId === 'code') return '代码工坊';
  return studioId;
}

export function RoleRoutingPanel({
  profiles, routes, roles, poolOptions, onChangeRoute, onChange, onDirtyChange, error,
}: RoutingProps) {
  const [draft, setDraft] = useState<DraftRoutes>({});
  const [tier, setTier] = useState('');
  const [savedRoutes, setSavedRoutes] = useState<RoleRoute[] | null>(null);
  const [saving, setSaving] = useState(false);
  const [message, setMessage] = useState<{ text: string; failed: boolean }>();
  const applying = useRef(false);
  const desktop = detectBridgeMode().mode === 'tauri';

  useEffect(() => {
    if (!desktop) return;
    let active = true;
    void listRoleRoutes().then((records) => {
      if (active) setSavedRoutes((current) => current ?? records);
    }).catch((err) => {
      if (active) setMessage({ text: `无法读取全局角色路由: ${formatBridgeError(err)}`, failed: true });
    });
    return () => { active = false; };
  }, [desktop]);

  const committedRoutes = savedRoutes ?? routes;
  const { rows, rowByKey, rowsByRole, duplicateRoles } = useMemo(() => {
    const titleByRole = new Map(roles.map(({ roleId, title }) => [roleId, title]));
    const collected = new Map<string, RouteRow>();
    const byRole = new Map<string, RouteRow[]>();
    const pushRow = (studioId: StudioId, roleId: string, committed?: RoleRoute) => {
      const key = routeKey(studioId, roleId);
      const existing = collected.get(key);
      if (existing) {
        if (committed && !existing.committed) existing.committed = committed;
        return;
      }
      const row: RouteRow = {
        key,
        roleId,
        studioId,
        title: titleByRole.get(roleId) ?? humanizeRoleId(roleId),
        committed,
      };
      collected.set(key, row);
      const list = byRole.get(roleId);
      if (list) list.push(row);
      else byRole.set(roleId, [row]);
    };

    for (const route of committedRoutes) {
      pushRow(route.studio_id, route.role_id, route);
    }
    for (const { roleId } of roles) {
      if (!byRole.has(roleId)) pushRow(inferStudioForRole(roleId), roleId);
    }
    for (const profile of profiles) {
      for (const binding of profile.bindings) {
        if (!byRole.has(binding.role_id)) pushRow(inferStudioForRole(binding.role_id), binding.role_id);
      }
    }

    const rowList = [...collected.values()];
    const multiStudioRoles = new Set<string>();
    for (const [roleId, list] of byRole) {
      if (list.length > 1) multiStudioRoles.add(roleId);
    }
    return {
      rows: rowList,
      rowByKey: collected,
      rowsByRole: byRole,
      duplicateRoles: multiStudioRoles,
    };
  }, [committedRoutes, profiles, roles]);

  const tierBindings = new Map(
    profiles.find((profile) => profile.id === tier)?.bindings.map((binding) => [binding.role_id, binding]),
  );
  const pools = new Set(poolOptions);
  for (const route of committedRoutes) {
    pools.add(route.primary_pool_id);
    route.fallback_pool_ids.forEach((pool) => pools.add(pool));
  }
  for (const profile of profiles) {
    profile.bindings.forEach((binding) => pools.add(binding.primary_pool_id));
  }
  const options = [...pools].filter(Boolean).map((value) => ({ value, label: humanizePoolId(value) }));
  const dirty = Object.keys(draft).length > 0;

  useEffect(() => {
    onDirtyChange?.(dirty);
  }, [dirty, onDirtyChange]);

  const editRoutes = (changes: DraftRoutes) => {
    setMessage(undefined);
    setDraft((current) => {
      const next = { ...current };
      for (const [key, poolId] of Object.entries(changes)) {
        if (rowByKey.get(key)?.committed?.primary_pool_id === poolId) delete next[key];
        else next[key] = poolId;
      }
      return next;
    });
  };

  const loadTier = (value: string) => {
    setTier(value);
    const profile = profiles.find((item) => item.id === value);
    if (!profile) return;
    const changes: DraftRoutes = {};
    for (const binding of profile.bindings) {
      if (!binding.primary_pool_id) continue;
      for (const row of rowsByRole.get(binding.role_id) ?? []) {
        changes[row.key] = binding.primary_pool_id;
      }
    }
    editRoutes(changes);
  };

  const apply = async () => {
    if (applying.current || !dirty) return;
    applying.current = true;
    setSaving(true);
    setMessage(undefined);
    try {
      const entries = Object.entries(draft);
      const results = await Promise.allSettled(
        entries.map(async ([key, poolId]) => {
          const row = rowByKey.get(key);
          if (!row) return;
          await onChangeRoute(row.roleId, poolId, row.studioId);
        }),
      );
      const applied = new Set(
        entries.filter((_, index) => results[index]?.status === 'fulfilled').map(([key]) => key),
      );
      if (desktop && applied.size > 0) {
        try {
          const confirmed = await listRoleRoutes();
          setSavedRoutes(confirmed);
        } catch {
          // Persisted writes succeeded above; keep parent optimistic route state if reload fails.
        }
      }
      setDraft(Object.fromEntries(entries.filter(([key]) => !applied.has(key))));
      if (applied.size > 0) onChange();
      setMessage(applied.size === entries.length
        ? { text: '已应用到全局', failed: false }
        : { text: '部分路由尚未确认保存，可重试剩余草稿', failed: true });
    } catch (err) {
      setMessage({ text: `暂时无法确认保存结果，草稿已保留: ${formatBridgeError(err)}`, failed: true });
    } finally {
      applying.current = false;
      setSaving(false);
    }
  };

  return (
    <div className="detail-stream-col">
      <div className="stage-toolbar">
        <span className="gate-caption">修改草稿，再应用到全局</span>
        <div className="inline-form">
          {dirty && <span className="status-chip is-draft" role="status">有未应用的草稿</span>}
          <button type="button" className="btn-ghost" disabled={saving || (!dirty && !tier)}
            onClick={() => { setDraft({}); setTier(''); setMessage(undefined); }}>
            放弃草稿
          </button>
          <button type="button" className="btn-ink" disabled={saving || !dirty} onClick={() => void apply()}>
            {saving ? '正在应用…' : '应用到全局'}
          </button>
        </div>
      </div>
      {error && <p role="alert">部分分工资料加载失败</p>}
      {message && <p role={message.failed ? 'alert' : 'status'}>{message.text}</p>}
      <div className="ops-line">
        <div>
          <h2 className="section-title">档位试算</h2>
          <p className="gate-caption">选择档位可查看模型，并将档位配置的引擎池填入草稿。</p>
        </div>
        <DarkroomSelect
          ariaLabel="档位试算"
          value={tier}
          placeholder="选择参考档位"
          options={[{ value: '', label: '选择参考档位' }, ...profiles.map((profile) => ({
            value: profile.id,
            label: humanizeTier(profile.id, true) || profile.display_name,
          }))]}
          disabled={saving || profiles.length === 0}
          onChange={loadTier}
        />
      </div>
      {rows.length === 0 && <p className="dim">暂无可分配的角色</p>}
      {rows.length > 0 && (
        <section aria-label="角色路由" className="settings-group">
          {rows.map((row) => {
            const committed = row.committed;
            const primary = draft[row.key] ?? committed?.primary_pool_id ?? '';
            const model = tierBindings.get(row.roleId)?.model;
            const fallback = committed?.fallback_pool_ids.filter((pool) => pool !== primary);
            const showStudioBadge = duplicateRoles.has(row.roleId);
            const studioLabel = humanizeStudioLabel(row.studioId);
            const isModified = row.key in draft;
            return (
              <div className="ops-line" key={row.key}>
                <div style={{ display: 'grid', gap: 2 }}>
                  <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
                    <span>
                      {row.title}
                      {showStudioBadge && <small className="dim"> · {studioLabel}</small>}
                    </span>
                    {isModified && <span className="status-chip is-draft">已修改</span>}
                    {isModified && committed?.primary_pool_id && (
                      <button
                        type="button"
                        className="quiet-btn"
                        onClick={() => editRoutes({ [row.key]: committed.primary_pool_id })}
                      >
                        还原
                      </button>
                    )}
                  </span>
                  {model && <small className="dim">档位参考模型 · {model}</small>}
                  {fallback?.length ? (
                    <small className="dim" title="主池繁忙或限流时按序自动降级至此备用池">
                      备用 · {fallback.map(humanizePoolId).join(' → ')}
                    </small>
                  ) : null}
                </div>
                <DarkroomSelect
                  ariaLabel={`${row.title}${showStudioBadge ? ` (${studioLabel})` : ''}的主引擎池`}
                  value={primary}
                  placeholder="选择主引擎池"
                  options={options}
                  disabled={saving || options.length === 0}
                  onChange={(poolId) => editRoutes({ [row.key]: poolId })}
                />
              </div>
            );
          })}
        </section>
      )}
    </div>
  );
}
