// SPEC-693 spanning fixture: one Node process for the sandbox's whole life (NODE_USE_ENV_PROXY,
// NODE_EXTRA_CA_CERTS read once at its start), fetching the bound host each second.
const url = process.argv[2];
setInterval(async () => {
  const t = (Date.now() / 1000).toFixed(3);
  try { console.log(`${t} node=[${await (await fetch(url)).text()}]`); }
  catch (e) { console.log(`${t} node=[FAIL ${e.cause?.code || e.code || e.message}]`); }
}, 1000);
