import { useCallback, useRef } from 'react';
import { useOptionalShellNavigation } from '../app/contexts/ShellNavigationContext.tsx';
import { t, type TranslationKey } from './i18n.ts';

export function useUiCopy() {
  const lang = useOptionalShellNavigation()?.lang ?? 'zh';
  const currentLang = useRef(lang);
  currentLang.current = lang;
  return useCallback((key: TranslationKey, ...values: unknown[]) =>
    t(currentLang.current, key).replace(/\{(\d+)\}/g, (_, index) => String(values[Number(index)])), []);
}
