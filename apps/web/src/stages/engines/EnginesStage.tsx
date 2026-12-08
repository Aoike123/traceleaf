/**
 * AI Engines & Pools stage:
 * - Real `probePoolEndpoint` IPC connectivity & auth check (no browser `HEAD no-cors` placebo)
 * - Real `deletePoolEndpoint` IPC with inline 2-step confirm
 * - `credential_bound` badge & fixed `.vw-context-menu-item` classes
 */
import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type MouseEvent,
} from 'react';
import { createPortal } from 'react-dom';
import {
  useEscapeLayer,
  useOptionalShellNavigation,
} from '../../app/contexts/ShellNavigationContext.tsx';
import type {
  CliDriverPreset,
  CliProtocolDescriptor,
  DriverDescriptor,
  LlmProtocol,
  LlmProtocolDescriptor,
  PoolEndpoint,
  RoutingStrategy,
} from '../../contracts/os.ts';
import {
  detectBridgeStatus,
  formatBridgeError,
  probePoolEndpoint,
  type BridgeStatus,
  type ProbeEndpointResult,
  type UpsertPoolEndpointRequest,
} from '../../lib/bridge.ts';
import { useOptionalWorkbench } from '../../app/WorkbenchContext.tsx';
import { humanizeEndpointName, humanizePoolId } from '../../lib/humanize.ts';
import { PlusIcon } from '../../shell/Icons.tsx';
import { restoreFocusIfScoped, syncInertState } from '../../shell/popoverFocus.ts';
import {
  clampContextMenuPosition,
  computeContextMenuMaxSize,
  getOrCreateDarkroomPortalRoot,
} from '../../shell/shellTelemetryHelpers.ts';
import { AddServiceDrawer } from './AddServiceDrawer.tsx';
import { MediaTtsProvidersPane } from './MediaTtsProvidersPane.tsx';
import { PoolEndpointsList, type ProbeState, type RowActionState } from './PoolEndpointsList.tsx';

export interface EnginesStageProps {
  endpoints: PoolEndpoint[];
  strategies: Record<string, RoutingStrategy>;
  cliPresets?: CliDriverPreset[];
  mediaDriverDescriptors?: DriverDescriptor[];
  llmProtocolDescriptors?: LlmProtocolDescriptor[];
  cliProtocolDescriptors?: CliProtocolDescriptor[];
  bridgeStatus?: BridgeStatus;
  onToggleEndpoint: (id: string) => Promise<void> | void;
  onDeleteEndpoint?: (id: string) => Promise<void> | void;
  onProbeEndpoint?: (id: string) => Promise<ProbeEndpointResult>;
  onChangeStrategy: (poolId: string, strategy: RoutingStrategy) => void;
  onAddEndpoint?: (
    baseUrl: string,
    modelName: string,
    options?: {
      protocol?: LlmProtocol;
      poolId?: string;
      secret?: string;
      supportedModels?: string[];
    },
  ) => void;
  onAddCliEndpoint?: (request: UpsertPoolEndpointRequest) => Promise<void> | void;
}

type EndpointFilter = 'all' | 'enabled' | 'disabled' | 'cooling';
const ENGINE_TABS = ['对话引擎与账号池', '媒体与配音生成服务'] as const;

export function EnginesStage({
  endpoints,
  strategies,
  cliPresets,
  mediaDriverDescriptors,
  llmProtocolDescriptors,
  cliProtocolDescriptors,
  bridgeStatus: bridgeStatusProp,
  onToggleEndpoint,
  onDeleteEndpoint,
  onProbeEndpoint,
  onChangeStrategy,
  onAddEndpoint,
  onAddCliEndpoint,
}: EnginesStageProps) {
  const wb = useOptionalWorkbench();
  const effectiveBridgeStatus: BridgeStatus = bridgeStatusProp ?? wb?.bridgeStatus ?? detectBridgeStatus();
  const isPreviewMode = effectiveBridgeStatus === 'preview';
  const [tab, setTab] = useState(0);
  const [addOpen, setAddOpen] = useState(false);
  const [editingEndpoint, setEditingEndpoint] = useState<PoolEndpoint | null>(null);
  const [filter, setFilter] = useState<EndpointFilter>('all');
  const [query, setQuery] = useState('');
  const [probeById, setProbeById] = useState<Record<string, ProbeState>>({});
  const [rowActionById, setRowActionById] = useState<Record<string, RowActionState>>({});
  const [ctxMenu, setCtxMenu] = useState<{
    ep: PoolEndpoint;
    rawX: number;
    rawY: number;
    x: number;
    y: number;
    maxWidth: number;
    maxHeight: number;
    confirmDelete?: boolean;
  } | null>(null);

  const tabId = useId();
  const tabRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const ctxMenuRef = useRef<HTMLDivElement | null>(null);
  const ctxOpenerRef = useRef<HTMLElement | null>(null);
  const hasShellNav = Boolean(useOptionalShellNavigation());
  const ctxMenuInert = Boolean(
    wb?.paletteOpen || wb?.pendingDrawerOpen || wb?.hasPortalModalInert,
  );

  const closeCtxMenuScoped = useCallback(() => {
    restoreFocusIfScoped({
      trigger: ctxOpenerRef.current,
      popover: ctxMenuRef.current,
      activeElement: typeof document !== 'undefined' ? document.activeElement : null,
      competingUiOpen: Boolean(wb?.paletteOpen || wb?.pendingDrawerOpen),
    });
    ctxOpenerRef.current = null;
    setCtxMenu(null);
  }, [wb?.paletteOpen, wb?.pendingDrawerOpen]);

  useEscapeLayer(
    2,
    Boolean(ctxMenu),
    () => {
      closeCtxMenuScoped();
      return true;
    },
    'engines-context-menu',
    ctxMenuRef,
  );

  useLayoutEffect(() => {
    syncInertState(ctxMenuRef.current, ctxMenuInert);
  }, [ctxMenu, ctxMenuInert]);

  useEffect(() => {
    if (!ctxMenu) return;
    const raf = requestAnimationFrame(() => {
      const firstItem = ctxMenuRef.current?.querySelector<HTMLButtonElement>(
        '[role="menuitem"]:not([disabled])',
      );
      firstItem?.focus({ preventScroll: true });
    });
    const close = () => setCtxMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (!hasShellNav && e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        closeCtxMenuScoped();
      }
    };
    const onResize = () => {
      setCtxMenu((prev) => {
        if (!prev) return null;
        const rect = ctxMenuRef.current?.getBoundingClientRect();
        const nextPos = clampContextMenuPosition({
          x: prev.rawX,
          y: prev.rawY,
          menuWidth: rect && rect.width > 0 ? rect.width : 200,
          menuHeight: rect && rect.height > 0 ? rect.height : 220,
          viewportWidth: window.innerWidth,
          viewportHeight: window.innerHeight,
        });
        const nextBounds = computeContextMenuMaxSize(window.innerWidth, window.innerHeight);
        if (
          nextPos.x === prev.x &&
          nextPos.y === prev.y &&
          nextBounds.maxWidth === prev.maxWidth &&
          nextBounds.maxHeight === prev.maxHeight
        ) {
          return prev;
        }
        return {
          ...prev,
          x: nextPos.x,
          y: nextPos.y,
          maxWidth: nextBounds.maxWidth,
          maxHeight: nextBounds.maxHeight,
        };
      });
    };
    window.addEventListener('click', close);
    window.addEventListener('keydown', onKey);
    window.addEventListener('resize', onResize);
    return () => {
      cancelAnimationFrame(raf);
      window.removeEventListener('click', close);
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('resize', onResize);
    };
  }, [closeCtxMenuScoped, ctxMenu, hasShellNav]);

  useLayoutEffect(() => {
    if (!ctxMenu || !ctxMenuRef.current || typeof window === 'undefined') return;
    const rect = ctxMenuRef.current.getBoundingClientRect();
    const clamped = clampContextMenuPosition({
      x: ctxMenu.rawX,
      y: ctxMenu.rawY,
      menuWidth: rect.width > 0 ? rect.width : 200,
      menuHeight: rect.height > 0 ? rect.height : 220,
      viewportWidth: window.innerWidth,
      viewportHeight: window.innerHeight,
    });
    const bounds = computeContextMenuMaxSize(window.innerWidth, window.innerHeight);
    if (
      clamped.x !== ctxMenu.x ||
      clamped.y !== ctxMenu.y ||
      bounds.maxWidth !== ctxMenu.maxWidth ||
      bounds.maxHeight !== ctxMenu.maxHeight
    ) {
      setCtxMenu((prev) =>
        prev
          ? {
              ...prev,
              x: clamped.x,
              y: clamped.y,
              maxWidth: bounds.maxWidth,
              maxHeight: bounds.maxHeight,
            }
          : null,
      );
    }
  }, [ctxMenu?.ep.id, ctxMenu?.rawX, ctxMenu?.rawY, ctxMenu?.confirmDelete]);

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
      onAddEndpoint(request.endpoint_kind.base_url, request.models[0] ?? '', {
        protocol: request.endpoint_kind.protocol,
        poolId: request.pool_id,
        secret: request.secret,
        supportedModels: request.models,
      });
    }
  };

  const handleProbe = async (ep: PoolEndpoint) => {
    setProbeById((prev) => ({
      ...prev,
      [ep.id]: {
        status: 'testing',
        message: isPreviewMode ? '[模拟预览] 正在执行预演探测…' : '正在执行内核连通探测…',
      },
    }));

    try {
      const result = onProbeEndpoint
        ? await onProbeEndpoint(ep.id)
        : await probePoolEndpoint(ep.id);
      const modelNote =
        result.detected_models.length > 0
          ? ` · 探测到 ${result.detected_models.length} 个模型`
          : '';
      const rawMessage =
        isPreviewMode && !result.message.includes('[模拟预览]')
          ? `[模拟预览] ${result.message}`
          : result.message;
      setProbeById((prev) => ({
        ...prev,
        [ep.id]: {
          status: result.ok ? 'ok' : result.status === 'info' ? 'info' : 'error',
          message: `${rawMessage}${result.latency_ms > 0 ? ` (${result.latency_ms} ms)` : ''}${modelNote}`,
        },
      }));
    } catch (err) {
      setProbeById((prev) => ({
        ...prev,
        [ep.id]: {
          status: 'error',
          message: `${isPreviewMode ? '[模拟预览] ' : ''}探测失败: ${formatBridgeError(err)}`,
        },
      }));
    }
  };

  const handleContextMenu = (ep: PoolEndpoint, event: MouseEvent<HTMLDivElement>) => {
    event.preventDefault();
    ctxOpenerRef.current =
      document.activeElement instanceof HTMLElement
        ? document.activeElement
        : (event.currentTarget as HTMLElement);
    const cardRect = event.currentTarget.getBoundingClientRect();
    const rawX =
      event.clientX === 0 && event.clientY === 0 ? Math.round(cardRect.left + 16) : event.clientX;
    const rawY =
      event.clientX === 0 && event.clientY === 0 ? Math.round(cardRect.top + 16) : event.clientY;
    const vw = typeof window !== 'undefined' ? window.innerWidth : 1280;
    const vh = typeof window !== 'undefined' ? window.innerHeight : 800;
    const clamped = clampContextMenuPosition({
      x: rawX,
      y: rawY,
      menuWidth: 200,
      menuHeight: 220,
      viewportWidth: vw,
      viewportHeight: vh,
    });
    const bounds = computeContextMenuMaxSize(vw, vh);
    setCtxMenu({
      ep,
      rawX,
      rawY,
      x: clamped.x,
      y: clamped.y,
      maxWidth: bounds.maxWidth,
      maxHeight: bounds.maxHeight,
    });
  };

  const portalRoot = ctxMenu ? getOrCreateDarkroomPortalRoot() : null;

  return (
    <section className="space-view" data-testid="engines-stage">
      <div className="stage-tabs" role="tablist" aria-label="引擎与媒体服务分类">
        {ENGINE_TABS.map((label, index) => (
          <button
            key={label}
            id={`${tabId}-tab-${index}`}
            ref={(el) => {
              tabRefs.current[index] = el;
            }}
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
                  aria-pressed={filter === id}
                  onClick={() => setFilter(id)}
                >
                  {label}
                </button>
              ))}
            </div>
            <div className="inline-form">
              {isPreviewMode && (
                <span
                  className="status-chip is-draft"
                  title="当前运行在浏览器预览模式，端点探测结果仅作界面预演"
                >
                  [模拟预览]
                </span>
              )}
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
                className="btn-ink"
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
              llmProtocolDescriptors={llmProtocolDescriptors}
              cliProtocolDescriptors={cliProtocolDescriptors}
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
            rowActionById={rowActionById}
            onChangeStrategy={onChangeStrategy}
            onToggleEndpoint={(id) => {
              setRowActionById((prev) => ({
                ...prev,
                [id]: { pending: 'toggle' },
              }));
              void Promise.resolve(onToggleEndpoint(id))
                .then(() => {
                  setRowActionById((prev) => {
                    const next = { ...prev };
                    delete next[id];
                    return next;
                  });
                })
                .catch((err) => {
                  setRowActionById((prev) => ({
                    ...prev,
                    [id]: {
                      pending: null,
                      error: formatBridgeError(err),
                      failedAction: 'toggle',
                    },
                  }));
                });
            }}
            onEditEndpoint={(ep) => {
              setEditingEndpoint(ep);
              setAddOpen(true);
            }}
            onProbeEndpoint={(ep) => void handleProbe(ep)}
            onDeleteEndpoint={
              onDeleteEndpoint
                ? async (id) => {
                    setRowActionById((prev) => ({
                      ...prev,
                      [id]: { pending: 'delete' },
                    }));
                    try {
                      await onDeleteEndpoint(id);
                      setRowActionById((prev) => {
                        const next = { ...prev };
                        delete next[id];
                        return next;
                      });
                    } catch (err) {
                      setRowActionById((prev) => ({
                        ...prev,
                        [id]: {
                          pending: null,
                          error: formatBridgeError(err),
                          failedAction: 'delete',
                        },
                      }));
                    }
                  }
                : undefined
            }
            onDismissRowError={(id) =>
              setRowActionById((prev) => {
                const next = { ...prev };
                delete next[id];
                return next;
              })
            }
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
            mediaDriverDescriptors={mediaDriverDescriptors}
            probeById={probeById}
            onToggleEndpoint={onToggleEndpoint}
            onProbeEndpoint={(ep) => void handleProbe(ep)}
            onDeleteEndpoint={onDeleteEndpoint}
            onUpsertEndpoint={handleUpsert}
          />
        </div>
      </div>

      {ctxMenu && portalRoot
        ? createPortal(
            <div
              ref={ctxMenuRef}
              className="vw-context-menu"
              role="menu"
              aria-hidden={ctxMenuInert ? true : undefined}
              style={{
                left: ctxMenu.x,
                top: ctxMenu.y,
                maxWidth: ctxMenu.maxWidth,
                maxHeight: ctxMenu.maxHeight,
              }}
              onClick={(e) => e.stopPropagation()}
              onKeyDown={(e) => {
                const items = Array.from(
                  ctxMenuRef.current?.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not([disabled])') ?? [],
                );
                if (items.length === 0) return;
                const idx = items.indexOf(document.activeElement as HTMLButtonElement);
                if (e.key === 'ArrowDown') {
                  e.preventDefault();
                  items[(idx + 1) % items.length]?.focus();
                } else if (e.key === 'ArrowUp') {
                  e.preventDefault();
                  items[(idx - 1 + items.length) % items.length]?.focus();
                } else if (e.key === 'Home') {
                  e.preventDefault();
                  items[0]?.focus();
                } else if (e.key === 'End') {
                  e.preventDefault();
                  items[items.length - 1]?.focus();
                }
              }}
            >
              <button
                type="button"
                className="vw-context-menu-item"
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
                  className="vw-context-menu-item"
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
                className="vw-context-menu-item"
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
                className="vw-context-menu-item"
                role="menuitem"
                onClick={() => {
                  void navigator.clipboard?.writeText(ctxMenu.ep.id);
                  setCtxMenu(null);
                }}
              >
                复制服务标识 ({ctxMenu.ep.id})
              </button>
              {onDeleteEndpoint && (
                ctxMenu.confirmDelete ? (
                  <div className="inline-confirm" style={{ padding: '4px 6px' }}>
                    <button
                      type="button"
                      className="btn-danger is-compact"
                      role="menuitem"
                      onClick={() => {
                        const targetId = ctxMenu.ep.id;
                        setCtxMenu(null);
                        void onDeleteEndpoint(targetId);
                      }}
                    >
                      确认删除
                    </button>
                    <button
                      type="button"
                      className="btn-ghost is-compact"
                      role="menuitem"
                      onClick={() =>
                        setCtxMenu((prev) => (prev ? { ...prev, confirmDelete: false } : null))
                      }
                    >
                      取消
                    </button>
                  </div>
                ) : (
                  <button
                    type="button"
                    className="vw-context-menu-item is-danger"
                    role="menuitem"
                    onClick={() =>
                      setCtxMenu((prev) => (prev ? { ...prev, confirmDelete: true } : null))
                    }
                  >
                    删除此服务
                  </button>
                )
              )}
            </div>,
            portalRoot,
          )
        : null}
    </section>
  );
}
