export type AssetSource = 'bundled' | 'local' | 'remote' | 'managed';
export interface AssetAttachment {
  mime: string;
  base64: string;
}
export type AssetContent =
  | { kind: 'text' | 'json'; text: string; attachments?: Record<string, AssetAttachment> }
  | { kind: 'binary'; mime: string; base64: string };
export interface AudioInfo {
  mime: string;
  bytes: number;
  sha256: string;
  duration?: number;
  sampleRate?: number;
}
export interface AssetItem {
  id: string;
  label: string;
  description?: string;
  tags?: string[];
  source: AssetSource;
  path?: string[];
  revision?: string;
  updatedAt?: string;
  preview?: { kind: 'image' | 'audio' | 'video' | 'text'; url?: string; text?: string };
  content?: AssetContent;
  extra?: Record<string, string>;
  audio?: AudioInfo;
  cloneReady?: boolean;
}
export interface AssetQuery {
  path: string[];
  q: string;
  cursor?: string;
  limit: number;
  recursive?: boolean;
  source?: AssetSource;
}
export interface AssetPage {
  folders: Array<{ name: string; label?: string; count?: number; sampleTags?: string[] }>;
  items: AssetItem[];
  next?: string;
}
export interface AssetInput {
  label: string;
  description?: string;
  tags?: string[];
  path: string[];
  content: AssetContent;
  extra?: Record<string, string>;
}
export interface AssetUpdateInput {
  label?: string;
  description?: string;
  tags?: string[];
  path?: string[];
  extra?: Record<string, string>;
  content?: AssetContent;
  transcriptChecked?: boolean;
}
export interface AssetUpdateResult {
  content?: AssetContent;
  extra?: Record<string, string>;
  preview?: AssetItem['preview'];
}
export interface AssetTrashItem {
  recoveryId: string;
  id: string;
  label: string;
  description?: string;
  tags?: string[];
  path?: string[];
  source: AssetSource;
  revision?: string;
  updatedAt?: string;
  deletedAt?: string;
  extra?: Record<string, string>;
  audio?: AudioInfo;
  preview?: AssetItem['preview'];
}
export interface AssetContext {
  id(source: Exclude<AssetSource, 'managed'>, key: string): string;
  key(id: string): { source: AssetSource; key: string };
  managed(): AssetItem[];
  browse(items: AssetItem[], query: AssetQuery): AssetPage;
}
export interface AssetType {
  capture?: boolean;
  type: string;
  label: string;
  description: string;
  assetClass: 'reference' | 'user';
  sources: AssetSource[];
  isCloneReady?(item: AssetItem): boolean;
  list(query: AssetQuery, context: AssetContext): AssetPage | Promise<AssetPage>;
  search?(query: AssetQuery, context: AssetContext): AssetPage | Promise<AssetPage>;
  read(id: string, context: AssetContext): AssetItem | Promise<AssetItem>;
  register?(
    input: AssetInput,
  ):
    | { content: AssetContent; preview?: AssetItem['preview']; versionKey?: string }
    | Promise<{ content: AssetContent; preview?: AssetItem['preview']; versionKey?: string }>;
  update?(
    input: AssetUpdateInput,
    existing: AssetItem,
  ): AssetUpdateResult | Promise<AssetUpdateResult>;
  describe?(): string;
  input?: {
    kind: 'audio' | 'json';
    accept: string[];
    maxBytes: number;
    fields: Array<{ key: string; label: string; multiline?: boolean; required?: boolean }>;
  };
}
export interface AssetActor {
  mode: 'human' | 'creation' | 'workshop';
  role?: string;
  dir?: string;
}
