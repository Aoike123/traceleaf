export type StandardProviderCategory = 'image' | 'video' | 'speech' | 'audio';
export type ProviderCategory = string;

export function providerRouteIds(
  view: {
    effective?: Partial<Record<string, string[]>>;
    preferredModels?: Partial<Record<string, { providerId: string }>>;
  },
  category: string,
): string[] {
  const first = view.preferredModels?.[category]?.providerId;
  return [...new Set([...(first ? [first] : []), ...(view.effective?.[category] || [])])];
}

export type ProviderJobState =
  | 'queued'
  | 'running'
  | 'succeeded'
  | 'failed'
  | 'canceling'
  | 'canceled'
  | 'unknown';

export interface ProviderWarning {
  code: 'unsupported' | 'clamped' | 'mapped';
  field: string;
  requested?: unknown;
  applied?: unknown;
  detail?: string;
}

export interface ParameterRule {
  key: string;
  label?: string;
  type: 'string' | 'integer' | 'number' | 'boolean' | 'array' | 'object';
  enum?: unknown[];
  min?: number;
  max?: number;
  step?: number;
  maxItems?: number;
  default?: unknown;
  required?: boolean;
  show_on?: Array<{ field: string; value?: unknown; in?: unknown[] }>;
  order?: number;
  description?: string;
}

export interface AssetTransportSpec {
  mode: 'inline-only' | 'upload-only' | 'hybrid';
  maxInlineBytes?: number;
  maxUploadBytes?: number;
  maxBodyBytes?: number;
  acceptedFormats?: Array<'url' | 'data-uri' | 'remote-id'>;
}

export interface ResolvedOperationSchema {
  operation: string;
  category: ProviderCategory;
  model?: string;
  mode?: string;
  coreFields: string[];
  parametersSchema: Record<string, unknown>;
  rules: ParameterRule[];
  providerOptionsSchema?: Record<string, unknown>;
  supportsManagedVoice?: boolean;
  assetTransport?: AssetTransportSpec;
}

export interface ProviderRuntimeAssetInput {
  id: string;
  role?: 'reference' | 'first_frame' | 'last_frame' | 'audio';
  kind: 'image' | 'video' | 'audio';
  abs?: string;
  rel?: string;
  mime?: string;
  size?: number;
  data?: Buffer | Uint8Array;
}

export interface ProviderRuntimeVoiceInput {
  kind: 'managed-voice';
  id: string;
  abs: string;
  mime: string;
  sha256: string;
  transcript: string;
  label: string;
  base64(): string;
  cached(provider: unknown, value?: string): string | undefined;
}

export interface ProviderRuntimeInvocation {
  dir?: string;
  operation: string; // 'generate_image' | 'generate_video' | 'generate_speech' | 'transcribe_audio' | extra
  requestId: string;
  inputs: {
    prompt?: string;
    negativePrompt?: string;
    text?: string;
    assets?: ProviderRuntimeAssetInput[];
    voice?: ProviderRuntimeVoiceInput;
    extra?: Record<string, unknown>;
  };
  parameters: {
    aspectRatio?: string;
    size?: string;
    n?: number;
    seed?: number;
    durationSeconds?: number;
    resolution?: string;
    speed?: number;
    format?: string;
    fps?: number;
    generateAudio?: boolean;
    providerOptions?: Record<string, Record<string, unknown>>;
    strictParameters?: boolean;
    options?: Record<string, unknown>;
  };
  output?: {
    kind?: 'image' | 'video' | 'audio' | 'text' | 'file';
    format?: string;
    saveTo?: string;
    mimeTypes?: string[];
  };
  providerSelection?: {
    providerId?: string;
    model?: string;
    allowFallback?: boolean;
  };
}

export interface ProviderRuntimeArtifact {
  remoteId?: string;
  kind: 'image' | 'video' | 'audio' | 'text' | 'file';
  mime?: string;
  ext?: string;
  url?: string;
  data?: Buffer | Uint8Array;
  durationSeconds?: number;
  width?: number;
  height?: number;
  media?: Record<string, unknown>;
}

export interface ProviderRuntimeJobResult {
  jobId?: string;
  providerId: string;
  providerLabel: string;
  operation: string;
  category: ProviderCategory;
  model?: string;
  handle?: string;
  state: ProviderJobState;
  progress?: number;
  artifacts?: ProviderRuntimeArtifact[];
  error?: string;
  ambiguous?: boolean;
  warnings?: ProviderWarning[];
  degraded?: {
    ignoredParameters?: string[];
    ignoredModel?: string;
    notes?: string[];
  };
  info?: Record<string, unknown>;
}

export interface ProviderRuntimeCapability {
  operation: string;
  category: ProviderCategory;
  description: string;
  job: boolean;
  canonical: boolean;
  parametersSchema: Record<string, unknown>;
  supportsFields?: string[];
  supportsManagedVoice?: boolean;
  supportsInlineAudio?: boolean;
  modes?: string[];
  modelSchemas?: Record<string, Record<string, ResolvedOperationSchema>>;
  parameterRules?: ParameterRule[];
  providerOptionsSchema?: Record<string, unknown>;
  assetTransport?: AssetTransportSpec;
}

export interface ProviderRuntimeProviderSummary {
  id: string;
  label: string;
  kind: string;
  unavailable?: boolean;
  models?: Partial<Record<ProviderCategory, string>>;
}

export interface ProviderRuntime {
  readonly pack: string;
  readonly categories: readonly ProviderCategory[];
  readonly agentModelToken: '__agent__';

  providers(dir?: string): {
    providers: ProviderRuntimeProviderSummary[];
    effective: Partial<Record<ProviderCategory, string[]>>;
    effectiveModels: Partial<Record<string, Partial<Record<ProviderCategory, string>>>>;
    preferredModels?: Partial<Record<ProviderCategory, { providerId: string; model: string }>>;
    fallbackRoutes?: Partial<Record<ProviderCategory, string[]>>;
    routes?: Partial<Record<ProviderCategory, string[]>>;
    models?: Partial<Record<string, Partial<Record<ProviderCategory, string>>>>;
  };

  capabilities(
    dir?: string,
    opts?: { fresh?: boolean },
  ): Promise<{
    providers: Array<{
      id: string;
      label: string;
      categories: ProviderCategory[];
      capabilities: ProviderRuntimeCapability[];
      models: Partial<
        Record<ProviderCategory, Array<{ id: string; label?: string; note?: string }>>
      >;
      optionsDoc?: Partial<Record<ProviderCategory, string>>;
    }>;
    errors: Array<{ providerId: string; message: string }>;
  }>;

  resolveSchema?(query: {
    dir?: string;
    providerId?: string;
    operation: string;
    model?: string;
    mode?: string;
  }): Promise<ResolvedOperationSchema | null>;

  invoke(
    req: ProviderRuntimeInvocation,
    opts?: {
      signal?: AbortSignal;
      onBeforeDispatch?: (attempt: {
        providerId: string;
        model?: string;
        requestId: string;
      }) => void | Promise<void>;
    },
  ): Promise<ProviderRuntimeJobResult>;

  poll(
    req: {
      dir?: string;
      providerId: string;
      handle: string;
      operation: string;
      category: ProviderCategory;
      waitSeconds?: number;
    },
    opts?: { signal?: AbortSignal },
  ): Promise<ProviderRuntimeJobResult>;

  cancel(req: {
    dir?: string;
    providerId: string;
    handle: string;
    operation: string;
    category: ProviderCategory;
  }): Promise<{ state: ProviderJobState; error?: string; info?: Record<string, unknown> }>;

  fetchArtifact(req: {
    signal?: AbortSignal;
    providerId: string;
    artifact: Pick<ProviderRuntimeArtifact, 'remoteId' | 'url' | 'mime' | 'ext' | 'kind'>;
    timeoutMs?: number;
  }): Promise<{ data?: Buffer | Uint8Array; response?: Response; mime?: string; ext?: string }>;
}

export function normalizeProviderJobState(raw: unknown): ProviderJobState {
  const s = String(raw ?? '')
    .trim()
    .toLowerCase();
  if (s === 'queued' || s === 'pending' || s === 'preparing' || s === 'queueing') return 'queued';
  if (s === 'running' || s === 'processing' || s === 'in_progress') return 'running';
  if (s === 'succeeded' || s === 'success' || s === 'completed') return 'succeeded';
  if (s === 'failed' || s === 'fail' || s === 'expired') return 'failed';
  if (s === 'canceling' || s === 'cancelling' || s === 'cancel_requested') return 'canceling';
  if (s === 'canceled' || s === 'cancelled') return 'canceled';
  return 'unknown';
}
