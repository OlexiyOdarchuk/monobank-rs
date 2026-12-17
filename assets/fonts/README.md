# Fonts

Self-hosted web fonts, both under the SIL Open Font License 1.1, which allows
redistribution, bundling and subsetting. Neither licence file declares a Reserved Font
Name. The licence text sits next to each family. Pages load the fonts from their own origin
only (never from a CDN), and the hub's copies in `edge/hub/fonts/`, licence texts included
(the OFL asks that they travel with the fonts, so the Worker serves them at `/fonts/`),
must stay byte-identical to these (a test checks).

| Family | Used for | Weights shipped | Source |
|---|---|---|---|
| Geologica | Headings, text and interface | one variable file, 400 to 600 | <https://github.com/google/fonts/tree/main/ofl/geologica>, commit `a60a77e14f28`, `Geologica[CRSV,SHRP,slnt,wght].ttf`, "Version 1.010" |
| Roboto Mono | Code, commands, ids | 400 | <https://github.com/google/fonts/tree/main/ofl/robotomono>, commit `333480ba7b60`, `RobotoMono[wght].ttf`, "Version 3.001" |

Why these two (maintainer, 2026-12-17): Geologica is the family monobank.ua sets its own
pages in, so the SDK's pages feel familiar to people who know the bank. They do not pass as
the bank's site: the palette, the couriers and the "unofficial" line in the footer say
whose they are. It has Cyrillic drawn as part of the family, including `ґ є і ї` and both
apostrophes (U+2019 and U+02BC), so no Ukrainian letter falls back to a system font. Roboto
Mono has Cyrillic, a slashed zero and a clear difference between 1, l and I, which matters
for ids, order codes and tokens.

Geologica is wide and its heavier weights are heavy. The hub therefore sets running text
in 400, headings in 400 and small labels and links in 500; the shipped range reaches 600,
which no rule of the hub uses.

## Geologica

`geologica/OFL.txt` is the licence file of the `google/fonts` repository. It reads
"Copyright 2020 The Geologisk Project Authors"; the font's own name table and the
repository's `METADATA.pb` say "The Geologica Project Authors"
(<https://github.com/googlefonts/geologica>). The file is shipped as it is. Designed by
Monokrom (Sindre Bremnes, Frode Helland).

The upstream file is variable on four axes: weight 100 to 900, cursive (`CRSV`), sharpness
(`SHRP`) and slant (`slnt`). The hub uses only upright weights 400 to 600, so the other
axes are pinned at their defaults and the weight axis is cut to that range, then the font
is subset to Latin, Cyrillic and common punctuation with its layout features kept
(kerning, tabular figures `tnum`, `locl`, `calt`, `case`). The result is one 30 KB file:

```sh
uvx --from 'fonttools[woff]' --with brotli fonttools varLib.instancer \
  'Geologica[CRSV,SHRP,slnt,wght].ttf' wght=400:600 CRSV=0 SHRP=0 slnt=0 -o Geologica-i.ttf
uvx --from 'fonttools[woff]' --with brotli pyftsubset Geologica-i.ttf \
  --output-file=Geologica-wght400-600.woff2 --flavor=woff2 \
  --unicodes='U+0020-007E,U+00A0-00FF,U+0131,U+0152-0153,U+02BC,U+0400-045F,U+0490-0491,U+2010-2015,U+2018-201E,U+2020-2022,U+2026,U+2030,U+2032-2033,U+2039-203A,U+20AC,U+2116,U+2122,U+2190-2193,U+2212' \
  --layout-features='kern,mark,mkmk,liga,ccmp,locl,case,tnum,pnum,lnum,onum,frac,sups,ordn,calt' \
  --name-IDs='*' --name-legacy --name-languages='*' --notdef-outline --no-hinting
```

(The instance keeps the name-table family name "Geologica Thin" of the upstream default
instance; pages name the font in CSS, so it is never shown.)

## Roboto Mono

`roboto-mono/OFL.txt` is the licence file of the `google/fonts` repository: "Copyright 2015
The Roboto Mono Project Authors" (<https://github.com/googlefonts/robotomono>). The
upstream file is variable in weight 100 to 700; only 400 is used, so it is pinned there and
subset the same way (kerning is not needed in a monospaced face):

```sh
uvx --from 'fonttools[woff]' --with brotli fonttools varLib.instancer \
  'RobotoMono[wght].ttf' wght=400 -o RobotoMono-i.ttf
uvx --from 'fonttools[woff]' --with brotli pyftsubset RobotoMono-i.ttf \
  --output-file=RobotoMono-Regular.woff2 --flavor=woff2 --unicodes='<the same list>' \
  --layout-features='<the same list>' --name-IDs='*' --name-legacy --name-languages='*' \
  --notdef-outline --no-hinting
```

## Files

| File | Bytes | SHA-256 |
|---|---|---|
| `geologica/Geologica-wght400-600.woff2` | 30408 | `6cc5dc6fbc3f51bb36f66ed3808402019236c33a52dcb59eb8627e5bbf27ade2` |
| `geologica/OFL.txt` | 4400 | `778186245840aea0e60bec6a46e7fb1442e0cd78e41afeadffcd3e8824b379e0` |
| `roboto-mono/RobotoMono-Regular.woff2` | 16672 | `448cfeeea57cd9732e6dfd6661f11e40d867c7b1e909f45e3cd509cf311a125d` |
| `roboto-mono/OFL.txt` | 4395 | `50ab8dd54680d3473f649c9db86fece88434d097c7834475c1c72d2f8c429215` |

The upstream files, for rebuilding (`google/fonts` at the commits above):

| File | SHA-256 |
|---|---|
| `Geologica[CRSV,SHRP,slnt,wght].ttf` | `9124d9e88ac6c11d761f35241713a51d68e2c4ebedce0edaca834717a00959ec` |
| `RobotoMono[wght].ttf` | `66a80e79d17e4c7cabd162e2916578a4cc08fd19eef6e2a643305eae9c567b2b` |
