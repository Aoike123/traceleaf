import { useEffect, useRef, useState, type ReactNode } from 'react';
import { humanizeEffort, humanizeRoute } from '../lib/humanize.ts';
import { DarkroomSelect } from './DarkroomSelect.tsx';
import { CloseIcon, PlusIcon, SendArrowIcon } from './Icons.tsx';

export interface ComposerQueueItem {
  id: string;
  text: string;
}

export interface ComposerProps {
  placeholder: string;
  queue: ComposerQueueItem[];
  model: string;
  effort: string;
  route: string;
  modelOptions: string[];
  effortOptions: string[];
  routeOptions: string[];
  onSend: (text: string) => void | Promise<boolean>;
  sendDisabled?: boolean;
  boundRouteLabel?: string;
  browserTrigger?: ReactNode;
  onAddQueue: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onChangeModel: (value: string) => void;
  onChangeEffort: (value: string) => void;
  onChangeRoute: (value: string) => void;
}

export function Composer({
  placeholder,
  queue,
  model,
  effort,
  route,
  modelOptions,
  effortOptions,
  routeOptions,
  onSend,
  sendDisabled,
  boundRouteLabel,
  browserTrigger,
  onAddQueue,
  onRemoveQueue,
  onChangeModel,
  onChangeEffort,
  onChangeRoute,
}: ComposerProps) {
  const [text, setText] = useState('');
  const [queueDraft, setQueueDraft] = useState('');
  const [queueOpen, setQueueOpen] = useState(false);
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState('');
  const inFlight = useRef(false);
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);

  useEffect(() => {
    const el = textareaRef.current;
    if (!el) return;
    el.style.height = 'auto';
    el.style.height = `${Math.min(el.scrollHeight, 168)}px`;
  }, [text]);

  const submit = async () => {
    const trimmed = text.trim();
    if (!trimmed || sendDisabled || inFlight.current) return;
    inFlight.current = true;
    setSending(true);
    setSendError('');
    try {
      const accepted = await onSend(trimmed);
      if (accepted !== false) {
        setText((draft) => (draft.trim() === trimmed ? '' : draft));
      }
    } catch (error) {
      setSendError(error instanceof Error ? error.message : String(error));
    } finally {
      inFlight.current = false;
      setSending(false);
    }
  };

  const submitQueue = () => {
    const trimmed = queueDraft.trim();
    if (!trimmed) return;
    onAddQueue(trimmed);
    setQueueDraft('');
  };

  return (
    <div className="composer">
      <style>{`
        .composer .dk-select-btn { min-width: 0; height: 24px; max-width: 160px; }
        .composer .dk-select-menu { top: auto; bottom: calc(100% + 4px); }
      `}</style>
      {queue.length > 0 && (
        <div className="composer-queue">
          {queue.map((item) => (
            <div className="composer-queue-row" key={item.id}>
              <span className="dim" style={{ fontSize: 10.5 }}>
                待办
              </span>
              <span className="ellipsis" style={{ flex: 1 }}>
                {item.text}
              </span>
              <button
                type="button"
                className="dim"
                onClick={() => onRemoveQueue(item.id)}
                title="移出待办"
                aria-label="移出待办"
              >
                <CloseIcon />
              </button>
            </div>
          ))}
        </div>
      )}

      {queueOpen && (
        <div className="composer-queue-add">
          <span className="dim" style={{ fontSize: 10.5 }}>
            新增
          </span>
          <input
            type="text"
            value={queueDraft}
            placeholder="添加到下一步待办…"
            onChange={(e) => setQueueDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.nativeEvent.isComposing) {
                e.preventDefault();
                submitQueue();
              }
            }}
          />
          <button type="button" className="btn-xs" style={{ height: 21 }} onClick={submitQueue}>
            加入
          </button>
        </div>
      )}

      <textarea
        ref={textareaRef}
        className="composer-input"
        rows={1}
        value={text}
        placeholder={placeholder}
        aria-label={placeholder}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
            e.preventDefault();
            void submit();
          }
        }}
      />
      {sendError && <span role="alert" className="gate-caption" style={{ paddingInline: 14 }}>{sendError}</span>}

      <div className="composer-bar">
        <div className="composer-tools">
          <button
            type="button"
            className={`quick-trigger ${queueOpen ? 'is-open' : ''}`}
            onClick={() => setQueueOpen((v) => !v)}
            title="添加到下一步待办"
            aria-label="添加到下一步待办"
            aria-expanded={queueOpen}
          >
            <PlusIcon />
          </button>
          {boundRouteLabel ? (
            <span className="attribution-pill">{boundRouteLabel}</span>
          ) : (
            <DarkroomSelect
              ariaLabel="模型"
              value={model}
              placeholder={model}
              options={modelOptions.map((value) => ({ value, label: value }))}
              onChange={onChangeModel}
            />
          )}
          <DarkroomSelect
            ariaLabel="思考深度"
            value={effort}
            placeholder={humanizeEffort(effort)}
            options={effortOptions.map((value) => ({ value, label: humanizeEffort(value) }))}
            onChange={onChangeEffort}
          />
          {!boundRouteLabel && (
            <DarkroomSelect
              ariaLabel="任务分配"
              value={route}
              placeholder={humanizeRoute(route)}
              options={routeOptions.map((value) => ({ value, label: humanizeRoute(value) }))}
              onChange={onChangeRoute}
            />
          )}
          {browserTrigger}
        </div>
        <div style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
          <span className="composer-hint">Enter 发送</span>
          <button
            type="button"
            className="btn-ink composer-send"
            style={{ padding: 0 }}
            onClick={() => void submit()}
            title="发送"
            aria-label="发送"
            disabled={!text.trim() || sendDisabled || sending}
          >
            <SendArrowIcon />
          </button>
        </div>
      </div>
    </div>
  );
}
