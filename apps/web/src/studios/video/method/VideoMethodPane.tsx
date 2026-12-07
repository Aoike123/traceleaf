/**
 * Video Method & Auto-QA Gate Pane (`做法`):
 * Displays active method steps (`PlaybookSteps`), role-tier bindings,
 * live `evaluateQa` rubric breakdown, checkpoint confirmation, and legacy asset import.
 */
import { useCallback, useEffect, useState } from 'react';
import type {
  LegacyInventory,
  MethodVersion,
  PlaybookRun,
  QaGateReport,
  ResolvedRoleBinding,
  StudioSessionCtx,
  UnifiedMethod,
} from '../../../contracts/os.ts';
import type { VideoStudioPort } from '../../../contracts/video-studio.ts';
import { PlaybookSteps } from '../../../shell/PlaybookSteps.tsx';

export interface VideoMethodPaneProps {
  projectId: string;
  port: VideoStudioPort;
  ctx: StudioSessionCtx;
  run?: PlaybookRun;
  method?: UnifiedMethod;
  version?: MethodVersion;
  bindings?: Record<string, ResolvedRoleBinding>;
  playbookError?: string;
}

export function VideoMethodPane({
  projectId,
  port,
  ctx,
  run,
  method,
  version,
  bindings,
  playbookError,
}: VideoMethodPaneProps) {
  const [qa, setQa] = useState<QaGateReport | null>(null);
  const [qaError, setQaError] = useState('');
  const [qaBusy, setQaBusy] = useState(false);
  const [checkpointConfirmed, setCheckpointConfirmed] = useState(false);

  const [legacy, setLegacy] = useState<LegacyInventory | null>(null);
  const [legacySelected, setLegacySelected] = useState<string[]>([]);
  const [legacyBusy, setLegacyBusy] = useState(false);

  const methodId = method?.id ?? 'video-standard-v1';
  const methodVer = version?.version ?? 1;

  const runQaCheck = useCallback(async () => {
    setQaBusy(true);
    setQaError('');
    try {
      const report = await port.evaluateQa(projectId, methodId, methodVer);
      setQa(report);
    } catch (err) {
      setQaError(err instanceof Error ? err.message : String(err));
    } finally {
      setQaBusy(false);
    }
  }, [port, projectId, methodId, methodVer]);

  const loadLegacy = useCallback(async () => {
    try {
      const inv = await port.scanLegacyLibrary(ctx);
      setLegacy(inv);
    } catch {
      // Optional legacy scan
    }
  }, [port, ctx]);

  useEffect(() => {
    void runQaCheck();
    void loadLegacy();
  }, [runQaCheck, loadLegacy]);

  return (
    <div className="vw-method-root">
      <div className="vw-method-col">
        {playbookError && (
          <div
            role="alert"
            style={{
              padding: '10px 12px',
              borderRadius: 'var(--vw-r)',
              background: 'var(--vw-err-weak)',
              color: 'var(--vw-err)',
              fontSize: 12.5,
            }}
          >
            {playbookError}
          </div>
        )}

        {/* Active Method Steps & Role Bindings */}
        <section
          style={{
            padding: 16,
            borderRadius: 'var(--vw-r-lg)',
            border: '1px solid var(--vw-line)',
            background: 'var(--vw-panel)',
            display: 'flex',
            flexDirection: 'column',
            gap: 12,
          }}
        >
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10 }}>
            <div>
              <h3 style={{ margin: 0, fontSize: 15, fontWeight: 600 }}>
                {method && version
                  ? `${method.title} · 第 ${version.version} 版`
                  : '标准视频制作做法'}
              </h3>
              <span style={{ fontSize: 12, color: 'var(--vw-text-3)' }}>
                {run ? `当前执行步骤：${run.step_id}` : '当前工程按标准暗房流程进行质量卡点'}
              </span>
            </div>
            <button
              type="button"
              className={`vw-btn ${checkpointConfirmed ? 'vw-btn-ghost' : 'vw-btn-primary'}`}
              onClick={() => setCheckpointConfirmed(true)}
            >
              {checkpointConfirmed ? '已确认当前阶段检查点' : '确认进入下一阶段'}
            </button>
          </div>

          {version ? (
            <PlaybookSteps version={version} bindings={bindings} activeStep={run?.step_id} />
          ) : (
            <p style={{ margin: 0, fontSize: 12.5, color: 'var(--vw-text-3)' }}>
              当前项目未绑定版本化流程模板，仍可使用下方成品质量门与历史资产导入。
            </p>
          )}
        </section>

        {/* Live QA Rubric Breakdown */}
        <section
          style={{
            padding: 16,
            borderRadius: 'var(--vw-r-lg)',
            border: '1px solid var(--vw-line)',
            background: 'var(--vw-panel)',
            display: 'flex',
            flexDirection: 'column',
            gap: 12,
          }}
        >
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 10 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
              <h3 style={{ margin: 0, fontSize: 14, fontWeight: 600 }}>成品质量门检查</h3>
              {qa && (
                <span
                  className={`vw-badge ${
                    qa.decision === 'await_publish_approval' ? 'is-ok' : 'is-warn'
                  }`}
                >
                  {qa.decision === 'await_publish_approval'
                    ? `达标 · ${qa.score}/${qa.threshold}`
                    : `待完善 · ${qa.score}/${qa.threshold}`}
                </span>
              )}
            </div>
            <button
              type="button"
              className="vw-btn"
              disabled={qaBusy}
              onClick={() => void runQaCheck()}
            >
              {qaBusy ? '正在检测…' : '重新检测'}
            </button>
          </div>

          {qaError && (
            <div role="alert" style={{ color: 'var(--vw-err)', fontSize: 12 }}>
              {qaError}
            </div>
          )}

          {qa && (
            <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
              {qa.rubric.map((item) => (
                <div
                  key={item.label}
                  style={{
                    padding: '10px 12px',
                    borderRadius: 'var(--vw-r)',
                    border: '1px solid var(--vw-line-1)',
                    background: 'var(--vw-card)',
                    display: 'flex',
                    alignItems: 'center',
                    justifyContent: 'space-between',
                    gap: 12,
                  }}
                >
                  <div style={{ display: 'flex', flexDirection: 'column', gap: 2 }}>
                    <strong style={{ fontSize: 12.5, fontWeight: 500 }}>{item.label}</strong>
                    <span style={{ fontSize: 12, color: 'var(--vw-text-3)' }}>{item.detail}</span>
                  </div>
                  <div style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
                    <span className="vw-mono" style={{ fontSize: 11.5, color: 'var(--vw-text-2)' }}>
                      {item.score}/{item.maximum}
                    </span>
                    <span className={`vw-badge ${item.passed ? 'is-ok' : 'is-warn'}`}>
                      {item.passed ? '通过' : '待完善'}
                    </span>
                  </div>
                </div>
              ))}
            </div>
          )}
        </section>

        {/* Legacy Inventory Import */}
        {legacy && (
          <section
            style={{
              padding: 16,
              borderRadius: 'var(--vw-r-lg)',
              border: '1px solid var(--vw-line)',
              background: 'var(--vw-panel)',
              display: 'flex',
              flexDirection: 'column',
              gap: 10,
            }}
          >
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <div>
                <h3 style={{ margin: 0, fontSize: 14, fontWeight: 600 }}>历史资产库导入</h3>
                <span className="vw-mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
                  {legacy.source}
                </span>
              </div>
              <button
                type="button"
                className="vw-btn vw-btn-primary"
                disabled={!legacySelected.length || legacyBusy}
                onClick={() => {
                  setLegacyBusy(true);
                  void port
                    .importLegacyAssets(legacySelected)
                    .then((next) => {
                      setLegacy(next);
                      setLegacySelected([]);
                    })
                    .finally(() => setLegacyBusy(false));
                }}
              >
                导入所选（{legacySelected.length}）
              </button>
            </div>

            {legacy.entries.length === 0 ? (
              <span style={{ fontSize: 12, color: 'var(--vw-text-3)' }}>
                未发现待导入的历史素材或做法模板
              </span>
            ) : (
              <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                {legacy.entries.map((entry) => (
                  <label
                    key={entry.id}
                    style={{
                      display: 'flex',
                      alignItems: 'center',
                      justifyContent: 'space-between',
                      padding: '6px 10px',
                      borderRadius: 'var(--vw-r)',
                      background: 'var(--vw-card)',
                      border: '1px solid var(--vw-line-1)',
                      fontSize: 12,
                    }}
                  >
                    <span style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
                      <input
                        type="checkbox"
                        disabled={entry.imported || legacyBusy}
                        checked={entry.imported || legacySelected.includes(entry.id)}
                        onChange={(e) => {
                          setLegacySelected((prev) =>
                            e.target.checked
                              ? [...prev, entry.id]
                              : prev.filter((id) => id !== entry.id),
                          );
                        }}
                      />
                      <span className="vw-mono">{entry.relative_path}</span>
                    </span>
                    <span className={`vw-badge ${entry.imported ? 'is-ok' : ''}`}>
                      {entry.imported ? '已导入' : entry.kind === 'method' ? '流程模板' : '素材'}
                    </span>
                  </label>
                ))}
              </div>
            )}
          </section>
        )}
      </div>
    </div>
  );
}
