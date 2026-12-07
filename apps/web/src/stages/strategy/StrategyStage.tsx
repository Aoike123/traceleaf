import { useId, useRef, useState } from 'react';
import type {
  RoleProfile,
  RoleRoute,
  RoleViewData,
  StudioId,
} from '../../contracts/os.ts';
import { GuardrailsPanel } from './GuardrailsPanel.tsx';
import { RoleRoutingPanel } from './RoleRoutingPanel.tsx';

export interface StrategyStageProps {
  profiles: RoleProfile[];
  error?: string;
  onChange: () => void;
  roles: RoleViewData[];
  routes: RoleRoute[];
  onChangeRoute: (roleId: string, poolId: string, studioId?: StudioId) => void | Promise<void>;
  poolOptions: string[];
}

const TABS = ['分工方案', '全局执行护栏'] as const;

export function StrategyStage({ profiles, routes, roles, poolOptions, onChangeRoute, onChange, error }: StrategyStageProps) {
  const [tab, setTab] = useState(0);
  const [routingDirty, setRoutingDirty] = useState(false);
  const [tabWarnOpen, setTabWarnOpen] = useState(false);
  const id = useId();
  const tabs = useRef<(HTMLButtonElement | null)[]>([]);

  const requestTab = (next: number) => {
    if (next === tab) return;
    if (tab === 0 && next === 1 && routingDirty) {
      setTabWarnOpen(true);
      return;
    }
    setTabWarnOpen(false);
    setTab(next);
  };

  return (
    <section className="space-view" data-testid="strategy-stage">
      <div className="stage-tabs" role="tablist" aria-label="分工与策略">
        {TABS.map((label, index) => (
          <button
            key={label}
            id={`${id}-tab-${index}`}
            ref={(element) => { tabs.current[index] = element; }}
            type="button"
            className="tab"
            role="tab"
            tabIndex={tab === index ? 0 : -1}
            aria-selected={tab === index}
            aria-controls={`${id}-panel-${index}`}
            onClick={() => requestTab(index)}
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
                  next = TABS.length - 1;
                  break;
                default:
                  return;
              }
              event.preventDefault();
              requestTab(next);
              tabs.current[next]?.focus();
            }}
          >
            {label}
          </button>
        ))}
      </div>
      {tabWarnOpen && (
        <div className="error-banner" role="alert" style={{ margin: '8px 18px 0' }}>
          <span>分工方案中有未应用的草稿，切换标签页后草稿仍会保留但不会自动生效。</span>
          <div className="action-row">
            <button type="button" className="btn-xs" onClick={() => setTabWarnOpen(false)}>留在此页</button>
            <button type="button" className="btn-inst" onClick={() => { setTabWarnOpen(false); setTab(1); }}>仍然切换</button>
          </div>
        </div>
      )}
      <div className="detail-scroll" role="tabpanel" aria-labelledby={`${id}-tab-0`}
        id={`${id}-panel-0`} hidden={tab !== 0}>
        <RoleRoutingPanel {...{ profiles, routes, roles, poolOptions, onChangeRoute, onChange, error, onDirtyChange: setRoutingDirty }} />
      </div>
      <div className="detail-scroll" role="tabpanel" aria-labelledby={`${id}-tab-1`}
        id={`${id}-panel-1`} hidden={tab !== 1}>
        <GuardrailsPanel active={tab === 1} />
      </div>
    </section>
  );
}
