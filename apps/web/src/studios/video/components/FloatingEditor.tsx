import { useEffect, useId, useRef, useState } from 'react';
import type { PointerEvent, ReactNode } from 'react';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../../../app/contexts/ShellNavigationContext.tsx';
import { ResizeControls } from './ResizeControls.tsx';
import { CloseIcon } from '../../../shell/Icons.tsx';

export interface FloatingEditorFrame {
  x: number;
  y: number;
  width: number;
  height: number;
}
type Frame = FloatingEditorFrame;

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

export function fitFloatingFrame(
  frame: FloatingEditorFrame,
  hostSize: { clientWidth: number; clientHeight: number },
): FloatingEditorFrame {
  const hostW = Math.max(1, hostSize.clientWidth);
  const hostH = Math.max(1, hostSize.clientHeight);
  const effectiveMinW = Math.min(minWidth, hostW);
  const effectiveMinH = Math.min(minHeight, hostH);
  const width = Math.max(effectiveMinW, Math.min(frame.width, hostW));
  const height = Math.max(effectiveMinH, Math.min(frame.height, hostH));
  return {
    width,
    height,
    x: Math.max(0, Math.min(frame.x, hostW - width)),
    y: Math.max(0, Math.min(frame.y, hostH - height)),
  };
}

function frameTransform(frame: Frame, origin: Frame = frame) {
  return `translate3d(${frame.x}px, ${frame.y}px, 0) scale(${frame.width / origin.width}, ${frame.height / origin.height})`;
}

function fit(frame: Frame, host: HTMLElement): Frame {
  return fitFloatingFrame(frame, {
    clientWidth: host.clientWidth,
    clientHeight: host.clientHeight,
  });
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

  const isForegroundForEscape = () => {
    const panelEl = panel.current;
    if (!panelEl || panelEl.closest('[inert], [aria-hidden="true"]')) {
      return false;
    }
    if (
      shellNav?.paletteOpen ||
      shellNav?.pendingDrawerOpen ||
      shellNav?.activeOverlay ||
      shellNav?.lensPopoverOpen ||
      shellNav?.overviewPopoverOpen
    ) {
      return false;
    }
    if (
      document.querySelector(
        '.dk-select-menu, .vw-context-menu, .vw-pop, .cmd-palette, .pending-drawer, .plugin-overlay-layer, .vw-modal-scrim, .composer-popover:not([inert]), .tb-popover-card:not([inert])',
      )
    ) {
      return false;
    }
    const rightSheet = document.querySelector('.vw-right-sheet');
    if (
      rightSheet &&
      document.activeElement instanceof Element &&
      rightSheet.contains(document.activeElement)
    ) {
      return false;
    }
    return true;
  };

  useEscapeLayer(
    1,
    true,
    () => {
      if (!isForegroundForEscape()) {
        return false;
      }
      if (!busy) onClose();
      return true;
    },
    'floating-editor',
    panel,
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
        panel.current?.closest('[inert], [aria-hidden="true"]') ||
        document.querySelector(
          '.dk-select-menu, .vw-context-menu, .vw-pop, .cmd-palette, .pending-drawer, .plugin-overlay-layer, .vw-modal-scrim, .composer-popover:not([inert]), .tb-popover-card:not([inert])',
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
    if (!frame || gesture.current || !event.isPrimary || event.button !== 0 || (event.target as Element).closest('button')) return;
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
        if (pendingFrame.current && panel.current) {
          panel.current.style.transform = frameTransform(pendingFrame.current, active.frame);
          pendingFrame.current = null;
        }
      });
    }
  }

  function end(event: PointerEvent<HTMLElement>, commit: boolean) {
    const active = gesture.current;
    if (!active || active.pointerId !== event.pointerId) return;
    if (moveRaf.current !== null) {
      cancelAnimationFrame(moveRaf.current);
      moveRaf.current = null;
    }
    pendingFrame.current = null;
    gesture.current = null;
    const el = panel.current;
    if (!el || !frame) return;
    el.style.transform = frameTransform(frame);
    if (commit && el.parentElement) {
      setFrame(computeNextFrame(active, el.parentElement, event.clientX, event.clientY));
    }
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
        transformOrigin: 'top left',
        transform: frame ? frameTransform(frame) : undefined,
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
        onPointerUp={(event) => end(event, true)}
        onPointerCancel={(event) => end(event, false)}
        onLostPointerCapture={(event) => end(event, false)}
      >
        <div className="ellipsis">
          <strong id={titleId}>{title}</strong>
          <small style={{ marginInlineStart: 8, color: 'var(--vw-text-2)' }}>{subtitle}</small>
        </div>
        <ResizeControls label="调整编辑器尺寸" directions={[[ 'width', '宽度' ], [ 'height', '高度' ]] as const}
          onStep={(axis, amount) => {
            const host = panel.current?.parentElement;
            if (host) setFrame(current => current && fit({ ...current, [axis]: current[axis] + amount }, host));
          }} />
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
        onPointerUp={(event) => end(event, true)}
        onPointerCancel={(event) => end(event, false)}
        onLostPointerCapture={(event) => end(event, false)}
      />
    </section>
  );
}
