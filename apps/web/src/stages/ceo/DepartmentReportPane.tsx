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
  const digestLoading = !digest.data && !digest.error;
  const ticketsLoading = !tickets.data && !tickets.error;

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
      {(digest.error || tickets.error) && (
        <div className="error-banner" role="alert">
          <span>{digest.error || tickets.error}</span>
          <button type="button" className="btn-xs" onClick={() => setRevision((r) => r + 1)}>
            重试加载
          </button>
        </div>
      )}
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
            {digestLoading && (
              <tr>
                <td colSpan={6} className="dim">正在读取部门日报…</td>
              </tr>
            )}
            {!digestLoading && (digest.data?.length ?? 0) === 0 && (
              <tr>
                <td colSpan={6} className="dim">今日暂无部门执行流水</td>
              </tr>
            )}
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
      {ticketsLoading ? (
        <div className="dim" style={{ fontSize: 12 }}>正在读取工单列表…</div>
      ) : (tickets.data?.length ?? 0) === 0 ? (
        <div className="dim" style={{ fontSize: 12 }}>当前暂无跨部门交接工单</div>
      ) : (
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
      )}
    </>
  );
}
