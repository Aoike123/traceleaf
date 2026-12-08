import { useEffect, useRef, useState } from 'react';
import { derivePopoverPresenceState, shouldCommitExitCleanup } from './popoverFocus.ts';

export function usePopoverPresence(open: boolean, exitMs = 150) {
  const [rendered, setRendered] = useState(open);
  const instanceTokenRef = useRef(open ? 1 : 0);
  const wasOpenRef = useRef(open);
  const exitTimerRef = useRef<number | null>(null);

  if (open && !wasOpenRef.current) {
    instanceTokenRef.current += 1;
    if (exitTimerRef.current !== null && typeof window !== 'undefined') {
      window.clearTimeout(exitTimerRef.current);
      exitTimerRef.current = null;
    }
  }
  wasOpenRef.current = open;

  const reduced =
    typeof window !== 'undefined' &&
    Boolean(window.matchMedia?.('(prefers-reduced-motion: reduce)').matches);
  const presence = derivePopoverPresenceState({
    open,
    rendered,
    reducedMotion: reduced,
  });

  useEffect(() => {
    if (open) {
      if (exitTimerRef.current !== null) {
        window.clearTimeout(exitTimerRef.current);
        exitTimerRef.current = null;
      }
      setRendered(true);
      return;
    }
    if (!rendered) return;
    if (reduced) {
      setRendered(false);
      return;
    }
    const closingToken = instanceTokenRef.current;
    const timer = window.setTimeout(() => {
      if (exitTimerRef.current === timer) {
        exitTimerRef.current = null;
      }
      if (shouldCommitExitCleanup(instanceTokenRef.current, closingToken, wasOpenRef.current)) {
        setRendered(false);
      }
    }, exitMs);
    exitTimerRef.current = timer;
    return () => {
      window.clearTimeout(timer);
      if (exitTimerRef.current === timer) {
        exitTimerRef.current = null;
      }
    };
  }, [exitMs, open, reduced, rendered]);

  return {
    rendered: presence.rendered,
    state: presence.state,
    inert: presence.inert,
  } as const;
}
