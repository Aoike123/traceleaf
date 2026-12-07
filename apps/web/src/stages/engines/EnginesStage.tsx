/**
 * AI Engines & Pools stage: dual tabs for Dialogue Engine Pools vs Media/TTS Services,
 * Vault secret binding, inline edit/probe, and context menus.
 */
import { useEffect, useId, useMemo, useRef, useState, type MouseEvent } from 'react';
import type {
  CliDriverPreset,
  LlmProtocol,
  PoolEndpoint,
  RoutingStrategy,
} from '../../contracts/os.ts';
import type { UpsertPoolEndpointRequest } from '../../lib/bridge.ts';
import { humanizeEndpointName, humanizePoolId } from '../../lib/humanize.ts';
import { PlusIcon } from '../../shell/Icons.tsx';
import { AddServiceDrawer } from './AddServiceDrawer.tsx';
import { MediaTtsProvidersPane } from './MediaTtsProvidersPane.tsx';
import { PoolEndpointsList, type ProbeState } from './PoolEndpointsList.tsx';

export interface EnginesStageProps {
  endpoints: PoolEndpoint[];
  strategies: Record<string, RoutingStrategy>;
  cliPresets?: CliDriverPreset[];
  onToggleEndpoint: (id: string) => void;
  onChangeStrategy: (poolId: string, strategy: RoutingStrategy) => void;
  onAddEndpoint?: (
    baseUrl: string,
    model: string,
    options?: { protocol?: LlmProtocol; poolId?: string; secret?: string },
  ) => void;
  onAddCliEndpoint?: (request: UpsertPoolEndpointRequest) => Promise<void> | void;
}

type EndpointFilter = 'all' | 'enabled' | 'disabled' | 'cooling';
const ENGINE_TABS = ['对话引擎与账号池', '媒体与配音生成服务'] as const;

export function EnginesStage({
  endpoints,
  strategies,
  cliPresets,
  onToggleEndpoint,
  onChangeStrategy,
  onAddEndpoint,
  onAddCliEndpoint,
}: EnginesStageProps) {
  const [tab, setTab] = useState(0);
  const [addOpen, setAddOpen] = useState(false);
  const [editingEndpoint, setEditingEndpoint] = useState<PoolEndpoint | null>(null);
  const [filter, setFilter] = useState<EndpointFilter>('all');
  const [query, setQuery] = useState('');
  const [probeById, setProbeById] = useState<Record<string, ProbeState>>({});
  const [ctxMenu, setCtxMenu] = useState<{ ep: PoolEndpoint; x: number; y: number } | null>(null);

  const tabId = useId();
  const tabRefs = useRef<(HTMLButtonElement | null)[]>([]);

  useEffect(() => {
    if (!ctxMenu) return;
    const close = () => setCtxMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setCtxMenu(null);
    };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
    };
  }, [ctxMenu]);

  const dialogueEndpoints = useMemo(
    () => endpoints.filter((ep) => ep.endpoint_kind.kind !== 'media_driver'),
    [endpoints],
  );

  const mediaEndpoints = useMemo(
    () => endpoints.filter((ep) => ep.endpoint_kind.kind === 'media_driver'),
    [endpoints],
  );

  const { endpointsByPool, enabledCount, coolingCount } = useMemo(() => {
    const grouped = new Map<string, PoolEndpoint[]>();
    let enabled = 0;
    let cooling = 0;
    const now = Date.now();
    const q = query.trim().toLowerCase();

    for (const ep of dialogueEndpoints) {
      const isCooling = !!ep.cooldown_until_ms && ep.cooldown_until_ms > now;
      if (ep.enabled) enabled += 1;
      if (isCooling) cooling += 1;

      if (filter === 'enabled' && !ep.enabled) continue;
      if (filter === 'disabled' && ep.enabled) continue;
      if (filter === 'cooling' && !isCooling) continue;
      if (
        q &&
        !ep.id.toLowerCase().includes(q) &&
        !humanizeEndpointName(ep.id).toLowerCase().includes(q) &&
        !humanizePoolId(ep.pool_id).toLowerCase().includes(q) &&
        !ep.models.some((m) => m.toLowerCase().includes(q))
      ) {
        continue;
      }

      const list = grouped.get(ep.pool_id);
      if (list) list.push(ep);
      else grouped.set(ep.pool_id, [ep]);
    }
    return { endpointsByPool: grouped, enabledCount: enabled, coolingCount: cooling };
  }, [dialogueEndpoints, filter, query]);

  const handleUpsert = async (request: UpsertPoolEndpointRequest) => {
    if (onAddCliEndpoint) {
      await onAddCliEndpoint(request);
      return;
    }
    if (request.endpoint_kind.kind === 'llm_api' && onAddEndpoint) {
      onAddEndpoint(request.endpoint_kind.base_url, request.models[0] ?? 'gpt-4o-mini', {
        protocol: request.endpoint_kind.protocol,
        poolId: request.pool_id,
        secret: request.secret,
      });
    }
  };

  const handleProbe = async (ep: PoolEndpoint) => {
    const kind = ep.endpoint_kind;
    const rawUrl =
      kind.kind === 'llm_api'
        ? kind.base_url
        : kind.kind === 'cli_driver' || kind.kind === 'media_driver'
          ? kind.base_url
          : null;

    if (!rawUrl) {
      setProbeById((prev) => ({
        ...prev,
        [ep.id]: {
          status: 'info',
          message: '本地命令行通道 · 无远程 HTTP 地址，请通过会话实际调度验证',
        },
      }));
      return;
    }

    setProbeById((prev) => ({
      ...prev,
      [ep.id]: { status: 'testing', message: '正在探测连通延迟…' },
    }));

    const controller = new AbortController();
    const timer = window.setTimeout(() => controller.abort(), 4000);
    const started = performance.now();
    try {
      await fetch(rawUrl, { method: 'HEAD', mode: 'no-cors', signal: controller.signal });
      const rtt = Math.max(1, Math.round(performance.now() - started));
      setProbeById((prev) => ({
        ...prev,
        [ep.id]: { status: 'ok', message: `网络可达 · 往返 ${rtt} ms` },
      }));
    } catch {
      setProbeById((prev) => ({
        ...prev,
        [ep.id]: { status: 'error', message: '无法连接目标地址或探测超时 (4s)' },
      }));
    } finally {
      window.clearTimeout(timer);
    }
  };

  const handleContextMenu = (ep: PoolEndpoint, event: MouseEvent<HTMLDivElement>) => {
    event.preventDefault();
    setCtxMenu({ ep, x: event.clientX, y: event.clientY });
  };

  return (
    <section className="space-view" data-testid="engines-stage">
      <div className="stage-tabs" role="tablist" aria-label="引擎与媒体服务分类">
        {ENGINE_TABS.map((label, index) => (
          <button
            key={label}
            id={`${tabId}-tab-${index}`}
            ref={(el) => { tabRefs.current[index] = el; }}
            type="button"
            role="tab"
            className="tab"
            tabIndex={tab === index ? 0 : -1}
            aria-selected={tab === index}
            aria-controls={`${tabId}-panel-${index}`}
            onClick={() => setTab(index)}
            onKeyDown={(event) => {
              let next: number;
              switch (event.key) {
                case 'ArrowLeft':
                case 'ArrowRight':
                  next = 1 - index;
                  break;
                case 'Home':
                  next = 0;
                  break;
                case 'End':
                  next = ENGINE_TABS.length - 1;
                  break;
                default:
                  return;
              }
              event.preventDefault();
              setTab(next);
              tabRefs.current[next]?.focus();
            }}
          >
            {label}
          </button>
        ))}
      </div>

      <div
        className="detail-scroll"
        role="tabpanel"
        id={`${tabId}-panel-0`}
        aria-labelledby={`${tabId}-tab-0`}
        hidden={tab !== 0}
      >
        <div className="detail-stream-col">
          <div className="stage-toolbar">
            <div className="period-bar" role="group" aria-label="线路筛选">
              {(
                [
                  ['all', '全部'],
                  ['enabled', '已启用'],
                  ['disabled', '已停用'],
                  ['cooling', '限流冷却'],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  className="pill"
                  aria-selected={filter === id}
                  onClick={() => setFilter(id)}
                >
                  {label}
                </button>
              ))}
            </div>
            <div className="inline-form">
              <span className="status-chip num">
                {enabledCount}/{dialogueEndpoints.length} 启用中
                {coolingCount > 0 ? ` · ${coolingCount} 冷却中` : ''}
              </span>
              <input
                type="search"
                className="dk-input"
                value={query}
                placeholder="搜索服务名称或模型…"
                aria-label="搜索服务"
                onChange={(e) => setQuery(e.target.value)}
                style={{ width: 180 }}
              />
              <button
                type="button"
                className="btn-xs"
                aria-expanded={addOpen}
                onClick={() => {
                  setEditingEndpoint(null);
                  setAddOpen((v) => !v);
                }}
              >
                <PlusIcon />
                <span>{addOpen && !editingEndpoint ? '收起表单' : '添加 AI 服务'}</span>
              </button>
            </div>
          </div>

          {addOpen && (
            <AddServiceDrawer
              endpoints={endpoints}
              cliPresets={cliPresets}
              editingEndpoint={editingEndpoint}
              onCancel={() => {
                setAddOpen(false);
                setEditingEndpoint(null);
              }}
              onUpsertEndpoint={handleUpsert}
            />
          )}

          <PoolEndpointsList
            endpointsByPool={endpointsByPool}
            strategies={strategies}
            probeById={probeById}
            onChangeStrategy={onChangeStrategy}
            onToggleEndpoint={onToggleEndpoint}
            onEditEndpoint={(ep) => {
              setEditingEndpoint(ep);
              setAddOpen(true);
            }}
            onProbeEndpoint={(ep) => void handleProbe(ep)}
            onContextMenuEndpoint={handleContextMenu}
            onResetFilters={() => {
              setFilter('all');
              setQuery('');
            }}
          />
        </div>
      </div>

      <div
        className="detail-scroll"
        role="tabpanel"
        id={`${tabId}-panel-1`}
        aria-labelledby={`${tabId}-tab-1`}
        hidden={tab !== 1}
      >
        <div className="detail-stream-col">
          <MediaTtsProvidersPane
            mediaEndpoints={mediaEndpoints}
            probeById={probeById}
            onToggleEndpoint={onToggleEndpoint}
            onProbeEndpoint={(ep) => void handleProbe(ep)}
            onUpsertEndpoint={handleUpsert}
          />
        </div>
      </div>

      {ctxMenu && (
        <div
          className="vw-context-menu"
          role="menu"
          style={{ left: ctxMenu.x, top: ctxMenu.y }}
          onClick={(e) => e.stopPropagation()}
        >
          <button
            type="button"
            className="vw-context-item"
            role="menuitem"
            onClick={() => {
              onToggleEndpoint(ctxMenu.ep.id);
              setCtxMenu(null);
            }}
          >
            {ctxMenu.ep.enabled ? '停用此服务' : '启用此服务'}
          </button>
          {(ctxMenu.ep.endpoint_kind.kind === 'llm_api' ||
            ctxMenu.ep.endpoint_kind.kind === 'cli_driver') && (
            <button
              type="button"
              className="vw-context-item"
              role="menuitem"
              onClick={() => {
                setEditingEndpoint(ctxMenu.ep);
                setAddOpen(true);
                setCtxMenu(null);
              }}
            >
              编辑连接配置
            </button>
          )}
          <button
            type="button"
            className="vw-context-item"
            role="menuitem"
            onClick={() => {
              void handleProbe(ctxMenu.ep);
              setCtxMenu(null);
            }}
          >
            连通测速
          </button>
          <button
            type="button"
            className="vw-context-item"
            role="menuitem"
            onClick={() => {
              void navigator.clipboard?.writeText(ctxMenu.ep.id);
              setCtxMenu(null);
            }}
          >
            复制服务标识 ({ctxMenu.ep.id})
          </button>
        </div>
      )}
    </section>
  );
}
