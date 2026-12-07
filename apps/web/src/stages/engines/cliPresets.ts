/**
 * CLI driver preset definitions and plain Chinese labels for routing strategies and connection modes.
 */
import type { CliAuthMode, CliProtocol, RoutingStrategy } from '../../contracts/os.ts';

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
