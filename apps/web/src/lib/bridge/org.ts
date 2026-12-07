/**
 * Organization (`departments`, `employees`), `combo_hubs`, N:M `method_combo_bindings`,
 * and thread-scoped ComboHub / UsagePriority hot-switch IPC wrappers (#58–#69).
 */
import type {
  ComboHubRecord,
  DepartmentRecord,
  EmployeeRecord,
  MethodComboBinding,
  ModelCombinationHub,
  UpsertComboHubRequest,
  UpsertDepartmentRequest,
  UpsertEmployeeRequest,
  UsagePriority,
} from '../../contracts/os.ts';
import { getPreviewKernelState, invokeKernel } from './core.ts';
import type { ThreadSummary } from './types.ts';

function nextId(prefix: string): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return `${prefix}_${crypto.randomUUID().replaceAll('-', '').slice(0, 12)}`;
  }
  return `${prefix}_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 8)}`;
}

/* ---------- Departments (#58–#60) ---------- */

export function listDepartments(
  previewFallback?: () => DepartmentRecord[] | Promise<DepartmentRecord[]>,
): Promise<DepartmentRecord[]> {
  const fallback =
    previewFallback ??
    (() =>
      structuredClone(
        [...getPreviewKernelState().departments].sort(
          (a, b) => a.sort_order - b.sort_order || a.created_at_ms - b.created_at_ms,
        ),
      ));
  return invokeKernel<DepartmentRecord[]>('list_departments', {}, fallback);
}

export function upsertDepartment(
  request: UpsertDepartmentRequest,
  previewFallback?: () => DepartmentRecord | Promise<DepartmentRecord>,
): Promise<DepartmentRecord> {
  const normalized: UpsertDepartmentRequest = {
    ...(request.id !== undefined ? { id: request.id } : {}),
    name: request.name,
    description: request.description ?? '',
    ...(request.sort_order !== undefined ? { sort_order: request.sort_order } : {}),
  };
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      const name = normalized.name.trim();
      if (!name) throw new Error('部门名称不能为空');
      const now = Date.now();
      const id = normalized.id?.trim() || nextId('dept');
      const idx = state.departments.findIndex((d) => d.id === id);
      const prev = idx >= 0 ? state.departments[idx] : undefined;
      const next: DepartmentRecord = {
        id,
        name,
        description: normalized.description?.trim() ?? prev?.description ?? '',
        sort_order: normalized.sort_order ?? prev?.sort_order ?? state.departments.length + 1,
        created_at_ms: prev?.created_at_ms ?? now,
        updated_at_ms: now,
      };
      if (idx >= 0) state.departments[idx] = structuredClone(next);
      else state.departments.push(structuredClone(next));
      return next;
    });
  return invokeKernel<DepartmentRecord>('upsert_department', { request: normalized }, fallback);
}

export function deleteDepartment(
  id: string,
  previewFallback?: () => void | Promise<void>,
): Promise<void> {
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      state.departments = state.departments.filter((d) => d.id !== id);
      state.employees = state.employees.filter((e) => e.department_id !== id);
    });
  return invokeKernel<void>('delete_department', { id }, fallback);
}

/* ---------- Employees (#61–#64) ---------- */

export function listEmployees(
  departmentId?: string | null,
  previewFallback?: () => EmployeeRecord[] | Promise<EmployeeRecord[]>,
): Promise<EmployeeRecord[]> {
  const fallback =
    previewFallback ??
    (() =>
      structuredClone(
        getPreviewKernelState()
          .employees.filter((e) => !departmentId || e.department_id === departmentId)
          .sort((a, b) => a.sort_order - b.sort_order || a.created_at_ms - b.created_at_ms),
      ));
  return invokeKernel<EmployeeRecord[]>(
    'list_employees',
    { departmentId: departmentId ?? null },
    fallback,
  );
}

export function upsertEmployee(
  request: UpsertEmployeeRequest,
  previewFallback?: () => EmployeeRecord | Promise<EmployeeRecord>,
): Promise<EmployeeRecord> {
  const normalized: UpsertEmployeeRequest = {
    ...(request.id !== undefined ? { id: request.id } : {}),
    department_id: request.department_id,
    name: request.name,
    persona_prompt: request.persona_prompt ?? '',
    avatar_kind: request.avatar_kind ?? 'bot',
    role_id: request.role_id,
    method_id: request.method_id ?? null,
    combo_hub_id: request.combo_hub_id ?? null,
    ...(request.model_hub !== undefined ? { model_hub: request.model_hub } : {}),
    workspace_id: request.workspace_id ?? null,
    view_kind: request.view_kind,
    ...(request.sort_order !== undefined ? { sort_order: request.sort_order } : {}),
  };
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      const name = normalized.name.trim();
      if (!name) throw new Error('员工名称不能为空');
      if (!state.departments.some((d) => d.id === normalized.department_id)) {
        throw new Error(`部门 ${normalized.department_id} 不存在`);
      }
      const now = Date.now();
      const id = normalized.id?.trim() || nextId('emp');
      const idx = state.employees.findIndex((e) => e.id === id);
      const prev = idx >= 0 ? state.employees[idx] : undefined;
      const defaultHub: ModelCombinationHub = {
        primary_track: null,
        step_assignments: [],
        param_priority: 'role',
        usage_priority: { mode: 'matrix' },
      };
      const next: EmployeeRecord = {
        id,
        department_id: normalized.department_id,
        name,
        persona_prompt: normalized.persona_prompt ?? prev?.persona_prompt ?? '',
        avatar_kind: normalized.avatar_kind ?? prev?.avatar_kind ?? 'bot',
        role_id: normalized.role_id,
        method_id: normalized.method_id ?? prev?.method_id ?? null,
        combo_hub_id: normalized.combo_hub_id ?? prev?.combo_hub_id ?? null,
        model_hub: structuredClone(normalized.model_hub ?? prev?.model_hub ?? defaultHub),
        workspace_id: normalized.workspace_id ?? prev?.workspace_id ?? null,
        view_kind: normalized.view_kind,
        status: prev?.status ?? 'idle',
        sort_order: normalized.sort_order ?? prev?.sort_order ?? state.employees.length + 1,
        created_at_ms: prev?.created_at_ms ?? now,
        updated_at_ms: now,
      };
      if (idx >= 0) state.employees[idx] = structuredClone(next);
      else state.employees.push(structuredClone(next));
      return next;
    });
  return invokeKernel<EmployeeRecord>('upsert_employee', { request: normalized }, fallback);
}

export function deleteEmployee(
  id: string,
  previewFallback?: () => void | Promise<void>,
): Promise<void> {
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      state.employees = state.employees.filter((e) => e.id !== id);
    });
  return invokeKernel<void>('delete_employee', { id }, fallback);
}

export function setEmployeeMethodHub(
  employeeId: string,
  methodId: string | null,
  comboHubId: string | null,
  overrides?: ModelCombinationHub | null,
  previewFallback?: () => EmployeeRecord | Promise<EmployeeRecord>,
): Promise<EmployeeRecord> {
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      const idx = state.employees.findIndex((e) => e.id === employeeId);
      if (idx < 0) throw new Error(`员工 ${employeeId} 不存在`);
      const prev = state.employees[idx]!;
      const next: EmployeeRecord = {
        ...prev,
        method_id: methodId,
        combo_hub_id: comboHubId,
        model_hub: overrides ? structuredClone(overrides) : structuredClone(prev.model_hub),
        updated_at_ms: Date.now(),
      };
      state.employees[idx] = structuredClone(next);
      return next;
    });
  return invokeKernel<EmployeeRecord>(
    'set_employee_method_hub',
    {
      employeeId,
      methodId,
      comboHubId,
      overrides: overrides ?? null,
    },
    fallback,
  );
}

/* ---------- ComboHubs & N:M Bindings (#65–#69) ---------- */

export function listComboHubs(
  previewFallback?: () => ComboHubRecord[] | Promise<ComboHubRecord[]>,
): Promise<ComboHubRecord[]> {
  const fallback =
    previewFallback ??
    (() => structuredClone(getPreviewKernelState().comboHubs));
  return invokeKernel<ComboHubRecord[]>('list_combo_hubs', {}, fallback);
}

export function upsertComboHub(
  request: UpsertComboHubRequest,
  previewFallback?: () => ComboHubRecord | Promise<ComboHubRecord>,
): Promise<ComboHubRecord> {
  const normalized: UpsertComboHubRequest = {
    ...(request.id !== undefined ? { id: request.id } : {}),
    name: request.name,
    description: request.description ?? '',
    primary_track: request.primary_track ?? null,
    step_assignments: request.step_assignments ?? [],
    param_priority: request.param_priority ?? 'role',
  };
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      const name = normalized.name.trim();
      if (!name) throw new Error('组合配置名称不能为空');
      const now = Date.now();
      const id = normalized.id?.trim() || nextId('hub');
      const idx = state.comboHubs.findIndex((h) => h.id === id);
      const prev = idx >= 0 ? state.comboHubs[idx] : undefined;
      const next: ComboHubRecord = {
        id,
        name,
        description: normalized.description?.trim() ?? prev?.description ?? '',
        primary_track: structuredClone(normalized.primary_track ?? null),
        step_assignments: structuredClone(normalized.step_assignments ?? []),
        param_priority: normalized.param_priority ?? prev?.param_priority ?? 'role',
        is_builtin: prev?.is_builtin ?? false,
        created_at_ms: prev?.created_at_ms ?? now,
        updated_at_ms: now,
      };
      if (idx >= 0) state.comboHubs[idx] = structuredClone(next);
      else state.comboHubs.push(structuredClone(next));
      return next;
    });
  return invokeKernel<ComboHubRecord>('upsert_combo_hub', { request: normalized }, fallback);
}

export function deleteComboHub(
  id: string,
  previewFallback?: () => void | Promise<void>,
): Promise<void> {
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      const existing = state.comboHubs.find((h) => h.id === id);
      if (existing?.is_builtin) {
        throw new Error(`内置组合配置 ${existing.name} 不可删除`);
      }
      state.comboHubs = state.comboHubs.filter((h) => h.id !== id);
      state.methodComboBindings = state.methodComboBindings.filter((b) => b.combo_hub_id !== id);
      state.employees = state.employees.map((e) =>
        e.combo_hub_id === id ? { ...e, combo_hub_id: null } : e,
      );
      state.threads = state.threads.map((t) =>
        t.combo_hub_id === id ? { ...t, combo_hub_id: null } : t,
      );
    });
  return invokeKernel<void>('delete_combo_hub', { id }, fallback);
}

export function linkMethodComboHub(
  methodId: string,
  comboHubId: string,
  options?: { isRecommended?: boolean | null; sortOrder?: number | null; unlink?: boolean | null },
  previewFallback?: () => MethodComboBinding[] | Promise<MethodComboBinding[]>,
): Promise<MethodComboBinding[]> {
  const isRecommended = options?.isRecommended ?? null;
  const sortOrder = options?.sortOrder ?? null;
  const unlink = options?.unlink ?? null;
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      if (unlink) {
        state.methodComboBindings = state.methodComboBindings.filter(
          (b) => !(b.method_id === methodId && b.combo_hub_id === comboHubId),
        );
      } else {
        const idx = state.methodComboBindings.findIndex(
          (b) => b.method_id === methodId && b.combo_hub_id === comboHubId,
        );
        const next: MethodComboBinding = {
          method_id: methodId,
          combo_hub_id: comboHubId,
          is_recommended: isRecommended ?? true,
          sort_order: sortOrder ?? state.methodComboBindings.filter((b) => b.method_id === methodId).length + 1,
        };
        if (idx >= 0) state.methodComboBindings[idx] = next;
        else state.methodComboBindings.push(next);
      }
      return structuredClone(
        state.methodComboBindings
          .filter((b) => b.method_id === methodId)
          .sort((a, b) => a.sort_order - b.sort_order),
      );
    });
  return invokeKernel<MethodComboBinding[]>(
    'link_method_combo_hub',
    {
      methodId,
      comboHubId,
      isRecommended,
      sortOrder,
      unlink,
    },
    fallback,
  );
}

export function switchThreadComboHub(
  threadId: string,
  comboHubId: string | null,
  persistForEmployeeId?: string | null,
  usagePriority?: UsagePriority | null,
  pinnedPoolId?: string | null,
  previewFallback?: () => ThreadSummary | Promise<ThreadSummary>,
): Promise<ThreadSummary> {
  const fallback =
    previewFallback ??
    (() => {
      const state = getPreviewKernelState();
      const now = Date.now();
      const hub = comboHubId ? state.comboHubs.find((h) => h.id === comboHubId) : undefined;
      const thread = state.threads.find((t) => t.id === threadId);
      if (thread) {
        thread.combo_hub_id = comboHubId;
        if (usagePriority) thread.usage_priority = structuredClone(usagePriority);
        if (pinnedPoolId !== undefined) thread.pinned_pool_id = pinnedPoolId;
        if (hub?.primary_track) thread.track = structuredClone(hub.primary_track);
        thread.updated_at_ms = now;
      }
      if (persistForEmployeeId) {
        const emp = state.employees.find((e) => e.id === persistForEmployeeId);
        if (emp) {
          emp.combo_hub_id = comboHubId;
          if (usagePriority) {
            emp.model_hub = { ...emp.model_hub, usage_priority: structuredClone(usagePriority) };
          }
          emp.updated_at_ms = now;
        }
      }
      return {
        id: thread?.id ?? threadId,
        workspace_id: thread?.workspace_id ?? state.workspaces[0]?.id ?? 'preview',
        studio_id: thread?.studio_id ?? state.workspaces[0]?.studio_id ?? 'code',
        parent_thread_id: thread?.parent_thread_id ?? null,
        role_id: thread?.role_id ?? 'rust_architect',
        title: thread?.title ?? threadId,
        active_leaf_id: thread?.active_leaf_id ?? null,
        track: structuredClone(
          thread?.track ??
            hub?.primary_track ?? {
              track: 'adaptive',
              pool_chain: Array.from(
                new Set(
                  state.endpoints
                    .filter((ep) => ep.enabled && ep.endpoint_kind.kind !== 'media_driver')
                    .map((ep) => ep.pool_id),
                ),
              ),
              model: null,
              reasoning_effort: 'high',
            },
        ),
        ext_session_id: thread?.ext_session_id ?? null,
        isolation_ref: thread?.isolation_ref ?? null,
        status: thread?.status ?? 'idle',
        archived: thread?.archived ?? false,
        created_at_ms: thread?.created_at_ms ?? now,
        updated_at_ms: now,
        combo_hub_id: comboHubId,
        usage_priority: usagePriority ?? thread?.usage_priority ?? { mode: 'matrix' },
        pinned_pool_id: pinnedPoolId !== undefined ? pinnedPoolId : (thread?.pinned_pool_id ?? null),
      };
    });
  return invokeKernel<ThreadSummary>(
    'switch_thread_combo_hub',
    {
      threadId,
      comboHubId,
      persistForEmployeeId: persistForEmployeeId ?? null,
      usagePriority: usagePriority ?? null,
      pinnedPoolId: pinnedPoolId ?? null,
    },
    fallback,
  );
}
