// store.js pauses while the page is hidden and reads again when it is shown or focused: a test
// that imports this runs it on a visible page whose events never fire.
const listeners = { addEventListener() {}, removeEventListener() {} };
Object.assign(globalThis, { document: { hidden: false, ...listeners }, window: { ...listeners } });
