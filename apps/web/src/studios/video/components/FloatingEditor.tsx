import { useEffect, useId, useRef, useState } from 'react';
import type { PointerEvent, ReactNode } from 'react';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../../../app/contexts/ShellNavigationContext.tsx';
import { CloseIcon } from '../../../shell/Icons.tsx';

interface Frame {
  x: number;
  y: number;
  width: number;
  height: number;
}

interface FloatingEditorProps {
  title: string;
  subtitle: string;
  busy?: boolean;
  onClose: () => void;
  children: ReactNode;
  footer: ReactNode;
}

const minWidth = 320;
const minHeight = 240;

function fit(frame: Frame, host: HTMLElement): Frame {
  const width = Math.max(minWidth, Math.min(frame.width, host.clientWidth));
  const height = Math.max(minHeight, Math.min(frame.height, host.clientHeight));
  return {
    width,
    height,
    x: Math.max(0, Math.min(frame.x, host.clientWidth - width)),
    y: Math.max(0, Math.min(frame.y, host.clientHeight - height)),
  };
}

export function FloatingEditor({ title, subtitle, busy, onClose, children, footer }: FloatingEditorProps) {
  const [frame, setFrame] = useState<Frame | null>(null);
  const panel = useRef<HTMLElement>(null);
  const gesture = useRef<{ mode: 'move' | 'resize'; frame: Frame; x: number; y: number; pointerId: number } | null>(null);
  const moveRaf = useRef<number | null>(null);
  const pendingFrame = useRef<Frame | null>(null);
  const openerRef = useRef<HTMLElement | null>(null);
  const didFocusRef = useRef(false);
  const titleId = useId();
  const shellNav = useOptionalShellNavigation();
  const hasShellNav = Boolean(shellNav);

  useEscapeLayer(
    1,
    true,
    () => {
      if (
        document.querySelector(
          '.dk-select-menu, .vw-context-menu, .vw-pop[role="listbox"], .cmd-palette',
        )
      ) {
        return false;
      }
      if (!busy) onClose();
      return true;
    },
    'floating-editor',
  );

  useEffect(() => {
    openerRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const panelEl = panel.current;
    return () => {
      const active = document.activeElement;
      const ownedByEditor =
        active === null ||
        active.tagName === 'BODY' ||
        Boolean(panelEl?.contains(active));
      const opener = openerRef.current;
      openerRef.current = null;
      if (ownedByEditor) {
        if (opener && opener.isConnected) {
          opener.focus({ preventScroll: true });
        } else {
          const fallbackAnchor = document.querySelector<HTMLElement>(
            '.vw-figstage, .vw-director, .center-stage',
          );
          fallbackAnchor?.focus({ preventScroll: true });
        }
      }
    };
  }, []);

  const hasFrame = Boolean(frame);
  useEffect(() => {
    if (!hasFrame || didFocusRef.current) return;
    didFocusRef.current = true;
    const el = panel.current;
    if (!el) return;
    const firstFocusable = el.querySelector<HTMLElement>(
      'textarea:not([disabled]), input:not([disabled]), select:not([disabled]), button:not([disabled]):not([aria-label="关闭编辑器"]), [tabindex]:not([tabindex="-1"])',
    );
    (firstFocusable ?? el).focus({ preventScroll: true });
  }, [hasFrame]);

  useEffect(() => {
    const host = panel.current?.parentElement;
    if (!host) return;
    const resize = () => setFrame((current) => fit(current ?? {
      width: Math.min(800, host.clientWidth * 0.74),
      height: Math.min(580, host.clientHeight * 0.78),
      x: host.clientWidth * 0.18,
      y: host.clientHeight * 0.12,
    }, host));
    resize();
    const observer = new ResizeObserver(resize);
    observer.observe(host);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    if (hasShellNav) return;
    const escape = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      if (
        document.querySelector(
          '.dk-select-menu, .vw-context-menu, .vw-pop[role="listbox"], .cmd-palette',
        )
      ) {
        return;
      }
      event.preventDefault();
      event.stopImmediatePropagation();
      if (!busy) onClose();
    };
    window.addEventListener('keydown', escape, true);
    return () => window.removeEventListener('keydown', escape, true);
  }, [busy, hasShellNav, onClose]);

  useEffect(() => {
    return () => {
      if (moveRaf.current !== null) cancelAnimationFrame(moveRaf.current);
    };
  }, []);

  function start(event: PointerEvent<HTMLElement>, mode: 'move' | 'resize') {
    if (!frame || !event.isPrimary || event.button !== 0 || (event.target as Element).closest('button')) return;
    gesture.current = { mode, frame, x: event.clientX, y: event.clientY, pointerId: event.pointerId };
    event.currentTarget.setPointerCapture(event.pointerId);
  }

  function computeNextFrame(active: NonNullable<typeof gesture.current>, host: HTMLElement, clientX: number, clientY: number): Frame {
    const dx = clientX - active.x;
    const dy = clientY - active.y;
    const origin = active.frame;
    const next = active.mode === 'move'
      ? { ...origin, x: origin.x + dx, y: origin.y + dy }
      : {
          ...origin,
          width: Math.min(host.clientWidth - origin.x, origin.width + dx),
          height: Math.min(host.clientHeight - origin.y, origin.height + dy),
        };
    return fit(next, host);
  }

  function move(event: PointerEvent<HTMLElement>) {
    const active = gesture.current;
    const host = panel.current?.parentElement;
    if (!active || active.pointerId !== event.pointerId || !host || !event.currentTarget.hasPointerCapture(event.pointerId)) return;
    pendingFrame.current = computeNextFrame(active, host, event.clientX, event.clientY);
    if (moveRaf.current === null) {
      moveRaf.current = requestAnimationFrame(() => {
        moveRaf.current = null;
        if (pendingFrame.current) {
          setFrame(pendingFrame.current);
          pendingFrame.current = null;
        }
      });
    }
  }

  function end(event: PointerEvent<HTMLElement>) {
    const active = gesture.current;
    if (!active || active.pointerId !== event.pointerId) return;
    if (moveRaf.current !== null) {
      cancelAnimationFrame(moveRaf.current);
      moveRaf.current = null;
    }
    if (pendingFrame.current) {
      setFrame(pendingFrame.current);
      pendingFrame.current = null;
    }
    gesture.current = null;
  }

  return (
    <section
      ref={panel}
      className="vw-floating-editor"
      role="dialog"
      aria-labelledby={titleId}
      aria-busy={busy}
      tabIndex={-1}
      style={{
        position: 'absolute',
        left: 0,
        top: 0,
        transform: frame ? `translate3d(${frame.x}px, ${frame.y}px, 0)` : undefined,
        width: frame?.width,
        height: frame?.height,
        visibility: frame ? undefined : 'hidden',
      }}
    >
      <header
        className="vw-floating-editor-head"
        style={{ touchAction: 'none' }}
        onPointerDown={(event) => start(event, 'move')}
        onPointerMove={move}
        onPointerUp={end}
        onPointerCancel={end}
        onLostPointerCapture={end}
      >
        <div className="ellipsis">
          <strong id={titleId}>{title}</strong>
          <small style={{ marginInlineStart: 8, color: 'var(--vw-text-3)' }}>{subtitle}</small>
        </div>
        <button type="button" className="vw-iconbtn" aria-label="关闭编辑器" disabled={busy} onClick={onClose}>
          <CloseIcon />
        </button>
      </header>
      <div className="vw-portal-dialog-body">{children}</div>
      <div className="vw-portal-dialog-foot">{footer}</div>
      <div
        className="vw-floating-editor-resize"
        aria-hidden="true"
        style={{ touchAction: 'none' }}
        onPointerDown={(event) => start(event, 'resize')}
        onPointerMove={move}
        onPointerUp={end}
        onPointerCancel={end}
        onLostPointerCapture={end}
      />
    </section>
  );
}
