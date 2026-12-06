// 阶段 0 的公共数据契约。验证数据形状不授予权限；权限只来自宿主执行身份。
export const CONTRACT_VERSION = '2.0.0-draft.1';
export const PACK_API_VERSION = 1; // 当前可执行 SDK；v2 资源设施尚未交付，不能提前放行。
export const ASSET_CLASSES = Object.freeze(['user', 'reference']);
export const RESOURCE_SOURCES = Object.freeze(['bundled', 'local', 'remote', 'managed']);
export const RESOURCE_SCOPES = Object.freeze(['global']);
export const TOOL_EFFECTS = Object.freeze([
  'read',
  'workspace-write',
  'asset-write',
  'resource-draft',
  'resource-write',
  'external-job',
]);
const statuses = Object.freeze({
  INVALID_CONTRACT: 400,
  IDENTITY_REQUIRED: 403,
  IDENTITY_MISMATCH: 403,
  ACCESS_DENIED: 403,
  REVISION_CONFLICT: 409,
  DEPENDENCY_UNAVAILABLE: 409,
  UNSUPPORTED_CONTRACT: 422,
  INTERNAL_ERROR: 500,
});
type ContractStatusCode = keyof typeof statuses;

export class ContractError extends Error {
  declare readonly code: string;
  declare readonly status: number;
  declare readonly field?: string;

  constructor(code: string, message: string, field: string | undefined = undefined) {
    if (!Object.hasOwn(statuses, code)) throw new TypeError(`Unknown contract error: ${code}`);
    super(message);
    this.name = 'ContractError';
    this.code = code;
    this.status = statuses[code as ContractStatusCode];
    if (field !== undefined) this.field = field;
  }
}
export function errorEnvelope(error: unknown) {
  // 不透传第三方异常、stack、provider URL 或凭据。
  const known = error instanceof ContractError;
  return {
    ok: false,
    error: {
      code: known ? error.code : 'INTERNAL_ERROR',
      message: known ? error.message : '内部操作失败',
      ...(known && error.field !== undefined ? { field: error.field } : {}),
    },
  };
}
function invalid(field: string, message: string): never {
  throw new ContractError('INVALID_CONTRACT', message, field);
}
export function record(
  value: unknown,
  allowed: readonly string[],
  required: readonly string[] = allowed,
  field = '',
): Record<string, unknown> {
  if (
    !value ||
    typeof value !== 'object' ||
    Array.isArray(value) ||
    ![Object.prototype, null].includes(Object.getPrototypeOf(value))
  )
    invalid(field, '需要普通对象');
  const obj = value as Record<string, unknown>;
  for (const key of Object.keys(obj))
    if (!allowed.includes(key)) invalid(field ? `${field}.${key}` : key, '不支持的字段');
  for (const key of required)
    if (!Object.hasOwn(obj, key)) invalid(field ? `${field}.${key}` : key, '缺少必填字段');
  return obj;
}
export function stableId(value: unknown, field: string): string {
  if (
    typeof value !== 'string' ||
    !/^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,127}$/.test(value) ||
    value === '..'
  )
    invalid(field, '需要稳定 ID，不能使用路径或 URL');
  return value;
}
export function revision(value: unknown, field: string): number {
  if (typeof value !== 'number' || !Number.isSafeInteger(value) || value < 0)
    invalid(field, 'revision 必须是非负安全整数');
  return value;
}
export function choice<T extends string>(value: unknown, options: readonly T[], field: string): T {
  if (typeof value !== 'string' || !(options as readonly string[]).includes(value))
    invalid(field, '不支持的枚举值');
  return value as T;
}
function choices<T extends string>(
  values: unknown,
  options: readonly T[],
  field: string,
): readonly T[] {
  if (!Array.isArray(values) || !values.length || new Set(values).size !== values.length)
    invalid(field, '需要非空且不重复的列表');
  return Object.freeze(values.map((v) => choice(v, options, field)));
}
export function executionIdentity(value: unknown) {
  const v = record(value, ['projectId', 'workshopId', 'taskId', 'sessionId', 'mode', 'role']);
  const mode = choice(v.mode, ['creation', 'workshop'] as const, 'mode');
  const role = choice(v.role, ['main', 'sub'] as const, 'role');
  if (mode === 'workshop' && role !== 'main') invalid('role', '做法库身份必须是 main');
  if (mode === 'creation' && v.workshopId !== null) invalid('workshopId', '创作身份不能绑定做法库');
  return Object.freeze({
    projectId:
      v.projectId === null && mode === 'workshop' ? null : stableId(v.projectId, 'projectId'),
    workshopId: mode === 'workshop' ? stableId(v.workshopId, 'workshopId') : null,
    taskId: stableId(v.taskId, 'taskId'),
    sessionId: stableId(v.sessionId, 'sessionId'),
    mode,
    role,
  });
}
export function resourceReference(value: unknown) {
  const v = record(value, ['resourceId', 'revision'], ['resourceId']);
  return Object.freeze({
    resourceId: stableId(v.resourceId, 'resourceId'),
    ...(v.revision === undefined ? {} : { revision: stableId(v.revision, 'revision') }),
  });
}
export function resourceType(value: unknown, owner: unknown) {
  const v = record(value, [
    'id',
    'label',
    'schemaVersion',
    'assetClass',
    'recordSchema',
    'configSchema',
    'sources',
    'scopes',
    'operations',
  ]);
  const ownerId = stableId(owner, 'owner');
  if (typeof v.id !== 'string' || !/^[a-z][a-z0-9-]{0,39}$/.test(v.id))
    invalid('id', '资源类型需要包内短 ID');
  if (typeof v.label !== 'string' || !v.label.trim() || v.label.length > 120)
    invalid('label', '需要不超过 120 字符的资源类型名称');
  const schemaVersion = revision(v.schemaVersion, 'schemaVersion');
  if (!schemaVersion) invalid('schemaVersion', 'schemaVersion 从 1 开始');
  const schema = (field: string): string => {
    const s = v[field];
    if (
      typeof s !== 'string' ||
      !/^[a-zA-Z0-9_./-]+\.json$/.test(s) ||
      s.startsWith('/') ||
      s.split('/').some((seg) => ['', '.', '..'].includes(seg))
    )
      invalid(field, 'schema 必须是包内相对 JSON 路径');
    return s; // 仅验证声明；实际读取仍需 realpath/链接检查（阶段 3）。
  };
  return Object.freeze({
    id: v.id,
    typeId: `${ownerId}.${v.id}`,
    owner: ownerId,
    label: v.label,
    schemaVersion,
    assetClass: choice(v.assetClass, ASSET_CLASSES, 'assetClass'),
    recordSchema: schema('recordSchema'),
    configSchema: schema('configSchema'),
    sources: choices(v.sources, RESOURCE_SOURCES, 'sources'),
    scopes: choices(v.scopes, RESOURCE_SCOPES, 'scopes'),
    operations: choices(
      v.operations,
      ['list', 'inspect', 'read', 'preview', 'sync', 'register', 'test', 'apply', 'archive'],
      'operations',
    ),
  });
}
export function toolContract(value: unknown, owner: unknown) {
  const v = record(value, [
    'id',
    'owner',
    'schemaVersion',
    'modes',
    'roles',
    'effect',
    'resourceAccess',
  ]);
  const ownerId = stableId(owner, 'registeredOwner');
  if (v.owner !== ownerId)
    throw new ContractError('IDENTITY_MISMATCH', '工具 owner 必须由注册包确定', 'owner');
  const id = stableId(v.id, 'id');
  if (!id.startsWith(ownerId + '.')) invalid('id', '工具 ID 必须属于注册包命名空间');
  const schemaVersion = revision(v.schemaVersion, 'schemaVersion');
  if (!schemaVersion) invalid('schemaVersion', 'schemaVersion 从 1 开始');
  const modes = choices(v.modes, ['creation', 'workshop'], 'modes');
  const roles = choices(v.roles, ['main', 'sub'], 'roles');
  const effect = choice(v.effect, TOOL_EFFECTS, 'effect');
  if (modes.includes('workshop') && !['read', 'resource-draft'].includes(effect))
    invalid('effect', '做法库只能声明只读或资源草稿效果');
  if (!Array.isArray(v.resourceAccess)) invalid('resourceAccess', '需要资源访问声明列表');
  const resourceAccess = v.resourceAccess.map((r) => {
    const access = record(r, ['typeId', 'actions']);
    return Object.freeze({
      typeId: stableId(access.typeId, 'typeId'),
      actions: choices(access.actions, ['metadata', 'read', 'preview', 'use', 'write'], 'actions'),
    });
  });
  if (
    modes.includes('workshop') &&
    resourceAccess.some((r) => r.actions.some((a) => ['use', 'write'].includes(a)))
  )
    invalid('resourceAccess', '做法库不能直接使用生产资源句柄或写正式资源');
  return Object.freeze({
    id,
    owner: ownerId,
    schemaVersion,
    modes,
    roles,
    effect,
    resourceAccess: Object.freeze(resourceAccess),
  });
}
export function publishRequest(value: unknown, identity: unknown) {
  const actor = executionIdentity(identity);
  if (actor.mode !== 'workshop' || !actor.projectId)
    throw new ContractError('ACCESS_DENIED', '发布需要已绑定目标项目的做法库身份');
  const v = record(value, [
    'workshopId',
    'skillId',
    'draftRevision',
    'targetBaseRevision',
    'catalogRevision',
    'requestId',
  ]);
  if (v.workshopId !== actor.workshopId)
    throw new ContractError('IDENTITY_MISMATCH', '发布做法库与执行身份不匹配', 'workshopId');
  return Object.freeze({
    workshopId: actor.workshopId,
    skillId: stableId(v.skillId, 'skillId'),
    draftRevision: revision(v.draftRevision, 'draftRevision'),
    targetBaseRevision: revision(v.targetBaseRevision, 'targetBaseRevision'),
    catalogRevision: revision(v.catalogRevision, 'catalogRevision'),
    requestId: stableId(v.requestId, 'requestId'),
  });
}
export function assertRevision(actual: unknown, expected: unknown, field = 'baseRevision'): void {
  revision(actual, field);
  revision(expected, field);
  if (actual !== expected)
    throw new ContractError('REVISION_CONFLICT', '版本已变化，请重新读取并校验', field);
}
