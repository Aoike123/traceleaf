import { inlineHtml } from './html.ts';

interface MediaRouteRequest {
  method?: string;
}

interface MediaRouteContext {
  q: Record<string, string>;
  body: () => Promise<Record<string, unknown>>;
  json: (code: number, body: unknown) => void;
  err: (status: number, message: string) => Error & { status?: number };
}

interface MediaVwContext {
  route(
    name: string,
    handler: (req: MediaRouteRequest, res: unknown, ctx: MediaRouteContext) => Promise<void> | void,
  ): void;
  workspace: {
    file(dir: string, path: string): { abs: string; dir: string; type: { view?: string } };
  };
}

export function setup(vw: MediaVwContext) {
  vw.route('html', async (req, _res, { q, body, json, err }) => {
    if (!['GET', 'POST'].includes(req.method || '')) throw err(405, '仅接受 GET 或 POST');
    const file = vw.workspace.file(q.dir, q.path);
    if (file.type.view !== 'html') throw err(400, '文件未声明 HTML 视图');
    const rawDraft = req.method === 'POST' ? (await body()).text : undefined;
    const draft = rawDraft != null ? String(rawDraft) : undefined;
    const preview = inlineHtml(file.abs, [file.dir], draft);
    json(200, { path: q.path, draft: draft != null, ...preview });
  });
}
