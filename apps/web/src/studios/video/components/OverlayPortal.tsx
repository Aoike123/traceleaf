/**
 * Declarative D65 Optical Darkroom Overlay Portal, Dialog, Popover, and Select.
 * Custom declarative portal components only; adheres to 6-layer `--vw-z-*` stacking.
 */
import {
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
} from 'react';
import { createPortal } from 'react-dom';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
  usePortalModalInert,
  useSurfaceHostId,
  type SurfaceHostId,
} from '../../../app/contexts/ShellNavigationContext.tsx';
import { isImeComposingEvent } from '../../../app/contexts/shellLayoutState.ts';
import { CheckIcon, ChevronIcon, CloseIcon } from '../../../shell/Icons.tsx';
import { restoreFocusIfScoped, syncInertState } from '../../../shell/popoverFocus.ts';
import { getOrCreateDarkroomPortalRoot } from '../../../shell/shellTelemetryHelpers.ts';

export interface OverlayPortalProps {
  children: ReactNode;
  priority?: number;
  modal?: boolean;
  hostSurfaceId?: SurfaceHostId;
}

export function OverlayPortal({
  children,
  priority = 80,
  modal = false,
  hostSurfaceId,
}: OverlayPortalProps) {
  const [mountNode, setMountNode] = useState<HTMLElement | null>(() =>
    typeof document !== 'undefined' ? getOrCreateDarkroomPortalRoot() : null,
  );
  const instanceRef = useRef<HTMLDivElement | null>(null);
  const overlayId = useId();
  const inheritedSurfaceId = useSurfaceHostId();
  const resolvedSurfaceId = hostSurfaceId ?? inheritedSurfaceId;
  const nav = useOptionalShellNavigation();
  const registerPortalOverlay = nav?.registerPortalOverlay;

  useLayoutEffect(() => {
    setMountNode(getOrCreateDarkroomPortalRoot());
  }, []);

  useLayoutEffect(() => {
    if (!registerPortalOverlay) return;
    return registerPortalOverlay({
      overlayId,
      hostSurfaceId: resolvedSurfaceId,
      priority,
      modal,
    });
  }, [modal, overlayId, priority, registerPortalOverlay, resolvedSurfaceId]);

  const isInert = nav ? nav.isPortalOverlayInert(overlayId) : false;

  useLayoutEffect(() => {
    syncInertState(instanceRef.current, isInert);
  }, [isInert, mountNode]);

  if (!mountNode) return null;
  return createPortal(
    <div
      ref={instanceRef}
      className="vw-portal-instance"
      data-overlay-id={overlayId}
      data-host-surface={resolvedSurfaceId}
      aria-hidden={isInert || undefined}
    >
      {children}
    </div>,
    mountNode,
  );
}

export interface PortalDialogProps {
  open: boolean;
  title: string;
  subtitle?: string;
  wide?: boolean;
  busy?: boolean;
  onClose: () => void;
  footer?: ReactNode;
  children: ReactNode;
}

export function PortalDialog({
  open,
  title,
  subtitle,
  wide = false,
  busy = false,
  onClose,
  footer,
  children,
}: PortalDialogProps) {
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const scrimMouseDownRef = useRef(false);
  const openerRef = useRef<HTMLElement | null>(null);
  const hasShellNav = Boolean(useOptionalShellNavigation());
  usePortalModalInert(open);

  useEscapeLayer(
    2,
    open,
    () => {
      if (!busy) onClose();
      return true;
    },
    'portal-dialog',
  );

  useEffect(() => {
    if (!open) return;
    openerRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const timer = window.setTimeout(() => {
      dialogRef.current?.focus();
    }, 0);
    const onKeyDown = (e: KeyboardEvent) => {
      if (!hasShellNav && !isImeComposingEvent(e) && e.key === 'Escape' && !busy) {
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener('keydown', onKeyDown, true);
      const opener = openerRef.current;
      openerRef.current = null;
      if (opener && opener.isConnected) opener.focus({ preventScroll: true });
    };
  }, [open, busy, hasShellNav, onClose]);

  if (!open) return null;

  return (
    <OverlayPortal priority={80} modal>
      <div
        className="vw-modal-scrim"
        onMouseDown={(e) => {
          scrimMouseDownRef.current = e.target === e.currentTarget;
        }}
        onClick={(e) => {
          if (scrimMouseDownRef.current && e.target === e.currentTarget && !busy) {
            onClose();
          }
          scrimMouseDownRef.current = false;
        }}
      >
        <div
          ref={dialogRef}
          className={`vw-portal-dialog${wide ? ' is-wide' : ''}`}
          role="dialog"
          aria-modal="true"
          aria-label={title}
          tabIndex={-1}
          onClick={(e) => e.stopPropagation()}
        >
          <header className="vw-portal-dialog-head">
            <div style={{ display: 'flex', alignItems: 'baseline', gap: 10, minWidth: 0 }}>
              <h2
                style={{
                  margin: 0,
                  fontSize: 'var(--vw-fs-1)',
                  lineHeight: 'var(--vw-lh-1)',
                  fontWeight: 500,
                  color: 'var(--vw-text)',
                }}
              >
                {title}
              </h2>
              {subtitle && (
                <span className="dim" style={{ fontSize: 12, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                  {subtitle}
                </span>
              )}
            </div>
            <button
              type="button"
              className="vw-iconbtn"
              disabled={busy}
              aria-label="关闭弹窗"
              onClick={onClose}
            >
              <CloseIcon size={14} />
            </button>
          </header>
          <div className="vw-portal-dialog-body">{children}</div>
          {footer && <footer className="vw-portal-dialog-foot">{footer}</footer>}
        </div>
      </div>
    </OverlayPortal>
  );
}

export interface PortalSelectOption<T extends string = string> {
  value: T;
  label: string;
  hint?: string;
}

export interface PortalSelectProps<T extends string = string> {
  value: T;
  options: ReadonlyArray<PortalSelectOption<T>>;
  onChange: (value: T) => void;
  ariaLabel: string;
  disabled?: boolean;
  style?: CSSProperties;
}

export function PortalSelect<T extends string = string>({
  value,
  options,
  onChange,
  ariaLabel,
  disabled = false,
  style,
}: PortalSelectProps<T>) {
  const [open, setOpen] = useState(false);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const hasShellNav = Boolean(useOptionalShellNavigation());
  const [pos, setPos] = useState<{ top: number; left: number; width: number }>({
    top: 0,
    left: 0,
    width: 160,
  });

  useEscapeLayer(
    2,
    open,
    () => {
      setOpen(false);
      triggerRef.current?.focus();
      return true;
    },
    'portal-select',
  );

  useLayoutEffect(() => {
    if (!open || !triggerRef.current) return;
    const rect = triggerRef.current.getBoundingClientRect();
    const menuH = Math.min(260, options.length * 30 + 10);
    const fitsBelow = rect.bottom + menuH + 8 < window.innerHeight;
    setPos({
      top: fitsBelow ? rect.bottom + 4 : Math.max(8, rect.top - menuH - 4),
      left: Math.min(rect.left, Math.max(8, window.innerWidth - Math.max(rect.width, 180) - 8)),
      width: Math.max(rect.width, 160),
    });
  }, [open, options.length]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: PointerEvent) => {
      if (menuRef.current?.closest('[inert], [aria-hidden="true"]')) return;
      const target = e.target as Node | null;
      if (
        menuRef.current?.contains(target) ||
        triggerRef.current?.contains(target)
      ) {
        return;
      }
      setOpen(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (!hasShellNav && !isImeComposingEvent(e) && e.key === 'Escape') {
        e.stopPropagation();
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    window.addEventListener('pointerdown', onPointerDown, true);
    window.addEventListener('keydown', onKeyDown, true);
    return () => {
      window.removeEventListener('pointerdown', onPointerDown, true);
      window.removeEventListener('keydown', onKeyDown, true);
    };
  }, [hasShellNav, open]);

  const active = options.find((o) => o.value === value) ?? options[0];

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className="vw-select-trigger"
        disabled={disabled}
        aria-label={ariaLabel}
        aria-haspopup="listbox"
        aria-expanded={open}
        style={style}
        onClick={() => setOpen((v) => !v)}
      >
        <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
          {active?.label ?? value}
        </span>
        <span style={{ display: 'inline-flex', transform: 'rotate(90deg)', color: 'var(--vw-text-3)' }}>
          <ChevronIcon size={11} />
        </span>
      </button>
      {open && (
        <OverlayPortal priority={92}>
          <div
            ref={menuRef}
            className="vw-pop"
            role="listbox"
            aria-label={ariaLabel}
            style={{
              top: pos.top,
              left: pos.left,
              minWidth: pos.width,
              maxHeight: 260,
              overflowY: 'auto',
            }}
          >
            {options.map((opt) => {
              const selected = opt.value === value;
              return (
                <button
                  key={opt.value}
                  type="button"
                  role="option"
                  aria-selected={selected}
                  className={`vw-menu-item${selected ? ' is-selected' : ''}`}
                  onClick={() => {
                    onChange(opt.value);
                    setOpen(false);
                    triggerRef.current?.focus();
                  }}
                >
                  <span style={{ display: 'flex', flexDirection: 'column', gap: 1, minWidth: 0 }}>
                    <span style={{ overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                      {opt.label}
                    </span>
                    {opt.hint && (
                      <span style={{ fontSize: 'var(--vw-fs-4)', color: 'var(--vw-text-3)' }}>
                        {opt.hint}
                      </span>
                    )}
                  </span>
                  {selected && <CheckIcon size={12} />}
                </button>
              );
            })}
          </div>
        </OverlayPortal>
      )}
    </>
  );
}

export interface PortalPopoverProps {
  open: boolean;
  anchor: { x: number; y: number } | null;
  onClose: () => void;
  width?: number;
  children: ReactNode;
}

export function PortalPopover({
  open,
  anchor,
  onClose,
  width = 240,
  children,
}: PortalPopoverProps) {
  const popRef = useRef<HTMLDivElement | null>(null);
  const openerRef = useRef<HTMLElement | null>(null);
  const wasOpenRef = useRef(false);
  const hasShellNav = Boolean(useOptionalShellNavigation());

  const closeScoped = () => {
    restoreFocusIfScoped({
      trigger: openerRef.current,
      popover: popRef.current,
      activeElement: typeof document !== 'undefined' ? document.activeElement : null,
    });
    openerRef.current = null;
    onClose();
  };

  useEscapeLayer(
    2,
    open,
    () => {
      closeScoped();
      return true;
    },
    'portal-popover',
    popRef,
  );

  useEffect(() => {
    if (open && !wasOpenRef.current) {
      wasOpenRef.current = true;
      openerRef.current =
        document.activeElement instanceof HTMLElement ? document.activeElement : null;
      const raf = requestAnimationFrame(() => {
        const container = popRef.current;
        if (!container || container.contains(document.activeElement)) return;
        const firstFocusable = container.querySelector<HTMLElement>(
          'input:not([disabled]), textarea:not([disabled]), button:not([disabled]), [tabindex]:not([tabindex="-1"])',
        );
        (firstFocusable ?? container).focus({ preventScroll: true });
      });
      return () => cancelAnimationFrame(raf);
    }
    if (!open && wasOpenRef.current) {
      wasOpenRef.current = false;
      const target = openerRef.current;
      openerRef.current = null;
      const active = document.activeElement;
      const ownedByPop =
        active === null ||
        active.tagName === 'BODY' ||
        active.tagName === 'HTML' ||
        Boolean(popRef.current?.contains(active));
      if (ownedByPop && target && target.isConnected) {
        target.focus({ preventScroll: true });
      }
    }
    return undefined;
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      if (popRef.current?.closest('[inert], [aria-hidden="true"]')) return;
      if (popRef.current?.contains(e.target as Node)) return;
      onClose();
    };
    const onKey = (e: KeyboardEvent) => {
      if (!hasShellNav && !isImeComposingEvent(e) && e.key === 'Escape') {
        e.stopPropagation();
        closeScoped();
      }
    };
    window.addEventListener('pointerdown', onDown, true);
    window.addEventListener('keydown', onKey, true);
    return () => {
      window.removeEventListener('pointerdown', onDown, true);
      window.removeEventListener('keydown', onKey, true);
    };
  }, [hasShellNav, open, onClose]);

  if (!open || !anchor) return null;

  const left =
    typeof window !== 'undefined'
      ? Math.max(8, Math.min(anchor.x, window.innerWidth - Math.min(width, window.innerWidth - 16) - 8))
      : anchor.x;
  const top =
    typeof window !== 'undefined'
      ? Math.max(8, Math.min(anchor.y, window.innerHeight - 280))
      : anchor.y;

  return (
    <OverlayPortal priority={86}>
      <div
        ref={popRef}
        className="vw-pop"
        tabIndex={-1}
        style={{
          left,
          top,
          minWidth: Math.min(width, typeof window !== 'undefined' ? Math.max(180, window.innerWidth - 16) : width),
          maxWidth: typeof window !== 'undefined' ? Math.min(Math.max(width, 320), window.innerWidth - 16) : Math.max(width, 320),
        }}
        onClick={(e) => e.stopPropagation()}
      >
        {children}
      </div>
    </OverlayPortal>
  );
}
