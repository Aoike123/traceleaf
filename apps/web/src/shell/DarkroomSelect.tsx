/**
 * Darkroom Select: zero native <select> control aligned with D65 surface ladder
 * and keyboard Escape / outside-click dismissal.
 */
import { useEffect, useId, useRef, useState } from 'react';
import { isImeComposingEvent } from '../app/contexts/shellLayoutState.ts';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../app/contexts/ShellNavigationContext.tsx';
import {
  resolveHighlightedOptionIndex,
  type ResolveHighlightedOptionParams,
} from './darkroomSelectHighlight.ts';
import { ChevronIcon } from './Icons.tsx';
import { restoreFocusIfScoped } from './popoverFocus.ts';
import { resolveSelectOpenMode } from './shellTelemetryHelpers.ts';

export { resolveHighlightedOptionIndex, type ResolveHighlightedOptionParams };

export interface DarkroomSelectOption {
  value: string;
  label: string;
  hint?: string;
}

export interface DarkroomSelectProps {
  value: string;
  options: readonly DarkroomSelectOption[];
  onChange: (value: string) => void;
  ariaLabel?: string;
  placeholder?: string;
  disabled?: boolean;
  className?: string;
}

export function DarkroomSelect({
  value,
  options,
  onChange,
  ariaLabel,
  placeholder = '请选择',
  disabled,
  className = '',
}: DarkroomSelectProps) {
  const [open, setOpen] = useState(false);
  const [openMode, setOpenMode] = useState<'pointer' | 'keyboard'>('pointer');
  const [focusIdx, setFocusIdx] = useState(0);
  const wasOpenRef = useRef(false);
  const focusIdxRef = useRef(0);
  const highlightedValueRef = useRef<string | null>(null);
  const optionsRef = useRef(options);
  const valueRef = useRef(value);
  optionsRef.current = options;
  valueRef.current = value;
  const rootRef = useRef<HTMLDivElement | null>(null);
  const btnRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const optionRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const [composing, setComposing] = useState(false);
  const composingRef = useRef(false);
  const listId = useId();
  const active = options.find((opt) => opt.value === value);
  const hasShellNav = Boolean(useOptionalShellNavigation());

  optionRefs.current.length = options.length;

  const closeAndRestoreFocus = () => {
    restoreFocusIfScoped({
      trigger: btnRef.current,
      popover: menuRef.current,
      activeElement: typeof document !== 'undefined' ? document.activeElement : null,
    });
    setOpen(false);
  };

  useEscapeLayer(
    2,
    open,
    () => {
      if (composingRef.current) return false;
      closeAndRestoreFocus();
      return true;
    },
    'darkroom-select',
  );

  useEffect(() => {
    if (!open) {
      wasOpenRef.current = false;
      highlightedValueRef.current = null;
      return;
    }
    if (wasOpenRef.current) return;
    wasOpenRef.current = true;
    const next = resolveHighlightedOptionIndex({
      wasOpen: false,
      isOpen: true,
      options: optionsRef.current,
      selectedValue: valueRef.current,
      highlightedValue: null,
      prevIndex: focusIdxRef.current,
    });
    highlightedValueRef.current = next.highlightedValue;
    focusIdxRef.current = next.index;
    setFocusIdx(next.index);
    const raf = requestAnimationFrame(() => {
      optionRefs.current[next.index]?.focus();
    });
    return () => cancelAnimationFrame(raf);
  }, [open]);

  useEffect(() => {
    if (!open || !wasOpenRef.current) return;
    const next = resolveHighlightedOptionIndex({
      wasOpen: true,
      isOpen: true,
      options,
      selectedValue: valueRef.current,
      highlightedValue: highlightedValueRef.current,
      prevIndex: focusIdxRef.current,
    });
    highlightedValueRef.current = next.highlightedValue;
    if (next.index !== focusIdxRef.current) {
      focusIdxRef.current = next.index;
      setFocusIdx(next.index);
    }
  }, [open, options]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (isImeComposingEvent(e, composingRef.current)) return;
      if (!hasShellNav && e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        closeAndRestoreFocus();
      }
    };
    document.addEventListener('mousedown', onPointerDown);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('mousedown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [hasShellNav, open]);

  const moveFocus = (nextIdx: number) => {
    if (options.length === 0) return;
    const clamped = (nextIdx + options.length) % options.length;
    highlightedValueRef.current = options[clamped]?.value ?? null;
    focusIdxRef.current = clamped;
    setFocusIdx(clamped);
    optionRefs.current[clamped]?.focus();
  };

  const commitOption = (opt: DarkroomSelectOption | undefined) => {
    if (!opt) return;
    onChange(opt.value);
    closeAndRestoreFocus();
  };

  return (
    <div
      className={`dk-select-wrap ${className}`.trim()}
      ref={rootRef}
      onKeyDown={(e) => {
        if (open && e.key === 'Tab') {
          setOpen(false);
        }
      }}
    >
      <button
        ref={btnRef}
        type="button"
        className="dk-select-btn"
        aria-label={ariaLabel ? `${ariaLabel}：${active?.label ?? placeholder}` : undefined}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        disabled={disabled}
        onClick={(e) => {
          setOpenMode(resolveSelectOpenMode({ detail: e.detail }));
          setOpen((v) => !v);
        }}
        onKeyDown={(e) => {
          if (isImeComposingEvent(e, composingRef.current)) return;
          if (e.key === 'ArrowDown' || e.key === 'ArrowUp' || e.key === 'Home' || e.key === 'End') {
            e.preventDefault();
            setOpenMode('keyboard');
            setOpen(true);
          }
        }}
      >
        <span className="ellipsis">{active?.label ?? placeholder}</span>
        <ChevronIcon size={11} />
      </button>
      {open && (
        <div
          ref={menuRef}
          className="dk-select-menu"
          data-open-mode={openMode}
          data-ime-composing={composing ? 'true' : undefined}
          id={listId}
          role="listbox"
          aria-label={ariaLabel}
          onCompositionStart={() => {
            composingRef.current = true;
            setComposing(true);
          }}
          onCompositionEnd={() => {
            composingRef.current = false;
            setComposing(false);
          }}
          onBlur={(e) => {
            if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
              composingRef.current = false;
              setComposing(false);
            }
          }}
          onKeyDown={(e) => {
            if (isImeComposingEvent(e, composingRef.current)) return;
            if (e.key === 'ArrowDown') {
              e.preventDefault();
              moveFocus(focusIdx + 1);
            } else if (e.key === 'ArrowUp') {
              e.preventDefault();
              moveFocus(focusIdx - 1);
            } else if (e.key === 'Home') {
              e.preventDefault();
              moveFocus(0);
            } else if (e.key === 'End') {
              e.preventDefault();
              moveFocus(options.length - 1);
            } else if (e.key === 'Enter' || e.key === ' ') {
              e.preventDefault();
              commitOption(options[focusIdx]);
            } else if (e.key === 'Escape') {
              e.preventDefault();
              e.stopPropagation();
              closeAndRestoreFocus();
            } else if (e.key === 'Tab') {
              setOpen(false);
            }
          }}
        >
          {options.map((opt, idx) => (
            <button
              key={opt.value}
              ref={(el) => {
                optionRefs.current[idx] = el;
              }}
              type="button"
              role="option"
              tabIndex={idx === focusIdx ? 0 : -1}
              className="dk-select-opt"
              aria-selected={opt.value === value}
              title={opt.hint}
              onClick={() => commitOption(opt)}
            >
              {opt.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
