/**
 * Playbook, role-profile binding, MCN account, and department digest IPC wrappers.
 */
import type {
  AttentionItem,
  CeoDigest,
  DeptTicket,
  McnAccount,
  PlaybookLaunchRequest,
  PlaybookRun,
  ProfileTierId,
  ResolvedRoleBinding,
  ResolveRoleRequest,
  RoleProfile,
  RolloutAction,
  UnifiedMethod,
} from '../../contracts/os.ts';
import { invokeKernel } from './core.ts';

export function listRoleProfiles() {
  return invokeKernel<RoleProfile[]>('list_role_profiles', {});
}

export function listUnifiedMethods() {
  return invokeKernel<UnifiedMethod[]>('list_unified_methods', {});
}

export function resolveRoleBinding(request: ResolveRoleRequest) {
  return invokeKernel<ResolvedRoleBinding>('resolve_role_binding', { request });
}

export function listAccounts() {
  return invokeKernel<McnAccount[]>('list_accounts', {});
}

export function listDeptTickets() {
  return invokeKernel<DeptTicket[]>('list_dept_tickets', {});
}

export function listCeoDigest() {
  return invokeKernel<CeoDigest[]>('list_ceo_digest', {});
}

export function requestMethodChange(methodId: string, action: RolloutAction, version: number) {
  return invokeKernel<AttentionItem>('request_method_change', { methodId, action, version });
}

export function setAccountCircuitBreaker(accountId: string, frozen: boolean) {
  return invokeKernel<McnAccount>('set_account_circuit_breaker', { accountId, frozen });
}

export function launchPlaybookRun(request: PlaybookLaunchRequest) {
  return invokeKernel<PlaybookRun>('launch_playbook_run', { request });
}

export function setRunTier(runId: string, roleId: string, tier: ProfileTierId | null) {
  return invokeKernel<PlaybookRun>('set_run_tier', { runId, roleId, tier });
}
