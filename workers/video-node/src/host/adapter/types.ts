// HostAdapter boundary (Wave 3 Track 3B, narrowed in Stage 5 Sub-wave 5.2, neutralized in Wave D):
// Isolates core workbench/agent/isolation/package services from host-specific runtime glue.

export interface HostHttpRequest {
  method?: string;
  url?: string;
  headers?: Record<string, string | string[] | undefined>;
  socket?: { remoteAddress?: string };
  [Symbol.asyncIterator]?: () => AsyncIterator<Buffer | Uint8Array | string>;
}

export interface HostHttpResponse {
  statusCode: number;
  headersSent?: boolean;
  setHeader(name: string, value: number | string | readonly string[]): unknown;
  write?: (chunk: unknown) => unknown;
  end(chunk?: unknown): unknown;
}

export interface HostRouteRegistration {
  kind: 'exact' | 'prefix';
  path: string;
  handler: (req: HostHttpRequest, res: HostHttpResponse) => unknown;
}

export interface HostConnectionCheck {
  available: boolean;
  hasRejectionFn: boolean;
  rejection?: number;
  error?: string;
}

export interface HostSessionHeader {
  cwd?: string;
  agentPreset?: string;
  origin?: string;
  delegationDepth?: number;
}

export interface HostLlmCallConfig {
  provider: string;
  model: string;
  reasoningEffort?: string;
  temperature?: number;
  maxTokens?: number;
  stop?: string[];
}

export interface HostEpochHeader {
  config?: HostLlmCallConfig;
  adapterDefaults?: {
    reasoningEffort?: boolean;
    maxTokens?: boolean;
  };
  tools?: ReadonlyArray<{
    deferLoading?: true;
    name: string;
    description?: string;
    parameters?: Record<string, unknown>;
  }>;
}

export interface HostLlmToolHistory {
  readonly tools: readonly HostLlmToolSchema[];
  readonly updates: ReadonlyArray<{
    readonly messageId: string;
    readonly additions: readonly HostLlmToolSchema[];
  }>;
}

export interface HostSessionEvent {
  type?: string;
  time?: number | string;
  ts?: number | string;
  data?: Record<string, unknown>;
  [key: string]: unknown;
}

export interface HostSession {
  id?: string;
  header?: HostSessionHeader;
  requestHeader?: () => HostEpochHeader | undefined;
  deriveMessages?: () => ReadonlyArray<HostLlmRequestMessage>;
  toolHistory?: () => HostLlmToolHistory;
  requestContext?: () =>
    | {
        provider: string;
        model: string;
        contextWindow?: number;
        systemPromptUpdate?: string;
      }
    | undefined;
  append?: (type: string, data: unknown, opts?: Record<string, unknown>) => unknown;
  snapshotEvents?: () => HostSessionEvent[];
}

export interface HostUserMessage {
  id?: string;
  role: 'user';
  content: ReadonlyArray<{ type: 'text'; text: string }>;
  source?: { kind: string; [key: string]: unknown };
}

export interface HostAgentInboxItem {
  id?: string;
  source?: { kind?: string };
  [key: string]: unknown;
}

export interface HostAgent {
  id?: string;
  status?: string;
  ctx?: { get?: (name: string) => unknown };
  session?: HostSession;
  model?: {
    current?: () => { provider?: string; model?: string; reasoningEffort?: string } | undefined;
  };
  options?: {
    provider?: string;
    model?: string;
    reasoningEffort?: string;
    maxTokens?: number;
  };
  inbox?: {
    nextStep?: HostAgentInboxItem[];
    remove?: (id: string) => unknown;
  };
  cancel?: (reason: unknown, opts?: { keepInbox?: boolean }) => unknown;
  followup?: (msg: HostUserMessage | unknown) => unknown;
  steer?: (msg: HostUserMessage | unknown) => unknown;
  whenIdle?: () => Promise<unknown>;
}

export interface HostPreStepPayload {
  agent?: HostAgent;
  step?: number;
  signal?: AbortSignal;
  messages?: unknown[];
  [key: string]: unknown;
}

export interface HostPreStepDecision {
  kind?: string;
  messages?: unknown[];
  [key: string]: unknown;
}

export interface HostAgentContext {
  on?: (
    event: string,
    listener: (
      payload: { signal?: AbortSignal; [key: string]: unknown },
      next: () => Promise<HostPreStepDecision | undefined>,
    ) => unknown,
    options?: { prepend?: boolean },
  ) => (() => void) | void;
}

export interface HostExecutionActor {
  readonly actorId: string;
  readonly kind: 'main' | 'subagent' | 'external-mcp' | 'ui';
  readonly workspaceDir: string;
  readonly mode: 'creation' | 'workshop';
  readonly role: 'main' | 'sub';
  readonly sessionId?: string;
  readonly allowedPacks?: ReadonlySet<string>;
  readonly readOnly?: boolean;
  readonly leaseHolderId?: string;
  readonly scope?: object;
}

export interface HostToolExec {
  attachments?: HostAttachmentPort;
  agent?: HostAgent;
  actor?: HostExecutionActor;
  name?: string;
  arguments?: Record<string, unknown>;
  signal?: AbortSignal;
}

export type HostToolResult =
  | { ok: boolean; text?: string; [key: string]: unknown }
  | Record<string, unknown>;

export interface HostToolDefinition {
  name: string;
  description?: string;
  parameters?: Record<string, unknown>;
  output?: unknown;
  timeoutMs?: number;
  isConcurrencySafe?: () => boolean;
  execute(
    args: Record<string, unknown>,
    exec: HostToolExec,
  ): Promise<HostToolResult | unknown> | HostToolResult | unknown;
  [key: string]: unknown;
}

export interface HostToolWhenOptions {
  when?(exec: HostToolExec): boolean;
}

export interface HostScopedTools {
  restrict?: (options: { allow: string[] }) => () => void;
  register?: (definition: HostToolDefinition) => () => void;
}

export interface HostToolsResolveResult {
  dispose?: () => void;
  [key: string]: unknown;
}

export interface HostToolsPort {
  register: (definition: HostToolDefinition, options?: HostToolWhenOptions) => () => void;
  /** Binding inspects registered identities. Execution also checks current activation. */
  get?: (
    name: string,
    agent?: HostAgent,
    options?: { forExecution?: boolean },
  ) => HostToolDefinition | undefined;
  definitions?: (agent?: HostAgent, resolvedSet?: unknown) => HostToolDefinition[];
  resolve?: (input: {
    agent: HostAgent;
    modelSelection: Record<string, unknown>;
    signal: AbortSignal;
  }) => Promise<HostToolsResolveResult | undefined>;
  guard?: (fn: (exec: HostToolExec) => string | undefined) => () => void;
  forAgent: (agent: HostAgent) => HostScopedTools | undefined;
}

export interface HostHttpPort {
  registerRoute: (route: HostRouteRegistration) => () => void;
  checkConnection: (req: HostHttpRequest) => HostConnectionCheck;
}

export interface HostLifecyclePort {
  effect: (fn: () => void | (() => void), label?: string) => unknown;
  provide: (name: string, service: unknown) => void;
}

export interface HostToolExecuteResult {
  isError?: boolean;
  value?: { ok?: boolean; text?: string; [key: string]: unknown };
  [key: string]: unknown;
}

export interface HostToolPostExecuteDecision {
  kind?: string;
  content?: unknown;
  feedback?: Array<{ type: string; text: string }>;
  [key: string]: unknown;
}

export interface HostSystemPromptAssemblyResult {
  variables?: Record<string, unknown>;
  contexts?: Array<{ name?: string; text?: string; interpolate?: boolean; [key: string]: unknown }>;
  [key: string]: unknown;
}

export interface HostEventMap {
  'agent/created': [payload: { agent: HostAgent; source?: string }];
  'agent/pre-step': [payload: HostPreStepPayload, next: () => Promise<HostPreStepDecision>];
  'agent/disposed': [payload: { agent: HostAgent }];
  'agent/turn-stopping': [payload: { agent?: HostAgent; turn?: number; signal?: AbortSignal }];
  'agent/assistant-stream': [
    payload: {
      agent?: HostAgent;
      frame?: { type?: string; chunk?: { type?: string; text?: string }; [key: string]: unknown };
    },
  ];
  'agent/inbox/inserted': [
    payload: {
      agent?: HostAgent;
      message?: HostUserMessage | { source?: { kind?: string }; [key: string]: unknown };
    },
  ];
  'session/event': [session: HostSession, event: HostSessionEvent];
  'system-prompt/assemble': [
    assembly: unknown,
    context: { agent?: HostAgent; [key: string]: unknown },
    next: () => Promise<HostSystemPromptAssemblyResult>,
  ];
  'tools/change': [];
  'tools/execute': [exec: HostToolExec, next: () => Promise<unknown>];
  'tools/pre-execute': [exec: HostToolExec, next: () => Promise<unknown>];
  'tools/post-execute': [
    exec: HostToolExec,
    result: HostToolExecuteResult,
    next: () => Promise<HostToolPostExecuteDecision>,
  ];
}

export interface HostEventsPort {
  on<K extends keyof HostEventMap>(
    event: K,
    listener: (...args: HostEventMap[K]) => unknown,
    options?: { prepend?: boolean },
  ): () => void;
  on(
    event: string,
    listener: (...args: unknown[]) => unknown,
    options?: { prepend?: boolean },
  ): () => void;
}

export interface HostLoggerPort {
  info: (message: string) => void;
  warn: (message: string) => void;
}

export interface HostAgentsPort {
  get?: (sessionId: string) => HostAgent | undefined;
  list?: () => HostAgent[];
  create?: (input: {
    sessionId?: string;
    agentOptions?: Record<string, unknown>;
    meta?: Record<string, unknown>;
    setup: (agentCtx: HostAgentContext, agent?: HostAgent) => Promise<void> | void;
  }) => Promise<{ agent: HostAgent; dispose: () => Promise<void> | void }>;
  resume?: (input: {
    resumeSessionId: string;
    agentOptions?: Record<string, unknown>;
    signal?: AbortSignal;
    setup: (agentCtx: HostAgentContext, agent: HostAgent) => Promise<void> | void;
  }) => Promise<{ agent: HostAgent; dispose: () => Promise<void> | void }>;
  turnBoundaryOf?: (
    session: HostSession | undefined,
  ) => { openTurnStartSeq: unknown; lastTurn: number } | undefined;
  createUserMessage: (text: string) => Promise<HostUserMessage>;
  applyModelSelection: (agentCtx: HostAgentContext) => Promise<unknown>;
}

export interface HostSubagentActivationResult {
  output?: unknown;
  outputText?: string;
  stopReason?: string;
  [key: string]: unknown;
}

export interface HostSubagentsPort {
  startActivation?: (input: {
    provider: string;
    agentPreset: string;
    parent: HostAgent;
    childId?: string;
    label: string;
    name?: string;
    prompt: Array<{ type: 'text'; text: string }>;
    signal?: AbortSignal;
    delivery: string;
    maxDepth: number;
  }) => Promise<{
    childId: string;
    name?: string;
    result: Promise<HostSubagentActivationResult>;
    dispose: () => Promise<void> | void;
  }>;
}

export interface HostSessionObservation {
  projections?: { values?: Record<string, unknown> };
  header?: HostSessionHeader;
  events?: HostSessionEvent[];
  [Symbol.dispose]?: () => void;
}

export interface HostSessionEventRecord {
  event?: HostSessionEvent;
  type?: string;
  time?: number | string;
  ts?: number | string;
  data?: Record<string, unknown>;
  [key: string]: unknown;
}

export interface HostSessionsPort {
  create?: (input: {
    cwd: string;
    agentPreset: string;
  }) => Promise<{ sessionId: string; [key: string]: unknown }>;
  prompt?: (
    input: {
      sessionId: string;
      requestId: string;
      mode: string;
      content: Array<{ type: 'text'; text: string }>;
    },
    signal: AbortSignal,
  ) => Promise<unknown>;
  cancel?: (input: { sessionId: string }) => Promise<unknown> | unknown;
  resolveAgent?: (sessionId: string) => Promise<{ agent?: HostAgent } | undefined>;
  events?: (
    input: { address: Record<string, unknown>; maxMessages: number },
    signal: AbortSignal,
  ) => Promise<{ records?: HostSessionEventRecord[] } | undefined>;
  flush?: (session: HostSession) => Promise<void>;
  observeSession?: (sessionId: string) => Promise<HostSessionObservation>;
}

export interface HostPresetsPort {
  presetForSession?: (session: HostSession | undefined) => string | undefined;
  composedPreset?: (agent: HostAgent) => string | undefined;
  mount?: (agentCtx: HostAgentContext, presetId: string) => Promise<void>;
  select?: (agent: HostAgent, presetId: string) => Promise<void>;
}

export interface HostWorkingDirectoryPort {
  get?: (session: HostSession | undefined) => string | undefined;
  ensure?: (agent: HostAgent, signal?: AbortSignal) => Promise<string | undefined>;
  set?: (agent: HostAgent, dir: string) => Promise<void>;
}

export interface HostModelPort {
  currentSelection?: () => Record<string, unknown> | undefined;
}

export interface HostWorkspaceEntry {
  id?: string;
  title?: string;
  setTitle?: (title: string) => Promise<void> | void;
  attachSession?: (sessionId: string) => Promise<void> | void;
  [key: string]: unknown;
}

export interface HostWorkspaceRegistryPort {
  archivedSessionIds: () => string[];
  resolveByPath?: (dir: string) => Promise<HostWorkspaceEntry | undefined>;
  create?: (dir: string, title: string) => Promise<HostWorkspaceEntry | undefined>;
}

export interface HostPromptPort {
  registerSystemPrompt: (spec: {
    variableName: string;
    renderGuide: (agent?: HostAgent) => string;
    contextName: string;
    order: number;
    renderState: (agent?: HostAgent) => string;
    onReadyChange?: (ready: boolean) => void;
  }) => void;
  assemble?: (input: { scope: unknown; agent: HostAgent }) => Promise<{
    tools?: Array<{ name: string }>;
    sections?: Array<{ name?: string; id?: string }>;
  }>;
}

export interface HostSkillsPort {
  registerProvider: (
    label: string,
    factory: (control: { invalidate: () => void }) => { provider: unknown; dispose?: () => void },
  ) => void;
}

export interface HostCredentialService {
  describe?: (
    keyRef: string,
  ) => Promise<{ configured?: boolean; source?: string; writable?: boolean }>;
  resolve?: (keyRef: string) => Promise<{ value?: string } | null>;
  set?: (keyRef: string, value: string) => Promise<unknown>;
  unset?: (keyRef: string) => Promise<unknown>;
}

export interface HostServicesPort {
  has: (name: string) => boolean;
  credentials: () => HostCredentialService | null;
}

export interface HostLlmTokenUsage {
  inputTokens: number;
  outputTokens: number;
  totalTokens?: number;
  cacheReadTokens?: number;
  cacheWriteTokens?: number;
  reasoningTokens?: number;
}

export type HostLlmFinishReason =
  | { kind: 'stop' | 'tool-calls' | 'max-tokens' }
  | { kind: 'error' | 'aborted'; failure?: unknown };

export type HostLlmStreamChunk =
  | { type: 'block-start'; index: number; blockType: string }
  | { type: 'text-delta'; index: number; text: string }
  | { type: 'reasoning-delta'; index: number; text: string }
  | { type: 'tool-call-delta'; index: number; id: string; name?: string; argumentsDelta: string }
  | {
      type: 'block-end';
      index: number;
      block: { type?: string; text?: string; [key: string]: unknown };
    }
  | { type: 'usage'; usage: HostLlmTokenUsage }
  | { type: 'finish'; reason: HostLlmFinishReason; replayState?: unknown };

export interface HostLlmToolSchema {
  deferLoading?: true;
  name: string;
  description: string;
  parameters: Record<string, unknown>;
}

export interface HostLlmRequestMessage {
  readonly role: string;
  readonly content: ReadonlyArray<{ type: string; text?: string; [key: string]: unknown }> | string;
  [key: string]: unknown;
}

export interface HostLlmGenerateOptions {
  provider: string;
  model: string;
  reasoningEffort?: string;
  messages: HostLlmRequestMessage[];
  system?: string;
  tools?: HostLlmToolSchema[];
  toolHistory?: HostLlmToolHistory;
  temperature?: number;
  maxTokens?: number;
  stop?: string[];
  signal?: AbortSignal;
  sessionId?: string;
  purpose?: string;
  ephemeral?: boolean;
  toolChoice?: 'none' | 'auto' | 'inherit_parent';
  allowToolExecution?: boolean;
  allowMcpLazyStartup?: boolean;
}

export interface HostLlmPreparedCall {
  readonly config: HostLlmCallConfig;
  readonly context?: { readonly contextWindow: number };
  readonly adapterDefaults?: {
    readonly reasoningEffort?: boolean;
    readonly maxTokens?: boolean;
  };
  stream: (options: HostLlmGenerateOptions) => AsyncIterable<HostLlmStreamChunk>;
}

export interface HostLlmPort {
  prepareCall?: (
    config: HostLlmCallConfig,
    signal?: AbortSignal,
    configure?: (
      controls: {
        reasoningEffort?: string;
        temperature?: number;
        maxTokens?: number;
        stop?: string[];
      },
      model: { maxOutputTokens?: number; [key: string]: unknown },
    ) => {
      reasoningEffort?: string;
      temperature?: number;
      maxTokens?: number;
      stop?: string[];
    },
  ) => Promise<HostLlmPreparedCall>;
  stream?: (options: HostLlmGenerateOptions) => AsyncIterable<HostLlmStreamChunk>;
  listProviders?: () => Array<{ id?: string; name?: string; [key: string]: unknown }>;
  listModels?: (
    provider: string,
  ) => Promise<Array<{ id?: string; name?: string; [key: string]: unknown }>>;
  resolveModelInfo?: (
    provider: string,
    model: string,
    signal?: AbortSignal,
  ) => Promise<{
    context?: { contextWindow: number };
    systemPromptUpdate?: string;
    toolUpdate?: string;
    [key: string]: unknown;
  }>;
}

export interface HostCapabilities {
  readonly nativeComposerOverlay?: boolean;
  readonly mcpHost?: boolean;
  readonly auxPane?: boolean;
  readonly liveSessions?: boolean;
  readonly crossOriginTokenAuth?: boolean;
  readonly includeLegacyDshHome?: boolean;
}

export interface HostImageAttachmentRef {
  attachmentId: string;
  mediaType: 'image/png' | 'image/jpeg' | 'image/webp' | 'image/gif';
  bytes: number;
  width: number;
  height: number;
  name?: string;
  originalDimensions?: { width: number; height: number };
}

export interface HostAttachmentPort {
  isAvailable?(): boolean;
  saveImage(input: {
    data: Uint8Array | Buffer;
    mediaType: HostImageAttachmentRef['mediaType'];
    name?: string;
  }): Promise<HostImageAttachmentRef>;
  supportsImages?(exec?: HostToolExec): Promise<boolean>;
}

export interface HostAdapter {
  readonly kind: 'vw-host-adapter';
  readonly adapterName: string;
  readonly shellKind?: 'dsh' | 'standalone' | string;
  readonly configDir?: string;
  readonly capabilities?: HostCapabilities;
  readonly attachments?: HostAttachmentPort;
  readonly logger: HostLoggerPort;
  readonly lifecycle: HostLifecyclePort;
  readonly events: HostEventsPort;
  readonly http: HostHttpPort;
  readonly tools: HostToolsPort;
  readonly agents: HostAgentsPort;
  readonly subagents: HostSubagentsPort;
  readonly sessions: HostSessionsPort;
  readonly presets: HostPresetsPort;
  readonly workingDirectory: HostWorkingDirectoryPort;
  readonly model: HostModelPort;
  readonly llm?: HostLlmPort;
  readonly workspaceRegistry: HostWorkspaceRegistryPort;
  readonly prompt: HostPromptPort;
  readonly skills: HostSkillsPort;
  readonly services: HostServicesPort;
}
