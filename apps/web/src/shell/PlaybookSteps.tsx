import type { MethodVersion, ResolvedRoleBinding } from '../contracts/os.ts';
import { humanizePoolId, humanizeRoleId, humanizeSource, humanizeTier } from '../lib/humanize.ts';

export function PlaybookSteps({
  version,
  bindings,
  activeStep,
}: {
  version: MethodVersion;
  bindings?: Record<string, ResolvedRoleBinding>;
  activeStep?: string;
}) {
  return (
    <ol className="method-steps">
      {version.steps.map((step, index) => {
        const binding = bindings?.[step.id];
        return (
          <li key={step.id} aria-current={activeStep === step.id ? 'step' : undefined}>
            <span className="num">{String(index + 1).padStart(2, '0')}</span>
            <div>
              <strong>{step.title}</strong>{' '}
              <span className="dim" style={{ fontSize: 11 }}>
                {humanizeRoleId(step.owner_role)}
              </span>
              <small>产出：{step.expected_outputs.join('、')}</small>
            </div>
            {binding && (
              <span className="binding-detail" title={humanizePoolId(binding.primary_pool_id)}>
                {humanizeTier(binding.tier_id)} · {binding.model ?? humanizePoolId(binding.primary_pool_id)}
                <small>{humanizeSource(binding.source)}</small>
              </span>
            )}
            {activeStep === step.id && <span className="attribution-pill">当前步骤</span>}
          </li>
        );
      })}
    </ol>
  );
}
