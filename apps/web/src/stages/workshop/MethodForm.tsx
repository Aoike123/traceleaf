import { useMemo, useState, type FormEvent } from 'react';
import { useOptionalOperationsCatalog } from '../../app/contexts/OperationsCatalogContext.tsx';
import { useStudioDescriptors } from '../../app/WorkspaceViewRegistry.tsx';
import type {
  MethodGate,
  MethodStep,
  MethodVersion,
  StudioDescriptor,
  UnifiedMethod,
} from '../../contracts/os.ts';
import type { UpsertUnifiedMethodRequest } from '../../lib/bridge/platform.ts';
import { humanizeRoleId } from '../../lib/humanize.ts';
import { BUILTIN_ROLE_PROFILES } from '../../lib/playbook-resolver.ts';
import { DarkroomSelect } from '../../shell/DarkroomSelect.tsx';
import { CheckIcon } from '../../shell/Icons.tsx';
import {
  buildMethodRoleOverrideFields,
  buildScopeOptions,
  methodSummary,
  scopeLabel,
  splitEntries,
  type MethodScope,
} from './methodFields.ts';

interface StepDraft {
  step: MethodStep;
  outputs: string;
}

interface GateDraft {
  id: string;
  gate: MethodGate;
  checks: string;
}

interface MethodFormProps {
  method?: UnifiedMethod;
  version?: MethodVersion;
  studioDescriptors?: readonly StudioDescriptor[];
  busy: boolean;
  onDirtyChange?: () => void;
  onSave: (request: UpsertUnifiedMethodRequest) => Promise<void>;
  onCancel: () => void;
}

const roleOptions = BUILTIN_ROLE_PROFILES[0].bindings.map(({ role_id }) => ({
  value: role_id,
  label: humanizeRoleId(role_id),
}));

function newStep(): StepDraft {
  return { step: { id: crypto.randomUUID(), title: '', owner_role: '', expected_outputs: [] }, outputs: '' };
}

export function MethodForm({
  method,
  version,
  studioDescriptors,
  busy,
  onDirtyChange,
  onSave,
  onCancel,
}: MethodFormProps) {
  const ops = useOptionalOperationsCatalog();
  const registeredStudios = useStudioDescriptors();
  const effectiveDescriptors = studioDescriptors ?? ops?.studioDescriptors;
  const [scope, setScope] = useState<MethodScope>(() => method?.scope ?? 'video');
  const dynamicScopeOptions = useMemo(() => {
    const base = buildScopeOptions(effectiveDescriptors, registeredStudios);
    if (scope && !base.some((o) => o.value === scope)) {
      return [...base, { value: scope, label: scopeLabel(scope, effectiveDescriptors) }];
    }
    return base;
  }, [effectiveDescriptors, registeredStudios, scope]);
  const [steps, setSteps] = useState<StepDraft[]>(() =>
    version?.steps.length
      ? version.steps.map((step) => ({ step, outputs: step.expected_outputs.join('，') }))
      : [newStep()],
  );
  const [gates, setGates] = useState<GateDraft[]>(() =>
    (version?.gates ?? []).map((gate) => ({ id: crypto.randomUUID(), gate, checks: gate.programmatic_checks.join('，') })),
  );
  const existingRoleOverrides = version?.role_overrides ?? [];
  const [clearRoleOverrides, setClearRoleOverrides] = useState(false);
  const [error, setError] = useState('');
  const freeStep = steps.find(({ step }) => !gates.some(({ gate }) => gate.after_step === step.id));

  function updateStep(index: number, update: Partial<MethodStep>) {
    onDirtyChange?.();
    setSteps((rows) => rows.map((row, i) => i === index ? { ...row, step: { ...row.step, ...update } } : row));
  }

  function moveStep(index: number, distance: number) {
    const target = index + distance;
    if (target < 0 || target >= steps.length) return;
    onDirtyChange?.();
    setSteps((rows) => {
      const reordered = [...rows];
      const [step] = reordered.splice(index, 1);
      reordered.splice(target, 0, step);
      return reordered;
    });
  }

  function removeStep(index: number) {
    onDirtyChange?.();
    const stepId = steps[index].step.id;
    setSteps((rows) => rows.filter((_, i) => i !== index));
    setGates((rows) => rows.filter(({ gate }) => gate.after_step !== stepId));
  }

  function updateGate(id: string, update: Partial<MethodGate>) {
    onDirtyChange?.();
    setGates((rows) => rows.map((row) => row.id === id ? { ...row, gate: { ...row.gate, ...update } } : row));
  }

  function addGate() {
    if (!freeStep) return;
    onDirtyChange?.();
    setGates((rows) => [...rows, {
      id: crypto.randomUUID(),
      gate: { after_step: freeStep.step.id, human_confirm: true, programmatic_checks: [] },
      checks: '',
    }]);
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const fields = new FormData(event.currentTarget);
    const title = String(fields.get('title') ?? '').trim();
    const stepsJson = steps.map(({ step, outputs }) => ({
      ...step,
      title: step.title.trim(),
      expected_outputs: splitEntries(outputs),
    }));
    if (!title || stepsJson.some((step) => !step.title)) {
      setError('请填写做法名称和每个步骤的名称');
      return;
    }
    if (stepsJson.some((step) => !step.owner_role.trim())) {
      setError('请选择每个步骤的负责角色');
      return;
    }
    setError('');
    try {
      await onSave({
        id: method?.id,
        scope,
        title,
        summary: String(fields.get('summary') ?? '').trim(),
        steps_json: stepsJson,
        gates_json: gates.map(({ gate, checks }) => ({ ...gate, programmatic_checks: splitEntries(checks) })),
        ...buildMethodRoleOverrideFields(existingRoleOverrides, clearRoleOverrides),
      });
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    }
  }

  return (
    <form className="workshop-method-form" onChange={onDirtyChange} onSubmit={(event) => void submit(event)}>
      <h2>{method ? '编辑做法' : '新建做法'}</h2>
      <fieldset disabled={busy} className="workshop-fields">
        <label className="workshop-field">
          做法名称
          <input className="dk-input" name="title" required defaultValue={method?.title} />
        </label>
        <div className="workshop-field">
          <span>适用模块</span>
          <DarkroomSelect ariaLabel="适用模块" value={scope} options={dynamicScopeOptions} onChange={(value) => { onDirtyChange?.(); setScope(value as MethodScope); }} />
        </div>
        <label className="workshop-field">
          简介
          <textarea className="dk-input" name="summary" rows={3} defaultValue={methodSummary(version)} />
        </label>

        <section className="workshop-fields" aria-label="步骤链">
          <h3>步骤链 <small className="dim">Alt+↑/↓ 可调整顺序</small></h3>
          {steps.map(({ step, outputs }, index) => {
            const options = step.owner_role && !roleOptions.some(({ value }) => value === step.owner_role)
              ? [...roleOptions, { value: step.owner_role, label: humanizeRoleId(step.owner_role) }]
              : roleOptions;
            return (
              <fieldset
                key={step.id}
                className="workshop-fields workshop-form-row"
                onKeyDown={(e) => {
                  if (e.altKey && e.key === 'ArrowUp') {
                    e.preventDefault();
                    moveStep(index, -1);
                  } else if (e.altKey && e.key === 'ArrowDown') {
                    e.preventDefault();
                    moveStep(index, 1);
                  }
                }}
              >
                <legend>步骤 {index + 1}</legend>
                <label className="workshop-field">
                  名称
                  <input className="dk-input" required value={step.title} onChange={(event) => updateStep(index, { title: event.target.value })} />
                </label>
                <div className="workshop-field">
                  <span>负责角色（必选）</span>
                  <DarkroomSelect
                    ariaLabel={`步骤 ${index + 1} 负责角色`}
                    placeholder="选择负责角色"
                    value={step.owner_role}
                    options={options}
                    onChange={(value) => updateStep(index, { owner_role: value })}
                  />
                </div>
                <label className="workshop-field">
                  预期产出（逗号分隔）
                  <input value={outputs} onChange={(event) => {
                    const value = event.target.value;
                    setSteps((rows) => rows.map((row, i) => i === index ? { ...row, outputs: value } : row));
                  }} />
                </label>
                <div className="workshop-actions">
                  <button type="button" className="btn-inst" disabled={index === 0} onClick={() => moveStep(index, -1)}>上移</button>
                  <button type="button" className="btn-inst" disabled={index === steps.length - 1} onClick={() => moveStep(index, 1)}>下移</button>
                  <button type="button" className="btn-danger" disabled={steps.length === 1} onClick={() => removeStep(index)}>删除步骤</button>
                </div>
              </fieldset>
            );
          })}
          <button type="button" className="btn-inst" onClick={() => setSteps((rows) => [...rows, newStep()])}>添加步骤</button>
        </section>

        <section className="workshop-fields" aria-label="阶段门禁">
          <h3>阶段门禁</h3>
          {gates.map(({ id, gate, checks }, index) => {
            const options = steps
              .filter(({ step }) => step.id === gate.after_step || !gates.some((row) => row.gate.after_step === step.id))
              .map(({ step }, index) => ({ value: step.id, label: step.title || `步骤 ${index + 1}` }));
            if (!steps.some(({ step }) => step.id === gate.after_step)) {
              options.push({ value: gate.after_step, label: '原有阶段' });
            }
            return (
              <fieldset key={id} className="workshop-fields workshop-form-row">
                <legend>门禁 {index + 1}</legend>
                <div className="workshop-field">
                  <span>在步骤后检查</span>
                  <DarkroomSelect
                    ariaLabel={`门禁 ${index + 1} 对应步骤`}
                    value={gate.after_step}
                    options={options}
                    onChange={(value) => updateGate(id, { after_step: value })}
                  />
                </div>
                <label className="workshop-field">
                  检查项（逗号分隔）
                  <input value={checks} onChange={(event) => {
                    const value = event.target.value;
                    setGates((rows) => rows.map((row) => row.id === id ? { ...row, checks: value } : row));
                  }} />
                </label>
                <div className="workshop-actions">
                  <button
                    type="button"
                    className="chk-box"
                    role="checkbox"
                    aria-checked={gate.human_confirm}
                    onClick={() => updateGate(id, { human_confirm: !gate.human_confirm })}
                  >
                    <span className="chk-box-ind" aria-hidden="true">
                      {gate.human_confirm ? <CheckIcon size={10} /> : null}
                    </span>
                    <span>需人工确认</span>
                  </button>
                  <button type="button" className="btn-danger" onClick={() => { onDirtyChange?.(); setGates((rows) => rows.filter((row) => row.id !== id)); }}>
                    删除门禁
                  </button>
                </div>
              </fieldset>
            );
          })}
          <button type="button" className="btn-inst" disabled={!freeStep} onClick={addGate}>添加门禁</button>
        </section>

        {existingRoleOverrides.length > 0 && (
          <section className="workshop-fields" aria-label="角色覆写配置">
            <h3>角色覆写（{existingRoleOverrides.length} 条）</h3>
            <p className="dim">
              {clearRoleOverrides
                ? '保存新版本时将清空已有角色覆写。'
                : `保存新版本时默认保留现有 ${existingRoleOverrides.length} 条角色覆写：${existingRoleOverrides.map((o) => humanizeRoleId(o.role_id)).join('、')}`}
            </p>
            <button
              type="button"
              className="chk-box"
              role="checkbox"
              aria-checked={clearRoleOverrides}
              onClick={() => {
                onDirtyChange?.();
                setClearRoleOverrides((v) => !v);
              }}
            >
              <span className="chk-box-ind" aria-hidden="true">
                {clearRoleOverrides ? <CheckIcon size={10} /> : null}
              </span>
              <span>保存时清空已有角色覆写</span>
            </button>
          </section>
        )}
      </fieldset>
      {error && <p role="alert" className="workshop-error">{error}</p>}
      <div className="workshop-actions">
        <button type="submit" className="btn-ink" disabled={busy}>{method ? '保存为新版本' : '保存做法'}</button>
        <button type="button" className="btn-inst" onClick={onCancel} disabled={busy}>取消</button>
      </div>
    </form>
  );
}
