import { useRef, useState } from 'react';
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
  onAddQueue: (text: string) => void;
  onRemoveQueue: (id: string) => void;
  onChangeModel: (value: string) => void;
  onChangeEffort: (value: string) => void;
  onChangeRoute: (value: string) => void;
}

type OpenMenu = 'model' | 'effort' | 'route' | null;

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
  sendDisabled, boundRouteLabel,
  onAddQueue,
  onRemoveQueue,
  onChangeModel,
  onChangeEffort,
  onChangeRoute,
}: ComposerProps) {
  const [text, setText] = useState('');
  const [queueDraft, setQueueDraft] = useState('');
  const [queueOpen, setQueueOpen] = useState(false);
  const [openMenu, setOpenMenu] = useState<OpenMenu>(null);
  const [sending, setSending] = useState(false);
  const inFlight = useRef(false);

  const submit = async () => {
    const trimmed = text.trim();
    if (!trimmed || sendDisabled || inFlight.current) return;
    inFlight.current = true;
    setSending(true);
    try {
      const accepted = await onSend(trimmed);
      if (accepted !== false) setText((draft) => draft.trim() === trimmed ? '' : draft);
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

  const toggleMenu = (menu: Exclude<OpenMenu, null>) =>
    setOpenMenu((prev) => (prev === menu ? null : menu));

  return (
    <div className="composer">
      {queue.length > 0 && (
        <div className="composer-queue">
          {queue.map((item) => (
            <div className="composer-queue-row" key={item.id}>
              <span className="dim" style={{ fontSize: 10.5 }}>
                排队
              </span>
              <span className="ellipsis" style={{ flex: 1 }}>
                {item.text}
              </span>
              <button
                type="button"
                className="dim"
                onClick={() => onRemoveQueue(item.id)}
                title="移出队列"
                aria-label="移出队列"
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
            placeholder="加入 Followup 队列…"
            onChange={(e) => setQueueDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault();
                submitQueue();
              }
            }}
          />
          <button type="button" className="btn-xs" style={{ height: 21 }} onClick={submitQueue}>
            排队
          </button>
        </div>
      )}

      <textarea
        className="composer-input"
        rows={1}
        value={text}
        placeholder={placeholder}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && !e.shiftKey) {
            e.preventDefault();
            submit();
          }
        }}
      />

      {!boundRouteLabel && openMenu === 'model' && (
        <div className="composer-menu">
          {modelOptions.map((opt) => (
            <button
              key={opt}
              type="button"
              className="composer-menu-opt"
              aria-selected={opt === model}
              onClick={() => {
                onChangeModel(opt);
                setOpenMenu(null);
              }}
            >
              {opt}
            </button>
          ))}
        </div>
      )}
      {openMenu === 'effort' && (
        <div className="composer-menu">
          {effortOptions.map((opt) => (
            <button
              key={opt}
              type="button"
              className="composer-menu-opt"
              aria-selected={opt === effort}
              onClick={() => {
                onChangeEffort(opt);
                setOpenMenu(null);
              }}
            >
              {opt}
            </button>
          ))}
        </div>
      )}
      {!boundRouteLabel && openMenu === 'route' && (
        <div className="composer-menu">
          {routeOptions.map((opt) => (
            <button
              key={opt}
              type="button"
              className="composer-menu-opt"
              aria-selected={opt === route}
              onClick={() => {
                onChangeRoute(opt);
                setOpenMenu(null);
              }}
            >
              {opt}
            </button>
          ))}
        </div>
      )}

      <div className="composer-bar">
        <div className="composer-tools">
          <button
            type="button"
            className={`quick-trigger ${queueOpen ? 'is-open' : ''}`}
            onClick={() => setQueueOpen((v) => !v)}
            title="加入 Followup 队列"
            aria-label="加入 Followup 队列"
            aria-expanded={queueOpen}
          >
            <PlusIcon />
          </button>
          {boundRouteLabel ? <span className="attribution-pill">{boundRouteLabel}</span> : <button
            type="button"
            className={`quick-trigger ${openMenu === 'model' ? 'is-open' : ''}`}
            onClick={() => toggleMenu('model')}
            aria-expanded={openMenu === 'model'}
          >
            <span className="dim">模型</span>
            <span>{model}</span>
          </button>}
          <button
            type="button"
            className={`quick-trigger ${openMenu === 'effort' ? 'is-open' : ''}`}
            onClick={() => toggleMenu('effort')}
            aria-expanded={openMenu === 'effort'}
          >
            <span className="dim">思考</span>
            <span>{effort}</span>
          </button>
          {!boundRouteLabel && <button
            type="button"
            className={`quick-trigger ${openMenu === 'route' ? 'is-open' : ''}`}
            onClick={() => toggleMenu('route')}
            aria-expanded={openMenu === 'route'}
          >
            <span className="dim">路由</span>
            <span>{route}</span>
          </button>}
        </div>
        <button
          type="button"
          className="composer-send"
          onClick={submit}
          title="发送"
          aria-label="发送"
          disabled={!text.trim() || sendDisabled || sending}
        >
          <SendArrowIcon />
        </button>
      </div>
    </div>
  );
}
