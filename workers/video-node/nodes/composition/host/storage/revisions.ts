import { compileComposition } from '../compile/compiler.ts';
import type { CompileCompositionOptions } from '../compile/compiler.ts';
import { createCompositionTransactions } from './transactions.ts';
import type { CompositionChange, CompositionCommitOptions } from './transactions.ts';
import type { CompositionAccess } from './files.ts';

/** 暂存视图完成标准编译与依赖检查后，再一致提交源码和编排；不执行项目源码。 */
export function saveCompositionRevision(
  project: string,
  entry: string,
  id: string,
  changes: CompositionChange[],
  authorize: CompositionAccess,
  compileOptions?: CompileCompositionOptions,
  commitOptions?: Omit<CompositionCommitOptions, 'entry'>,
) {
  const transactions = createCompositionTransactions(project, authorize, {
    storage: compileOptions?.storage,
  });
  transactions.recover();
  const overrides = Object.fromEntries(changes.map((c) => [c.path, c.text]));
  const bundle = compileComposition(project, entry, authorize, overrides, compileOptions);
  const receipt = transactions.commit(id, changes, { entry, ...commitOptions });
  return { receipt, bundle };
}
