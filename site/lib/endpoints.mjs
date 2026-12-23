// Until the crates are published, the source is the only working Rust reference.
// Switch to docs.rs at the first release.
export const rustLink = (entry) => entry.source;
/** The Go release that src/data/endpoints-go.json describes. */
export const goVersion = 'v2.3.0';
export const goLink = (entry) =>
  `https://pkg.go.dev/github.com/OlexiyOdarchuk/go-monobank-sdk/v2@${goVersion}/${entry.package}#${entry.item}`;

export function joinEndpoints(rust, go) {
  const rows = new Map();
  for (const [language, entries] of Object.entries({ rust, go })) {
    for (const entry of entries) {
      const { api, method, path } = entry;
      const key = `${api} ${method} ${path}`;
      if (!rows.has(key)) rows.set(key, { api, method, path, rust: [], go: [] });
      const row = rows.get(key);
      row[language].push(entry);
      row.bank ??= entry.bank;
    }
  }
  return [...rows.values()].sort((a, b) => a.api.localeCompare(b.api) || a.path.localeCompare(b.path) || a.method.localeCompare(b.method));
}
