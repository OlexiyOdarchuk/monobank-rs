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
