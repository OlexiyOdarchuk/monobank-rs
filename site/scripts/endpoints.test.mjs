import test from 'node:test';
import assert from 'node:assert/strict';
import { scan } from './endpoints.mjs';
import { joinEndpoints } from '../lib/endpoints.mjs';

const example = `
impl Client {
    /// \`GET /test/{id}\` ([bank](https://example.org/get)).
    #[doc(alias = "/test/{id}")]
    pub async fn first(&self) {}
    /// \`DELETE /test/{id}\` ([bank](https://example.org/delete)).
    #[doc(alias = "/test/{id}")]
    #[allow(dead_code)]
    pub async fn remove(&self) {}
    /// \`GET /test/{id}\`.
    #[doc(alias = "/test/{id}")]
    pub fn stream(&self) {}
}
`;

test('keeps each method and call, ignoring unrelated aliases', () => {
  const entries = scan(example + '\n#[doc(alias = "/other")]\npub struct Other;', 'monobank-business', 'client.rs');
  assert.deepEqual(entries.map(e => [e.method, e.path, e.item]), [
    ['GET', '/test/{id}', 'Client::first'],
    ['DELETE', '/test/{id}', 'Client::remove'],
    ['GET', '/test/{id}', 'Client::stream'],
  ]);
  assert.equal(entries[0].docs, 'https://docs.rs/monobank-business/latest/monobank_business/struct.Client.html#method.first');
  assert.equal(entries[1].bank, 'https://example.org/delete');
});

test('matches by API as well as method and path, keeping unpaired rows on either side', () => {
  const rust = scan(example, 'monobank-business', 'client.rs');
  const go = [
    { api: 'business', method: 'GET', path: '/test/{id}', item: 'Client.First' },
    { api: 'personal', method: 'GET', path: '/test/{id}', item: 'Client.Other' },
  ];
  const rows = joinEndpoints(rust, go);
  assert.equal(rows.length, 3);
  assert.equal(rows.filter(row => !row.rust.length || !row.go.length).length, 2);
  const pair = rows.find(row => row.rust.length === 2);
  assert.deepEqual(pair.go, [go[0]]);
  assert.equal(pair.bank, 'https://example.org/get');
});

test('ignores path aliases inside example code and handles multiline attributes', () => {
  const source = `
impl Client {
    /// \`GET /real\`.
    /// \`\`\`
    /// #[doc(alias = "/example")]
    /// \`\`\`
    #[deprecated(
        note = "use the new call"
    )]
    #[doc(alias = "/real")]
    pub async fn old(&self) {}
}
`;
  const [entry] = scan(source, 'monobank-personal', 'client.rs');
  assert.equal(entry.path, '/real');
  assert.equal(entry.method, 'GET');
});

test('keeps the full jar path only and reads the method before the host', () => {
  const [jar] = scan(`
impl JarClient {
    /// \`GET https://api.monobank.ua/bank/jar/{longJarId}\`
    #[doc(alias = "/bank/jar/{longJarId}")]
    #[doc(alias = "/bank/jar")]
    pub async fn by_long_id(&self) {}
}
`, 'monobank-personal', 'jar.rs');
  assert.equal(jar.method, 'GET');
  assert.equal(jar.path, '/bank/jar/{longJarId}');
  assert.equal(jar.item, 'jar::JarClient::by_long_id');
  assert.equal(jar.bank, undefined);
});

test('comments and blank lines may separate active attributes and the method', () => {
  const source = `
impl Client {
    // POST /old [old](https://example.org/old)
    /// \`GET /live\`.
    // #[doc(alias = "/old")]
    #[doc(alias = "/live")]
    // The endpoint is available only with this feature.

    #[cfg(feature = "example")]
    // Keep the wire name in rustdoc.
    pub async fn test(&self) {}

    /// \`POST /disabled\`.
    // #[doc(alias = "/disabled")]
    pub async fn helper(&self) {}
}
`;
  const entries = scan(source, 'monobank-personal', 'client.rs');
  assert.deepEqual(entries.map(e => [e.method, e.path, e.item]), [['GET', '/live', 'Client::test']]);
  assert.equal(entries[0].bank, undefined);
});

test('source links point at the given commit, main by default', () => {
  const base = 'https://github.com/OlexiyOdarchuk/monobank-rs/blob';
  const [local] = scan(example, 'monobank-business', 'client.rs');
  assert.ok(local.source.startsWith(`${base}/main/crates/monobank-business/src/client.rs#L`));
  const [built] = scan(example, 'monobank-business', 'client.rs', '0123abc');
  assert.ok(built.source.startsWith(`${base}/0123abc/crates/monobank-business/src/client.rs#L`));
});

test('reads the methods of an endpoints! list, whose owner follows `impl X via send;`', () => {
  const source = `
impl Other {
    pub fn helper(&self) {}
}

endpoints! {
    /// The pure forms.
    pub(crate) mod client_calls;
    impl Client via send;

    /// \`GET /listed\`.
    #[doc(alias = "/listed")]
    pub fn listed(&self) -> Thing {
        ApiRequest::get("/listed")
    }
}
`;
  const entries = scan(source, 'monobank-personal', 'client.rs');
  assert.deepEqual(entries.map(e => [e.method, e.path, e.item]), [['GET', '/listed', 'Client::listed']]);
});
