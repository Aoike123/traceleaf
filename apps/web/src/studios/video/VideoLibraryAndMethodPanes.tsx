/**
 * Video Studio Library (asset inventory) and Method/Auto-QA panes.
 */
import { useCallback, useState } from 'react';
import type {
  MethodVersion,
  PlaybookRun,
  ResolvedRoleBinding,
  UnifiedMethod,
} from '../../contracts/os.ts';
import { evaluateQaGate } from '../../lib/bridge.ts';
import { useBridgeQuery } from '../../lib/use-playbooks.ts';
import type { VideoCanvasNode, VideoFixture } from '../../lib/workspace-fixtures.ts';
import { PlaybookSteps } from '../../shell/PlaybookSteps.tsx';
import { LegacyAssetsPanel } from '../../stages/PlaybookPanels.tsx';

export interface VideoLibraryPaneProps {
  fixture: VideoFixture;
  nodeByLabel: ReadonlyMap<string, VideoCanvasNode>;
  usedOnly: boolean;
  onToggleUsedOnly: (next: boolean) => void;
  onInspectAssetNode: (assetId: string, node: VideoCanvasNode) => void;
}

export function VideoLibraryPane({
  fixture,
  nodeByLabel,
  usedOnly,
  onToggleUsedOnly,
  onInspectAssetNode,
}: VideoLibraryPaneProps) {
  return (
    <div className="vw-pane">
      <div className="ops-line">
        <h3 className="section-title">项目片库</h3>
        <label>
          <input
            type="checkbox"
            checked={usedOnly}
            onChange={(e) => onToggleUsedOnly(e.target.checked)}
          />{' '}
          仅看已用
        </label>
      </div>
      <ul className="plain-list">
        {fixture.assetGroups.flatMap((g) =>
          g.assets
            .filter((a) => !usedOnly || a.used)
            .map((a) => {
              const node = nodeByLabel.get(a.name);
              return (
                <li key={a.id}>
                  <span>
                    {a.name}
                    <small>
                      {g.label} · {a.used ? '已用' : '未用'}
                    </small>
                  </span>
                  {node && (
                    <button
                      className="btn-xs"
                      onClick={() => onInspectAssetNode(a.id, node)}
                    >
                      在画布查看
                    </button>
                  )}
                </li>
              );
            }),
        )}
      </ul>
      <LegacyAssetsPanel readOnly />
    </div>
  );
}

export interface VideoMethodPaneProps {
  projectId: string;
  run?: PlaybookRun;
  method?: UnifiedMethod;
  version?: MethodVersion;
  bindings?: Record<string, ResolvedRoleBinding>;
  playbookError?: string;
}

export function VideoMethodPane({
  projectId,
  run,
  method,
  version,
  bindings,
  playbookError,
}: VideoMethodPaneProps) {
  return (
    <div className="vw-pane">
      {method && version && run ? (
        <>
          <h3 className="section-title">
            {method.title} · v{version.version}
          </h3>
          <PlaybookSteps version={version} bindings={bindings} activeStep={run.step_id} />
          <QaReport projectId={projectId} methodId={method.id} version={version.version} />
        </>
      ) : (
        <p>项目尚无绑定做法</p>
      )}
      {playbookError && <p role="alert">{playbookError}</p>}
    </div>
  );
}

function QaReport({
  projectId,
  methodId,
  version,
}: {
  projectId: string;
  methodId: string;
  version: number;
}) {
  const [revision, setRevision] = useState(0);
  const read = useCallback(
    () => evaluateQaGate(projectId, methodId, version),
    [projectId, methodId, version],
  );
  const { data, error } = useBridgeQuery(read, revision);

  return (
    <section className="ops-section">
      <div className="ops-line">
        <h3 className="section-title">Auto-QA 成片质检</h3>
        <button className="btn-xs" onClick={() => setRevision((n) => n + 1)}>
          重新评估
        </button>
      </div>
      {data && (
        <>
          <div className="ops-line">
            <strong>
              {data.score} / 100 · 阈值 {data.threshold}
            </strong>
            <span>
              {data.decision === 'needs_review' ? '待人工复核' : '等待发布审批'}
            </span>
          </div>
          <ul className="plain-list">
            {data.rubric.map((r) => (
              <li key={r.label}>
                <div>
                  {r.label}
                  <small>{r.detail}</small>
                </div>
                <span className="num">
                  {r.score} / {r.maximum} · {r.passed ? '通过' : '未通过'}
                </span>
              </li>
            ))}
          </ul>
        </>
      )}
      {error && <p role="alert">{error}</p>}
    </section>
  );
}
