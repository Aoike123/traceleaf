/**
 * Department digest table (strict output vs reasoning token split) and cross-dept handoff tickets.
 */
import { useState } from 'react';
import { listCeoDigest, listDeptTickets } from '../../lib/bridge.ts';
import { useBridgeQuery } from '../../lib/use-playbooks.ts';
import { formatCompact } from '../../shell/right-rail/formatters.ts';

const TICKET_STATES: Record<
  'queued' | 'active' | 'blocked' | 'done',
  { label: string; dot: string }
> = {
  queued: { label: '待接手', dot: 'is-idle' },
  active: { label: '处理中', dot: 'is-ok' },
  blocked: { label: '阻塞', dot: 'is-crit' },
  done: { label: '已交付', dot: 'is-ok' },
};

export function DepartmentReportPane() {
  const [revision, setRevision] = useState(0);
  const digest = useBridgeQuery(listCeoDigest, revision);
  const tickets = useBridgeQuery(listDeptTickets, revision);

  return (
    <>
      <div className="ops-line">
        <h3 className="section-title">
          部门日报 <small>自动汇总各部门今日进度（不消耗额度）</small>
        </h3>
        <button type="button" className="btn-xs" onClick={() => setRevision((r) => r + 1)}>
          刷新日报
        </button>
      </div>
      <div className="table-scroll">
        <table className="ops-table">
          <thead>
            <tr>
              <th>部门</th>
              <th>完成</th>
              <th>处理中</th>
              <th>卡住</th>
              <th>回复消耗</th>
              <th>思考消耗</th>
            </tr>
          </thead>
          <tbody>
            {digest.data?.map((d) => (
              <tr key={d.department}>
                <th scope="row">{d.department}</th>
                <td className="num">{d.completed}</td>
                <td className="num">{d.pending}</td>
                <td className="num">{d.blocked}</td>
                <td className="num">{formatCompact(d.output_tokens)}</td>
                <td className="num">{formatCompact(d.reasoning_tokens)}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <h3 className="section-title">跨部门交接工单</h3>
      <ul className="plain-list">
        {tickets.data?.map((t) => {
          const meta = TICKET_STATES[t.state];
          return (
            <li key={t.id}>
              <div>
                <strong>{t.title}</strong>
                <small>
                  {t.id} · {t.from_dept} → {t.to_dept}
                </small>
              </div>
              <span className="status-chip">
                <span className={`sdot ${meta.dot}`} aria-hidden="true" />
                <span>{meta.label}</span>
              </span>
            </li>
          );
        })}
      </ul>
      {(digest.error || tickets.error) && (
        <p role="alert">{digest.error || tickets.error}</p>
      )}
    </>
  );
}
