import { useState } from 'react';
import type {
  PlaybookRun,
  ProfileTierId,
  ResolvedRoleBinding,
} from '../../contracts/os.ts';
import {
  humanizePoolId,
  humanizeRoleId,
  humanizeSource,
  humanizeTier,
} from '../../lib/humanize.ts';
import { TIER_NAMES } from '../../lib/playbook-resolver.ts';
import { useBridgeAction } from '../../lib/use-playbooks.ts';

export interface RunAttributionProps {
  playbookRun?: PlaybookRun;
  methodTitle?: string;
  stepTitle?: string;
  binding?: ResolvedRoleBinding;
  contextLabel: string;
  freeModel: string;
  bindingError?: string;
  onChangeRunTier: (tier: ProfileTierId | null) => Promise<void>;
}

export function RunAttribution({
  playbookRun: run,
  methodTitle,
  stepTitle,
  binding,
  contextLabel,
  freeModel,
  bindingError,
  onChangeRunTier,
}: RunAttributionProps) {
  const action = useBridgeAction();
  const [open, setOpen] = useState<'method' | 'profile' | null>(null);
  const source = binding ? humanizeSource(binding.source) : '';

  return (
    <div className="run-attribution">
      <div className="sec-row-head">{contextLabel}</div>
      <div className="action-row">
        <button
          type="button"
          className="attribution-pill"
          title={methodTitle}
          aria-expanded={open === 'method'}
          onClick={() => setOpen(open === 'method' ? null : 'method')}
        >
          流程 · {stepTitle ?? (run || bindingError ? '读取中' : '自由对话')}
        </button>
        <button
          type="button"
          className="attribution-pill"
          title={source}
          aria-expanded={open === 'profile'}
          onClick={() => setOpen(open === 'profile' ? null : 'profile')}
        >
          配置 ·{' '}
          {binding
            ? `${humanizeTier(binding.tier_id)} · ${binding.model ?? humanizePoolId(binding.primary_pool_id)}`
            : run || bindingError
              ? '读取中'
              : `手动 · ${freeModel}`}
        </button>
      </div>
      {open === 'method' && (
        <small>
          {run
            ? `${methodTitle ?? run.method_id} · 第 ${run.version} 版 · ${stepTitle ?? run.step_id}`
            : '当前任务未绑定标准流程'}
        </small>
      )}
      {open === 'profile' &&
        (binding && run ? (
          <div className="ops-section">
            <small>
              {source} · {humanizeRoleId(binding.role_id)} ·{' '}
              {humanizePoolId(binding.primary_pool_id)}
            </small>
            <div>
              <div className="lbl" style={{ marginBottom: 4 }}>
                本次任务档位
              </div>
              <div className="period-bar" role="group" aria-label="本次任务档位" style={{ flexWrap: 'wrap' }}>
                <button
                  type="button"
                  className="pill"
                  disabled={action.busy}
                  aria-pressed={!run.run_override?.tier_id}
                  onClick={() => void action.run(() => onChangeRunTier(null))}
                >
                  沿用默认配置
                </button>
                {(Object.keys(TIER_NAMES) as ProfileTierId[]).map((id) => (
                  <button
                    key={id}
                    type="button"
                    className="pill"
                    disabled={action.busy}
                    aria-pressed={run.run_override?.tier_id === id}
                    onClick={() => void action.run(() => onChangeRunTier(id))}
                  >
                    {humanizeTier(id)}
                  </button>
                ))}
              </div>
            </div>
          </div>
        ) : (
          <small>{run ? '正在读取配置信息' : '模型由当前对话框选定'}</small>
        ))}
      {(action.error || bindingError) && (
        <small role="alert" style={{ color: 'var(--crit-soft)' }}>
          {action.error || bindingError}
        </small>
      )}
    </div>
  );
}
