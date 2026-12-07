import { useEffect, useMemo, useRef, useState } from 'react';
import type { RoleProfile, RoleRoute, RoleViewData, StudioId } from '../../contracts/os.ts';
import { detectBridgeMode, formatBridgeError, listRoleRoutes } from '../../lib/bridge.ts';
import { humanizePoolId, humanizeRoleId, humanizeTier } from '../../lib/humanize.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import { ArrowDownIcon, ArrowUpIcon, CloseIcon } from '../../shell/Icons.tsx';

interface RoutingProps {
  profiles: RoleProfile[];
  routes: RoleRoute[];
  roles: RoleViewData[];
  poolOptions: string[];
  onChangeRoute: (
    roleId: string,
    poolId: string,
    studioId?: StudioId,
    fallbackPoolIds?: string[],
  ) => void | Promise<void>;
  onChange: () => void;
  onDirtyChange?: (dirty: boolean) => void;
  error?: string;
}

interface DraftRouteEntry {
  primary?: string;
  fallbacks?: string[];
}
type DraftRoutes = Record<string, DraftRouteEntry>;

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
  profiles,
  routes,
  roles,
  poolOptions,
  onChangeRoute,
  onChange,
  onDirtyChange,
  error,
}: RoutingProps) {
  const [draft, setDraft] = useState<DraftRoutes>({});
  const [tier, setTier] = useState('');
  const [savedRoutes, setSavedRoutes] = useState<RoleRoute[] | null>(null);
  const [saving, setSaving] = useState(false);
  const [message, setMessage] = useState<{ text: string; failed: boolean }>();
  const [addingFallbackKey, setAddingFallbackKey] = useState<string | null>(null);
  const applying = useRef(false);
  const desktop = detectBridgeMode().mode === 'tauri';

  useEffect(() => {
    if (!desktop) return;
    let active = true;
    void listRoleRoutes()
      .then((records) => {
        if (active) setSavedRoutes((current) => current ?? records);
      })
      .catch((err) => {
        if (active) setMessage({ text: `无法读取全局角色路由: ${formatBridgeError(err)}`, failed: true });
      });
    return () => {
      active = false;
    };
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

    for (const route of committedRoutes) pushRow(route.studio_id, route.role_id, route);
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
  const allPoolList = [...pools].filter(Boolean);
  const options = allPoolList.map((value) => ({ value, label: humanizePoolId(value) }));
  const dirty = Object.keys(draft).length > 0;

  useEffect(() => {
    onDirtyChange?.(dirty);
  }, [dirty, onDirtyChange]);

  const editEntry = (key: string, nextPatch: DraftRouteEntry) => {
    setMessage(undefined);
    setDraft((current) => {
      const committed = rowByKey.get(key)?.committed;
      const merged: DraftRouteEntry = { ...current[key], ...nextPatch };
      if (merged.primary === committed?.primary_pool_id) delete merged.primary;
      if (
        merged.fallbacks &&
        committed?.fallback_pool_ids &&
        JSON.stringify(merged.fallbacks) === JSON.stringify(committed.fallback_pool_ids)
      ) {
        delete merged.fallbacks;
      }
      const next = { ...current };
      if (!merged.primary && !merged.fallbacks) delete next[key];
      else next[key] = merged;
      return next;
    });
  };

  const loadTier = (value: string) => {
    setTier(value);
    const profile = profiles.find((item) => item.id === value);
    if (!profile) return;
    for (const binding of profile.bindings) {
      if (!binding.primary_pool_id) continue;
      for (const row of rowsByRole.get(binding.role_id) ?? []) {
        editEntry(row.key, { primary: binding.primary_pool_id });
      }
    }
  };

  const apply = async () => {
    if (applying.current || !dirty) return;
    applying.current = true;
    setSaving(true);
    setMessage(undefined);
    try {
      const entries = Object.entries(draft);
      const results = await Promise.allSettled(
        entries.map(async ([key, patch]) => {
          const row = rowByKey.get(key);
          if (!row) return;
          const primaryPool = patch.primary ?? row.committed?.primary_pool_id ?? '';
          const fallbackPools = patch.fallbacks ?? row.committed?.fallback_pool_ids ?? [];
          if (!primaryPool) return;
          await onChangeRoute(row.roleId, primaryPool, row.studioId, fallbackPools);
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
          // Keep optimistic parent state.
        }
      }
      setDraft(Object.fromEntries(entries.filter(([key]) => !applied.has(key))));
      if (applied.size > 0) onChange();
      setMessage(
        applied.size === entries.length
          ? { text: '已应用到全局', failed: false }
          : { text: '部分路由尚未确认保存，可重试剩余草稿', failed: true },
      );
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
        <span className="gate-caption">修改主池与有序备用池顺序，确认后统一应用到全局</span>
        <div className="inline-form">
          {dirty && <span className="status-chip is-draft" role="status">有未应用的草稿</span>}
          <button
            type="button"
            className="btn-ghost"
            disabled={saving || (!dirty && !tier)}
            onClick={() => {
              setDraft({});
              setTier('');
              setMessage(undefined);
            }}
          >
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
          <p className="gate-caption">选择档位可查看参考模型，并将档位推荐的主池填入草稿。</p>
        </div>
        <DarkroomSelect
          ariaLabel="档位试算"
          value={tier}
          placeholder="选择参考档位"
          options={[
            { value: '', label: '选择参考档位' },
            ...profiles.map((profile) => ({
              value: profile.id,
              label: humanizeTier(profile.id, true) || profile.display_name,
            })),
          ]}
          disabled={saving || profiles.length === 0}
          onChange={loadTier}
        />
      </div>

      {rows.length === 0 && <p className="dim">暂无可分配的角色</p>}

      {rows.length > 0 && (
        <section aria-label="角色路由" className="settings-group">
          {rows.map((row) => {
            const committed = row.committed;
            const d = draft[row.key];
            const primary = d?.primary ?? committed?.primary_pool_id ?? '';
            const fallbacks = (d?.fallbacks ?? committed?.fallback_pool_ids ?? []).filter(
              (p) => p !== primary,
            );
            const model = tierBindings.get(row.roleId)?.model;
            const showStudioBadge = duplicateRoles.has(row.roleId);
            const studioLabel = humanizeStudioLabel(row.studioId);
            const isModified = row.key in draft;
            const candidateFallbacks = allPoolList.filter(
              (p) => p !== primary && !fallbacks.includes(p),
            );

            const moveFallback = (idx: number, delta: -1 | 1) => {
              const target = idx + delta;
              if (target < 0 || target >= fallbacks.length) return;
              const next = [...fallbacks];
              const [item] = next.splice(idx, 1);
              next.splice(target, 0, item!);
              editEntry(row.key, { fallbacks: next });
            };

            return (
              <div className="ops-line is-routing-row" key={row.key}>
                <div className="routing-row-main">
                  <div className="routing-row-head">
                    <span>
                      {row.title}
                      {showStudioBadge && <small className="dim"> · {studioLabel}</small>}
                    </span>
                    {isModified && <span className="status-chip is-draft">已修改</span>}
                    {isModified && (
                      <button
                        type="button"
                        className="btn-ghost is-compact"
                        onClick={() =>
                          setDraft((prev) => {
                            const next = { ...prev };
                            delete next[row.key];
                            return next;
                          })
                        }
                      >
                        还原
                      </button>
                    )}
                  </div>
                  {model && <small className="dim">档位参考模型 · {model}</small>}

                  <div className="fallback-chain">
                    <span className="dim" style={{ fontSize: 11 }}>有序备用池：</span>
                    {fallbacks.map((fb, idx) => (
                      <span className="fallback-chip" key={fb}>
                        <span>{humanizePoolId(fb)}</span>
                        <button
                          type="button"
                          className="hit-24"
                          disabled={idx === 0}
                          aria-label={`上移 ${humanizePoolId(fb)}`}
                          title="优先使用"
                          onClick={() => moveFallback(idx, -1)}
                        >
                          <ArrowUpIcon size={12} />
                        </button>
                        <button
                          type="button"
                          className="hit-24"
                          disabled={idx === fallbacks.length - 1}
                          aria-label={`下移 ${humanizePoolId(fb)}`}
                          title="延后降级"
                          onClick={() => moveFallback(idx, 1)}
                        >
                          <ArrowDownIcon size={12} />
                        </button>
                        <button
                          type="button"
                          className="hit-24"
                          aria-label={`移除 ${humanizePoolId(fb)}`}
                          title="移除备用池"
                          onClick={() =>
                            editEntry(row.key, {
                              fallbacks: fallbacks.filter((p) => p !== fb),
                            })
                          }
                        >
                          <CloseIcon size={11} />
                        </button>
                      </span>
                    ))}
                    {candidateFallbacks.length > 0 && (
                      addingFallbackKey === row.key ? (
                        <div className="seg-pills">
                          {candidateFallbacks.map((poolId) => (
                            <button
                              key={poolId}
                              type="button"
                              className="btn-inst is-compact"
                              onClick={() => {
                                editEntry(row.key, { fallbacks: [...fallbacks, poolId] });
                                setAddingFallbackKey(null);
                              }}
                            >
                              + {humanizePoolId(poolId)}
                            </button>
                          ))}
                          <button
                            type="button"
                            className="btn-ghost is-compact"
                            onClick={() => setAddingFallbackKey(null)}
                          >
                            取消
                          </button>
                        </div>
                      ) : (
                        <button
                          type="button"
                          className="btn-ghost is-compact"
                          onClick={() => setAddingFallbackKey(row.key)}
                        >
                          + 添加备用池
                        </button>
                      )
                    )}
                  </div>
                </div>

                <DarkroomSelect
                  ariaLabel={`${row.title}${showStudioBadge ? ` (${studioLabel})` : ''}的主引擎池`}
                  value={primary}
                  placeholder="选择主引擎池"
                  options={options}
                  disabled={saving || options.length === 0}
                  onChange={(poolId) => editEntry(row.key, { primary: poolId })}
                />
              </div>
            );
          })}
        </section>
      )}
    </div>
  );
}
