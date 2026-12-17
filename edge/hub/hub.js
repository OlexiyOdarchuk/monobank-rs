// The copy buttons next to the install lines. Without JavaScript the buttons stay hidden
// and the command can still be selected by hand. The result is announced once, by the
// card's status region; the button's accessible name stays the same, only its visible
// label (aria-hidden) changes.
for (const button of document.querySelectorAll('.copy')) {
  const card = button.closest('.choice');
  const code = card?.querySelector('.install code');
  const status = card?.querySelector('[role="status"]');
  const label = button.querySelector('.label');
  if (!code || !label) continue;
  const idle = label.innerHTML;
  let timer;
  button.hidden = false;
  button.addEventListener('click', async () => {
    let message = button.dataset.done;
    try {
      await navigator.clipboard.writeText(code.textContent.trim());
    } catch {
      // No clipboard (an old browser, or a page opened over http): select the command
      // so that Ctrl+C copies it.
      const range = document.createRange();
      range.selectNodeContents(code);
      const selection = window.getSelection();
      selection?.removeAllRanges();
      selection?.addRange(range);
      message = button.dataset.selected;
    }
    label.textContent = message;
    if (status) status.textContent = message;
    clearTimeout(timer);
    timer = setTimeout(() => {
      label.innerHTML = idle;
      if (status) status.textContent = '';
    }, 2000);
  });
}

// The theme button. hub.css keeps its place in the header but hides it; it is shown here,
// after it names its action and listens for a click, so it is never a control that does
// nothing (this script is deferred, and may be slow or fail). theme.js owns the theme: it
// applies the click and keeps the choice where the docs read it. The icon follows
// data-theme in CSS; the label names the action, so it is kept in step with the same
// attribute, whoever changes it (a click, the system theme, another tab).
const toggle = document.querySelector('#theme-toggle');
if (toggle && window.monoTheme) {
  const name = () => {
    toggle.setAttribute('aria-label', window.monoTheme.get() === 'dark' ? toggle.dataset.toLight : toggle.dataset.toDark);
  };
  name();
  toggle.addEventListener('click', () => window.monoTheme.toggle());
  new MutationObserver(name).observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });
  toggle.classList.add('ready');
}
