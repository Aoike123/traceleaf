import { useEffect, useMemo, useState } from 'react';
import { useOptionalKernelSession } from '../../app/contexts/KernelSessionContext.tsx';
import { useOptionalOperationsCatalog } from '../../app/contexts/OperationsCatalogContext.tsx';
import { useOptionalShellNavigation } from '../../app/contexts/ShellNavigationContext.tsx';
import {
  resolveMethodComboBindingFallback,
} from '../../app/hooks/trackResolution.ts';
import { useStudioDescriptors } from '../../app/WorkspaceViewRegistry.tsx';
import type { MethodVersion, RolloutAction, UnifiedMethod, VideoProjectEntry } from '../../contracts/os.ts';
import { detectBridgeMode, resolveAttentionItem } from '../../lib/bridge/core.ts';
import {
  bindProjectMethod,
  deleteUnifiedMethod,
  getProjectMethodBinding,
  upsertUnifiedMethod,
  type ProjectMethodBinding,
  type UpsertUnifiedMethodRequest,
} from '../../lib/bridge/platform.ts';
import { requestMethodChange } from '../../lib/bridge/playbooks.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import { PlaybookSteps } from '../../shell/PlaybookSteps.tsx';
import { LegacySkillsDrawer } from './LegacySkillsDrawer.tsx';
import { MethodForm } from './MethodForm.tsx';
import { buildScopeOptions, methodSummary, newestVersion, scopeLabel } from './methodFields.ts';
import '/src/stages/workshop/workshop.css';

export interface WorkshopStageProps {
  methods: UnifiedMethod[];
  videoProjects: VideoProjectEntry[];
  activeVideoProjectId: string;
  onChange: () => void;
  onDirtyChange?: (dirty: boolean) => void;
}

type MethodChanges = ReadonlyMap<string, UnifiedMethod | null>;

const methodFilters = [
  { value: '', label: '全部做法' },
  { value: 'canary', label: '试运行中' },
  { value: 'pending', label: '待审批' },
];

function mergeMethods(methods: UnifiedMethod[], changes: MethodChanges, connected: boolean) {
  const merged = new Map(methods.map((method) => [method.id, method]));
  for (const [id, change] of changes) {
    const listed = merged.get(id);
    if (!change) merged.delete(id);
    else if (!listed || !connected || newestVersion(listed) < newestVersion(change)) merged.set(id, change);
  }
  return [...merged.values()];
}

export function WorkshopStage({ methods, videoProjects, activeVideoProjectId, onChange, onDirtyChange }: WorkshopStageProps) {
  const ops = useOptionalOperationsCatalog();
  const kernelConnected = ops ? ops.bridge.kernelConnected : detectBridgeMode().kernelConnected;
  const shellNav = useOptionalShellNavigation();
  const session = useOptionalKernelSession();
  const registeredStudios = useStudioDescriptors();
  const studioDescriptors = ops?.studioDescriptors;
  const moduleFilters = useMemo(
    () => [{ value: '', label: '全部模块' }, ...buildScopeOptions(studioDescriptors, registeredStudios)],
    [registeredStudios, studioDescriptors],
  );
  const [changes, setChanges] = useState<MethodChanges>(() => new Map());
  const [search, setSearch] = useState('');
  const [scope, setScope] = useState('');
  const [filter, setFilter] = useState('');
  const [selectedId, setSelectedId] = useState('');
  const [versionNumber, setVersionNumber] = useState<number | null>(null);
  const [editor, setEditor] = useState<'new' | 'edit' | null>(null);
  const [formDirty, setFormDirty] = useState(false);
  const [pendingSwitchAction, setPendingSwitchAction] = useState<(() => void) | null>(null);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [legacyOpen, setLegacyOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [message, setMessage] = useState<{ text: string; error?: boolean } | null>(null);
  const [projectChoice, setProjectChoice] = useState('');
  const [binding, setBinding] = useState<ProjectMethodBinding | null>(null);
  const [bindingError, setBindingError] = useState('');
  const [bindingReload, setBindingReload] = useState(0);

  const catalog = mergeMethods(methods, changes, kernelConnected);
  const needle = search.trim().toLowerCase();
  const items = catalog.filter((method) =>
    (!scope || method.scope === scope)
      && (filter !== 'canary' || method.canary)
      && (filter !== 'pending' || method.pending_change)
      && [method.title, methodSummary(method.versions.find((version) => version.version === method.active_version))]
        .join(' ').toLowerCase().includes(needle),
  );
  const selected = items.find((method) => method.id === selectedId) ?? items[0];
  const activeVersion = selected?.versions.find((version) => version.version === selected.active_version);
  const version = selected?.versions.find((item) => item.version === versionNumber) ?? activeVersion;
  const workspaceOptions = videoProjects.map((project) => ({ value: project.workspaceId || project.id, label: project.label }));
  const activeProject = videoProjects.find((project) => project.id === activeVideoProjectId || project.workspaceId === activeVideoProjectId);
  const workspaceId = workspaceOptions.some((project) => project.value === projectChoice)
    ? projectChoice
    : activeProject?.workspaceId || activeProject?.id || workspaceOptions[0]?.value || '';
  const currentBinding = binding?.workspace_id === workspaceId ? binding : null;
  const boundMethod = catalog.find((method) => method.id === currentBinding?.method_id);

  const pendingVersionAttention = useMemo(() => {
    if (!selected?.pending_change || !ops?.pendingItems) return null;
    return (
      ops.pendingItems.find(
        (item) =>
          item.status === 'pending' &&
          !ops.resolvedApprovals[item.id] &&
          item.payload_json?.gate === 'sop' &&
          item.payload_json?.method_id === selected.id,
      ) ?? null
    );
  }, [ops?.pendingItems, ops?.resolvedApprovals, selected]);

  const comboResolution = useMemo(() => {
    if (!selected || !ops) {
      return {
        entries: [],
        selectedHubId: null as string | null,
        selectedHubName: null as string | null,
        fallbackReason: null as string | null,
      };
    }
    const res = resolveMethodComboBindingFallback(
      ops.methodComboBindings,
      selected.id,
      ops.comboHubs,
    );
    const entries = res.ranked.map((item) => ({
      binding: item.binding,
      hub: item.hub,
      rank: item.rank,
      isActiveEffective: res.selected?.binding.combo_hub_id === item.binding.combo_hub_id,
    }));
    return {
      entries,
      selectedHubId: res.selected?.hub?.id ?? null,
      selectedHubName: res.selected?.hub?.name ?? null,
      fallbackReason: res.fallbackReason,
    };
  }, [ops, selected]);
  const boundComboHubs = comboResolution.entries;

  useEffect(() => {
    onDirtyChange?.(Boolean(editor && formDirty));
  }, [editor, formDirty, onDirtyChange]);

  useEffect(() => {
    if (!shellNav) return;
    const link = shellNav.deepLinkTarget;
    if (!link?.methodId) return;
    if (catalog.some((m) => m.id === link.methodId)) {
      setSelectedId(link.methodId);
      setVersionNumber(link.methodVersion ?? null);
      setScope('');
      setFilter('');
      setSearch('');
      shellNav.setDeepLinkTarget(null);
    }
  }, [catalog, shellNav]);

  useEffect(() => {
    if (!kernelConnected) return;
    setChanges((current) => {
      const remaining = new Map(current);
      for (const [id, saved] of current) {
        const listed = methods.find((method) => method.id === id);
        if ((!saved && !listed) || (saved && listed && newestVersion(listed) >= newestVersion(saved))) {
          remaining.delete(id);
        }
      }
      return remaining.size === current.size ? current : remaining;
    });
  }, [kernelConnected, methods, changes]);

  useEffect(() => {
    setBinding(null);
    setBindingError('');
    if (!workspaceId) return;
    let current = true;
    void getProjectMethodBinding(workspaceId)
      .then((result) => { if (current) setBinding(result); })
      .catch((error) => { if (current) setBindingError(String(error)); });
    return () => { current = false; };
  }, [workspaceId, bindingReload]);

  function remember(id: string, method: UnifiedMethod | null) {
    setChanges((prev) => new Map(prev).set(id, method));
  }

  function runWithUnsavedGuard(action: () => void) {
    if (editor && formDirty) {
      setPendingSwitchAction(() => action);
      return;
    }
    setEditor(null);
    setFormDirty(false);
    action();
  }

  async function save(request: UpsertUnifiedMethodRequest) {
    setBusy(true);
    setMessage(null);
    try {
      let method = await upsertUnifiedMethod(request);
      if (!kernelConnected) {
        const previous = catalog.find((item) => item.id === method.id);
        const returned = method.versions.find((item) => item.version === method.active_version);
        if (returned) {
          const nextVersion = previous ? newestVersion(previous) + 1 : method.active_version;
          method = {
            ...method,
            scope: request.scope as UnifiedMethod['scope'],
            active_version: nextVersion,
            versions: [...(previous?.versions ?? []), {
              ...returned, version: nextVersion, summary: request.summary,
            } as MethodVersion],
          };
        }
      }
      remember(method.id, method);
      setScope('');
      setFilter('');
      setSearch('');
      setSelectedId(method.id);
      setVersionNumber(null);
      setEditor(null);
      setFormDirty(false);
      setPendingSwitchAction(null);
      setMessage({ text: request.id ? '已保存新版本' : '已新建做法' });
      onChange();
    } finally {
      setBusy(false);
    }
  }

  async function mutate(operation: () => Promise<string>) {
    setBusy(true);
    setMessage(null);
    try {
      setMessage({ text: await operation() });
      onChange();
    } catch (error) {
      setMessage({ text: String(error), error: true });
    } finally {
      setBusy(false);
    }
  }

  const remove = (method: UnifiedMethod) => mutate(async () => {
    await deleteUnifiedMethod(method.id);
    remember(method.id, null);
    setSelectedId('');
    setVersionNumber(null);
    setConfirmDelete(false);
    return '做法已移除';
  });

  const bind = (id: string | null) => mutate(async () => {
    const nextBinding = session?.actions.handleBindProjectMethod
      ? await session.actions.handleBindProjectMethod(workspaceId, id)
      : await bindProjectMethod(workspaceId, id);
    setBinding(nextBinding);
    ops?.setProjectMethodBindings((prev) => ({
      ...prev,
      [nextBinding.workspace_id]: nextBinding.method_id ?? null,
    }));
    return id ? '已绑定到项目' : '已解除项目绑定';
  });

  const review = (method: UnifiedMethod, action: RolloutAction, number: number) => mutate(async () => {
    await requestMethodChange(method.id, action, number);
    return '版本变更已提交审批';
  });

  const approvePendingChange = (approved: boolean) =>
    mutate(async () => {
      if (!pendingVersionAttention) {
        throw new Error('未找到对应的待审批队列记录');
      }
      const decision = approved ? '已批准做法版本变更' : '已驳回做法版本变更';
      const payload = { approved, gate: 'sop' };
      if (session?.actions.handleResolveApproval) {
        const res = await session.actions.handleResolveApproval(
          pendingVersionAttention.id,
          decision,
          payload,
        );
        if (!res.ok) throw new Error(res.error || '审批提交失败');
      } else {
        await resolveAttentionItem(pendingVersionAttention.id, {
          ...payload,
          decision,
          verified: true,
        });
      }
      return approved ? '已批准该版本变更生效' : '已驳回该版本变更申请';
    });

  return (
    <section className="space-view workshop-shell" data-testid="workshop-stage">
      <header className="workshop-topbar">
        <div className="workshop-actions">
          <DarkroomSelect ariaLabel="做法筛选" options={methodFilters} value={filter} onChange={setFilter} disabled={!!editor || busy || confirmDelete} />
          <DarkroomSelect ariaLabel="模块筛选" options={moduleFilters} value={scope} onChange={setScope} disabled={!!editor || busy || confirmDelete} />
          <input
            type="search"
            aria-label="搜索做法"
            placeholder="搜索做法"
            value={search}
            disabled={!!editor || busy || confirmDelete}
            onChange={(event) => setSearch(event.target.value)}
          />
        </div>
        <div className="workshop-actions">
          <button type="button" className="btn-inst" aria-expanded={legacyOpen} onClick={() => setLegacyOpen((open) => !open)}>
            旧 Skill 导入
          </button>
          <button
            type="button"
            className="btn-ink"
            disabled={busy}
            onClick={() =>
              runWithUnsavedGuard(() => {
                setEditor('new');
                setFormDirty(false);
                setConfirmDelete(false);
                setMessage(null);
              })
            }
          >
            + 新建做法
          </button>
        </div>
      </header>
      <div className="workshop-columns">
        <nav className="workshop-index" aria-label="做法目录">
          {items.map((method) => (
            <button
              type="button"
              key={method.id}
              className={`workshop-index-item${method.id === selected?.id && editor !== 'new' ? ' is-active' : ''}`}
              aria-current={method.id === selected?.id && editor !== 'new' ? true : undefined}
              disabled={busy}
              onClick={() =>
                runWithUnsavedGuard(() => {
                  setSelectedId(method.id);
                  setVersionNumber(null);
                  setConfirmDelete(false);
                  setMessage(null);
                })
              }
            >
              <span style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 6, width: '100%' }}>
                <strong className="ellipsis">{method.title}</strong>
                {method.canary && (
                  <span className="status-chip">试运行 v{method.canary.version}</span>
                )}
                {!method.canary && method.pending_change && (
                  <span className="status-chip">待审批</span>
                )}
              </span>
              <small>{scopeLabel(method.scope, studioDescriptors)} · 第 {method.active_version} 版</small>
            </button>
          ))}
          {!items.length && <p className="dim">当前筛选下没有做法。</p>}
        </nav>
        <div className="workshop-reader-scroll">
          <article className="workshop-reader-col">
            {pendingSwitchAction && (
              <div className="error-banner" role="alert">
                <span>当前有未保存的做法编辑，是否放弃草稿并切换？</span>
                <div className="action-row">
                  <button
                    type="button"
                    className="btn-danger"
                    onClick={() => {
                      const run = pendingSwitchAction;
                      setPendingSwitchAction(null);
                      setEditor(null);
                      setFormDirty(false);
                      run();
                    }}
                  >
                    放弃并切换
                  </button>
                  <button type="button" className="quiet-btn" onClick={() => setPendingSwitchAction(null)}>
                    继续编辑
                  </button>
                </div>
              </div>
            )}
            {message && <p className={message.error ? 'workshop-error' : 'workshop-status'} role={message.error ? 'alert' : 'status'}>{message.text}</p>}
            {editor ? (
              <MethodForm
                key={editor === 'new' ? 'new' : selected?.id}
                method={editor === 'edit' ? selected : undefined}
                version={editor === 'edit' ? version : undefined}
                studioDescriptors={studioDescriptors}
                busy={busy}
                onDirtyChange={() => setFormDirty(true)}
                onSave={save}
                onCancel={() => {
                  setEditor(null);
                  setFormDirty(false);
                  setPendingSwitchAction(null);
                }}
              />
            ) : selected ? (
              <>
                <header className="workshop-heading">
                  <div>
                    <h2>{selected.title}</h2>
                    <small className="dim">{scopeLabel(selected.scope, studioDescriptors)} · 第 {selected.active_version} 版生效中</small>
                  </div>
                  <div className="workshop-actions">
                    <button type="button" className="btn-inst" disabled={busy || confirmDelete} onClick={() => {
                      setEditor('edit');
                      setFormDirty(false);
                      setMessage(null);
                    }}>编辑做法</button>
                    <button type="button" className="btn-danger" disabled={busy || confirmDelete} onClick={() => setConfirmDelete(true)}>删除</button>
                  </div>
                </header>
                {confirmDelete && (
                  <div className="workshop-actions" role="group" aria-label="删除做法确认">
                    <span>移除「{selected.title}」？</span>
                    <button type="button" className="btn-danger" disabled={busy} onClick={() => void remove(selected)}>确认移除</button>
                    <button type="button" className="btn-inst" disabled={busy} onClick={() => setConfirmDelete(false)}>取消</button>
                  </div>
                )}
                <section className="workshop-reader-section" aria-label="版本">
                  <div className="workshop-actions">
                    <DarkroomSelect
                      ariaLabel="阅读版本"
                      options={selected.versions.map((item) => ({
                        value: String(item.version),
                        label: `第 ${item.version} 版${item.version === selected.active_version ? '（生效中）' : ''}`,
                      }))}
                      value={String(version?.version ?? '')}
                      onChange={(value) => setVersionNumber(Number(value))}
                      disabled={busy}
                    />
                    {version && version.version > selected.active_version && !selected.canary && !selected.pending_change && (
                      <button type="button" className="btn-inst" disabled={busy} onClick={() => void review(selected, 'canary', version.version)}>申请试运行</button>
                    )}
                    {version && !selected.pending_change && (version.version < selected.active_version || (version.version === selected.active_version && selected.canary)) && (
                      <button type="button" className="btn-inst" disabled={busy} onClick={() => void review(selected, 'rollback', version.version)}>申请回退</button>
                    )}
                  </div>
                  {selected.canary && <small className="dim">第 {selected.canary.version} 版试运行中，剩余 {selected.canary.remaining} 次</small>}
                  {selected.pending_change && (
                    <div className="inline-attention-card" style={{ marginTop: 8 }}>
                      <div className="inline-attention-head">
                        <span className="sdot is-warn" aria-hidden="true" />
                        <strong>
                          第 {selected.pending_change.version} 版
                          {selected.pending_change.action === 'rollback' ? '回退' : '试运行'}变更待审批
                        </strong>
                      </div>
                      {pendingVersionAttention ? (
                        <div className="action-row" style={{ marginTop: 8 }}>
                          <button
                            type="button"
                            className="btn-ink is-compact"
                            disabled={busy}
                            onClick={() => void approvePendingChange(true)}
                          >
                            批准{selected.pending_change.action === 'rollback' ? '回退' : '试运行'}
                          </button>
                          <button
                            type="button"
                            className="btn-ghost is-compact"
                            disabled={busy}
                            onClick={() => void approvePendingChange(false)}
                          >
                            驳回申请
                          </button>
                        </div>
                      ) : (
                        <small className="dim" style={{ display: 'block', marginTop: 4 }}>
                          已提交至待审批队列，等待审批记录同步。
                        </small>
                      )}
                    </div>
                  )}
                </section>
                {methodSummary(version) && <p className="workshop-summary">{methodSummary(version)}</p>}
                <section className="workshop-reader-section">
                  <h3>关联模型组合 Hub（推荐 / 备选 / 生效顺位）</h3>
                  {comboResolution.fallbackReason && (
                    <div className="composer-notice" style={{ marginBottom: 8 }}>
                      生效来源：{comboResolution.selectedHubName ?? '角色/全局兜底'}（{comboResolution.fallbackReason}）
                    </div>
                  )}
                  {boundComboHubs.length > 0 ? (
                    <ul className="workshop-gates">
                      {boundComboHubs.map(({ binding: b, hub, rank, isActiveEffective }) => (
                        <li key={`${b.method_id}:${b.combo_hub_id}`}>
                          <span style={{ display: 'inline-flex', alignItems: 'center', gap: 6 }}>
                            <span className="status-chip num">生效顺位 #{rank}</span>
                            <span className="attribution-pill">
                              {b.is_recommended ? '推荐' : '备选'}
                            </span>
                            <strong>{hub?.name ?? `${b.combo_hub_id}（已缺失）`}</strong>
                            {isActiveEffective && (
                              <span className="status-chip">当前生效</span>
                            )}
                            {!hub && (
                              <span className="attribution-pill">已跳过缺失组合</span>
                            )}
                          </span>
                          {session?.actions.handleLinkMethodComboHub && (
                            <button
                              type="button"
                              className="btn-ghost is-compact"
                              disabled={busy}
                              onClick={() =>
                                void mutate(async () => {
                                  await session.actions.handleLinkMethodComboHub(
                                    selected.id,
                                    b.combo_hub_id,
                                    { isRecommended: !b.is_recommended, sortOrder: b.sort_order },
                                  );
                                  return b.is_recommended ? '已设为备选组合' : '已设为推荐组合';
                                })
                              }
                            >
                              {b.is_recommended ? '转为备选' : '设为推荐'}
                            </button>
                          )}
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p className="dim">当前做法尚未绑定模型组合 Hub，将按员工默认或全局角色路由执行。</p>
                  )}
                </section>
                <section className="workshop-reader-section">
                  <h3>步骤链</h3>
                  {version?.steps.length ? <PlaybookSteps version={version} /> : <p className="dim">此版本暂无步骤。</p>}
                </section>
                <section className="workshop-reader-section">
                  <h3>阶段门禁</h3>
                  {version?.gates.length ? (
                    <ul className="workshop-gates">
                      {version.gates.map((gate) => (
                        <li key={gate.after_step}>
                          <strong>{version.steps.find((step) => step.id === gate.after_step)?.title ?? '阶段检查'}</strong>
                          <span className="dim">
                            {[...gate.programmatic_checks, gate.human_confirm ? '需人工确认' : '自动检查'].join(' · ')}
                          </span>
                        </li>
                      ))}
                    </ul>
                  ) : <p className="dim">此版本暂无门禁。</p>}
                </section>
              </>
            ) : <p className="dim">新建做法以记录步骤和门禁。</p>}
            {!editor && (
              <section className="workshop-reader-section">
                <h3>项目绑定</h3>
                <div className="workshop-actions">
                  <DarkroomSelect
                    ariaLabel="选择绑定项目"
                    placeholder="暂无视频项目"
                    options={workspaceOptions}
                    value={workspaceId}
                    onChange={setProjectChoice}
                    disabled={busy || !workspaceOptions.length}
                  />
                  {selected && selected.scope !== 'code' && (
                    <button
                      type="button"
                      className="btn-ink"
                      disabled={busy || !currentBinding || (
                        currentBinding.method_id === selected.id &&
                        (!kernelConnected || currentBinding.method_version === selected.active_version)
                      )}
                      onClick={() => void bind(selected.id)}
                    >
                      绑定生效版本
                    </button>
                  )}
                  {currentBinding?.method_id && (
                    <button type="button" className="btn-inst" disabled={busy} onClick={() => void bind(null)}>解除绑定</button>
                  )}
                </div>
                {bindingError ? (
                  <div className="workshop-actions">
                    <span className="workshop-error" role="alert">{bindingError}</span>
                    <button type="button" className="btn-inst" onClick={() => setBindingReload((n) => n + 1)}>重试</button>
                  </div>
                ) : currentBinding && (
                  <small className="dim">
                    {currentBinding.method_id ? `当前绑定：${boundMethod?.title ?? '已移除的做法'}` : '此项目尚未绑定做法'}
                    {kernelConnected && currentBinding.method_version != null && ` · 第 ${currentBinding.method_version} 版`}
                  </small>
                )}
              </section>
            )}
          </article>
        </div>
        {legacyOpen && <LegacySkillsDrawer onClose={() => setLegacyOpen(false)} onChange={onChange} />}
      </div>
    </section>
  );
}
