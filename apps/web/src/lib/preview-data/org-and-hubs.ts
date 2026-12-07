/**
 * Initial preview departments, dynamic employees, built-in ComboHubs, and N:M method bindings.
 * Strictly aligned with `0005_departments_and_employees.sql` and `IPC_CONTRACT.md` (#58-#69).
 */
import type {
  ComboHubRecord,
  DepartmentRecord,
  EmployeeRecord,
  MethodComboBinding,
} from '../../contracts/os.ts';

export function createOrgAndComboHubs(nowMs: number): {
  departments: DepartmentRecord[];
  employees: EmployeeRecord[];
  comboHubs: ComboHubRecord[];
  methodComboBindings: MethodComboBinding[];
} {
  const departments: DepartmentRecord[] = [
    {
      id: 'dept_engineering',
      name: '研发工程部',
      description: '负责后端 Rust 架构、前端交互与隔离 Worktree 并行交付',
      sort_order: 1,
      created_at_ms: nowMs - 72 * 3600_000,
      updated_at_ms: nowMs - 3600_000,
    },
    {
      id: 'dept_media',
      name: '视频制作部',
      description: '负责分镜编排、逐句配音与成片渲染导出',
      sort_order: 2,
      created_at_ms: nowMs - 72 * 3600_000,
      updated_at_ms: nowMs - 3600_000,
    },
  ];

  const comboHubs: ComboHubRecord[] = [
    {
      id: 'hub_code_adaptive',
      name: '代码主力自适应组合',
      description: '优先使用 Codex CLI，并在限流/故障时自动切换 API 算力池',
      primary_track: {
        track: 'adaptive',
        pool_chain: ['pool_codex_oauth', 'pool_api_sticky'],
        model: 'gpt-6.2-astra',
        reasoning_effort: 'high',
        preferred_cli_backend: 'codex',
      },
      step_assignments: [
        {
          role_id: 'rust_architect',
          label: '系统架构师',
          primary_pool_id: 'pool_codex_oauth',
          fallback_pool_ids: ['pool_api_sticky'],
          model: 'gpt-6.2-astra',
          reasoning_effort: 'high',
          tier: 'flagship',
          exclusive_group: 'code_main',
          priority: 100,
          auto_substitute: true,
          preferred_patterns: ['gpt-6.2-*', 'gpt-5.4'],
          lock_model: false,
        },
        {
          role_id: 'code_reviewer',
          label: '代码终审',
          primary_pool_id: 'pool_codex_oauth',
          fallback_pool_ids: ['pool_api_sticky'],
          model: 'gpt-6.2-sol',
          reasoning_effort: 'high',
          tier: 'balanced',
          exclusive_group: 'code_review',
          priority: 90,
          auto_substitute: true,
          preferred_patterns: ['gpt-6.2-sol', 'claude-*'],
          lock_model: false,
        },
      ],
      param_priority: 'role',
      is_builtin: true,
      created_at_ms: nowMs - 72 * 3600_000,
      updated_at_ms: nowMs - 3600_000,
    },
    {
      id: 'hub_video_director',
      name: '视频导演混编组合',
      description: '以 API 对话池编排分镜脚本，配音与画面阶段自动挂载媒体池',
      primary_track: {
        track: 'adaptive',
        pool_chain: ['pool_api_sticky', 'pool_codex_oauth'],
        model: 'gpt-5.4',
        reasoning_effort: 'high',
        preferred_cli_backend: null,
      },
      step_assignments: [
        {
          role_id: 'video_director',
          label: '视频导演',
          primary_pool_id: 'pool_api_sticky',
          fallback_pool_ids: ['pool_codex_oauth'],
          model: 'gpt-5.4',
          reasoning_effort: 'high',
          tier: 'flagship',
          exclusive_group: 'video_director',
          priority: 100,
          auto_substitute: true,
          preferred_patterns: ['gpt-5.4', 'claude-sonnet-*'],
          lock_model: false,
        },
        {
          role_id: 'voice_actor',
          label: '配音演员',
          primary_pool_id: 'pool_media_drivers',
          fallback_pool_ids: [],
          model: 'speech-02-hd',
          reasoning_effort: null,
          tier: 'balanced',
          exclusive_group: 'voice_tts',
          priority: 90,
          auto_substitute: false,
          preferred_patterns: ['speech-02-*'],
          lock_model: false,
        },
      ],
      param_priority: 'role',
      is_builtin: true,
      created_at_ms: nowMs - 72 * 3600_000,
      updated_at_ms: nowMs - 3600_000,
    },
    {
      id: 'hub_voice_studio',
      name: '逐句配音专精组合',
      description: '聚焦逐句文案校对与 MiniMax / TTS 音色合成',
      primary_track: {
        track: 'adaptive',
        pool_chain: ['pool_api_sticky'],
        model: 'gpt-5.4-mini',
        reasoning_effort: 'medium',
        preferred_cli_backend: null,
      },
      step_assignments: [
        {
          role_id: 'voice_actor',
          label: '配音合成',
          primary_pool_id: 'pool_media_drivers',
          fallback_pool_ids: [],
          model: 'speech-02-hd',
          reasoning_effort: null,
          tier: 'balanced',
          exclusive_group: 'voice_tts',
          priority: 100,
          auto_substitute: false,
          preferred_patterns: ['speech-02-*'],
          lock_model: false,
        },
      ],
      param_priority: 'role',
      is_builtin: true,
      created_at_ms: nowMs - 72 * 3600_000,
      updated_at_ms: nowMs - 3600_000,
    },
  ];

  const methodComboBindings: MethodComboBinding[] = [
    {
      method_id: 'code-crud-feature-v1',
      combo_hub_id: 'hub_code_adaptive',
      is_recommended: true,
      sort_order: 1,
    },
    {
      method_id: 'mcn-short-video-v1',
      combo_hub_id: 'hub_video_director',
      is_recommended: true,
      sort_order: 1,
    },
    {
      method_id: 'mcn-short-video-v1',
      combo_hub_id: 'hub_voice_studio',
      is_recommended: false,
      sort_order: 2,
    },
  ];

  const employees: EmployeeRecord[] = [
    {
      id: 'emp_rust_architect',
      department_id: 'dept_engineering',
      name: 'Rust 架构师',
      persona_prompt: '专注于高并发、零死锁与严格类型契约的工程交付。',
      avatar_kind: 'code',
      role_id: 'rust_architect',
      method_id: 'code-crud-feature-v1',
      combo_hub_id: 'hub_code_adaptive',
      model_hub: {
        primary_track: comboHubs[0]!.primary_track,
        step_assignments: structuredClone(comboHubs[0]!.step_assignments),
        param_priority: 'role',
        usage_priority: { mode: 'matrix' },
      },
      workspace_id: 'ws_code_meridian',
      view_kind: 'code',
      status: 'idle',
      sort_order: 1,
      created_at_ms: nowMs - 72 * 3600_000,
      updated_at_ms: nowMs - 9 * 60_000,
    },
    {
      id: 'emp_video_director',
      department_id: 'dept_media',
      name: '视频导演',
      persona_prompt: '统筹无限画布分镜、时间线节奏与成片质检交付。',
      avatar_kind: 'video',
      role_id: 'video_director',
      method_id: 'mcn-short-video-v1',
      combo_hub_id: 'hub_video_director',
      model_hub: {
        primary_track: comboHubs[1]!.primary_track,
        step_assignments: structuredClone(comboHubs[1]!.step_assignments),
        param_priority: 'role',
        usage_priority: { mode: 'matrix' },
      },
      workspace_id: 'ws_vid_mv',
      view_kind: 'video',
      status: 'idle',
      sort_order: 1,
      created_at_ms: nowMs - 72 * 3600_000,
      updated_at_ms: nowMs - 4 * 60_000,
    },
    {
      id: 'emp_voice_actor',
      department_id: 'dept_media',
      name: '旁白配音师',
      persona_prompt: '负责逐句旁白润色、音色绑定与停顿节奏校准。',
      avatar_kind: 'voice',
      role_id: 'voice_actor',
      method_id: 'mcn-short-video-v1',
      combo_hub_id: 'hub_voice_studio',
      model_hub: {
        primary_track: comboHubs[2]!.primary_track,
        step_assignments: structuredClone(comboHubs[2]!.step_assignments),
        param_priority: 'role',
        usage_priority: { mode: 'matrix' },
      },
      workspace_id: 'ws_vid_mv',
      view_kind: 'video',
      status: 'running',
      sort_order: 2,
      created_at_ms: nowMs - 72 * 3600_000,
      updated_at_ms: nowMs - 60_000,
    },
  ];

  return {
    departments,
    employees,
    comboHubs,
    methodComboBindings,
  };
}
