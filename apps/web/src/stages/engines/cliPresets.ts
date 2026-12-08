/**
 * CLI driver preset definitions and plain Chinese labels for routing strategies and connection modes.
 */
import type {
  CliAuthMode,
  CliDriverPreset,
  CliProtocol,
  CliProtocolDescriptor,
  LlmProtocol,
  LlmProtocolDescriptor,
  PoolEndpoint,
  RoutingStrategy,
} from '../../contracts/os.ts';

export const STRATEGY_LABEL: Record<RoutingStrategy, string> = {
  sticky_priority: '优先固定同一账号',
  most_remaining: '优先用剩余额度最多的',
  expiring_soon: '优先用即将重置额度的',
  weighted_round_robin: '按权重轮流分配',
  lowest_latency: '优先用响应最快的',
};

export const PROTOCOL_LABEL: Record<CliProtocol, string> = {
  acp: '标准助手协议 (ACP)',
  codex_app_server: 'Codex 长连接服务',
  dsh_headless_json: 'DSH 命令行模式',
  dsh_rpc: 'DSH 远程调用',
};

export const AUTH_MODE_LABEL: Record<CliAuthMode, string> = {
  isolated_home: '独立账号目录登录',
  api_key_isolated: '独立环境变量密钥',
  host_auth: '使用本机已登录账号',
};

export const CLI_PROTOCOL_OPTIONS: readonly CliProtocol[] = [
  'acp',
  'codex_app_server',
  'dsh_headless_json',
  'dsh_rpc',
];

export const DEFAULT_LLM_PROTOCOL_DESCRIPTORS: readonly LlmProtocolDescriptor[] = [
  {
    id: 'openai_completions',
    display_name: 'OpenAI Chat Completions',
    wire_family: 'openai_completions',
    supports_responses: false,
    is_builtin: true,
  },
  {
    id: 'openai_responses',
    display_name: 'OpenAI Responses',
    wire_family: 'openai_responses',
    supports_responses: true,
    is_builtin: true,
  },
  {
    id: 'anthropic_messages',
    display_name: 'Anthropic Messages',
    wire_family: 'anthropic_messages',
    supports_responses: false,
    is_builtin: true,
  },
  {
    id: 'google_generative_ai',
    display_name: 'Google Gemini API',
    wire_family: 'google_generative_ai',
    supports_responses: false,
    is_builtin: true,
  },
];

export const DEFAULT_CLI_PROTOCOL_DESCRIPTORS: readonly CliProtocolDescriptor[] = [
  { id: 'acp', display_name: 'ACP (Stdio JSON-RPC)', transport: 'stdio_jsonrpc', is_builtin: true },
  {
    id: 'codex_app_server',
    display_name: 'Codex App Server',
    transport: 'stdio_jsonrpc',
    is_builtin: true,
  },
  {
    id: 'dsh_headless_json',
    display_name: 'DSH Headless JSON',
    transport: 'stdio_jsonl',
    is_builtin: true,
  },
  { id: 'dsh_rpc', display_name: 'DSH RPC', transport: 'stdio_jsonrpc', is_builtin: true },
];

export function buildLlmProtocolOptions(params: {
  descriptors?: readonly LlmProtocolDescriptor[];
  endpoints?: readonly PoolEndpoint[];
  currentProtocol?: LlmProtocol | null;
  lang?: 'zh' | 'en';
}): { value: string; label: string }[] {
  const source =
    params.descriptors && params.descriptors.length > 0
      ? params.descriptors
      : DEFAULT_LLM_PROTOCOL_DESCRIPTORS;
  const seen = new Set<string>();
  const list: { value: string; label: string }[] = [];
  for (const desc of source) {
    if (!desc.id || seen.has(desc.id)) continue;
    seen.add(desc.id);
    list.push({ value: desc.id, label: desc.display_name || desc.id });
  }
  for (const ep of params.endpoints ?? []) {
    if (ep.endpoint_kind.kind === 'llm_api' && ep.endpoint_kind.protocol && !seen.has(ep.endpoint_kind.protocol)) {
      seen.add(ep.endpoint_kind.protocol);
      list.push({
        value: ep.endpoint_kind.protocol,
        label:
          params.lang === 'en'
            ? `Custom (${ep.endpoint_kind.protocol})`
            : `自定义 (${ep.endpoint_kind.protocol})`,
      });
    }
  }
  if (params.currentProtocol && !seen.has(params.currentProtocol)) {
    list.push({
      value: params.currentProtocol,
      label:
        params.lang === 'en'
          ? `Custom (${params.currentProtocol})`
          : `自定义 (${params.currentProtocol})`,
    });
  }
  return list;
}

export function buildCliProtocolOptions(params: {
  descriptors?: readonly CliProtocolDescriptor[];
  cliPresets?: readonly CliDriverPreset[];
  currentProtocol?: CliProtocol | null;
  lang?: 'zh' | 'en';
}): { value: string; label: string }[] {
  const source =
    params.descriptors && params.descriptors.length > 0
      ? params.descriptors
      : DEFAULT_CLI_PROTOCOL_DESCRIPTORS;
  const seen = new Set<string>();
  const list: { value: string; label: string }[] = [];
  for (const desc of source) {
    if (!desc.id || seen.has(desc.id)) continue;
    seen.add(desc.id);
    const localized =
      params.lang === 'en' ? desc.display_name || desc.id : PROTOCOL_LABEL[desc.id] ?? desc.display_name ?? desc.id;
    list.push({ value: desc.id, label: localized });
  }
  for (const preset of params.cliPresets ?? []) {
    if (preset.protocol && !seen.has(preset.protocol)) {
      seen.add(preset.protocol);
      list.push({
        value: preset.protocol,
        label:
          params.lang === 'en'
            ? preset.protocol
            : PROTOCOL_LABEL[preset.protocol] ?? preset.protocol,
      });
    }
  }
  if (params.currentProtocol && !seen.has(params.currentProtocol)) {
    list.push({
      value: params.currentProtocol,
      label:
        params.lang === 'en'
          ? params.currentProtocol
          : PROTOCOL_LABEL[params.currentProtocol] ?? params.currentProtocol,
    });
  }
  return list;
}

export const CLI_AUTH_MODE_OPTIONS: readonly CliAuthMode[] = [
  'isolated_home',
  'api_key_isolated',
  'host_auth',
];

export const CLI_PILL_SPECS: readonly {
  id: string;
  label: string;
  defaults: {
    pool_id: string;
    driver_id: string;
    protocol: CliProtocol;
    command: string;
    args: string[];
    auth_mode: CliAuthMode;
  };
}[] = [
  {
    id: 'agy',
    label: 'Antigravity',
    defaults: {
      pool_id: 'pool_cli_agy',
      driver_id: 'agy',
      protocol: 'acp',
      command: 'agy',
      args: ['acp'],
      auth_mode: 'isolated_home',
    },
  },
  {
    id: 'codex',
    label: 'Codex',
    defaults: {
      pool_id: 'pool_cli_codex',
      driver_id: 'codex',
      protocol: 'codex_app_server',
      command: 'codex',
      args: ['app-server'],
      auth_mode: 'isolated_home',
    },
  },
  {
    id: 'gemini',
    label: 'Gemini CLI',
    defaults: {
      pool_id: 'pool_cli_gemini',
      driver_id: 'gemini',
      protocol: 'acp',
      command: 'gemini',
      args: ['--experimental-acp'],
      auth_mode: 'isolated_home',
    },
  },
  {
    id: 'dsh',
    label: 'DSH CLI',
    defaults: {
      pool_id: 'pool_cli_dsh',
      driver_id: 'dsh',
      protocol: 'dsh_headless_json',
      command: 'dsh',
      args: ['--headless', '--json'],
      auth_mode: 'api_key_isolated',
    },
  },
  {
    id: 'custom_acp',
    label: '自定义工具',
    defaults: {
      pool_id: 'pool_cli_custom',
      driver_id: 'custom_acp',
      protocol: 'acp',
      command: '',
      args: [],
      auth_mode: 'host_auth',
    },
  },
];
