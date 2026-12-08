/**
 * Department & Digital Employee Switcher Overlay (`部门/员工切换` plugin):
 * - Tree/group view of departments and digital employees with active highlight & status dot
 * - Direct click switches active employee & mounts its `code` / `video` viewport
 * - Full `+ 新建部门`, `+ 新建员工`, edit & inline 2-step delete confirmation
 */
import { useEffect, useMemo, useRef, useState, type KeyboardEvent as ReactKeyboardEvent } from 'react';
import { useEscapeLayer, useOptionalShellNavigation } from '../../app/contexts/ShellNavigationContext.tsx';
import { useWorkbench } from '../../app/WorkbenchContext.tsx';
import type { EmployeeViewKind } from '../../contracts/os.ts';
import { humanizeRoleId } from '../../lib/humanize.ts';
import { scopeLabel } from '../workshop/methodFields.ts';
import { BotIcon, FolderIcon, MoreHorizontalIcon, PlayFrameIcon, PlusIcon } from '../../shell/Icons.tsx';

import { useStudioDescriptors } from '../../app/WorkspaceViewRegistry.tsx';

export function OrgSwitchDrawer() {
  const wb = useWorkbench();
  const hasShellNav = Boolean(useOptionalShellNavigation());
  const registeredStudios = useStudioDescriptors();
  const studioOptions = useMemo(() => {
    const map = new Map<string, { id: string; label: string; defaultRoleId: string }>();
    for (const s of wb.studioDescriptors) {
      map.set(s.id, {
        id: s.id,
        label: s.capabilities.label_zh || s.label || s.id,
        defaultRoleId:
          s.capabilities.default_role_id ||
          (s.id === 'video' ? 'video_director' : s.id === 'code' ? 'rust_architect' : `${s.id}_lead`),
      });
    }
    for (const reg of registeredStudios) {
      const existing = map.get(reg.id);
      if (!existing) {
        map.set(reg.id, {
          id: reg.id,
          label: reg.labelZh || reg.labelEn || reg.id,
          defaultRoleId:
            reg.defaultRoleId ||
            (reg.id === 'video' ? 'video_director' : reg.id === 'code' ? 'rust_architect' : `${reg.id}_lead`),
        });
      }
    }
    if (map.size === 0) {
      map.set('code', { id: 'code', label: '研发代码区', defaultRoleId: 'rust_architect' });
      map.set('video', { id: 'video', label: '视频制作区', defaultRoleId: 'video_director' });
    }
    return Array.from(map.values());
  }, [registeredStudios, wb.studioDescriptors]);

  const [creatingDept, setCreatingDept] = useState(false);
  const [deptName, setDeptName] = useState('');
  const [deptDesc, setDeptDesc] = useState('');

  const [creatingEmpDeptId, setCreatingEmpDeptId] = useState<string | null>(null);
  const [empName, setEmpName] = useState('');
  const [empRoleId, setEmpRoleId] = useState('rust_architect');
  const [empViewKind, setEmpViewKind] = useState<EmployeeViewKind>('code');
  const [empMethodId, setEmpMethodId] = useState<string>('');
  const [empComboHubId, setEmpComboHubId] = useState<string>('');
  const [hubSearch, setHubSearch] = useState('');
  const [methodSearch, setMethodSearch] = useState('');
  const [empPersona, setEmpPersona] = useState('');

  const [confirmDeleteDeptId, setConfirmDeleteDeptId] = useState<string | null>(null);
  const [openMenuEmpId, setOpenMenuEmpId] = useState<string | null>(null);
  const [confirmDeleteEmpId, setConfirmDeleteEmpId] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [orgError, setOrgError] = useState('');
  const menuRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const menuBtnRefs = useRef<Map<string, HTMLButtonElement>>(new Map());

  useEscapeLayer(
    2,
    Boolean(openMenuEmpId),
    () => {
      const closingId = openMenuEmpId;
      setOpenMenuEmpId(null);
      setConfirmDeleteEmpId(null);
      if (closingId) {
        requestAnimationFrame(() => menuBtnRefs.current.get(closingId)?.focus({ preventScroll: true }));
      }
      return true;
    },
    'org-emp-menu',
  );

  useEffect(() => {
    if (!openMenuEmpId) return;
    const onPointerDown = (e: PointerEvent) => {
      const menuEl = menuRefs.current.get(openMenuEmpId);
      const btnEl = menuBtnRefs.current.get(openMenuEmpId);
      if (
        e.target instanceof Node &&
        !menuEl?.contains(e.target) &&
        !btnEl?.contains(e.target)
      ) {
        setOpenMenuEmpId(null);
        setConfirmDeleteEmpId(null);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (!hasShellNav && e.key === 'Escape') {
        e.preventDefault();
        const closingId = openMenuEmpId;
        setOpenMenuEmpId(null);
        setConfirmDeleteEmpId(null);
        requestAnimationFrame(() => menuBtnRefs.current.get(closingId)?.focus({ preventScroll: true }));
      }
    };
    window.addEventListener('pointerdown', onPointerDown);
    window.addEventListener('keydown', onKeyDown);
    return () => {
      window.removeEventListener('pointerdown', onPointerDown);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [hasShellNav, openMenuEmpId]);

  const handleEmpMenuKeyDown = (empId: string, e: ReactKeyboardEvent<HTMLDivElement>) => {
    const container = menuRefs.current.get(empId);
    const items = Array.from(
      container?.querySelectorAll<HTMLButtonElement>('button:not(:disabled)') ?? [],
    );
    if (items.length === 0) return;
    const idx = items.indexOf(document.activeElement as HTMLButtonElement);
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      items[(idx + 1) % items.length]?.focus({ preventScroll: true });
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      items[(idx - 1 + items.length) % items.length]?.focus({ preventScroll: true });
    } else if (e.key === 'Home') {
      e.preventDefault();
      items[0]?.focus({ preventScroll: true });
    } else if (e.key === 'End') {
      e.preventDefault();
      items[items.length - 1]?.focus({ preventScroll: true });
    }
  };

  const hubNameById = useMemo(
    () => new Map(wb.comboHubs.map((h) => [h.id, h.name])),
    [wb.comboHubs],
  );
  const methodNameById = useMemo(
    () => new Map(wb.methodsData.map((m) => [m.id, m.title])),
    [wb.methodsData],
  );

  const filteredComboHubs = useMemo(() => {
    const q = hubSearch.trim().toLowerCase();
    if (!q) return wb.comboHubs;
    return wb.comboHubs.filter((h) =>
      `${h.name} ${h.description} ${h.primary_track?.track ?? ''}`.toLowerCase().includes(q),
    );
  }, [hubSearch, wb.comboHubs]);

  const filteredMethods = useMemo(() => {
    const q = methodSearch.trim().toLowerCase();
    const matchesQuery = wb.methodsData.filter((m) =>
      !q || `${m.title} ${m.scope} ${scopeLabel(m.scope, wb.studioDescriptors)}`.toLowerCase().includes(q),
    );
    return [...matchesQuery].sort((a, b) => {
      const aMatch = a.scope === empViewKind || a.scope === 'general' ? 0 : 1;
      const bMatch = b.scope === empViewKind || b.scope === 'general' ? 0 : 1;
      return aMatch - bMatch;
    });
  }, [empViewKind, methodSearch, wb.methodsData, wb.studioDescriptors]);

  const submitCreateDept = async () => {
    const trimmed = deptName.trim();
    if (!trimmed || busy) return;
    setBusy(true);
    setOrgError('');
    try {
      const saved = await wb.actions.handleUpsertDepartment({
        name: trimmed,
        description: deptDesc.trim(),
      });
      setDeptName('');
      setDeptDesc('');
      setCreatingDept(false);
      wb.setActiveDepartmentId(saved.id);
    } catch (err) {
      setOrgError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const submitCreateEmp = async () => {
    const trimmed = empName.trim();
    if (!trimmed || !creatingEmpDeptId || busy) return;
    setBusy(true);
    setOrgError('');
    try {
      const saved = await wb.actions.handleUpsertEmployee({
        department_id: creatingEmpDeptId,
        name: trimmed,
        role_id: empRoleId.trim() || (empViewKind === 'video' ? 'video_director' : 'rust_architect'),
        view_kind: empViewKind,
        method_id: empMethodId || null,
        combo_hub_id: empComboHubId || null,
        persona_prompt: empPersona.trim(),
      });
      setEmpName('');
      setEmpPersona('');
      setCreatingEmpDeptId(null);
      // Pass saved EmployeeRecord directly so navigation never hits stale ops.employees
      wb.selectEmployee(saved);
    } catch (err) {
      setOrgError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="stage-scroll">
      <div className="stage-head">
        <div>
          <h1 className="stage-title">部门与数字员工</h1>
          <p className="stage-sub">
            按部门管理代码与视频工作区的数字员工，点击即可切换其默认做法、组合配置与专属工作区
          </p>
        </div>
        <div className="action-row">
          <button
            type="button"
            className="btn-ink"
            onClick={() => setCreatingDept((v) => !v)}
          >
            <PlusIcon size={13} />
            <span>新建部门</span>
          </button>
        </div>
      </div>

      {orgError && (
        <div className="error-banner" role="alert" style={{ marginBottom: 12 }}>
          <span>{orgError}</span>
          <button type="button" className="btn-ghost is-compact" onClick={() => setOrgError('')}>
            关闭
          </button>
        </div>
      )}

      {creatingDept && (
        <section className="stage-section org-form-card">
          <h2 className="stage-section-title">新建部门</h2>
          <div className="org-form-grid">
            <label className="form-field">
              <span className="form-label">部门名称</span>
              <input
                className="text-input"
                value={deptName}
                placeholder="例如：短视频后期组"
                onChange={(e) => setDeptName(e.target.value)}
              />
            </label>
            <label className="form-field">
              <span className="form-label">职责说明</span>
              <input
                className="text-input"
                value={deptDesc}
                placeholder="可选，描述该部门的日常交付目标"
                onChange={(e) => setDeptDesc(e.target.value)}
              />
            </label>
          </div>
          <div className="action-row" style={{ justifyContent: 'flex-end', marginTop: 12 }}>
            <button
              type="button"
              className="btn-ghost"
              onClick={() => setCreatingDept(false)}
            >
              取消
            </button>
            <button
              type="button"
              className="btn-ink"
              disabled={!deptName.trim() || busy}
              onClick={() => void submitCreateDept()}
            >
              确认创建
            </button>
          </div>
        </section>
      )}

      <div className="org-dept-list">
        {wb.departments.map((dept) => {
          const members = wb.employees.filter((e) => e.department_id === dept.id);
          const isAddingMember = creatingEmpDeptId === dept.id;
          return (
            <section className="stage-section org-dept-section" key={dept.id}>
              <div className="org-dept-head">
                <div>
                  <h2 className="stage-section-title" style={{ marginBottom: 2 }}>
                    {dept.name}
                  </h2>
                  {dept.description && <p className="dim" style={{ fontSize: 12 }}>{dept.description}</p>}
                </div>
                <div className="action-row">
                  <button
                    type="button"
                    className="btn-inst"
                    onClick={() => {
                      setCreatingEmpDeptId((prev) => (prev === dept.id ? null : dept.id));
                      setEmpViewKind('code');
                      setEmpRoleId('rust_architect');
                    }}
                  >
                    <PlusIcon size={12} />
                    <span>新建员工</span>
                  </button>
                  {wb.departments.length > 1 && (
                    confirmDeleteDeptId === dept.id ? (
                      <div className="inline-confirm">
                        <button
                          type="button"
                          className="btn-danger is-compact"
                          onClick={() => {
                            void wb.actions.handleDeleteDepartment(dept.id);
                            setConfirmDeleteDeptId(null);
                          }}
                        >
                          确认删除部门
                        </button>
                        <button
                          type="button"
                          className="btn-ghost is-compact"
                          onClick={() => setConfirmDeleteDeptId(null)}
                        >
                          取消
                        </button>
                      </div>
                    ) : (
                      <button
                        type="button"
                        className="btn-ghost is-compact"
                        onClick={() => setConfirmDeleteDeptId(dept.id)}
                      >
                        删除
                      </button>
                    )
                  )}
                </div>
              </div>

              {isAddingMember && (
                <div className="org-form-card is-nested">
                  <div className="org-form-grid">
                    <label className="form-field">
                      <span className="form-label">员工名称</span>
                      <input
                        className="text-input"
                        value={empName}
                        placeholder="例如：架构助手 · 小墨"
                        onChange={(e) => setEmpName(e.target.value)}
                      />
                    </label>
                    <label className="form-field">
                      <span className="form-label">工作区类型</span>
                      <div className="seg-pills" role="radiogroup" aria-label="工作区类型">
                        {studioOptions.map((st) => (
                          <button
                            key={st.id}
                            type="button"
                            className="btn-inst"
                            aria-pressed={empViewKind === st.id}
                            onClick={() => {
                              setEmpViewKind(st.id);
                              setEmpRoleId(st.defaultRoleId);
                            }}
                          >
                            {st.label}
                          </button>
                        ))}
                      </div>
                    </label>
                    <label className="form-field">
                      <span className="form-label">职责角色</span>
                      <input
                        className="text-input"
                        value={empRoleId}
                        onChange={(e) => setEmpRoleId(e.target.value)}
                      />
                    </label>
                    <div className="form-field">
                      <span className="form-label">默认组合配置 Hub（共 {wb.comboHubs.length} 项）</span>
                      <input
                        type="search"
                        className="text-input"
                        aria-label="搜索组合配置 Hub"
                        placeholder="搜索组合 Hub 名称或轨道…"
                        value={hubSearch}
                        onChange={(e) => setHubSearch(e.target.value)}
                        style={{ marginBottom: 6 }}
                      />
                      <div className="seg-pills" style={{ maxHeight: 150, overflowY: 'auto' }}>
                        <button
                          type="button"
                          className="btn-ghost is-compact"
                          aria-pressed={empComboHubId === ''}
                          onClick={() => setEmpComboHubId('')}
                        >
                          跟随全局/流程
                        </button>
                        {filteredComboHubs.map((h) => {
                          const trackBadge =
                            h.primary_track?.track === 'native'
                              ? 'API'
                              : h.primary_track?.track === 'external_cli'
                                ? h.primary_track.backend.toUpperCase()
                                : '自适应';
                          return (
                            <button
                              key={h.id}
                              type="button"
                              className="btn-inst is-compact"
                              aria-pressed={empComboHubId === h.id}
                              onClick={() => setEmpComboHubId(h.id)}
                            >
                              <span>{h.name}</span>
                              <span className="attribution-pill" style={{ marginLeft: 4 }}>
                                {trackBadge}
                              </span>
                            </button>
                          );
                        })}
                      </div>
                    </div>
                    <div className="form-field">
                      <span className="form-label">默认标准做法（共 {wb.methodsData.length} 项）</span>
                      <input
                        type="search"
                        className="text-input"
                        aria-label="搜索标准做法"
                        placeholder="搜索做法名称或适用工作区…"
                        value={methodSearch}
                        onChange={(e) => setMethodSearch(e.target.value)}
                        style={{ marginBottom: 6 }}
                      />
                      <div className="seg-pills" style={{ maxHeight: 150, overflowY: 'auto' }}>
                        <button
                          type="button"
                          className="btn-ghost is-compact"
                          aria-pressed={empMethodId === ''}
                          onClick={() => setEmpMethodId('')}
                        >
                          不预设
                        </button>
                        {filteredMethods.map((m) => (
                          <button
                            key={m.id}
                            type="button"
                            className="btn-inst is-compact"
                            aria-pressed={empMethodId === m.id}
                            onClick={() => setEmpMethodId(m.id)}
                          >
                            <span>{m.title}</span>
                            <span className="attribution-pill" style={{ marginLeft: 4 }}>
                              {scopeLabel(m.scope, wb.studioDescriptors)}
                            </span>
                          </button>
                        ))}
                      </div>
                    </div>
                    <label className="form-field">
                      <span className="form-label">人设与行为指令</span>
                      <input
                        className="text-input"
                        value={empPersona}
                        placeholder="可选，例如：优先编写高内聚测试并汇报关键 diff"
                        onChange={(e) => setEmpPersona(e.target.value)}
                      />
                    </label>
                  </div>
                  <div className="action-row" style={{ justifyContent: 'flex-end', marginTop: 12 }}>
                    <button
                      type="button"
                      className="btn-ghost"
                      onClick={() => setCreatingEmpDeptId(null)}
                    >
                      取消
                    </button>
                    <button
                      type="button"
                      className="btn-ink"
                      disabled={!empName.trim() || busy}
                      onClick={() => void submitCreateEmp()}
                    >
                      创建并进入工作区
                    </button>
                  </div>
                </div>
              )}

              <div className="org-emp-grid">
                {members.length === 0 && (
                  <div className="all-clear-line">
                    <span>该部门暂无数字员工，点击右上角「新建员工」为其配置默认做法与模型组合。</span>
                  </div>
                )}
                {members.map((emp) => {
                  const isActive = wb.activeEmployee?.id === emp.id;
                  const hubLabel = emp.combo_hub_id ? hubNameById.get(emp.combo_hub_id) : null;
                  const methodLabel = emp.method_id ? methodNameById.get(emp.method_id) : null;
                  const studioLabel =
                    studioOptions.find((s) => s.id === emp.view_kind)?.label ?? emp.view_kind;
                  const menuOpen = openMenuEmpId === emp.id;
                  return (
                    <div
                      key={emp.id}
                      className={`org-emp-card ${isActive ? 'is-active' : ''}`}
                    >
                      <div className="org-emp-row">
                        <button
                          type="button"
                          className="org-emp-main"
                          onClick={() => wb.selectEmployee(emp.id)}
                        >
                          <div className="org-emp-top">
                            <span className="org-emp-icon">
                              {emp.view_kind === 'video' ? (
                                <PlayFrameIcon size={14} />
                              ) : emp.view_kind === 'code' ? (
                                <FolderIcon size={14} />
                              ) : (
                                <BotIcon size={14} />
                              )}
                            </span>
                            <strong className="ellipsis">{emp.name}</strong>
                            <span
                              className={`sdot ${
                                emp.status === 'running'
                                  ? 'is-ok'
                                  : emp.status === 'blocked'
                                    ? 'is-warn'
                                    : 'is-idle'
                              }`}
                            />
                          </div>
                          <div className="org-emp-meta">
                            <span className="org-emp-target-label">{studioLabel}</span>
                          </div>
                        </button>

                        <div className="org-emp-menu-anchor">
                          <button
                            ref={(el) => {
                              if (el) menuBtnRefs.current.set(emp.id, el);
                              else menuBtnRefs.current.delete(emp.id);
                            }}
                            type="button"
                            className="icon-btn org-emp-menu-btn"
                            aria-haspopup="menu"
                            aria-expanded={menuOpen}
                            aria-label={`更多操作：${emp.name}`}
                            title={`更多操作：${emp.name}`}
                            onClick={() => {
                              setConfirmDeleteEmpId(null);
                              setOpenMenuEmpId((prev) => (prev === emp.id ? null : emp.id));
                            }}
                          >
                            <MoreHorizontalIcon size={14} />
                          </button>

                          {menuOpen && (
                            <div
                              ref={(el) => {
                                if (el) menuRefs.current.set(emp.id, el);
                                else menuRefs.current.delete(emp.id);
                              }}
                              className="org-emp-menu"
                              role="menu"
                              aria-label={`${emp.name} 员工操作`}
                              onKeyDown={(e) => handleEmpMenuKeyDown(emp.id, e)}
                            >
                              <div className="org-emp-menu-meta">
                                <span>{humanizeRoleId(emp.role_id)}</span>
                                {hubLabel && <span>组合：{hubLabel}</span>}
                                {methodLabel && <span>做法：{methodLabel}</span>}
                                {emp.persona_prompt && (
                                  <span className="ellipsis" title={emp.persona_prompt}>
                                    {emp.persona_prompt}
                                  </span>
                                )}
                              </div>
                              <button
                                type="button"
                                role="menuitem"
                                className="org-emp-menu-item"
                                onClick={() => {
                                  setOpenMenuEmpId(null);
                                  wb.selectEmployee(emp.id);
                                }}
                              >
                                切换至{studioLabel}
                              </button>
                              {wb.employees.length > 1 && (
                                confirmDeleteEmpId === emp.id ? (
                                  <div className="org-emp-menu-confirm">
                                    <button
                                      type="button"
                                      role="menuitem"
                                      className="btn-danger is-compact"
                                      onClick={() => {
                                        void wb.actions.handleDeleteEmployee(emp.id);
                                        setConfirmDeleteEmpId(null);
                                        setOpenMenuEmpId(null);
                                      }}
                                    >
                                      确认移除
                                    </button>
                                    <button
                                      type="button"
                                      role="menuitem"
                                      className="btn-ghost is-compact"
                                      onClick={() => setConfirmDeleteEmpId(null)}
                                    >
                                      取消
                                    </button>
                                  </div>
                                ) : (
                                  <button
                                    type="button"
                                    role="menuitem"
                                    className="org-emp-menu-item is-danger"
                                    onClick={() => setConfirmDeleteEmpId(emp.id)}
                                  >
                                    移除员工
                                  </button>
                                )
                              )}
                            </div>
                          )}
                        </div>
                      </div>
                    </div>
                  );
                })}
              </div>
            </section>
          );
        })}
      </div>
    </div>
  );
}
