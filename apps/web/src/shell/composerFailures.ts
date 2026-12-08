import { useCallback, useSyncExternalStore } from 'react';
import type { PinnedSendFailure } from './composerMeta.ts';
import type { ComposerSendResult } from './composerTypes.ts';

type Retry = PinnedSendFailure<ComposerSendResult>;
interface Failure {
  error: string;
  retry: Retry | null;
}

const failures = new Map<string, Failure>();
const listeners = new Set<() => void>();

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

function update(key: string, patch: Partial<Failure>) {
  const current = failures.get(key);
  const next = { error: '', retry: null, ...current, ...patch };
  if (!next.error && !next.retry) failures.delete(key);
  else failures.set(key, next);
  for (const listener of listeners) listener();
}

/** A newly created thread can remount its Composer while its first send is pending. */
export function useComposerFailure(draftKey: string) {
  const failure = useSyncExternalStore(subscribe, () => failures.get(draftKey));
  const setSendError = useCallback((error: string, key = draftKey) => update(key, { error }), [draftKey]);
  const setFailedRetry = useCallback((retry: Retry | null, key = draftKey) => update(key, { retry }), [draftKey]);
  return { sendError: failure?.error ?? '', failedRetry: failure?.retry ?? null, setSendError, setFailedRetry };
}

export function migrateComposerDraft(from: string, to: string, submitted: string) {
  if (from === to) return;
  const original = sessionStorage.getItem(from);
  const existing = sessionStorage.getItem(to);
  const text = existing && existing.trim() !== submitted ? submitted + '\n\n' + existing : submitted;
  sessionStorage.setItem(to, text);
  if (original?.trim() === submitted) sessionStorage.removeItem(from);
  window.dispatchEvent(new CustomEvent('meridian:draft-restored', { detail: { key: to, text } }));
}
