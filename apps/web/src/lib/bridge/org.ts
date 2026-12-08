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
import { invokeKernel } from './core.ts';
import type { ThreadSummary } from './types.ts';

/* ---------- Departments (#58–#60) ---------- */

export function listDepartments(): Promise<DepartmentRecord[]> {
  return invokeKernel<DepartmentRecord[]>('list_departments', {});
}

export function upsertDepartment(request: UpsertDepartmentRequest): Promise<DepartmentRecord> {
  const normalized: UpsertDepartmentRequest = {
    ...(request.id !== undefined ? { id: request.id } : {}),
    name: request.name,
    description: request.description ?? '',
    ...(request.sort_order !== undefined ? { sort_order: request.sort_order } : {}),
  };
  return invokeKernel<DepartmentRecord>('upsert_department', { request: normalized });
}

export function deleteDepartment(id: string): Promise<void> {
  return invokeKernel<void>('delete_department', { id });
}

/* ---------- Employees (#61–#64) ---------- */

export function listEmployees(departmentId?: string | null): Promise<EmployeeRecord[]> {
  return invokeKernel<EmployeeRecord[]>('list_employees', { departmentId: departmentId ?? null });
}

export function upsertEmployee(request: UpsertEmployeeRequest): Promise<EmployeeRecord> {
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
  return invokeKernel<EmployeeRecord>('upsert_employee', { request: normalized });
}

export function deleteEmployee(id: string): Promise<void> {
  return invokeKernel<void>('delete_employee', { id });
}

export function setEmployeeMethodHub(
  employeeId: string,
  methodId: string | null,
  comboHubId: string | null,
  overrides?: ModelCombinationHub | null,
): Promise<EmployeeRecord> {
  return invokeKernel<EmployeeRecord>(
    'set_employee_method_hub',
    {
      employeeId,
      methodId,
      comboHubId,
      overrides: overrides ?? null,
    },
  );
}

/* ---------- ComboHubs & N:M Bindings (#65–#69) ---------- */

export function listComboHubs(): Promise<ComboHubRecord[]> {
  return invokeKernel<ComboHubRecord[]>('list_combo_hubs', {});
}

export function upsertComboHub(request: UpsertComboHubRequest): Promise<ComboHubRecord> {
  const normalized: UpsertComboHubRequest = {
    ...(request.id !== undefined ? { id: request.id } : {}),
    name: request.name,
    description: request.description ?? '',
    primary_track: request.primary_track ?? null,
    step_assignments: request.step_assignments ?? [],
    param_priority: request.param_priority ?? 'role',
  };
  return invokeKernel<ComboHubRecord>('upsert_combo_hub', { request: normalized });
}

export function deleteComboHub(id: string): Promise<void> {
  return invokeKernel<void>('delete_combo_hub', { id });
}

export function linkMethodComboHub(
  methodId: string,
  comboHubId: string,
  options?: { isRecommended?: boolean | null; sortOrder?: number | null; unlink?: boolean | null },
): Promise<MethodComboBinding[]> {
  const isRecommended = options?.isRecommended ?? null;
  const sortOrder = options?.sortOrder ?? null;
  const unlink = options?.unlink ?? null;
  return invokeKernel<MethodComboBinding[]>(
    'link_method_combo_hub',
    {
      methodId,
      comboHubId,
      isRecommended,
      sortOrder,
      unlink,
    },
  );
}

export function switchThreadComboHub(
  threadId: string,
  comboHubId: string | null,
  persistForEmployeeId?: string | null,
  usagePriority?: UsagePriority | null,
  pinnedPoolId?: string | null,
): Promise<ThreadSummary> {
  return invokeKernel<ThreadSummary>(
    'switch_thread_combo_hub',
    {
      threadId,
      comboHubId,
      persistForEmployeeId: persistForEmployeeId ?? null,
      usagePriority: usagePriority ?? null,
      pinnedPoolId: pinnedPoolId ?? null,
    },
  );
}
