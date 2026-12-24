- Docs: animations of the flows, SVG with CSS keyframes and no text in the frames, so one
  file serves both languages and both sites: a hero (Ferris and the gopher passing the
  card) on the home page and in the READMEs, the relay with its filters, the signature
  check with dedup and the bank's redelivery after 60 s, the acquiring flow from invoice to
  refund, what a `Mode::Test` client refuses, and the Laravel route, listener and queue.
  Each has a still first frame, a caption and a text alternative in Ukrainian and English,
  does not move under `prefers-reduced-motion`, and can be stopped. Sources in
  `site/animations/` (`node site/animations/build.mjs`), files in `assets/animations/`.
