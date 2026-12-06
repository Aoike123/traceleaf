import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { Worker } from 'node:worker_threads';
import ts from 'typescript';
import {
  applyParameterPolicy,
  inferGenerationMode,
  supportsToParameterRules,
} from '../../../drivers/shared/parameters.ts';
import type * as T from '../../../drivers/shared/types.ts';
import { readPlain, safePath } from '../assets/validation.ts';
import { atomicWrite } from '../project/storage/store.ts';
import { errorMessage } from '../adapter/errors.ts';
import { checkHttpBase, err, normalizeProviderState, type KindRegistry } from './provider-kinds.ts';

export interface TransformPluginAuth {
  type: 'bearer' | 'header' | 'query';
  header?: string;
  prefix?: string;
  queryParam?: string;
}
export interface TransformRequestSpec {
  url?: string;
  path?: string;
  method?: string;
  headers?: Record<string, string>;
  json?: unknown;
  body?: string;
  timeout?: number;
}
export interface TransformPluginSpec {
  id: string;
  label: string;
  description?: string;
  allowedDomains: string[];
  fields?: T.ProviderField[];
  modes?: Record<string, string[]>;
  models?: T.ProviderModels;
  supports?: T.ProviderSupports;
  schemas?: Record<string, T.ResolvedOperationSchema>;
  providerOptionsSchema?: Record<string, unknown>;
  assetTransport?: T.AssetTransportSpec;
  supportsManagedVoice?: boolean;
  auth?: TransformPluginAuth;
  timeoutMs?: number;
  script: string;
}

const DEFAULT_TIMEOUT_MS = 500;
const MAX_OUTPUT_BYTES = 2 * 1024 * 1024;
const FORBIDDEN_GLOBALS = (
  'require,module,exports,process,Buffer,fetch,http,https,net,tls,dgram,dns,fs,' +
  'child_process,worker_threads,vm,eval,Function,WebAssembly,Proxy,Reflect,Promise,setTimeout,' +
  'setInterval,setImmediate,clearTimeout,clearInterval,clearImmediate,globalThis,global,self,window,' +
  'AsyncDisposableStack,DisposableStack,Atomics,SharedArrayBuffer,FinalizationRegistry,WeakRef'
).split(',');
const isObj = (v: unknown): v is Record<string, unknown> =>
  Boolean(v && typeof v === 'object' && !Array.isArray(v));

function assertSafePluginSyntax(src: string): void {
  const wrapped = `'use strict';(function(__in){\n${src}\n})`;
  const sf = ts.createSourceFile(
    'plugin.js',
    wrapped,
    ts.ScriptTarget.Latest,
    false,
    ts.ScriptKind.JS,
  );
  let forbiddenImport = false;
  let forbiddenAsync = false;
  const visit = (node: ts.Node) => {
    if (forbiddenImport || forbiddenAsync) return;
    if (
      (ts.isCallExpression(node) && node.expression.kind === ts.SyntaxKind.ImportKeyword) ||
      (ts.isMetaProperty(node) && node.keywordToken === ts.SyntaxKind.ImportKeyword) ||
      ts.isImportDeclaration(node) ||
      ts.isImportEqualsDeclaration(node)
    ) {
      forbiddenImport = true;
      return;
    }
    if (
      (ts.canHaveModifiers(node) &&
        ts.getModifiers(node)?.some((m) => m.kind === ts.SyntaxKind.AsyncKeyword)) ||
      (ts.isForOfStatement(node) && node.awaitModifier?.kind === ts.SyntaxKind.AwaitKeyword) ||
      (ts.isVariableDeclarationList(node) &&
        (node.flags & ts.NodeFlags.AwaitUsing) === ts.NodeFlags.AwaitUsing)
    ) {
      forbiddenAsync = true;
      return;
    }
    ts.forEachChild(node, visit);
  };
  visit(sf);
  if (forbiddenImport)
    throw err(400, '变换插件禁止使用 import() 或 import.meta', {
      code: 'TRANSFORM_SYNTAX_FORBIDDEN',
      ambiguous: false,
    });
  if (forbiddenAsync)
    throw err(400, 'Transform plugin functions must be synchronous', {
      code: 'TRANSFORM_ASYNC_FORBIDDEN',
      ambiguous: false,
    });
  if ((sf as { parseDiagnostics?: readonly ts.Diagnostic[] }).parseDiagnostics?.length)
    throw err(400, '变换插件脚本存在语法错误', {
      code: 'TRANSFORM_SYNTAX_FORBIDDEN',
      ambiguous: false,
    });
}

export function normalizeAllowedDomains(domains: string[]): string[] {
  if (!Array.isArray(domains) || !domains.length)
    throw err(400, '变换插件必须声明非空的 allowedDomains 白名单');
  return [...new Set(domains.map((raw) => new URL(checkHttpBase(raw)).origin))];
}

export function resolveAllowlistedUrl(
  base: string | undefined,
  rawTarget: string | undefined,
  allowedOrigins: readonly string[],
): string {
  const deny = (m: string) => err(403, m, { code: 'DOMAIN_NOT_ALLOWED', ambiguous: false });
  if (!allowedOrigins.length) throw deny('插件未声明允许的目标域名');
  const target = typeof rawTarget === 'string' ? rawTarget.trim() : '';
  const cleanBase = () => checkHttpBase(base || allowedOrigins[0], { allow: allowedOrigins });
  const rawUrl = /^https?:\/\//i.test(target)
    ? target
    : !target
      ? cleanBase()
      : `${cleanBase()}${target.startsWith('/') ? '' : '/'}${target}`;
  let u: URL;
  try {
    u = new URL(rawUrl);
  } catch {
    throw err(400, `目标地址无效：${rawUrl}`, { ambiguous: false });
  }
  if (u.username || u.password || u.hash) throw deny('目标地址不能包含凭据或 # 片段');
  try {
    checkHttpBase(`${u.origin}${u.pathname}`, { allow: allowedOrigins });
  } catch (e: unknown) {
    throw deny(errorMessage(e));
  }
  return u.toString();
}

function prepareTransform(
  script: string,
  fnName: string,
  input: unknown,
  timeoutMs = DEFAULT_TIMEOUT_MS,
) {
  if (typeof script !== 'string' || !script.trim())
    throw err(400, '变换插件缺少 script 内容', { ambiguous: false });
  assertSafePluginSyntax(script);
  const timeout = Math.max(10, Math.min(2000, Math.round(timeoutMs || DEFAULT_TIMEOUT_MS)));
  const fnLit = JSON.stringify(fnName);
  const wrapped = `'use strict';(function(__vw_in){
try{Object.defineProperty(Error,'prepareStackTrace',{value:undefined,writable:false,configurable:false});Object.defineProperty(Error,'stackTraceLimit',{value:0,writable:false,configurable:false});}catch{}
try{Object.defineProperty(Array,'fromAsync',{value:undefined,writable:false,configurable:false});Object.freeze(Array);}catch{}
for(const __vw_E of[Error,TypeError,RangeError,SyntaxError,ReferenceError,URIError,EvalError,AggregateError,typeof SuppressedError!=='undefined'?SuppressedError:null]){if(__vw_E){try{Object.freeze(__vw_E);Object.freeze(__vw_E.prototype);}catch{}}}
for(const __vw_p of[Object.prototype,Array.prototype,Object.getPrototypeOf(function(){}),String.prototype,Number.prototype,Boolean.prototype,RegExp.prototype,Iterator,Iterator.prototype,JSON,Math]){try{Object.freeze(__vw_p);}catch{}}
try{
const __vw_exports=Object.create(null),__vw_module={exports:__vw_exports};
const __vw_g=(function(exports,module){return(function(){
${script}
return{buildSubmitRequest:typeof buildSubmitRequest==='function'?buildSubmitRequest:null,parseSubmitResponse:typeof parseSubmitResponse==='function'?parseSubmitResponse:null,parseTaskResult:typeof parseTaskResult==='function'?parseTaskResult:null,parsePollResult:typeof parsePollResult==='function'?parsePollResult:null,buildPollRequest:typeof buildPollRequest==='function'?buildPollRequest:null};
})();})(__vw_exports,__vw_module);
const __vw_m=__vw_module&&__vw_module.exports?__vw_module.exports:null;
const __vw_fn=(__vw_m&&__vw_m[${fnLit}])||__vw_exports[${fnLit}]||(__vw_g&&__vw_g[${fnLit}]);
if(typeof __vw_fn!=='function')throw new Error('Transform plugin missing function: '+${fnLit});
const __vw_out=__vw_fn(JSON.parse(__vw_in));
if(__vw_out&&typeof __vw_out.then==='function'){if(typeof __vw_out.catch==='function')try{__vw_out.catch(function(){});}catch{}throw new Error('Transform plugin functions must be synchronous');}
return JSON.stringify({ok:true,value:__vw_out===undefined?null:__vw_out});
}catch(__vw_err){let __vw_msg='Transform plugin error';try{if(typeof __vw_err==='string')__vw_msg=__vw_err;else if(__vw_err&&typeof __vw_err==='object'){const __vw_em=__vw_err.message;__vw_msg=typeof __vw_em==='string'?__vw_em:String(__vw_em??__vw_msg);}else if(__vw_err!==undefined)__vw_msg=String(__vw_err);}catch{}return JSON.stringify({ok:false,message:__vw_msg});}
})(__VW_INPUT_JSON__)`;
  return {
    wrapped,
    timeout,
    inputJson: JSON.stringify(input ?? null),
    globals: FORBIDDEN_GLOBALS,
    fnName,
  };
}

// This function is also embedded in the worker. Keep its dependencies explicit.
function executeTransform(
  engine: typeof vm,
  job: ReturnType<typeof prepareTransform>,
  breakOnSigint = false,
): unknown {
  const ctxObj = Object.create(null);
  for (const name of job.globals) Object.defineProperty(ctxObj, name, { value: undefined });
  ctxObj.__VW_INPUT_JSON__ = job.inputJson;
  const context = engine.createContext(ctxObj, {
    codeGeneration: { strings: false, wasm: false },
    microtaskMode: 'afterEvaluate',
  });
  const script = new engine.Script(job.wrapped, {
    filename: 'transform-plugin-' + job.fnName + '.vm',
    importModuleDynamically: () => {
      throw new Error('Dynamic import is forbidden');
    },
  });
  return script.runInContext(context, { timeout: job.timeout, breakOnSigint });
}

export function runSandboxedTransform<T = unknown>(
  script: string,
  fnName: string,
  input: unknown,
  timeoutMs = DEFAULT_TIMEOUT_MS,
): T {
  const job = prepareTransform(script, fnName, input, timeoutMs);
  const { timeout } = job;
  let raw: unknown;
  try {
    raw = executeTransform(vm, job, true);
  } catch (e: unknown) {
    const isTo =
      isObj(e) &&
      Object.getOwnPropertyDescriptor(e, 'code')?.value === 'ERR_SCRIPT_EXECUTION_TIMEOUT';
    if (isTo)
      throw err(400, `Script execution timed out after ${timeout}ms`, {
        code: 'ERR_SCRIPT_EXECUTION_TIMEOUT',
        ambiguous: false,
      });
    if (e instanceof SyntaxError || (e instanceof Error && e.name === 'SyntaxError'))
      throw err(400, `变换插件脚本存在语法错误：${e.message}`, {
        code: 'TRANSFORM_SYNTAX_FORBIDDEN',
        ambiguous: false,
      });
    if (e instanceof Error) throw err(400, e.message, { ambiguous: false });
    throw err(400, '变换插件执行异常', { ambiguous: false });
  }
  return decodeTransformResult<T>(raw);
}

function decodeTransformResult<T>(raw: unknown): T {
  if (typeof raw !== 'string') throw err(400, '变换插件返回格式无效', { ambiguous: false });
  if (Buffer.byteLength(raw, 'utf8') > MAX_OUTPUT_BYTES)
    throw err(400, '变换插件输出超过 2 MiB 上限', { ambiguous: false });
  const res = JSON.parse(raw) as { ok?: boolean; value?: unknown; message?: unknown };
  if (!res?.ok)
    throw err(400, typeof res?.message === 'string' ? res.message : '变换插件执行失败', {
      ambiguous: false,
    });
  return (res.value === undefined ? null : res.value) as T;
}

export async function runSandboxedTransformAsync<T = unknown>(
  script: string,
  fnName: string,
  input: unknown,
  timeoutMs = DEFAULT_TIMEOUT_MS,
): Promise<T> {
  const job = prepareTransform(script, fnName, input, timeoutMs);
  const workerSource = `
    import vm from 'node:vm';
    import { workerData, parentPort } from 'node:worker_threads';
    parentPort.once('message', () => {
      const raw = (${executeTransform.toString()})(vm, workerData);
      if (typeof raw !== 'string' || Buffer.byteLength(raw) > ${MAX_OUTPUT_BYTES})
        parentPort.postMessage({ oversized: true });
      else parentPort.postMessage({ raw });
    });
    parentPort.postMessage({ ready: true });
  `;
  const worker = new Worker(new URL('data:text/javascript,' + encodeURIComponent(workerSource)), {
    workerData: job,
    execArgv: [],
    resourceLimits: { maxOldGenerationSizeMb: 32, maxYoungGenerationSizeMb: 16 },
  });
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    const raw = await new Promise<string>((resolve, reject) => {
      const timedOut = () =>
        reject(
          err(400, `Script execution timed out after ${job.timeout}ms`, {
            code: 'ERR_SCRIPT_EXECUTION_TIMEOUT',
            ambiguous: false,
          }),
        );
      timer = setTimeout(timedOut, job.timeout + 2000);
      worker.on('message', (msg) => {
        if (msg.ready) {
          clearTimeout(timer);
          timer = setTimeout(timedOut, job.timeout);
          worker.postMessage('run');
        } else if (msg.oversized) {
          reject(err(400, '变换插件输出超过 2 MiB 上限', { ambiguous: false }));
        } else {
          resolve(msg.raw);
        }
      });
      worker.once('error', (error) =>
        reject(
          err(400, errorMessage(error), {
            code: (error as NodeJS.ErrnoException).code,
            ambiguous: false,
          }),
        ),
      );
      worker.once('exit', (code) =>
        reject(err(400, '变换线程提前退出：' + code, { ambiguous: false })),
      );
    });
    return decodeTransformResult<T>(raw);
  } finally {
    clearTimeout(timer);
    await worker.terminate();
  }
}

function setHeaderCI(headers: Record<string, string>, name: string, value: string): void {
  const lower = name.toLowerCase();
  for (const k of Object.keys(headers)) if (k.toLowerCase() === lower) delete headers[k];
  headers[name] = value;
}

function applyAuth(
  targetUrl: string,
  headers: Record<string, string>,
  key: string,
  auth?: TransformPluginAuth,
): string {
  if (!key) return targetUrl;
  if (auth?.type === 'query') {
    const u = new URL(targetUrl);
    u.searchParams.set(auth.queryParam || 'api_key', key);
    return u.toString();
  }
  setHeaderCI(
    headers,
    auth?.type === 'header' ? auth.header || 'X-API-Key' : 'Authorization',
    `${auth?.type === 'header' ? auth.prefix || '' : (auth?.prefix ?? 'Bearer ')}${key}`,
  );
  return targetUrl;
}

export function createTransformDriver(spec: TransformPluginSpec): T.ProtocolDriver {
  if (!isObj(spec)) throw err(400, '变换插件配置必须是对象');
  if (!/^[a-z][a-z0-9-]{0,31}$/.test(String(spec.id || '')))
    throw err(400, `变换插件 id 不合法：${String(spec.id || '')}`);
  if (typeof spec.script !== 'string' || !spec.script.trim())
    throw err(400, '变换插件缺少 script 内容');
  assertSafePluginSyntax(spec.script);
  try {
    new vm.Script(`'use strict';(function(){\n${spec.script}\n})`);
  } catch {
    throw err(400, '变换插件脚本存在语法错误');
  }
  if (spec.label !== undefined && typeof spec.label !== 'string')
    throw err(400, '变换插件 label 无效');
  if (
    spec.fields !== undefined &&
    (!Array.isArray(spec.fields) ||
      !spec.fields.every(
        (f) => isObj(f) && typeof f.key === 'string' && typeof f.label === 'string',
      ))
  )
    throw err(400, '变换插件 fields 无效');
  if (
    spec.supports !== undefined &&
    (!isObj(spec.supports) ||
      !Object.values(spec.supports).every(
        (keys) => Array.isArray(keys) && keys.every((key) => typeof key === 'string'),
      ))
  )
    throw err(400, '变换插件 supports 无效');
  const allowedOrigins = normalizeAllowedDomains(spec.allowedDomains);
  const timeoutMs = spec.timeoutMs ?? DEFAULT_TIMEOUT_MS;
  const runTx = <R>(fn: string, data: unknown) =>
    runSandboxedTransformAsync<R>(spec.script, fn, data, timeoutMs);
  const failPost = (msg: string) =>
    err(502, msg, { ambiguous: true, phase: 'response', code: 'TRANSFORM_POST_DISPATCH_FAILURE' });
  const baseOf = (io: T.ProviderIO) => io.p.base || allowedOrigins[0];
  const fields: T.ProviderField[] = spec.fields?.length
    ? spec.fields
    : [
        {
          key: 'base',
          label: '接口地址',
          default: allowedOrigins[0],
          placeholder: allowedOrigins[0],
        },
      ];
  const supports: T.ProviderSupports = spec.supports || { generate_image: ['prompt'] };

  const resolveSchema = (
    _io: T.ProviderIO,
    q: { operation: string; model?: string; mode?: string },
  ): T.ResolvedOperationSchema | null =>
    [
      q.model && q.mode ? `${q.operation}:${q.model}:${q.mode}` : '',
      q.model ? `${q.operation}:${q.model}` : '',
      q.mode ? `${q.operation}:${q.mode}` : '',
      q.operation,
    ]
      .map((k) => (k ? spec.schemas?.[k] : undefined))
      .find(Boolean) || null;

  const dispatchHttp = async (
    io: T.ProviderIO,
    reqSpec: TransformRequestSpec,
    fallbackMethod: string,
    fallbackTarget?: string,
  ) => {
    const url = resolveAllowlistedUrl(
      baseOf(io),
      reqSpec.url ?? reqSpec.path ?? fallbackTarget,
      allowedOrigins,
    );
    const headers: Record<string, string> = { ...(reqSpec.headers || {}) };
    return io.http(applyAuth(url, headers, io.key, spec.auth), {
      method: reqSpec.method || fallbackMethod,
      headers,
      ...(reqSpec.json !== undefined ? { json: reqSpec.json } : {}),
      ...(reqSpec.body !== undefined ? { body: reqSpec.body } : {}),
      ...(typeof reqSpec.timeout === 'number' ? { timeout: reqSpec.timeout } : {}),
    });
  };
  const optFields = (keys: string[], src: Record<string, unknown>) =>
    Object.fromEntries(keys.filter((k) => src[k] !== undefined).map((k) => [k, src[k]]));
  const toResult = (p: Record<string, unknown>, extraWarn: T.ProviderWarning[] = []) => {
    const warnings = [
      ...extraWarn,
      ...(Array.isArray(p.warnings) ? (p.warnings as T.ProviderWarning[]) : []),
    ];
    return {
      ...optFields(['id', 'handle', 'error'], p),
      state: normalizeProviderState(p.state),
      ...(Array.isArray(p.artifacts)
        ? { artifacts: p.artifacts as T.ProviderSubmitResult['artifacts'] }
        : {}),
      ...(typeof p.progress === 'number' ? { progress: p.progress } : {}),
      ...(warnings.length ? { warnings } : {}),
      ...(isObj(p.info) ? { info: p.info } : {}),
    };
  };
  return {
    id: spec.id,
    label: spec.label || spec.id,
    description: spec.description || '纯变换沙箱协议插件（无 I/O）',
    fields,
    supports,
    ownsParameterPolicy: true,
    ...optFields(
      'modes,models,providerOptionsSchema,assetTransport,supportsManagedVoice'.split(','),
      spec as unknown as Record<string, unknown>,
    ),
    normalize: (cfg: T.ProviderConfig) => ({
      ...cfg,
      base: cfg.base ? checkHttpBase(cfg.base, { allow: allowedOrigins }) : allowedOrigins[0],
    }),
    catalog: async (): Promise<T.ProviderCatalog> => ({
      supports,
      ...(spec.models ? { models: spec.models } : {}),
      ...(typeof spec.supportsManagedVoice === 'boolean'
        ? { supportsManagedVoice: spec.supportsManagedVoice }
        : {}),
    }),
    resolveSchema,
    probe: async (io: T.ProviderIO) => ({
      ok: true,
      base: checkHttpBase(baseOf(io), { allow: allowedOrigins }),
      note: `白名单校验通过（${allowedOrigins.join('、')}）`,
    }),
    async submit(io: T.ProviderIO, input: T.ProviderSubmitInput): Promise<T.ProviderSubmitResult> {
      const mode = input.mode || inferGenerationMode(input.tool, input.args);
      const schema = resolveSchema(io, { operation: input.tool, model: input.model, mode });
      let args = { ...input.args };
      const policyWarnings: T.ProviderWarning[] = [];
      const rules = schema
        ? schema.rules || []
        : supportsToParameterRules(supports[input.tool] || []);
      const policy = applyParameterPolicy({
        rules,
        coreArgs: args,
        strictParameters: Boolean(args.strictParameters),
      });
      args = policy.applied;
      policyWarnings.push(...policy.warnings);
      const reqSpec = await runTx<TransformRequestSpec>('buildSubmitRequest', {
        tool: input.tool,
        model: input.model,
        mode,
        args,
        base: baseOf(io),
      });
      if (!isObj(reqSpec))
        throw err(400, 'buildSubmitRequest 返回无效请求描述', { ambiguous: false });
      const rawRes = await dispatchHttp(io, reqSpec, 'POST');
      let parsed: Record<string, unknown> | null;
      try {
        parsed = await runTx<Record<string, unknown> | null>('parseSubmitResponse', {
          response: rawRes,
          tool: input.tool,
          model: input.model,
        });
      } catch (e: unknown) {
        throw failPost(`提交后响应解析失败（防重入中止）：${errorMessage(e)}`);
      }
      if (!isObj(parsed)) throw failPost('parseSubmitResponse 返回无效结果');
      return toResult(parsed, policyWarnings);
    },
    async poll(
      io: T.ProviderIO,
      input: { handle: string; wait?: number },
    ): Promise<T.ProviderPollResult> {
      let reqSpec: TransformRequestSpec = { path: input.handle, method: 'GET' };
      try {
        reqSpec =
          (await runTx<TransformRequestSpec>('buildPollRequest', {
            handle: input.handle,
            wait: input.wait,
            base: baseOf(io),
          })) || reqSpec;
      } catch (e: unknown) {
        if (!errorMessage(e).includes('missing function')) throw e;
      }
      const rawRes = await dispatchHttp(io, reqSpec, 'GET', input.handle);
      let parsed: Record<string, unknown> | null = null;
      try {
        for (const fn of ['parseTaskResult', 'parsePollResult']) {
          try {
            parsed = await runTx<Record<string, unknown> | null>(fn, {
              response: rawRes,
              handle: input.handle,
            });
            break;
          } catch (e: unknown) {
            if (fn === 'parsePollResult' || !errorMessage(e).includes('missing function')) throw e;
          }
        }
      } catch (e: unknown) {
        return { state: 'unknown', error: `轮询响应解析失败：${errorMessage(e)}` };
      }
      return isObj(parsed)
        ? toResult(parsed)
        : { state: 'unknown', error: 'parseTaskResult 返回无效结果' };
    },
  };
}

export const registerTransformPlugin = (kinds: KindRegistry, spec: TransformPluginSpec) =>
  kinds.register(createTransformDriver(spec));

function directoryPlugins(dir: string, kinds: KindRegistry) {
  const loaded = new Map<
    string,
    { driver: T.ProtocolDriver; domains: string[]; stamp: string; off: () => void }
  >();
  type Diagnostic = {
    error: string;
    id?: string;
    label?: string;
    allowedDomains?: string[];
    fields?: T.ProviderField[];
    supports?: T.ProviderSupports;
  };
  const errors = new Map<string, Diagnostic>();
  const checkOwner = (file: string, id: string) => {
    const existing = kinds.get(id);
    if (existing && existing !== loaded.get(file)?.driver)
      throw err(409, `驱动 ID 已被占用：${id}`);
  };
  function sync(forceFile?: string) {
    let entries: string[];
    try {
      entries = safePath(dir, true)
        ? fs
            .readdirSync(dir)
            .filter((n) => n.endsWith('.json'))
            .sort()
        : [];
      errors.delete('.');
    } catch (e) {
      errors.set('.', { error: errorMessage(e) });
      return;
    }
    const active = new Set(entries);
    for (const [name, prev] of loaded) {
      if (!active.has(name)) {
        prev.off();
        loaded.delete(name);
      }
    }
    for (const name of errors.keys()) if (!active.has(name)) errors.delete(name);
    for (const name of entries) {
      let spec: TransformPluginSpec | undefined;
      try {
        const file = path.join(dir, name);
        safePath(file);
        const st = fs.statSync(file, { bigint: true });
        const stamp = `${st.mtimeNs}:${st.size}:${st.ino}`;
        const prev = loaded.get(name);
        if (name !== forceFile && prev?.stamp === stamp && !errors.has(name)) continue;
        spec = JSON.parse(readPlain(file)) as TransformPluginSpec;
        const driver = createTransformDriver(spec);
        checkOwner(name, driver.id);
        const off = kinds.register(driver);
        prev?.off();
        loaded.set(name, {
          driver,
          domains: normalizeAllowedDomains(spec.allowedDomains),
          stamp,
          off,
        });
        errors.delete(name);
      } catch (e) {
        errors.set(name, {
          error: errorMessage(e),
          ...(typeof spec?.id === 'string' ? { id: spec.id } : {}),
          ...(typeof spec?.label === 'string' ? { label: spec.label } : {}),
          ...(Array.isArray(spec?.allowedDomains) ? { allowedDomains: spec.allowedDomains } : {}),
          ...(Array.isArray(spec?.fields) ? { fields: spec.fields } : {}),
          ...(isObj(spec?.supports) ? { supports: spec.supports } : {}),
        });
      }
    }
  }
  const diagnostics = () =>
    [...new Set([...loaded.keys(), ...errors.keys()])].sort().map((file) => ({
      file,
      id: loaded.get(file)?.driver.id ?? path.basename(file, '.json'),
      loaded: loaded.has(file),
      ...errors.get(file),
    }));
  const list = () => ({
    plugins: [...loaded].map(([file, { driver, domains }]) => ({
      file,
      id: driver.id,
      label: driver.label,
      allowedDomains: domains,
      fields: driver.fields,
      supports: driver.supports,
    })),
    diagnostics: diagnostics(),
  });
  const filename = (id: unknown) => {
    if (typeof id !== 'string' || !/^[a-z][a-z0-9-]{0,31}$/.test(id))
      throw err(400, '无效的插件 ID');
    return id + '.json';
  };
  return Object.assign(sync, {
    getDiagnostics: diagnostics,
    list,
    save(raw: unknown) {
      const spec = raw as TransformPluginSpec;
      const driver = createTransformDriver(spec);
      const name = filename(driver.id);
      checkOwner(name, driver.id);
      const file = path.join(dir, name);
      safePath(file);
      fs.mkdirSync(dir, { recursive: true });
      atomicWrite(file, JSON.stringify(spec, null, 2));
      sync(name);
      if (errors.has(name)) throw err(400, errors.get(name)!.error);
      return list();
    },
    remove(id: unknown) {
      const file = path.join(dir, filename(id));
      if (safePath(file)) fs.unlinkSync(file);
      sync();
      return list();
    },
  });
}

const directories = new WeakMap<KindRegistry, Map<string, ReturnType<typeof directoryPlugins>>>();
export function createTransformPluginDirSync(configDir: string, kinds: KindRegistry) {
  const dir = path.resolve(configDir, 'transform-plugins');
  let byDir = directories.get(kinds);
  if (!byDir) directories.set(kinds, (byDir = new Map()));
  let sync = byDir.get(dir);
  if (!sync) byDir.set(dir, (sync = directoryPlugins(dir, kinds)));
  return sync;
}
