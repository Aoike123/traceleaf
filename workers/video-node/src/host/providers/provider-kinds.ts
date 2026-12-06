import {
  EXT_MIME,
  MIME_EXT,
  checkHttpBase,
  err,
  makeHttp,
  type HttpClient,
  type HttpOptions,
  type ProviderError,
} from '../../../drivers/shared/http.ts';
import type { ProtocolDriver } from '../../../drivers/shared/types.ts';
import { normalizeProviderJobState } from '../../shared/provider-runtime.ts';

export {
  EXT_MIME,
  MIME_EXT,
  checkHttpBase,
  err,
  makeHttp,
  normalizeProviderJobState as normalizeProviderState,
};
export {
  createTransformDriver,
  createTransformPluginDirSync,
  registerTransformPlugin,
  type TransformPluginAuth,
  type TransformPluginSpec,
  type TransformRequestSpec,
} from './transform-sandbox.ts';
export type { HttpClient, HttpOptions, ProviderError };
export type * from '../../../drivers/shared/types.ts';

export interface KindRegistry {
  register(kind: ProtocolDriver): () => void;
  get(id: string): ProtocolDriver | null | undefined;
  list(): ProtocolDriver[];
  onChange(listener: () => void): () => boolean;
}

const REQUIRED = ['id', 'label', 'normalize', 'probe', 'submit', 'poll'] as const;

export function createKinds(): KindRegistry {
  const kinds = new Map<string, ProtocolDriver>();
  const listeners = new Set<() => void>();
  return {
    register(kind) {
      const miss = REQUIRED.filter((k) => !kind?.[k]);
      if (miss.length) throw new Error(`服务商类型缺字段：${miss.join('、')}`);
      if (!/^[a-z][a-z0-9-]{0,31}$/.test(kind.id))
        throw new Error(`服务商类型 id 不合法：${kind.id}`);
      kinds.set(kind.id, kind);
      for (const f of listeners) f();
      return () => {
        if (kinds.get(kind.id) === kind) {
          kinds.delete(kind.id);
          for (const f of listeners) f();
        }
      };
    },
    get: (id) => kinds.get(id) || null,
    list: () => [...kinds.values()],
    onChange: (f) => {
      listeners.add(f);
      return () => listeners.delete(f);
    },
  };
}
