/**
 * Darkroom Select: zero native <select> control aligned with D65 surface ladder
 * and keyboard Escape / outside-click dismissal.
 */
import { useEffect, useId, useRef, useState } from 'react';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../app/contexts/ShellNavigationContext.tsx';
import { ChevronIcon } from './Icons.tsx';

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
  const [focusIdx, setFocusIdx] = useState(0);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const btnRef = useRef<HTMLButtonElement | null>(null);
  const optionRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const listId = useId();
  const active = options.find((opt) => opt.value === value);
  const hasShellNav = Boolean(useOptionalShellNavigation());

  useEscapeLayer(2, open, () => {
    setOpen(false);
    btnRef.current?.focus();
    return true;
  });

  useEffect(() => {
    if (!open) return;
    const selectedIdx = Math.max(0, options.findIndex((opt) => opt.value === value));
    setFocusIdx(selectedIdx);
    const raf = requestAnimationFrame(() => {
      optionRefs.current[selectedIdx]?.focus();
    });
    const onPointerDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (!hasShellNav && e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        setOpen(false);
        btnRef.current?.focus();
      }
    };
    document.addEventListener('mousedown', onPointerDown);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      cancelAnimationFrame(raf);
      document.removeEventListener('mousedown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [hasShellNav, open, options, value]);

  const moveFocus = (nextIdx: number) => {
    if (options.length === 0) return;
    const clamped = (nextIdx + options.length) % options.length;
    setFocusIdx(clamped);
    optionRefs.current[clamped]?.focus();
  };

  const commitOption = (opt: DarkroomSelectOption | undefined) => {
    if (!opt) return;
    onChange(opt.value);
    setOpen(false);
    btnRef.current?.focus();
  };

  return (
    <div className={`dk-select-wrap ${className}`.trim()} ref={rootRef}>
      <button
        ref={btnRef}
        type="button"
        className="dk-select-btn"
        aria-label={ariaLabel ? `${ariaLabel}：${active?.label ?? placeholder}` : undefined}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={listId}
        disabled={disabled}
        onClick={() => setOpen((v) => !v)}
        onKeyDown={(e) => {
          if (e.key === 'ArrowDown' || e.key === 'ArrowUp' || e.key === 'Home' || e.key === 'End') {
            e.preventDefault();
            setOpen(true);
          }
        }}
      >
        <span className="ellipsis">{active?.label ?? placeholder}</span>
        <ChevronIcon size={11} />
      </button>
      {open && (
        <div
          className="dk-select-menu"
          id={listId}
          role="listbox"
          aria-label={ariaLabel}
          onKeyDown={(e) => {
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
              setOpen(false);
              btnRef.current?.focus();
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
