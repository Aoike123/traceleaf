import type { MethodVersion, ResolvedRoleBinding } from '../contracts/os.ts';
import { SOURCE_NAMES, TIER_NAMES } from '../lib/playbook-resolver.ts';

export function PlaybookSteps({ version, bindings, activeStep }: {
  version: MethodVersion; bindings?: Record<string, ResolvedRoleBinding>; activeStep?: string;
}) {
  return (
    <ol className="method-steps">
      {version.steps.map((step, index) => {
        const binding = bindings?.[step.id];
        return (
          <li key={step.id} aria-current={activeStep === step.id ? 'step' : undefined}>
            <span className="num">{String(index + 1).padStart(2, '0')}</span>
            <div>
              <strong>{step.title}</strong> <span className="mono">{step.owner_role}</span>
              <small>{step.expected_outputs.join('、')}</small>
            </div>
            {binding && <span className="binding-detail" title={binding.primary_pool_id}>
              {TIER_NAMES[binding.tier_id]} · {binding.model ?? binding.primary_pool_id}
              <small>{SOURCE_NAMES[binding.source]}</small>
            </span>}
            {activeStep === step.id && <span className="attribution-pill">当前步骤</span>}
          </li>
        );
      })}
    </ol>
  );
}
