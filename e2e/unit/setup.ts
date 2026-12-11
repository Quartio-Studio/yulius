// Loaded before every unit test file (`--import`): the tests import web modules by the path the
// page uses, `/assets/x.js`, which resolves here to the module in the source tree.
import { registerHooks } from 'node:module';
import { afterEach } from 'node:test';
import { expect } from 'e2e';

const web = new URL('../../crates/yulius-server/web', import.meta.url).href;

registerHooks({
  resolve: (specifier, context, next) => next(specifier.startsWith('/assets/') ? web + specifier : specifier, context),
});

// As a browser test fails when its page reported an error (`failOnPageErrors` in
// tests/support.ts), every unit test fails on an unhandled rejection or a `console.error` call
// from the code it ran, also one that comes after its last await.
const errors: string[] = [];
process.on('unhandledRejection', (reason) => { errors.push(`unhandled rejection: ${String(reason)}`); });
const consoleError = console.error.bind(console);
console.error = (...args: unknown[]) => {
  errors.push(`console.error: ${args.map(String).join(' ')}`);
  consoleError(...args);
};
afterEach(async () => {
  await new Promise((settled) => setImmediate(settled));
  expect(errors.splice(0)).toEqual([]);
});
