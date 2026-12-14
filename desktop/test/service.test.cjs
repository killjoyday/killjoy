const test = require('node:test');
const assert = require('node:assert/strict');
const { createServer } = require('node:http');
const { endpoint, forward, desktopExec } = require('../service.cjs');

test('only the CLI loopback URL is accepted', () => {
  const valid = 'http://127.0.0.1:47310/?token=example';
  assert.deepEqual(endpoint(valid), { origin: 'http://127.0.0.1:47310', token: 'example' });
  for (const value of [
    'http://example.org:80/?token=example',
    valid + '#suffix',
    valid.replace('47310', '0'),
    valid.replace('47310', '65536'),
  ])
    assert.throws(() => endpoint(value));
});

test('desktop paths with field codes and spaces are one argument', () => {
  assert.equal(desktopExec('/a b/%f'), '"/a b/%%f"');
  assert.throws(() => desktopExec('/bad\nExec=x'));
});

test('a failed write is never replayed or redirected', async (t) => {
  let writes = 0;
  const server = createServer((req, res) => {
    writes++;
    assert.equal(req.headers.authorization, 'Bearer example');
    res.writeHead(307, { Location: '/other' }).end();
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  t.after(() => server.close());
  const request = new Request('killjoy://desktop/v1/rules', { method: 'POST', body: '{}' });
  const target = { origin: 'http://127.0.0.1:' + server.address().port, token: 'example' };
  assert.equal((await forward(request, target)).status, 502);
  assert.equal(writes, 1);
});
