/**
 * Node-safe localStorage persistence hook for workbench preferences.
 */
import { useCallback, useState } from 'react';

const STORAGE_PREFIX = 'meridian.pref.';

function readStoredValue<T>(key: string, fallback: T): T {
  if (typeof window === 'undefined') return fallback;
  try {
    const raw = window.localStorage.getItem(`${STORAGE_PREFIX}${key}`);
    if (raw === null) return fallback;
    return JSON.parse(raw) as T;
  } catch {
    return fallback;
  }
}

export function useLocalPreference<T>(
  key: string,
  initialValue: T,
): [T, (next: T | ((prev: T) => T)) => void] {
  const [value, setValue] = useState<T>(() => readStoredValue(key, initialValue));

  const setPersisted = useCallback(
    (next: T | ((prev: T) => T)) => {
      setValue((prev) => {
        const resolved = typeof next === 'function' ? (next as (p: T) => T)(prev) : next;
        if (typeof window !== 'undefined') {
          try {
            window.localStorage.setItem(`${STORAGE_PREFIX}${key}`, JSON.stringify(resolved));
          } catch {
            // Ignore quota/sandbox storage errors.
          }
        }
        return resolved;
      });
    },
    [key],
  );

  return [value, setPersisted];
}
