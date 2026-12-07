import { useId, useRef, useState } from 'react';
import type {
  McnAccount,
  RoleProfile,
  RoleRoute,
  RoleViewData,
  StudioId,
  UnifiedMethod,
} from '../../contracts/os.ts';
import { GuardrailsPanel } from './GuardrailsPanel.tsx';
import { RoleRoutingPanel } from './RoleRoutingPanel.tsx';

export interface StrategyStageProps {
  methods: UnifiedMethod[];
  accounts: McnAccount[];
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
  const id = useId();
  const tabs = useRef<(HTMLButtonElement | null)[]>([]);

  return (
    <section className="space-view" data-testid="strategy-stage">
      <div className="detail-bar">
        <div className="detail-bar-inner">
          <h1 className="detail-bar-title">分工与策略</h1>
        </div>
      </div>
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
                  next = TABS.length - 1;
                  break;
                default:
                  return;
              }
              event.preventDefault();
              setTab(next);
              tabs.current[next]?.focus();
            }}
          >
            {label}
          </button>
        ))}
      </div>
      <div className="detail-scroll" role="tabpanel" aria-labelledby={`${id}-tab-0`}
        id={`${id}-panel-0`} hidden={tab !== 0}>
        <RoleRoutingPanel {...{ profiles, routes, roles, poolOptions, onChangeRoute, onChange, error }} />
      </div>
      <div className="detail-scroll" role="tabpanel" aria-labelledby={`${id}-tab-1`}
        id={`${id}-panel-1`} hidden={tab !== 1}>
        <GuardrailsPanel active={tab === 1} />
      </div>
    </section>
  );
}
