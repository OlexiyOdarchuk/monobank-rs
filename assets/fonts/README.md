# Fonts

Self-hosted web fonts, both under the SIL Open Font License 1.1, which allows
redistribution and bundling. The licence text sits next to each family. Pages load them
from their own origin only (never from a CDN), and the hub's copies in `edge/hub/fonts/`,
licence texts included (the OFL asks that they travel with the fonts, so the Worker serves
them at `/fonts/`), must stay byte-identical to these (a test checks).

| Family | Used for | Weights shipped | Source |
|---|---|---|---|
| Fixel Display, Fixel Text (MacPaw) | Headings (Display), text and interface (Text) | Display 500; Text 400 and 600 | <https://github.com/macpaw/fixel>, commit `514fd02ea7d7`, fonts "Version 1.000" |
| IBM Plex Mono (IBM) | Code, commands, ids | 400 | <https://github.com/IBM/plex>, tag `@ibm/plex-mono@2.5.0` |

Why these two: Fixel was designed in Ukraine for Ukrainian and Latin, so the Ukrainian
text (і, ї, є, ґ, ’) is drawn, not borrowed, which suits an SDK for a Ukrainian bank, and
it is not a trend font. Plex Mono has Cyrillic and a clear difference between 0 and O and
between 1, l and I, which matters for ids, order codes and tokens.

## Fixel

`fixel/OFL.txt` is the upstream licence file. Copyright (c) 2023 MacPaw Way Ltd.; no
Reserved Font Name is declared, so subsetting is allowed.

The upstream repository ships TTF (static and one variable file) and unsubsetted woff2 of
every static weight, but no variable woff2. These three are made from the static TTFs
(`fonts/ttf/FixelText-Regular.ttf`, `FixelText-SemiBold.ttf`, `FixelDisplay-Medium.ttf`)
by subsetting to Latin, Cyrillic and common punctuation, with the layout features kept
(kerning, tabular figures `tnum`, `locl`, `case`):

```sh
pyftsubset FixelText-Regular.ttf --output-file=FixelText-Regular.woff2 --flavor=woff2 \
  --unicodes='U+0020-007E,U+00A0-00FF,U+0131,U+0152-0153,U+0400-045F,U+0490-0491,U+2010-2015,U+2018-201E,U+2020-2022,U+2026,U+2030,U+2032-2033,U+2039-203A,U+20AC,U+2116,U+2122,U+2190-2193,U+2212' \
  --layout-features='kern,mark,mkmk,liga,ccmp,locl,case,tnum,pnum,lnum,onum,ss01,frac,sups,ordn' \
  --name-IDs='*' --name-legacy --name-languages='*' --notdef-outline --no-hinting
```

The Ukrainian apostrophe is U+2019 (’), which Fixel has. U+02BC (ʼ) is not in Fixel; the
fallback font draws it.

## IBM Plex Mono

`ibm-plex-mono/LICENSE.txt` is the upstream licence file. Copyright 2017 IBM Corp., with
the Reserved Font Name "Plex". A modified version may not use that name, and subsetting is
a modification, so these are IBM's own unmodified split files
(`packages/plex-mono/fonts/split/woff2/IBMPlexMono-Regular-Latin1.woff2` and
`-Cyrillic.woff2` from the tag above). Latin1 covers ASCII and Latin-1; the unicode ranges
that go with the two files are in IBM's `IBMPlexMono-Regular.css` and are copied into
`edge/hub/hub.css`.

## Files

| File | Bytes | SHA-256 |
|---|---|---|
| `fixel/FixelDisplay-Medium.woff2` | 29160 | `0fdecca70d66…` |
| `fixel/FixelText-Regular.woff2` | 23676 | `59a521059582…` |
| `fixel/FixelText-SemiBold.woff2` | 29448 | `5e616dcdc8902…` |
| `ibm-plex-mono/IBMPlexMono-Regular-Latin1.woff2` | 17544 | `e8993d946649…` |
| `ibm-plex-mono/IBMPlexMono-Regular-Cyrillic.woff2` | 15776 | `44e877f4d771…` |
