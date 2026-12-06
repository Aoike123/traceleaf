/**
 * Unified Playbook × Role × Pool four-level inheritance resolver and version differ.
 * Resolution order: global -> workspace/account (priority + account tie-break) -> method -> run.
 */
import type {
  BindingSource, MethodVersion, ProfileBinding, ProfileTierId, ResolvedRoleBinding,
  ResolveRoleRequest, RoleOverrideSpec, RoleProfile, Sandbox, UnifiedMethod,
} from '../contracts/os.ts';

export const TIER_NAMES: Record<ProfileTierId, string> = {
  flagship: 'Flagship', balanced: 'Balanced', budget: 'Budget',
};
export const SOURCE_NAMES: Record<BindingSource, string> = {
  global: '继承自全局', workspace: '继承自工作区', account: '继承自账号',
  method: '做法覆盖', run: '本任务覆盖',
};

const roles: { id: string; responsibility: string; sandbox: Sandbox; engine: 'text' | 'code' | 'media' | 'voice' }[] = [
  { id: 'researcher', responsibility: '调研选题与参考资料', sandbox: 'read-only', engine: 'text' },
  { id: 'writer', responsibility: '编写脚本与分镜', sandbox: 'workspace-write', engine: 'text' },
  { id: 'voice_worker', responsibility: '合成旁白与校时', sandbox: 'workspace-write', engine: 'voice' },
  { id: 'media_producer', responsibility: '生成分镜素材', sandbox: 'workspace-write', engine: 'media' },
  { id: 'qa_auditor', responsibility: '审查画面与音轨', sandbox: 'read-only', engine: 'text' },
  { id: 'director', responsibility: '设计数据契约与迁移', sandbox: 'read-only', engine: 'code' },
  { id: 'coder', responsibility: '实现模块与回归用例', sandbox: 'workspace-write', engine: 'code' },
  { id: 'reviewer', responsibility: '独立审查代码变更', sandbox: 'read-only', engine: 'code' },
  { id: 'dept_head', responsibility: '汇总部门交接与阻塞', sandbox: 'read-only', engine: 'text' },
];

function profileBinding(role: typeof roles[number], tier: ProfileTierId): ProfileBinding {
  const media = role.engine === 'media' || role.engine === 'voice';
  const cli = role.engine === 'code' && tier !== 'budget';
  const models = {
    text: { flagship: 'claude-opus-4.6', balanced: 'gpt-5.4', budget: 'gpt-5.4-mini' },
    code: { flagship: 'gpt-6.2-astra', balanced: 'gpt-6.2-sol', budget: 'gpt-5.4-mini' },
    media: { flagship: 'doubao-seedance-1.5', balanced: 'doubao-seedance-1.5', budget: 'doubao-seedream-3.0' },
    voice: { flagship: 'speech-02-hd', balanced: 'speech-02-hd', budget: 'speech-02-hd' },
  };
  return {
    role_id: role.id, responsibility: role.responsibility, sandbox: role.sandbox,
    primary_pool_id: media ? 'pool_media_drivers' : cli ? 'pool_codex_oauth' : 'pool_api_sticky',
    fallback_pool_ids: cli ? ['pool_api_sticky'] : [],
    model: models[role.engine][tier],
  };
}

export const BUILTIN_ROLE_PROFILES: readonly RoleProfile[] = (
  ['flagship', 'balanced', 'budget'] as const
).map((id) => ({
  id, display_name: TIER_NAMES[id], bindings: roles.map((role) => profileBinding(role, id)),
}));

type ProfileBindingIndex = Map<ProfileTierId, Map<string, ProfileBinding>>;

function buildProfileIndex(profiles: readonly RoleProfile[]): ProfileBindingIndex {
  const index: ProfileBindingIndex = new Map();
  for (const profile of profiles) {
    const byRole = new Map<string, ProfileBinding>();
    for (const binding of profile.bindings) {
      byRole.set(binding.role_id, binding);
    }
    index.set(profile.id, byRole);
  }
  return index;
}

const BUILTIN_PROFILE_INDEX = buildProfileIndex(BUILTIN_ROLE_PROFILES);

function findOverrideForRole(
  overrides: readonly RoleOverrideSpec[] | undefined,
  roleId: string,
): RoleOverrideSpec | undefined {
  if (!overrides || overrides.length === 0) return undefined;
  for (const item of overrides) {
    if (item.role_id === roleId) return item;
  }
  return undefined;
}

export function resolveRoleBinding(
  request: ResolveRoleRequest, profiles: readonly RoleProfile[] = BUILTIN_ROLE_PROFILES,
): ResolvedRoleBinding {
  const profileIndex = profiles === BUILTIN_ROLE_PROFILES
    ? BUILTIN_PROFILE_INDEX
    : buildProfileIndex(profiles);

  const fromTier = (tier: ProfileTierId) => {
    const base = profileIndex.get(tier)?.get(request.role_id);
    if (!base) throw new Error(`档位 ${tier} 缺少职责 ${request.role_id}`);
    return { ...base, fallback_pool_ids: [...base.fallback_pool_ids], tier_id: tier };
  };
  let binding: ResolvedRoleBinding = {
    ...fromTier(request.global_tier ?? 'balanced'), source: 'global', require_human_confirm: false,
  };
  function apply(spec: RoleOverrideSpec | undefined, source: BindingSource) {
    if (!spec || spec.role_id !== request.role_id) return;
    if (!spec.tier_id && !spec.pool_id && !spec.model && !spec.sandbox && spec.require_human_confirm === undefined) return;
    if (spec.tier_id) binding = { ...fromTier(spec.tier_id), source, require_human_confirm: false };
    if (spec.pool_id && spec.pool_id !== binding.primary_pool_id) {
      // A custom pool chooses its own model. Never attribute the old pool's model to it.
      binding = { ...binding, primary_pool_id: spec.pool_id, model: null,
        fallback_pool_ids: binding.fallback_pool_ids.filter((id) => id !== spec.pool_id) };
    }
    binding.model = spec.model ?? binding.model;
    binding.sandbox = spec.sandbox ?? binding.sandbox;
    binding.require_human_confirm = spec.require_human_confirm ?? binding.require_human_confirm;
    binding.source = source;
  }
  // Workspace and account share level two. Higher priority wins, then account on ties.
  const scopes = [...(request.scopes ?? [])].sort((a, b) =>
    (a.priority ?? 0) - (b.priority ?? 0) || Number(a.kind === 'account') - Number(b.kind === 'account'));
  for (const { kind, tier_id, role_overrides } of scopes) {
    apply({ role_id: request.role_id, tier_id }, kind);
    apply(findOverrideForRole(role_overrides, request.role_id), kind);
  }
  apply(findOverrideForRole(request.method?.role_overrides, request.role_id), 'method');
  apply(request.run_override, 'run');
  return binding;
}

const videoV1: MethodVersion = {
  version: 1,
  steps: [
    { id: 'brief', title: '调研选题', owner_role: 'researcher', expected_outputs: ['brief'] },
    { id: 'script', title: '编写分镜', owner_role: 'writer', expected_outputs: ['script', 'shot_list'] },
    { id: 'produce', title: '制作画面', owner_role: 'media_producer', expected_outputs: ['video'] },
    { id: 'qa', title: '成片质检', owner_role: 'qa_auditor', expected_outputs: ['qa_report'] },
  ],
  gates: [{ after_step: 'qa', programmatic_checks: ['duration_range', 'audio_sync', 'budget_cap'], human_confirm: true }],
  role_overrides: [],
};
const videoV2: MethodVersion = {
  ...videoV1, version: 2,
  steps: [
    ...videoV1.steps.slice(0, 3),
    { id: 'voice', title: '合成旁白', owner_role: 'voice_worker', expected_outputs: ['voice_track'] },
    videoV1.steps[3],
  ],
  gates: [{ after_step: 'qa', programmatic_checks: ['黑帧', '音画同步', '字幕安全区', '单条成本'], human_confirm: true }],
};
const codeV1: MethodVersion = {
  version: 1,
  steps: [
    { id: 'design', title: '设计数据契约', owner_role: 'director', expected_outputs: ['design'] },
    { id: 'implement', title: '实现 CRUD', owner_role: 'coder', expected_outputs: ['implementation'] },
    { id: 'test', title: '补齐单测', owner_role: 'coder', expected_outputs: ['tests'] },
    { id: 'review', title: '审查变更', owner_role: 'reviewer', expected_outputs: ['review'] },
  ],
  gates: [{ after_step: 'review', programmatic_checks: ['typecheck', 'tests', 'no_p0_p1'], human_confirm: true }],
  role_overrides: [],
};

export const BUILTIN_METHODS: readonly UnifiedMethod[] = [
  {
    id: 'mcn-short-video-v1', title: 'MCN 短视频', scope: 'video', active_version: 2, canary: null, pending_change: null,
    versions: [videoV1, videoV2, { ...videoV2, version: 3, role_overrides: [{ role_id: 'writer', tier_id: 'flagship' }] }],
  },
  {
    id: 'code-crud-feature-v1', title: '标准 CRUD 功能', scope: 'code', active_version: 1, canary: null, pending_change: null,
    versions: [codeV1, { ...codeV1, version: 2, role_overrides: [{ role_id: 'coder', tier_id: 'budget' }], gates: [
      { after_step: 'test', programmatic_checks: ['覆盖新增分支'], human_confirm: false }, ...codeV1.gates,
    ] }],
  },
];

export function versionForLaunch(method: UnifiedMethod) {
  return method.canary && method.canary.remaining > 0 ? method.canary.version : method.active_version;
}

export function diffMethodVersions(before: MethodVersion | undefined, after: MethodVersion) {
  function lines(version?: MethodVersion) {
    const result = new Map<string, string>();
    version?.steps.forEach((s, i) => result.set(`步骤 ${s.id}`, `${i + 1}. ${s.title} · ${s.owner_role} → ${s.expected_outputs.join('、')}`));
    version?.gates.forEach((g) => {
      const label = `门禁 ${g.after_step}`;
      const checks = [...g.programmatic_checks, g.human_confirm ? '人工确认' : '程序放行'].join(' · ');
      result.set(label, [result.get(label), checks].filter(Boolean).join(' / '));
    });
    version?.role_overrides.forEach((o) => result.set(`职责 ${o.role_id}`, [
      o.tier_id && TIER_NAMES[o.tier_id], o.pool_id, o.model, o.sandbox,
      o.require_human_confirm === undefined ? '' : o.require_human_confirm ? '人工确认' : '程序放行',
    ].filter(Boolean).join(' · ')));
    return result;
  }
  const old = lines(before);
  const next = lines(after);
  return [...new Set([...old.keys(), ...next.keys()])].filter((key) => old.get(key) !== next.get(key))
    .map((label) => ({ label, before: old.get(label), after: next.get(label) }));
}
