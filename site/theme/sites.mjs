// The two sister sites. The Rust repository is the source of this folder; go-monobank-sdk
// copies it and changes only `current` (and the accent in tokens.css).
export const sites = {
  current: 'rust',
  rust: {
    name: 'Rust',
    origin: 'https://olexiyodarchuk.github.io',
    base: '/monobank-rs/',
  },
  go: {
    name: 'Go',
    origin: 'https://olexiyodarchuk.github.io',
    base: '/go-monobank-sdk/',
  },
};

/** The other site: the one the switch leads to. */
export const other = sites.current === 'rust' ? 'go' : 'rust';
