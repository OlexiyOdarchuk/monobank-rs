// Sets the colour theme before the first paint, so there is no flash. It is a blocking script
// in <head> (the page waits for these few lines and for hub.css anyway).
//
// The choice is shared with the docs under /rust/ and /go/ on this origin, so it is stored
// the way Starlight stores it: key `starlight-theme`, the value 'light' or 'dark', and an
// empty string (or nothing) for "follow the system" (Starlight itself never writes the word
// 'auto'; its own head script would read that word as 'dark'). `data-theme` on <html> always
// holds the resolved theme, 'light' or 'dark', as it does there. Without JavaScript the
// attribute is absent and hub.css follows prefers-color-scheme.
(() => {
  const KEY = 'starlight-theme';
  const light = matchMedia('(prefers-color-scheme: light)');
  // A choice the browser would not save (storage blocked, or full): it holds until the page
  // is closed, and wins over whatever storage still says.
  let unsaved = null;
  // 'light' or 'dark' once the visitor has clicked the button, otherwise null (follow the
  // system). Anything else in storage (an empty string, a value written by another tool) is null.
  const choice = () => {
    if (unsaved) return unsaved;
    try {
      const value = localStorage.getItem(KEY);
      return value === 'light' || value === 'dark' ? value : null;
    } catch {
      return null;
    }
  };
  const apply = () => {
    const theme = choice() ?? (light.matches ? 'light' : 'dark');
    document.documentElement.dataset.theme = theme;
    // The browser's own bars (the address bar on a phone) follow the page, not only the system.
    for (const meta of document.querySelectorAll('meta[name="theme-color"]')) {
      meta.content = theme === 'light' ? '#fbf9f5' : '#141619';
    }
  };
  apply();
  // The system theme changed while nothing is saved; another tab or the docs saved a choice.
  light.addEventListener('change', apply);
  addEventListener('storage', (event) => {
    if (event.key === KEY || event.key === null) apply();
  });
  // Back from the docs: the page may come from the browser's memory, from before a change there.
  addEventListener('pageshow', apply);
  // hub.js reads the theme on the page and switches it from the button.
  window.monoTheme = {
    get: () => document.documentElement.dataset.theme,
    // The other theme, saved as an explicit choice.
    toggle() {
      const next = document.documentElement.dataset.theme === 'dark' ? 'light' : 'dark';
      unsaved = null;
      try {
        localStorage.setItem(KEY, next);
      } catch {
        unsaved = next;
      }
      apply();
    },
  };
})();
