import type { ExecutionBaseline } from '../contracts/os.ts';
import { humanizeEffort, humanizeExecutionBaseline, humanizePoolId } from '../lib/humanize.ts';
import { ChevronIcon } from './Icons.tsx';
import type { useComposerState } from './useComposerState.ts';
import { TRACK_MODES, type useComposerControls } from './useComposerControls.ts';
export function ComposerPopover({state, controls}: {state: ReturnType<typeof useComposerState>; controls: ReturnType<typeof useComposerControls>}) {
  const {
    wb,
    isEn,
    renderedPopover,
    isClosingPopover,
    persistEmployeeDefault,
    setPersistEmployeeDefault,
    trackError,
    setTrackError,
    popoverPos,
    hubPopoverId,
    trackPopoverId,
    effortPopoverId,
    thread,
    cascade,
    comboHubs,
    endpoints,
    modelOptions,
    effortOptions,
    pillMeta,
    setPopoverRef,
    closePopoverScoped,
    effort,
    boundRouteLabel,
    writeToolLocked,
    narrowRail,
  } = state;
  const {
    activeHub,
    activeMode,
    effectiveModelLabel,
    usagePriority,
    dialoguePools,
    handleSelectComboHub,
    handleRevertComboHub,
    handleSwitchTrackMode,
    handleRevertTrackMode,
    handleSelectEffort,
    handleRevertEffort,
  } = controls;
    if (!renderedPopover) return null;

    if (renderedPopover === 'hub') {
      return (
        <div
          ref={setPopoverRef}
          id={hubPopoverId}
          className="composer-popover is-portaled"
          data-placement={popoverPos?.placement ?? 'above'}
          data-state={isClosingPopover ? 'closing' : 'open'}
          aria-hidden={isClosingPopover ? true : undefined}
          role="dialog"
          aria-label={isEn ? 'Quick ComboHub switch' : '组合配置快速切换'}
          style={
            popoverPos
              ? {
                  left: popoverPos.left,
                  top: popoverPos.top,
                  width: popoverPos.width,
                  maxHeight: popoverPos.maxHeight,
                  transformOrigin: popoverPos.transformOrigin,
                }
              : undefined
          }
        >
          <div className="composer-popover-head">
            <div className="composer-popover-title-row">
              <strong>{isEn ? 'Combo Hub' : '组合配置 Hub'}</strong>
              <span className="composer-source-badge" data-source={pillMeta.hub.source}>
                {pillMeta.hub.sourceLabel}
              </span>
              {pillMeta.isPendingNewThread && (
                <span className="composer-pending-badge">{isEn ? 'Pending' : '待建预览'}</span>
              )}
            </div>
            <div className="action-row" style={{ flex: 'none' }}>
              {pillMeta.hub.canRevert && (
                <button
                  type="button"
                  className="btn-ghost is-compact composer-revert-btn"
                  onClick={() => {
                    void handleRevertComboHub().then((ok) => {
                      if (ok) closePopoverScoped('hub');
                    });
                  }}
                >
                  {isEn ? 'Revert Inherited' : '恢复继承'}
                </button>
              )}
            </div>
          </div>

          <label className="composer-check">
            <input
              type="checkbox"
              checked={persistEmployeeDefault}
              onChange={(e) => setPersistEmployeeDefault(e.target.checked)}
            />
            <span>{isEn ? 'Set as Employee Default' : '设为该员工默认（Employee Default）'}</span>
            <span
              className="composer-source-badge"
              data-source={persistEmployeeDefault ? 'employee' : 'thread'}
            >
              {persistEmployeeDefault
                ? isEn
                  ? 'Employee'
                  : '员工默认'
                : isEn
                  ? 'Session'
                  : '本会话'}
            </span>
          </label>

          {trackError && (
            <div role="alert" className="composer-popover-error">
              {trackError}
            </div>
          )}

          {cascade?.context.missing_combo_hub && (
            <div className="composer-notice">
              {isEn
                ? 'Original Combo Hub is unavailable; safely reverted'
                : '原组合配置已不存在，当前已安全回退'}
            </div>
          )}

          <div className="composer-popover-list">
            {comboHubs.length === 0 ? (
              <div className="composer-popover-empty">
                {isEn
                  ? 'No Combo Hubs yet — create one in Methods & Combo Hubs'
                  : '暂无组合配置，请在左侧“做法与模型组合 Hub”创建'}
              </div>
            ) : (
              comboHubs.map((hub) => {
                const selected = activeHub?.id === hub.id;
                return (
                  <button
                    key={hub.id}
                    type="button"
                    className={`composer-popover-item ${selected ? 'is-active' : ''}`}
                    onClick={() => {
                      void handleSelectComboHub(hub.id).then((ok) => {
                        if (ok) closePopoverScoped('hub');
                      });
                    }}
                  >
                    <span className="ellipsis">{hub.name}</span>
                    {selected && <span className="dim">{isEn ? 'Current' : '当前'}</span>}
                  </button>
                );
              })
            )}
          </div>

          <div className="composer-popover-sec">
            <span className="composer-popover-sec-label">{isEn ? 'Scheduling' : '调度方式'}</span>
            <div className="seg-pills">
              <button
                type="button"
                className="btn-inst is-compact"
                aria-pressed={usagePriority.mode === 'matrix'}
                onClick={() => {
                  if (activeHub) {
                    void handleSelectComboHub(activeHub.id, { mode: 'matrix' }, null);
                  }
                }}
              >
                {isEn ? 'Matrix Auto' : '智能矩阵轮转'}
              </button>
              <button
                type="button"
                className="btn-inst is-compact"
                aria-pressed={usagePriority.mode === 'pinned'}
                onClick={() => {
                  const firstPool = dialoguePools[0];
                  if (activeHub && firstPool) {
                    void handleSelectComboHub(
                      activeHub.id,
                      { mode: 'pinned', pool_id: firstPool },
                      firstPool,
                    );
                  }
                }}
              >
                {isEn ? 'Pinned Pool' : '指定算力池'}
              </button>
            </div>
            {usagePriority.mode === 'pinned' && dialoguePools.length > 0 && activeHub && (
              <div className="seg-pills" style={{ marginTop: 6 }}>
                {dialoguePools.map((poolId) => (
                  <button
                    key={poolId}
                    type="button"
                    className="btn-ghost is-compact"
                    aria-pressed={usagePriority.pool_id === poolId}
                    onClick={() =>
                      void handleSelectComboHub(
                        activeHub.id,
                        { mode: 'pinned', pool_id: poolId },
                        poolId,
                      )
                    }
                  >
                    {humanizePoolId(poolId)}
                  </button>
                ))}
              </div>
            )}
          </div>
        </div>
      );
    }

    if (renderedPopover === 'track' && !boundRouteLabel) {
      return (
        <div
          ref={setPopoverRef}
          id={trackPopoverId}
          className="composer-popover is-portaled"
          data-placement={popoverPos?.placement ?? 'above'}
          data-state={isClosingPopover ? 'closing' : 'open'}
          aria-hidden={isClosingPopover ? true : undefined}
          role="dialog"
          aria-label={isEn ? 'Primary Engine & Model' : '主控引擎与模型'}
          style={
            popoverPos
              ? {
                  left: popoverPos.left,
                  top: popoverPos.top,
                  width: popoverPos.width,
                  maxHeight: popoverPos.maxHeight,
                  transformOrigin: popoverPos.transformOrigin,
                }
              : undefined
          }
        >
          <div className="composer-popover-head">
            <div className="composer-popover-title-row">
              <strong>{isEn ? 'Engine & Model' : '主控引擎与模型'}</strong>
              <span className="composer-source-badge" data-source={pillMeta.track.source}>
                {pillMeta.track.sourceLabel}
              </span>
              {pillMeta.isPendingNewThread && (
                <span className="composer-pending-badge">{isEn ? 'Pending' : '待建预览'}</span>
              )}
            </div>
            <div className="action-row" style={{ flex: 'none' }}>
              {writeToolLocked && (
                <span className="attribution-pill">
                  {isEn ? 'Write Locked: Rerun Only' : '写工具锁：仅允许重跑'}
                </span>
              )}
              {pillMeta.track.canRevert && !writeToolLocked && (
                <button
                  type="button"
                  className="btn-ghost is-compact composer-revert-btn"
                  onClick={() => {
                    void handleRevertTrackMode().then((ok) => {
                      if (ok) closePopoverScoped('track');
                    });
                  }}
                >
                  {isEn ? 'Revert Inherited' : '恢复继承'}
                </button>
              )}
            </div>
          </div>

          {trackError && (
            <div role="alert" className="composer-popover-error">
              {trackError}
            </div>
          )}

          <div className="composer-popover-sec">
            <span className="composer-popover-sec-label">{isEn ? 'Track' : '执行轨道'}</span>
            <div className="seg-pills">
              {TRACK_MODES.map((m) => (
                <button
                  key={m.id}
                  type="button"
                  disabled={writeToolLocked && m.id !== activeMode}
                  className="btn-inst is-compact"
                  aria-pressed={activeMode === m.id}
                  onClick={() => void handleSwitchTrackMode(m.id, effectiveModelLabel)}
                >
                  {isEn ? m.labelEn : m.label}
                </button>
              ))}
            </div>
          </div>

          <div className="composer-popover-list">
            {modelOptions.length === 0 ? (
              <div className="composer-popover-empty">
                {isEn
                  ? 'No available models detected; add endpoints in Engine Pools'
                  : '尚未探测到可用模型，请在“引擎接入”添加服务'}
              </div>
            ) : (
              modelOptions.map((m) => (
                <button
                  key={m}
                  type="button"
                  className={`composer-popover-item ${effectiveModelLabel === m ? 'is-active' : ''}`}
                  onClick={() => {
                    void handleSwitchTrackMode(activeMode, m).then((ok) => {
                      if (ok) closePopoverScoped('track');
                    });
                  }}
                >
                  <span className="mono ellipsis">{m}</span>
                  {effectiveModelLabel === m && (
                    <span className="dim">{isEn ? 'Current' : '当前'}</span>
                  )}
                </button>
              ))
            )}
          </div>
        </div>
      );
    }

    if (renderedPopover === 'effort') {
      return (
        <div
          ref={setPopoverRef}
          id={effortPopoverId}
          className="composer-popover is-portaled"
          data-placement={popoverPos?.placement ?? 'above'}
          data-state={isClosingPopover ? 'closing' : 'open'}
          aria-hidden={isClosingPopover ? true : undefined}
          role="dialog"
          aria-label={isEn ? 'Reasoning Effort & Execution Baseline' : '思考强度与执行基线'}
          style={
            popoverPos
              ? {
                  left: popoverPos.left,
                  top: popoverPos.top,
                  width: popoverPos.width,
                  maxHeight: popoverPos.maxHeight,
                  transformOrigin: popoverPos.transformOrigin,
                }
              : undefined
          }
        >
          <div className="composer-popover-head">
            <div className="composer-popover-title-row">
              <strong>{isEn ? 'Reasoning Effort' : '思考强度'}</strong>
              <span className="composer-source-badge" data-source={pillMeta.effort.source}>
                {pillMeta.effort.sourceLabel}
              </span>
              {pillMeta.isPendingNewThread && (
                <span className="composer-pending-badge">{isEn ? 'Pending' : '待建预览'}</span>
              )}
            </div>
            <div className="action-row" style={{ flex: 'none' }}>
              {cascade?.context.clamped_effort && (
                <span className="attribution-pill">{isEn ? 'Clamped' : '已按上限钳位'}</span>
              )}
              {pillMeta.effort.canRevert && (
                <button
                  type="button"
                  className="btn-ghost is-compact composer-revert-btn"
                  onClick={() => {
                    void handleRevertEffort().then((ok) => {
                      if (ok) closePopoverScoped('effort');
                    });
                  }}
                >
                  {isEn ? 'Revert Inherited' : '恢复继承'}
                </button>
              )}
            </div>
          </div>

          {trackError && (
            <div role="alert" className="composer-popover-error">
              {trackError}
            </div>
          )}

          <div className="seg-pills">
            {effortOptions.map((lv) => (
              <button
                key={lv}
                type="button"
                className="btn-inst is-compact"
                aria-pressed={effort === lv}
                onClick={() => {
                  void handleSelectEffort(lv);
                }}
              >
                {humanizeEffort(lv)}
              </button>
            ))}
          </div>

          {wb && (
            narrowRail ? (
              <details className="composer-advanced-sec">
                <summary className="composer-advanced-summary">
                  <ChevronIcon className="chev" size={10} />
                  <span>
                    {isEn
                      ? `Global Baseline (${humanizeExecutionBaseline(wb.executionBaseline)})`
                      : `全局执行基线（${humanizeExecutionBaseline(wb.executionBaseline)}）`}
                  </span>
                </summary>
                <div className="dim" style={{ marginTop: 4, fontSize: 11 }}>
                  {isEn
                    ? 'Scope: Global (applies to all sessions & employees)'
                    : '作用域：全局（Global · 影响全部会话与员工）'}
                </div>
                <div className="seg-pills" style={{ marginTop: 6 }}>
                  {(['lean', 'risk_tested', 'custom'] as ExecutionBaseline[]).map((modeId) => (
                    <button
                      key={modeId}
                      type="button"
                      className="btn-inst is-compact"
                      aria-pressed={wb.executionBaseline === modeId}
                      onClick={() => {
                        setTrackError('');
                        void wb.updateExecutionBaseline(modeId).then((res) => {
                          if (!res.ok && res.error) setTrackError(res.error);
                        });
                      }}
                    >
                      {humanizeExecutionBaseline(modeId)}
                    </button>
                  ))}
                </div>
              </details>
            ) : (
              <div className="composer-popover-sec" style={{ marginTop: 4 }}>
                <span className="composer-popover-sec-label">
                  {isEn
                    ? 'Global Execution Baseline (Applies to All Sessions)'
                    : '全局执行基线（Global · 影响全部会话）'}
                </span>
                <div className="seg-pills">
                  {(['lean', 'risk_tested', 'custom'] as ExecutionBaseline[]).map((modeId) => (
                    <button
                      key={modeId}
                      type="button"
                      className="btn-inst is-compact"
                      aria-pressed={wb.executionBaseline === modeId}
                      onClick={() => {
                        setTrackError('');
                        void wb.updateExecutionBaseline(modeId).then((res) => {
                          if (!res.ok && res.error) setTrackError(res.error);
                        });
                      }}
                    >
                      {humanizeExecutionBaseline(modeId)}
                    </button>
                  ))}
                </div>
              </div>
            )
          )}
        </div>
      );
    }

}
