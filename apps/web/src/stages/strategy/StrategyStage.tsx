/**
 * Unified `做法与模型组合 Hub` Plugin Overlay:
 * - Tab 0 (`模型组合 Hub`): ComboHub CRUD + N:M `method_combo_bindings`
 * - Tab 1 (`角色分工与备用池`): RoleRoutingPanel with ordered `fallback_pool_ids`
 * - Tab 2 (`做法库`): WorkshopStage SOP editor & rollout
 * - Tab 3 (`执行护栏`): GuardrailsPanel
 */
import { useEffect, useId, useMemo, useRef, useState } from 'react';
import {
  rankMethodComboBindings,
  resolveMethodComboBindingFallback,
} from '../../app/hooks/trackResolution.ts';
import { useWorkbench } from '../../app/WorkbenchContext.tsx';
import type {
  ParamPriority,
  RoleProfile,
  RoleRoute,
  RoleViewData,
  StudioId,
} from '../../contracts/os.ts';
import { CloseIcon, PlusIcon } from '../../shell/Icons.tsx';
import { WorkshopStage } from '../workshop/WorkshopStage.tsx';
import { GuardrailsPanel } from './GuardrailsPanel.tsx';
import { RoleRoutingPanel } from './RoleRoutingPanel.tsx';

export function filterUnassignedMethodsForHub<
  T extends { id: string; title: string; summary?: string; scope?: string },
>(
  methods: ReadonlyArray<T>,
  assignedMethodIds: ReadonlySet<string>,
  searchQuery: string,
): T[] {
  const q = searchQuery.trim().toLowerCase();
  return methods.filter((m) => {
    if (assignedMethodIds.has(m.id)) return false;
    if (!q) return true;
    return `${m.title} ${m.summary ?? ''} ${m.scope ?? ''}`.toLowerCase().includes(q);
  });
}

export interface StrategyStageProps {
  profiles: RoleProfile[];
  error?: string;
  onChange: () => void;
  roles: RoleViewData[];
  routes: RoleRoute[];
  onChangeRoute: (
    roleId: string,
    poolId: string,
    studioId?: StudioId,
    fallbackPoolIds?: string[],
  ) => void | Promise<void>;
  poolOptions: string[];
}

const TABS = ['模型组合 Hub', '角色分工与备用池', '做法库', '全局执行护栏'] as const;

export function StrategyStage({
  profiles,
  routes,
  roles,
  poolOptions,
  onChangeRoute,
  onChange,
  error,
}: StrategyStageProps) {
  const wb = useWorkbench();
  const [tab, setTab] = useState(() => (wb.deepLinkTarget?.methodId ? 2 : 0));
  const [routingDirty, setRoutingDirty] = useState(false);
  const [workshopDirty, setWorkshopDirty] = useState(false);
  const [tabWarnOpen, setTabWarnOpen] = useState(false);
  const [pendingTab, setPendingTab] = useState<number | null>(null);
  const [pendingOverlayClose, setPendingOverlayClose] = useState(false);
  const id = useId();
  const tabs = useRef<(HTMLButtonElement | null)[]>([]);

  // ComboHub CRUD state
  const [creatingHub, setCreatingHub] = useState(false);
  const [hubName, setHubName] = useState('');
  const [hubDesc, setHubDesc] = useState('');
  const [hubPriority, setHubPriority] = useState<ParamPriority>('role');
  const [hubModel, setHubModel] = useState('');
  const [confirmDeleteHubId, setConfirmDeleteHubId] = useState<string | null>(null);
  const [hubBusy, setHubBusy] = useState(false);
  const [openPickerHubId, setOpenPickerHubId] = useState<string | null>(null);
  const [hubMethodSearch, setHubMethodSearch] = useState('');

  const hubDirty = creatingHub && Boolean(hubName.trim() || hubDesc.trim() || hubModel.trim());
  const hasUnsavedDraft =
    (tab === 0 && hubDirty) || (tab === 1 && routingDirty) || (tab === 2 && workshopDirty);

  useEffect(() => {
    if (wb.deepLinkTarget?.methodId) {
      setTab(2);
    }
  }, [wb.deepLinkTarget?.methodId]);

  useEffect(() => {
    return wb.registerOverlayExitGuard(() => {
      if (!hasUnsavedDraft) return true;
      setPendingOverlayClose(true);
      setPendingTab(null);
      setTabWarnOpen(true);
      return false;
    });
  }, [hasUnsavedDraft, wb.registerOverlayExitGuard]);

  const methodFallbackByMethod = useMemo(() => {
    const out = new Map<string, ReturnType<typeof resolveMethodComboBindingFallback>>();
    for (const method of wb.methodsData) {
      out.set(
        method.id,
        resolveMethodComboBindingFallback(wb.methodComboBindings, method.id, wb.comboHubs),
      );
    }
    return out;
  }, [wb.comboHubs, wb.methodComboBindings, wb.methodsData]);

  const bindingsByHub = useMemo(() => {
    const rankByMethod = new Map<string, Map<string, number>>();
    for (const m of wb.methodsData) {
      const sorted = rankMethodComboBindings(wb.methodComboBindings, m.id, wb.comboHubs);
      const rankMap = new Map<string, number>();
      sorted.forEach((item) => rankMap.set(item.binding.combo_hub_id, item.rank));
      rankByMethod.set(m.id, rankMap);
    }

    const map = new Map<
      string,
      Array<{
        methodId: string;
        title: string;
        recommended: boolean;
        sortOrder: number;
        rank: number;
        isActiveEffective: boolean;
        fallbackReason: string | null;
      }>
    >();
    for (const b of wb.methodComboBindings) {
      const m = wb.methodsData.find((item) => item.id === b.method_id);
      const fb = methodFallbackByMethod.get(b.method_id);
      const list = map.get(b.combo_hub_id) ?? [];
      const rank = rankByMethod.get(b.method_id)?.get(b.combo_hub_id) ?? list.length + 1;
      const isSelected = fb?.selected?.binding.combo_hub_id === b.combo_hub_id;
      list.push({
        methodId: b.method_id,
        title: m?.title ?? b.method_id,
        recommended: b.is_recommended,
        sortOrder: b.sort_order,
        rank,
        isActiveEffective: isSelected,
        fallbackReason: isSelected ? fb?.fallbackReason ?? null : null,
      });
      map.set(b.combo_hub_id, list);
    }
    return map;
  }, [methodFallbackByMethod, wb.comboHubs, wb.methodComboBindings, wb.methodsData]);

  const requestTab = (next: number) => {
    if (next === tab) return;
    if (hasUnsavedDraft) {
      setPendingOverlayClose(false);
      setPendingTab(next);
      setTabWarnOpen(true);
      return;
    }
    setPendingOverlayClose(false);
    setPendingTab(null);
    setTabWarnOpen(false);
    setTab(next);
  };

  const submitCreateHub = async () => {
    const trimmed = hubName.trim();
    if (!trimmed || hubBusy) return;
    setHubBusy(true);
    try {
      await wb.actions.handleUpsertComboHub({
        name: trimmed,
        description: hubDesc.trim(),
        param_priority: hubPriority,
        primary_track: {
          track: 'adaptive',
          pool_chain: poolOptions.slice(0, 2),
          model: hubModel.trim() || wb.availableModels[0] || null,
          reasoning_effort: 'high',
        },
      });
      setHubName('');
      setHubDesc('');
      setHubModel('');
      setCreatingHub(false);
    } finally {
      setHubBusy(false);
    }
  };

  return (
    <section className="space-view" data-testid="strategy-stage">
      <div className="stage-tabs" role="tablist" aria-label="做法与模型组合 Hub">
        {TABS.map((label, index) => (
          <button
            key={label}
            id={`${id}-tab-${index}`}
            ref={(element) => {
              tabs.current[index] = element;
            }}
            type="button"
            className="tab"
            role="tab"
            tabIndex={tab === index ? 0 : -1}
            aria-selected={tab === index}
            aria-controls={`${id}-panel-${index}`}
            onClick={() => requestTab(index)}
            onKeyDown={(event) => {
              let next: number;
              switch (event.key) {
                case 'ArrowLeft':
                  next = (index - 1 + TABS.length) % TABS.length;
                  break;
                case 'ArrowRight':
                  next = (index + 1) % TABS.length;
                  break;
                case 'Home':
                  next = 0;
                  break;
                case 'End':
                  next = TABS.length - 1;
                  break;
                default:
                  return;
              }
              event.preventDefault();
              requestTab(next);
              tabs.current[next]?.focus();
            }}
          >
            {label}
          </button>
        ))}
      </div>

      {tabWarnOpen && (
        <div className="error-banner" role="alert" style={{ margin: '8px 18px 0' }}>
          <span>
            {pendingOverlayClose
              ? '当前有未保存的编辑草稿，确认放弃并离开当前面板吗？'
              : '当前页面有未保存的草稿，切换标签页将不会自动应用这些修改。'}
          </span>
          <div className="action-row">
            <button
              type="button"
              className="btn-inst is-compact"
              onClick={() => {
                setTabWarnOpen(false);
                setPendingTab(null);
                setPendingOverlayClose(false);
                wb.cancelPendingNavigation?.();
              }}
            >
              留在此页
            </button>
            <button
              type="button"
              className="btn-ghost is-compact"
              onClick={() => {
                const closeOverlay = pendingOverlayClose;
                const target = pendingTab;
                setTabWarnOpen(false);
                setPendingTab(null);
                setPendingOverlayClose(false);
                setRoutingDirty(false);
                setWorkshopDirty(false);
                setCreatingHub(false);
                if (closeOverlay) {
                  wb.setActiveOverlay(null);
                  wb.flushPendingNavigation?.();
                } else if (target !== null) {
                  setTab(target);
                }
              }}
            >
              {pendingOverlayClose ? '放弃并离开' : '仍然切换'}
            </button>
          </div>
        </div>
      )}

      <div
        className="detail-scroll"
        role="tabpanel"
        aria-labelledby={`${id}-tab-0`}
        id={`${id}-panel-0`}
        hidden={tab !== 0}
      >
        <div className="detail-stream-col">
          <div className="stage-toolbar">
            <span className="gate-caption">
              管理对话模型组合 Hub，并将其挂载到常用标准做法上作为推荐或备选组合
            </span>
            <button
              type="button"
              className="btn-ink"
              onClick={() => setCreatingHub((v) => !v)}
            >
              <PlusIcon size={13} />
              <span>新建组合 Hub</span>
            </button>
          </div>

          {creatingHub && (
            <section className="stage-section org-form-card">
              <div className="org-form-grid">
                <label className="form-field">
                  <span className="form-label">组合名称</span>
                  <input
                    className="text-input"
                    value={hubName}
                    placeholder="例如：代码高稳主力组合"
                    onChange={(e) => setHubName(e.target.value)}
                  />
                </label>
                <label className="form-field">
                  <span className="form-label">首选模型</span>
                  <input
                    className="text-input"
                    value={hubModel}
                    placeholder={wb.availableModels[0] ?? '自动匹配引擎模型'}
                    onChange={(e) => setHubModel(e.target.value)}
                  />
                </label>
                <label className="form-field">
                  <span className="form-label">组合描述</span>
                  <input
                    className="text-input"
                    value={hubDesc}
                    placeholder="可选，描述适用场景或降级偏好"
                    onChange={(e) => setHubDesc(e.target.value)}
                  />
                </label>
                <label className="form-field">
                  <span className="form-label">参数覆盖优先级</span>
                  <div className="seg-pills">
                    {(
                      [
                        ['role', '按角色槽位'],
                        ['panel', '按底栏面板'],
                        ['call', '按单次调用'],
                      ] as Array<[ParamPriority, string]>
                    ).map(([val, lbl]) => (
                      <button
                        key={val}
                        type="button"
                        className="btn-inst is-compact"
                        aria-pressed={hubPriority === val}
                        onClick={() => setHubPriority(val)}
                      >
                        {lbl}
                      </button>
                    ))}
                  </div>
                </label>
              </div>
              <div className="action-row" style={{ justifyContent: 'flex-end', marginTop: 12 }}>
                <button
                  type="button"
                  className="btn-ghost"
                  onClick={() => setCreatingHub(false)}
                >
                  取消
                </button>
                <button
                  type="button"
                  className="btn-ink"
                  disabled={!hubName.trim() || hubBusy}
                  onClick={() => void submitCreateHub()}
                >
                  创建组合
                </button>
              </div>
            </section>
          )}

          <div className="combo-hub-list">
            {wb.comboHubs.length === 0 && (
              <div className="all-clear-line">
                <span>尚未创建模型组合 Hub，可点击右上角「新建组合 Hub」快速配置。</span>
              </div>
            )}
            {wb.comboHubs.map((hub) => {
              const linkedMethods = [...(bindingsByHub.get(hub.id) ?? [])].sort(
                (a, b) => a.rank - b.rank || a.sortOrder - b.sortOrder,
              );
              const linkedMethodIds = new Set(linkedMethods.map((m) => m.methodId));
              const pickerOpen = openPickerHubId === hub.id;
              const availableMethods = filterUnassignedMethodsForHub(
                wb.methodsData,
                linkedMethodIds,
                pickerOpen ? hubMethodSearch : '',
              );
              const trackSummary = hub.primary_track
                ? hub.primary_track.track === 'adaptive'
                  ? `自适应 · ${hub.primary_track.model ?? '默认'}`
                  : `${hub.primary_track.track} · ${hub.primary_track.model ?? '默认'}`
                : '按角色默认';

              return (
                <section className="stage-section combo-hub-card" key={hub.id}>
                  <div className="combo-hub-head">
                    <div>
                      <div style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
                        <strong>{hub.name}</strong>
                        {hub.is_builtin && <span className="status-chip">内置</span>}
                        <span className="dim num" style={{ fontSize: 11.5 }}>{trackSummary}</span>
                      </div>
                      {hub.description && (
                        <p className="dim" style={{ fontSize: 12, marginTop: 2 }}>{hub.description}</p>
                      )}
                    </div>
                    {!hub.is_builtin && (
                      confirmDeleteHubId === hub.id ? (
                        <div className="inline-confirm">
                          <button
                            type="button"
                            className="btn-danger is-compact"
                            onClick={() => {
                              void wb.actions.handleDeleteComboHub(hub.id);
                              setConfirmDeleteHubId(null);
                            }}
                          >
                            确认删除
                          </button>
                          <button
                            type="button"
                            className="btn-ghost is-compact"
                            onClick={() => setConfirmDeleteHubId(null)}
                          >
                            取消
                          </button>
                        </div>
                      ) : (
                        <button
                          type="button"
                          className="btn-ghost is-compact"
                          onClick={() => setConfirmDeleteHubId(hub.id)}
                        >
                          删除
                        </button>
                      )
                    )}
                  </div>

                  <div className="combo-hub-bindings">
                    <div className="combo-hub-bindings-head">
                      <span className="dim" style={{ fontSize: 11.5 }}>
                        已关联做法（{linkedMethods.length}）
                      </span>
                      <button
                        type="button"
                        className="btn-inst is-compact"
                        aria-expanded={pickerOpen}
                        onClick={() => {
                          setHubMethodSearch('');
                          setOpenPickerHubId((prev) => (prev === hub.id ? null : hub.id));
                        }}
                      >
                        <PlusIcon size={11} />
                        <span>{pickerOpen ? '收起选择器' : '添加关联做法'}</span>
                      </button>
                    </div>

                    {linkedMethods.length === 0 ? (
                      <p className="dim combo-hub-empty">
                        暂未关联做法，点击右上角「添加关联做法」搜索挂载。
                      </p>
                    ) : (
                      <div className="combo-hub-assigned-list">
                        {linkedMethods.map((binding) => (
                          <div className="combo-hub-assigned-row" key={binding.methodId}>
                            <div className="combo-hub-assigned-meta">
                              <strong>{binding.title}</strong>
                              <span className="dim num">
                                {binding.recommended ? '推荐' : '备选'} · 生效顺位 #{binding.rank}
                                {binding.isActiveEffective
                                  ? wb.lang === 'en'
                                    ? ' · Method default'
                                    : ' · 做法默认组合'
                                  : ''}
                                {binding.fallbackReason ? ` (${binding.fallbackReason})` : ''}
                              </span>
                            </div>
                            <div className="action-row">
                              <button
                                type="button"
                                className="btn-ghost is-compact"
                                title={binding.recommended ? '切换为备选组合' : '设为推荐组合'}
                                onClick={() =>
                                  void wb.actions.handleLinkMethodComboHub(binding.methodId, hub.id, {
                                    isRecommended: !binding.recommended,
                                    sortOrder: binding.sortOrder,
                                  })
                                }
                              >
                                {binding.recommended ? '转备选' : '设推荐'}
                              </button>
                              <button
                                type="button"
                                className="icon-btn"
                                aria-label={`移除关联做法 ${binding.title}`}
                                title={`移除关联做法 ${binding.title}`}
                                onClick={() =>
                                  void wb.actions.handleLinkMethodComboHub(binding.methodId, hub.id, {
                                    isRecommended: binding.recommended,
                                    sortOrder: binding.sortOrder,
                                    unlink: true,
                                  })
                                }
                              >
                                <CloseIcon size={11} />
                              </button>
                            </div>
                          </div>
                        ))}
                      </div>
                    )}

                    {pickerOpen && (
                      <div className="combo-hub-picker">
                        <input
                          type="search"
                          className="dk-input"
                          aria-label={`搜索可添加至 ${hub.name} 的做法`}
                          placeholder="搜索做法名称或适用范围…"
                          value={hubMethodSearch}
                          onChange={(e) => setHubMethodSearch(e.target.value)}
                        />
                        <div className="combo-hub-picker-list">
                          {availableMethods.length === 0 ? (
                            <span className="dim" style={{ fontSize: 11.5 }}>
                              {wb.methodsData.length === linkedMethods.length
                                ? '全部做法已关联到此组合 Hub'
                                : '没有匹配的可添加做法'}
                            </span>
                          ) : (
                            availableMethods.map((method) => {
                              const methodBindingCount = wb.methodComboBindings.filter(
                                (b) => b.method_id === method.id,
                              ).length;
                              return (
                                <button
                                  key={method.id}
                                  type="button"
                                  className="combo-hub-picker-item"
                                  onClick={() => {
                                    void wb.actions.handleLinkMethodComboHub(method.id, hub.id, {
                                      isRecommended: true,
                                      sortOrder: methodBindingCount + 1,
                                      unlink: false,
                                    });
                                  }}
                                >
                                  <span className="ellipsis">{method.title}</span>
                                  <span className="dim">+ 关联</span>
                                </button>
                              );
                            })
                          )}
                        </div>
                      </div>
                    )}
                  </div>
                </section>
              );
            })}
          </div>
        </div>
      </div>

      <div
        className="detail-scroll"
        role="tabpanel"
        aria-labelledby={`${id}-tab-1`}
        id={`${id}-panel-1`}
        hidden={tab !== 1}
      >
        <RoleRoutingPanel
          profiles={profiles}
          routes={routes}
          roles={roles}
          poolOptions={poolOptions}
          onChangeRoute={onChangeRoute}
          onChange={onChange}
          error={error}
          onDirtyChange={setRoutingDirty}
        />
      </div>

      <div
        className="detail-scroll"
        role="tabpanel"
        aria-labelledby={`${id}-tab-2`}
        id={`${id}-panel-2`}
        hidden={tab !== 2}
      >
        <WorkshopStage
          methods={wb.methodsData}
          videoProjects={wb.videoProjects}
          activeVideoProjectId={wb.activeVideoProjectId}
          onChange={wb.refreshOperations}
          onDirtyChange={setWorkshopDirty}
        />
      </div>

      <div
        className="detail-scroll"
        role="tabpanel"
        aria-labelledby={`${id}-tab-3`}
        id={`${id}-panel-3`}
        hidden={tab !== 3}
      >
        <GuardrailsPanel active={tab === 3} />
      </div>
    </section>
  );
}
