import type {
  AssetTransportSpec,
  ParameterRule,
  ProviderCategory,
  ProviderJobState,
  ProviderRuntimeVoiceInput,
  ProviderWarning,
  ResolvedOperationSchema,
} from '../../src/shared/provider-runtime.ts';
import type { HttpClient } from './http.ts';

export type {
  AssetTransportSpec,
  ParameterRule,
  ProviderCategory,
  ProviderJobState,
  ProviderWarning,
  ResolvedOperationSchema,
};
export type ManagedVoice = ProviderRuntimeVoiceInput;
export type GenerationCategory = ProviderCategory;
export type ProviderState = ProviderJobState;

export const CANONICAL_OPERATIONS = [
  'generate_image',
  'generate_video',
  'generate_speech',
] as const;
export const ASSET_FIELDS = [
  'reference_asset_ids',
  'first_frame_asset_id',
  'last_frame_asset_id',
] as const;

export interface ModelInfo {
  id: string;
  label?: string;
  note?: string;
}

export type ProviderModels = Partial<Record<ProviderCategory, ModelInfo[]>>;
export type ProviderModelSelection = Partial<Record<ProviderCategory, string>>;

export interface ProviderConfig {
  id: string;
  kind: string;
  label: string;
  keyRef?: string;
  defaultParametersByOperation?: Record<string, Record<string, unknown>>;
  base?: string;
  speechBase?: string;
  unavailable?: boolean;
  models?: ProviderModelSelection;
  [key: string]: unknown;
}

export interface ProviderFieldOption {
  value: unknown;
  label: string;
}

export interface ProviderField {
  type?: string;
  key: string;
  label: string;
  default?: unknown;
  options?: ProviderFieldOption[];
  placeholder?: string;
  optional?: boolean;
}

export interface JsonSchema {
  type?: string | string[];
  properties?: Record<string, JsonSchema>;
  required?: string[];
  items?: JsonSchema;
  enum?: unknown[];
  minimum?: number;
  maximum?: number;
  default?: unknown;
  format?: string;
  contentEncoding?: string;
  description?: string;
  allOf?: JsonSchema[];
  $ref?: string;
  [key: string]: unknown;
}

export interface CatalogTool {
  name: string;
  description?: string;
  inputSchema?: JsonSchema;
  [key: string]: unknown;
}

export interface CatalogCategory {
  id: string;
  label?: string;
  summary?: string;
  companions?: string[];
}

export interface CatalogDefinition {
  group?: string;
  category?: CatalogCategory;
  [key: string]: unknown;
}

export interface CatalogCapability {
  capability: string;
  tool?: string;
  task?: boolean;
  label?: string;
  primary?: string;
  fallbacks?: string[];
  [key: string]: unknown;
}

export interface CatalogExtra {
  name: string;
  description?: string;
  inputSchema?: JsonSchema;
  category: string;
  job?: boolean;
  supportsInlineAudio?: boolean;
}

export type ProviderSupports = Record<string, string[]>;

export interface ProviderCatalog {
  categories?: string[];
  supports: ProviderSupports;
  models?: ProviderModels;
  extras?: CatalogExtra[];
  schemas?: Record<string, JsonSchema>;
  modelSchemas?: Record<string, Record<string, ResolvedOperationSchema>>;
  supportsManagedVoice?: boolean;
  raw?: { models?: unknown[]; [key: string]: unknown };
  [key: string]: unknown;
}

export interface ProviderArtifact {
  kind?: string;
  mime?: string;
  ext?: string;
  url?: string;
  data?: Buffer | Uint8Array;
  body?: Response;
  media?: string | Record<string, unknown>;
  remoteId?: string;
}

export interface ProviderAsset {
  id: string;
  rel?: string;
  abs?: string;
  kind?: string;
  mime?: string;
  size?: number;
  data?: Buffer | Uint8Array;
  remote?: string;
  expiresAt?: number;
  dataUri?: () => string;
}

export interface ProviderToolArgs {
  request_id?: unknown;
  prompt?: unknown;
  negative_prompt?: unknown;
  reference_asset_ids?: unknown;
  first_frame_asset_id?: unknown;
  last_frame_asset_id?: unknown;
  aspect_ratio?: unknown;
  size?: unknown;
  n?: unknown;
  seed?: unknown;
  duration_seconds?: unknown;
  resolution?: unknown;
  fps?: unknown;
  generate_audio?: unknown;
  text?: unknown;
  voice?: unknown;
  speed?: unknown;
  format?: unknown;
  providerOptions?: Record<string, Record<string, unknown>>;
  strictParameters?: boolean;
  options?: Record<string, unknown>;
  [key: string]: unknown;
}

export interface ProviderSubmitInput {
  tool: string;
  args: ProviderToolArgs;
  model?: string;
  mode?: string;
  catalog?: ProviderCatalog;
}

export interface ProviderSubmitResult {
  id?: string;
  handle?: string;
  state: ProviderState;
  artifacts?: ProviderArtifact[];
  error?: string;
  warnings?: ProviderWarning[];
  info?: Record<string, unknown>;
}

export interface ProviderPollResult {
  /** Upstream job ID when the polling handle also carries protocol metadata. */
  jobId?: string;
  state: ProviderState;
  artifacts?: ProviderArtifact[];
  error?: string;
  progress?: number;
  warnings?: ProviderWarning[];
  info?: Record<string, unknown>;
}

export interface ProviderJobSummary {
  id: string;
  state: string;
  tool?: string;
  request_id?: string;
  at?: string;
}

export interface ProviderIO {
  p: ProviderConfig;
  key: string;
  http: HttpClient;
  log?: (...args: unknown[]) => void;
}
export type DriverIO = ProviderIO;

export interface SchemaQuery {
  operation: string;
  model?: string;
  mode?: string;
  catalog?: ProviderCatalog;
}

export interface UploadedAssetInfo {
  remote: string;
  remoteId?: string;
  expiresAt?: number;
  info?: Record<string, unknown>;
}

export interface ProtocolDriver {
  id: string;
  label: string;
  description?: string;
  fields?: ProviderField[];
  models?: ProviderModels;
  supports?: ProviderSupports;
  extras?: CatalogExtra[];
  modes?: Record<string, string[]>;
  inlineAssets?: boolean;
  assetTransport?: AssetTransportSpec;
  supportsManagedVoice?: boolean;
  ownsParameterPolicy?: boolean;
  optionsDoc?: Partial<Record<ProviderCategory, string>>;
  providerOptionsSchema?: Record<string, unknown>;
  normalize(config: ProviderConfig): ProviderConfig;
  listModels?(io: ProviderIO): Promise<{ models?: ProviderModels; source?: string; note?: string }>;
  catalog?(io: ProviderIO): Promise<ProviderCatalog>;
  resolveSchema?(
    io: ProviderIO,
    query: SchemaQuery,
  ): Promise<ResolvedOperationSchema | null> | ResolvedOperationSchema | null;
  probe(io: ProviderIO): Promise<Record<string, unknown>>;
  submit(io: ProviderIO, input: ProviderSubmitInput): Promise<ProviderSubmitResult>;
  poll(
    io: ProviderIO,
    input: { handle: string; wait?: number; operation?: string },
  ): Promise<ProviderPollResult>;
  cancel?(io: ProviderIO, input: { handle: string }): Promise<unknown>;
  importAsset?(
    io: ProviderIO,
    input: { kind: string; abs: string; rel?: string },
  ): Promise<{ id: string; info?: unknown }>;
  uploadAsset?(
    io: ProviderIO,
    input: { kind: string; abs?: string; data?: Buffer | Uint8Array; mime: string; rel?: string },
  ): Promise<UploadedAssetInfo>;
  resolveVoice?(
    io: ProviderIO,
    voice: ManagedVoice,
    ctx: { model?: string; catalog?: ProviderCatalog },
  ): Promise<string | Record<string, unknown>>;
  extra?(
    io: ProviderIO,
    input: { name: string; args: Record<string, unknown>; model?: string },
  ): Promise<unknown>;
  artifact?(io: ProviderIO, input: { id: string }): Promise<Record<string, unknown>>;
  artifactContent?(io: ProviderIO, input: { id: string }): Promise<Response>;
  listJobs?(
    io: ProviderIO,
    input: { offset?: number; limit?: number },
  ): Promise<ProviderJobSummary[]>;
}

export type ProviderKind = ProtocolDriver;
