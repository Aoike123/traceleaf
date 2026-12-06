import { useCallback, useEffect, useRef, useState } from 'react';
import type { MethodVersion, ResolvedRoleBinding, RoleOverrideSpec, ScopeBinding } from '../contracts/os.ts';
import { resolveRoleBinding } from './bridge.ts';

export function useBridgeQuery<T>(read: () => Promise<T>, revision = 0) {
  const [result, setResult] = useState<{ read: typeof read; data?: T; error?: string }>();
  useEffect(() => {
    let current = true;
    read().then(
      (data) => { if (current) setResult({ read, data }); },
      (err) => { if (current) setResult({ read, error: String(err) }); },
    );
    return () => { current = false; };
  }, [read, revision]);
  return result?.read === read ? result : { data: undefined, error: undefined };
}

export function useBridgeAction() {
  const lock = useRef(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  async function run(action: () => Promise<void>) {
    if (lock.current) return;
    lock.current = true;
    setBusy(true);
    setError('');
    try { await action(); }
    catch (err) { setError(String(err)); }
    finally { lock.current = false; setBusy(false); }
  }
  return { busy, error, run };
}

export function useStepBindings(methodId?: string, version?: MethodVersion, scope?: ScopeBinding, override?: RoleOverrideSpec) {
  const read = useCallback(async (): Promise<Record<string, ResolvedRoleBinding>> => {
    if (!methodId || !version) return {};
    const method = { id: methodId, version: version.version, role_overrides: version.role_overrides };
    const bindings = await Promise.all(version.steps.map(async (step) => [
      step.id, await resolveRoleBinding({ role_id: step.owner_role, method, scopes: scope ? [scope] : [], run_override: override }),
    ] as const));
    return Object.fromEntries(bindings);
  }, [methodId, version, scope, override]);
  return useBridgeQuery(read);
}
