// Shared by the installed-wheel regression and the two-browser comparison.
async cross => {
  const result = {};
  const source = code => 'data:text/javascript,' + encodeURIComponent(code);
  result.fragment = (await import('data:text/javascript,export default 31;#key')).default;
  result.base64 = (await import('data:text/javascript;base64,ZXhwb3J0IGRlZmF1bHQgMQ%3D%3D')).default;

  const started = new Promise(resolve => window.depStarted = resolve);
  window.gate = new Promise(resolve => window.releaseDep = resolve);
  const dep = source('depStarted(); await gate; export default 42;');
  const root = import(source('import value from ' + JSON.stringify(dep) + '; export default value'));
  await started;
  const child = import(dep).then(m => m.default).catch(e => e.name);
  // Give a second, independent import a chance to settle while the dependency waits.
  await import(source('export const barrier = true;'));
  releaseDep();
  result.tla = [(await root).default, await child];

  const script = (url, integrity = '') => new Promise(resolve => {
    const s = document.createElement('script');
    s.type = 'module';
    s.crossOrigin = 'use-credentials';
    s.integrity = integrity;
    s.src = url;
    s.onload = () => resolve('load');
    s.onerror = () => resolve('error');
    document.body.appendChild(s);
  });
  window.sriRuns = 0;
  result.integrity = [
    await script('/sri-fail.js', 'sha256-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA='),
    await script('/sri-pass.js', 'sha256-62di96NiVTJbNdxe2E7vZpvC6kNjpAJOk3xt5nGkkRY='),
    window.sriRuns,
  ];
  const credential = new Promise(resolve => window.credResult = resolve);
  await script(source('import(' + JSON.stringify(cross + '/cors_dynamic.js') +
      ').then(() => credResult("accepted"), e => credResult(e.name))'));
  result.credential = await credential;
  return result;
}
