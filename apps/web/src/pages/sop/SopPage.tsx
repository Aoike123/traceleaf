import { BookOpen, CheckCircle2, Lock, Shield } from 'lucide-react';
import type { SopMethod, WorkflowRecord } from '../../contracts/os.ts';

interface SopPageProps {
  workflows: WorkflowRecord[];
  sopMethods: SopMethod[];
}

export function SopPage({ workflows, sopMethods }: SopPageProps) {
  const wf = workflows[0];
  const antiSelfApprovalBlocked = wf ? wf.current_turn_seq <= wf.ready_turn_seq : false;

  return (
    <div className="stage-scroll">
      <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
        <BookOpen size={16} strokeWidth={1.6} style={{ color: 'var(--vw-sel-2)' }} />
        <div>
          <div style={{ fontSize: 15, fontWeight: 600 }}>SOP 做法库与工作流门禁（os-governance）</div>
          <div style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
            活计划滚动 2–6 步 · 程序专读 gates.json · 同轮防自批 + 脱敏 Diff 沉淀
          </div>
        </div>
      </div>

      {wf && (
        <div className="card-specimen">
          <div
            style={{
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'space-between',
              gap: 8,
              marginBottom: 10,
              flexWrap: 'wrap',
            }}
          >
            <span className="panel-title">
              当前工作流活计划 · {wf.active_phase}（水位 {wf.high_water_phase}）
            </span>
            <span className={`chip mono ${antiSelfApprovalBlocked ? 'chip-err' : 'chip-ok'}`}>
              <Lock size={11} />
              <span>
                turn_seq={wf.current_turn_seq} &gt; ready_turn_seq={wf.ready_turn_seq}（防自批已校验）
              </span>
            </span>
          </div>

          <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
            {wf.steps.map((step, index) => (
              <div
                key={step.id}
                style={{
                  display: 'flex',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                  padding: '7px 10px',
                  borderRadius: 'var(--vw-r)',
                  background: 'var(--vw-strip)',
                  border: '1px solid var(--vw-line-1)',
                }}
              >
                <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                  <span className="mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
                    0{index + 1}
                  </span>
                  <span>{step.title}</span>
                </div>
                <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                  <span className="chip mono">{step.phase}</span>
                  <span
                    className={`chip ${
                      step.status === 'done'
                        ? 'chip-ok'
                        : step.status === 'in_progress'
                          ? 'chip-amber'
                          : ''
                    }`}
                  >
                    {step.status === 'done' && <CheckCircle2 size={10} />}
                    {step.status}
                  </span>
                </div>
              </div>
            ))}
          </div>
        </div>
      )}

      <div className="grid-2">
        {sopMethods.map((method) => (
          <div key={method.id} className="card-specimen">
            <div
              style={{
                display: 'flex',
                alignItems: 'center',
                justifyContent: 'space-between',
                marginBottom: 6,
              }}
            >
              <span style={{ fontWeight: 600 }}>{method.title}</span>
              <span className="chip mono">v{method.version}</span>
            </div>
            <div style={{ fontSize: 12, color: 'var(--vw-text-2)', marginBottom: 8 }}>
              {method.summary}
            </div>
            <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
              <span className="chip chip-ok">
                <Shield size={11} />
                <span>已脱敏密钥 {method.redactions_count} 处</span>
              </span>
              <span className="mono" style={{ fontSize: 11, color: 'var(--vw-text-3)' }}>
                {method.studio_id === 'video' ? '视频部' : '代码部'}
              </span>
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}
