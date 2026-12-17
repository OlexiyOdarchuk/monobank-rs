# Artwork credits

The pictures in this folder are compositions of existing artwork. None of the characters was drawn for this project.

- **Ferris the crab**: by Karen Rustad Tölva, from <https://rustacean.net>, dedicated to the public domain (CC0). Taken from `rustacean-flat-happy.svg`. In `ferris-holds-card` and the files built from it, the two claws are rotated so that they hold the card.
- **The gophers**: from [MariaLetta/free-gophers-pack](https://github.com/MariaLetta/free-gophers-pack), CC0. Characters 61 and 75 are used. In character 61 the banknote the gopher holds is replaced by the card. The Go gopher was originally designed by Renée French (CC BY 4.0). The pack's drawings are based on her design.
- **The card, signal and motion lines**: made for this project. "mono" is written in our own type, not the bank's logotype. The pictures contain no monobank logo or other monobank artwork, because this SDK is unofficial and is not made by monobank.

The `*-bare` files (`rust-courier`, `go-courier`, `passing-air`) are the same drawings with the card's colours and the motion lines behind CSS custom properties (`--card-bg`, `--card-fg`, `--card-chip`, `--card-edge`, `--ink-lines`; black card by default), so a page shows a black card on a light background and a white one on a dark background, with no plate behind the characters. `*-bare-light.svg` (black card) and `*-bare-dark.svg` (white card) have the colours fixed, for an `<img>`. `scripts/brand-bare.mjs` writes all of them from the originals; run it after an original changes (`--check` tells whether they are up to date).

| File | Used for |
|---|---|
| `rust-courier.svg` | Rust site logo, favicon and social preview |
| `go-courier.svg` | Go site logo, favicon and social preview (go-monobank-sdk) |
| `ferris-holds-card.svg`, `gopher-holds-card.svg` | The characters without motion lines, for pages |
| `passing-rust.svg`, `passing-go.svg` | The pass with the card still with Ferris, and already with the gopher (not used by the sites at present) |
| `passing-air.svg` | The "Rust and Go" page on both sites and its social preview |
