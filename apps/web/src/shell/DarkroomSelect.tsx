/**
 * Darkroom Select: zero native <select> control aligned with D65 surface ladder
 * and keyboard Escape / outside-click dismissal.
 */
import { useEffect, useId, useRef, useState } from 'react';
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
  const rootRef = useRef<HTMLDivElement | null>(null);
  const listId = useId();
  const active = options.find((opt) => opt.value === value);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        setOpen(false);
      }
    };
    document.addEventListener('mousedown', onPointerDown);
    document.addEventListener('keydown', onKeyDown);
    return () => {
      document.removeEventListener('mousedown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown);
    };
  }, [open]);

  return (
    <div className={`dk-select-wrap ${className}`.trim()} ref={rootRef}>
      <button
        type="button"
        className="dk-select-btn"
        aria-label={ariaLabel}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={listId}
        disabled={disabled}
        onClick={() => setOpen((v) => !v)}
      >
        <span className="ellipsis">{active?.label ?? placeholder}</span>
        <ChevronIcon size={11} />
      </button>
      {open && (
        <div className="dk-select-menu" id={listId} role="listbox" aria-label={ariaLabel}>
          {options.map((opt) => (
            <button
              key={opt.value}
              type="button"
              role="option"
              className="dk-select-opt"
              aria-selected={opt.value === value}
              title={opt.hint}
              onClick={() => {
                onChange(opt.value);
                setOpen(false);
              }}
            >
              {opt.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
