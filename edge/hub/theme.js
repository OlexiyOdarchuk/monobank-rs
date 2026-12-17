// Sets the colour theme before the first paint, so there is no flash. It is a blocking script
// in <head> (the page waits for these few lines and for hub.css anyway).
//
// The choice is shared with the docs under /rust/ and /go/ on this origin, so it is stored
// the way Starlight stores it: key `starlight-theme`, the value 'light' or 'dark', an empty
// string for "auto" (Starlight itself never writes the word 'auto'; its own head script
// would read that word as 'dark'). `data-theme` on <html> always holds the resolved theme,
// 'light' or 'dark', as it does there. Without JavaScript the attribute is absent and
// hub.css follows prefers-color-scheme.
(() => {
  const KEY = 'starlight-theme';
  const light = matchMedia('(prefers-color-scheme: light)');
  // A choice the browser would not save (storage blocked, or full): it holds until the page
  // is closed, and wins over whatever storage still says.
  let unsaved = null;
  // What the visitor chose: 'light', 'dark' or 'auto'. Anything else (an empty string, a
  // value written by another tool) is 'auto'.
  const choice = () => {
    if (unsaved) return unsaved;
    try {
      const value = localStorage.getItem(KEY);
      return value === 'light' || value === 'dark' ? value : 'auto';
    } catch {
      return 'auto';
    }
  };
  const apply = () => {
    const chosen = choice();
    const theme = chosen === 'auto' ? (light.matches ? 'light' : 'dark') : chosen;
    document.documentElement.dataset.theme = theme;
    // The browser's own bars (the address bar on a phone) follow the page, not only the system.
    for (const meta of document.querySelectorAll('meta[name="theme-color"]')) {
      meta.content = theme === 'light' ? '#fbf9f5' : '#141619';
    }
  };
  apply();
  // The system theme changed while the choice is "auto"; another tab or the docs saved a choice.
  light.addEventListener('change', apply);
  addEventListener('storage', (event) => {
    if (event.key === KEY || event.key === null) apply();
  });
  // Back from the docs: the page may come from the browser's memory, from before a change there.
  addEventListener('pageshow', apply);
  // hub.js saves a choice from the select and calls this.
  window.monoTheme = {
    get: choice,
    set(value) {
      const chosen = value === 'light' || value === 'dark' ? value : 'auto';
      unsaved = null;
      try {
        localStorage.setItem(KEY, chosen === 'auto' ? '' : chosen);
      } catch {
        unsaved = chosen;
      }
      apply();
    },
  };
})();
