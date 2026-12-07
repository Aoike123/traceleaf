import { useEffect, useId, useRef, useState } from 'react';
import type { BrowserCaptureResult } from '../contracts/os.ts';
import { formatBridgeError } from '../lib/bridge.ts';
import {
  browserCaptureToThread,
  browserNavigate,
  browserResume,
  browserTakeover,
  getBrowserSession,
  resolveBrowserApproval,
  type BrowserMode,
  type BrowserPendingApproval,
  type BrowserSessionSnapshot,
} from '../lib/bridge/platform.ts';
import { CursorIcon, GlobeIcon } from './Icons.tsx';
import {
  isLiveBrowserSessionVisible,
  resolveBrowserTriggerAction,
  type BrowserOpenDecision,
} from './shellTelemetryHelpers.ts';

export {
  isLiveBrowserSessionVisible,
  resolveBrowserTriggerAction,
  type BrowserOpenDecision,
};

export interface InlineBrowserCardProps {
  session: BrowserSessionSnapshot | null;
  inspectOpen?: boolean;
  onInspectSession?: () => void;
  onTakeover?: () => void;
  onResume?: () => void;
  onNavigate?: (url: string) => void;
  onCaptureToThread?: () => void;
  onResolveApproval?: (approvalId: string, allow: boolean) => void;
  onCollapse?: () => void;
  id?: string;
  busy?: boolean;
  running?: boolean;
  notice?: { text: string; error: boolean } | null;
}

const MODE_LABEL: Record<BrowserMode, string> = {
  agent: '助手操作',
  human_takeover: '人工接管',
  paused_handoff: '等待接管',
};

function BrowserApproval({
  approval,
  disabled,
  onResolve,
}: {
  approval: BrowserPendingApproval;
  disabled: boolean;
  onResolve?: InlineBrowserCardProps['onResolveApproval'];
}) {
  const [now, setNow] = useState(Date.now);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);
  const seconds = Math.floor(Math.max(0, approval.waited_ms, now - approval.created_at_ms) / 1000);

  return (
    <div className="browser-approval-strip" style={{ flexWrap: 'wrap' }}>
      <div style={{ flex: '1 1 160px', minWidth: 0 }}>
        <div>{approval.reason}</div>
        {approval.target_url && <div className="dim ellipsis" title={approval.target_url}>{approval.target_url}</div>}
        <span className="dim num">已等待 {Math.floor(seconds / 60)}分{seconds % 60}秒</span>
      </div>
      <div className="approval-card-acts">
        <button type="button" className="btn-danger is-compact" disabled={disabled || !onResolve}
          onClick={() => onResolve?.(approval.approval_id, false)}>
          拒绝
        </button>
        <button type="button" className="btn-ink is-compact" disabled={disabled || !onResolve}
          onClick={() => onResolve?.(approval.approval_id, true)}>
          允许
        </button>
      </div>
    </div>
  );
}

function BrowserFrame({ session }: { session: BrowserSessionSnapshot }) {
  const { cursor, frame_width: width, frame_height: height } = session;
  const ratio = width > 0 && height > 0 ? width / height : 16 / 10;
  const cursorInPixels = cursor && (cursor.x > 1 || cursor.y > 1);
  const cursorLeft = cursor ? cursor.x / (cursorInPixels ? width || 1 : 1) : 0;
  const cursorTop = cursor ? cursor.y / (cursorInPixels ? height || 1 : 1) : 0;

  return (
    <div className="browser-viewport" aria-busy={session.loading}>
      {session.frame_data_url ? (
        <div
          className="browser-frame-box"
          style={{ width: `min(100%, min(42vh, 360px) * ${ratio})`, aspectRatio: ratio }}
        >
          <img
            className="browser-live-frame"
            src={session.frame_data_url}
            alt={session.title || '当前网页画面'}
          />
          {session.mode === 'agent' && cursor && (
            <div
              className="browser-live-cursor"
              aria-hidden="true"
              style={{
                transform: `translate3d(calc(${(Math.min(1, Math.max(0, cursorLeft)) * 100).toFixed(3)}cqw - 3px), calc(${(Math.min(1, Math.max(0, cursorTop)) * 100).toFixed(3)}cqh - 3px), 0)`,
              }}
            >
              {cursor.action === 'click' && (
                <span
                  key={cursor.ts_ms}
                  className="browser-click-ripple"
                  style={{ left: 4, top: 3 }}
                />
              )}
              <CursorIcon />
              <span className="browser-cursor-pill">{cursor.label || (cursor.thinking ? '助手正在思考' : '助手')}</span>
            </div>
          )}
        </div>
      ) : (
        <span className="dim" style={{ fontSize: 12 }}>
          {session.loading ? '正在加载网页画面…' : '等待网页画面'}
        </span>
      )}
    </div>
  );
}

export function InlineBrowserCard(props: InlineBrowserCardProps) {
  if (isLiveBrowserSessionVisible(props.session, props.running)) {
    return <ActiveBrowserCard key={props.session.session_id} {...props} session={props.session} />;
  }
  if (!props.inspectOpen) return null;
  return <InspectBrowserEmptyCard {...props} />;
}

function InspectBrowserEmptyCard({
  id,
  session,
  busy = false,
  notice,
  onInspectSession,
  onTakeover,
  onCollapse,
}: InlineBrowserCardProps) {
  return (
    <section
      id={id}
      className="stream-browser-anchor"
      data-sticky="false"
      data-mode="inspect"
      data-testid="inline-browser-card"
      aria-label="查看浏览器会话"
    >
      <div className="browser-anchor-head">
        <span className="ellipsis">流内浏览器会话</span>
        <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6, flexShrink: 0 }}>
          <span className="status-chip">
            {session ? MODE_LABEL[session.mode] : '暂无活跃会话'}
          </span>
          <button type="button" className="btn-ghost is-compact" onClick={onCollapse} disabled={!onCollapse}>
            收起
          </button>
        </div>
      </div>
      <div className="browser-inspect-empty">
        <p className="dim">
          当前仅查看浏览器会话状态，未触发接管。如需手动打开网页或介入操作，请明确点击「人工接管」。
        </p>
        <div className="action-row">
          <button
            type="button"
            className="btn-ghost is-compact"
            onClick={onInspectSession}
            disabled={busy || !onInspectSession}
          >
            {busy ? '读取中…' : '查看会话'}
          </button>
          <button
            type="button"
            className="btn-ink is-compact"
            onClick={onTakeover}
            disabled={busy || !onTakeover}
          >
            人工接管
          </button>
        </div>
      </div>
      {notice && (
        <div
          className="browser-approval-strip"
          role={notice.error ? 'alert' : 'status'}
          style={{ justifyContent: 'space-between' }}
        >
          <span className="ellipsis">{notice.text}</span>
        </div>
      )}
    </section>
  );
}

function ActiveBrowserCard({
  session,
  onInspectSession,
  onTakeover,
  onResume,
  onNavigate,
  onCaptureToThread,
  onResolveApproval,
  onCollapse,
  id,
  busy = false,
  running = true,
  notice,
}: InlineBrowserCardProps & { session: BrowserSessionSnapshot }) {
  const [urlDraft, setUrlDraft] = useState<string | null>(null);
  const url = urlDraft ?? (session.url === 'about:blank' ? '' : session.url);
  useEffect(() => setUrlDraft(null), [session.url]);
  const approval = session.pending_approval;
  const isSticky = running || session.loading || session.mode !== 'agent' || Boolean(approval);

  return (
    <section
      id={id}
      className={`stream-browser-anchor${isSticky ? ' is-sticky' : ''}`}
      data-sticky={isSticky ? 'true' : 'false'}
      data-mode={session.mode}
      data-testid="inline-browser-card"
      aria-label="流内浏览器协作"
    >
      <div className="browser-anchor-head">
        <span className="ellipsis" title={session.url}>{session.title || '流内浏览器'}</span>
        <div style={{ display: 'inline-flex', alignItems: 'center', gap: 6, flexShrink: 0 }}>
          <span className={`status-chip${session.mode === 'paused_handoff' ? ' is-draft' : ''}`}>
            {MODE_LABEL[session.mode]}
          </span>
          {onInspectSession && (
            <button
              type="button"
              className="btn-ghost is-compact"
              onClick={onInspectSession}
              disabled={busy}
              title="仅刷新当前浏览器会话状态"
            >
              查看会话
            </button>
          )}
          <button type="button" className="btn-ghost is-compact" onClick={onCollapse} disabled={!onCollapse}>
            收起
          </button>
        </div>
      </div>
      <form
        className="browser-toolbar"
        style={{ height: 'auto', minHeight: 34, flexWrap: 'wrap', paddingBlock: 3 }}
        onSubmit={(event) => {
          event.preventDefault();
          if (url.trim() && !busy && !approval) onNavigate?.(url.trim());
        }}
      >
        <input
          className="browser-url-input"
          style={{ minWidth: 'min(100%, 144px)' }}
          aria-label="网页地址"
          placeholder="输入网页地址，按 Enter 前往"
          value={url}
          onChange={(event) => setUrlDraft(event.target.value)}
          disabled={busy || Boolean(approval) || !onNavigate}
        />
        {session.mode === 'human_takeover' ? (
          <button type="button" className="btn-ink is-compact" onClick={onResume} disabled={busy || !onResume || Boolean(approval)}>
            交还助手继续
          </button>
        ) : (
          <button type="button" className="btn-inst is-compact" onClick={onTakeover} disabled={busy || !onTakeover}>
            人工接管
          </button>
        )}
        <button type="button" className="btn-inst is-compact" onClick={onCaptureToThread} disabled={busy || !onCaptureToThread}>
          截图回传对话
        </button>
      </form>
      {session.handoff_reason && <div className="browser-handoff-banner">{session.handoff_reason}</div>}
      <BrowserFrame session={session} />
      {approval && <BrowserApproval key={approval.approval_id} approval={approval} disabled={busy} onResolve={onResolveApproval} />}
      {notice && (
        <div
          className="browser-approval-strip"
          role={notice.error ? 'alert' : 'status'}
          style={{ justifyContent: 'space-between' }}
        >
          <span className="ellipsis">{notice.text}</span>
          {notice.error && onInspectSession && (
            <button type="button" className="btn-ghost is-compact" onClick={onInspectSession} disabled={busy}>
              刷新会话
            </button>
          )}
        </div>
      )}
    </section>
  );
}

interface BrowserState {
  session: BrowserSessionSnapshot | null;
  inspectOpen: boolean;
  collapsed: { sessionId: string; approvalId?: string } | null;
  busy: boolean;
  notice: InlineBrowserCardProps['notice'];
}

const IDLE_BROWSER: BrowserState = {
  session: null,
  inspectOpen: false,
  collapsed: null,
  busy: false,
  notice: null,
};

function isBrowserCaptureResult(
  value: BrowserSessionSnapshot | BrowserCaptureResult | string,
): value is BrowserCaptureResult {
  return (
    typeof value === 'object' &&
    value !== null &&
    'image_path' in value &&
    'summary' in value
  );
}

export function useInlineBrowser(
  threadId?: string | null,
  running = false,
  options?: { onCaptureAttached?: (capture: BrowserCaptureResult) => void },
) {
  const browserId = useId();
  const triggerRef = useRef<HTMLButtonElement>(null);
  const focusAfterOpen = useRef(false);
  const [state, setState] = useState<{ threadId: string; value: BrowserState }>();
  const current = state?.threadId === threadId ? state?.value ?? IDLE_BROWSER : IDLE_BROWSER;
  const scopeRef = useRef<{ threadId: string; pending: boolean; revision: number } | null>(null);

  useEffect(() => {
    setState(undefined);
    focusAfterOpen.current = false;
    if (!threadId) return;
    const scope = { threadId, pending: false, revision: 0 };
    scopeRef.current = scope;
    let timer: number;
    const refresh = async () => {
      if (!scope.pending) {
        const revision = scope.revision;
        try {
          const session = await getBrowserSession(threadId);
          if (scopeRef.current === scope && scope.revision === revision) {
            setState((prev) => {
              const value = prev?.threadId === threadId ? prev.value : IDLE_BROWSER;
              if (value.session === session) return prev;
              return { threadId, value: { ...value, session } };
            });
          }
        } catch {
          // Keep the latest snapshot during transient sync errors. Actions surface their own errors.
        }
      }
      if (scopeRef.current === scope) timer = window.setTimeout(refresh, 1000);
    };
    void refresh();
    return () => {
      scopeRef.current = null;
      window.clearTimeout(timer);
    };
  }, [threadId]);

  const update = (patch: Partial<BrowserState>) => {
    if (!threadId) return;
    setState((prev) => ({
      threadId,
      value: { ...(prev?.threadId === threadId ? prev.value : IDLE_BROWSER), ...patch },
    }));
  };

  const perform = async (
    action: (id: string) => Promise<BrowserSessionSnapshot | BrowserCaptureResult | string | null>,
    open = false,
  ) => {
    const scope = scopeRef.current;
    if (!scope || scope.threadId !== threadId || scope.pending) return;
    scope.pending = true;
    scope.revision += 1;
    update({ busy: true, notice: null });
    try {
      const result = await action(scope.threadId);
      if (scopeRef.current !== scope) return;
      if (result === null) {
        update(open ? { session: null, inspectOpen: true, collapsed: null } : { session: null });
      } else if (typeof result === 'string') {
        update({ notice: { error: false, text: result.startsWith('已') ? result : '截图已回传到当前对话' } });
      } else if (isBrowserCaptureResult(result)) {
        options?.onCaptureAttached?.(result);
        update({
          notice: {
            error: false,
            text: result.summary || `截图已保存并回传 (${result.image_path})`,
          },
        });
      } else {
        update(open ? { session: result, inspectOpen: true, collapsed: null } : { session: result });
      }
    } catch (error) {
      if (scopeRef.current === scope) {
        if (open) focusAfterOpen.current = false;
        update({ notice: { error: true, text: formatBridgeError(error) } });
      }
    } finally {
      scope.pending = false;
      if (scopeRef.current === scope) update({ busy: false });
    }
  };

  const session = current.session;
  const approvalId = session?.pending_approval?.approval_id;
  const liveVisible = isLiveBrowserSessionVisible(session, running);
  const liveExpanded = liveVisible &&
    (current.collapsed?.sessionId !== session.session_id ||
      (approvalId !== undefined && approvalId !== current.collapsed.approvalId));
  const expanded = liveExpanded || (!liveVisible && current.inspectOpen);
  useEffect(() => {
    if (!expanded || current.busy || !focusAfterOpen.current) return;
    focusAfterOpen.current = false;
    const card = document.getElementById(browserId);
    card?.querySelector<HTMLElement>('input:not(:disabled), .browser-approval-strip button:not(:disabled), .browser-inspect-empty button:not(:disabled)')?.focus();
  }, [browserId, current.busy, expanded]);

  const collapse = () => {
    update({
      inspectOpen: false,
      ...(session ? { collapsed: { sessionId: session.session_id, approvalId } } : {}),
    });
    triggerRef.current?.focus();
  };
  const inspectSession = () => {
    void perform((id) => getBrowserSession(id), true);
  };
  const navigate = (value: string) => {
    const url = /^(https?:\/\/|about:blank$)/i.test(value) ? value : `https://${value}`;
    try {
      new URL(url);
    } catch {
      update({ notice: { error: true, text: '请输入有效的 HTTP 或 HTTPS 网页地址' } });
      return;
    }
    void perform((id) => browserNavigate(id, url));
  };

  return {
    expanded,
    card: (
      <InlineBrowserCard
        id={browserId}
        session={liveExpanded ? session : null}
        inspectOpen={!liveVisible && current.inspectOpen}
        busy={current.busy}
        running={running}
        notice={current.notice}
        onCollapse={collapse}
        onInspectSession={inspectSession}
        onTakeover={() => void perform((id) => browserTakeover(id), true)}
        onResume={() => void perform(browserResume)}
        onNavigate={navigate}
        onCaptureToThread={() => void perform(browserCaptureToThread)}
        onResolveApproval={(approvalId, allow) => void perform((id) => resolveBrowserApproval(id, approvalId, allow))}
      />
    ),
    trigger: (
      <button
        ref={triggerRef}
        type="button"
        className={`quick-trigger${expanded ? ' is-open' : ''}`}
        aria-expanded={expanded}
        aria-controls={expanded ? browserId : undefined}
        aria-label={expanded ? '收起会话 · 浏览器会话' : '查看会话 · 浏览器会话'}
        title={threadId ? '查看浏览器会话（不会自动触发接管）' : '开始对话后可查看浏览器会话'}
        disabled={!threadId || current.busy}
        onClick={() => {
          if (resolveBrowserTriggerAction(expanded) === 'collapse') {
            collapse();
            return;
          }
          focusAfterOpen.current = true;
          if (liveVisible) {
            update({ collapsed: null, inspectOpen: true });
            return;
          }
          inspectSession();
        }}
      >
        <GlobeIcon /> {expanded ? '收起会话' : '查看会话'}
      </button>
    ),
    notice: !expanded && current.notice?.error ? <span role="alert">{current.notice.text}</span> : null,
  };
}
