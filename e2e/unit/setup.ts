// Loaded before every unit test file (`--import`): the tests import web modules by the path the
// page uses, `/assets/x.js`, which resolves here to the module in the source tree.
import { registerHooks } from 'node:module';

const web = new URL('../../crates/yulius-server/web', import.meta.url).href;

registerHooks({
  resolve: (specifier, context, next) => next(specifier.startsWith('/assets/') ? web + specifier : specifier, context),
});
