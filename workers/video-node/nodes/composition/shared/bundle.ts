import type { Composition } from './document.ts';
export interface NativeModule {
  code: string;
  imports: Record<string, string>;
}
export interface NativeCompositionBundle {
  root: string;
  documents: Record<string, Composition>;
  modules: Record<string, NativeModule>;
  assets: Record<string, string>;
  hashes: Record<string, string>;
  hash: string;
}
