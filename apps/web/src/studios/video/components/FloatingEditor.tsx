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
  const gesture = useRef<{ mode: 'move' | 'resize'; frame: Frame; x: number; y: number } | null>(null);
  const titleId = useId();
  const hasShellNav = Boolean(useOptionalShellNavigation());

  useEscapeLayer(1, true, () => {
    if (!busy) onClose();
    return true;
  });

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
      event.preventDefault();
      event.stopImmediatePropagation();
      if (!busy) onClose();
    };
    window.addEventListener('keydown', escape, true);
    return () => window.removeEventListener('keydown', escape, true);
  }, [busy, hasShellNav, onClose]);

  function start(event: PointerEvent<HTMLElement>, mode: 'move' | 'resize') {
    if (!frame || !event.isPrimary || event.button !== 0 || (event.target as Element).closest('button')) return;
    gesture.current = { mode, frame, x: event.clientX, y: event.clientY };
    event.currentTarget.setPointerCapture(event.pointerId);
  }

  function move(event: PointerEvent<HTMLElement>) {
    const active = gesture.current;
    const host = panel.current?.parentElement;
    if (!active || !host || !event.currentTarget.hasPointerCapture(event.pointerId)) return;
    const dx = event.clientX - active.x;
    const dy = event.clientY - active.y;
    const origin = active.frame;
    const next = active.mode === 'move'
      ? { ...origin, x: origin.x + dx, y: origin.y + dy }
      : {
          ...origin,
          width: Math.min(host.clientWidth - origin.x, origin.width + dx),
          height: Math.min(host.clientHeight - origin.y, origin.height + dy),
        };
    setFrame(fit(next, host));
  }

  const end = () => { gesture.current = null; };

  return (
    <section
      ref={panel}
      className="vw-floating-editor"
      role="dialog"
      aria-labelledby={titleId}
      aria-busy={busy}
      style={{
        position: 'absolute',
        left: frame?.x,
        top: frame?.y,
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
        style={{ touchAction: 'none', border: 'solid var(--vw-text-3)', borderWidth: '0 2px 2px 0' }}
        onPointerDown={(event) => start(event, 'resize')}
        onPointerMove={move}
        onLostPointerCapture={end}
      />
    </section>
  );
}
