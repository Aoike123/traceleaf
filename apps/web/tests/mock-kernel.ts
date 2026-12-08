import type { TestContext } from 'node:test';

/** Install a command handler for one test and restore the original runtime afterward. */
export function mockKernel(
  t: TestContext,
  invoke: (command: string, args: Record<string, unknown>) => unknown,
): void {
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'window');
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: { __TAURI_INTERNALS__: { invoke: async (command: string, args = {}) => invoke(command, args) } },
  });
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, 'window', previous);
    else Reflect.deleteProperty(globalThis, 'window');
  });
}
