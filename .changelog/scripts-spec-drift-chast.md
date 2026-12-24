- spec-drift pins the Покупка частинами pages of the docs portal
  (monobank.ua/api-docs/chast) page by page, as it does the acquiring pages, and saves
  their text in `specs/chast-portal/`. CI's endpoints job now fails on a link to an
  acquiring or chast portal page that is not pinned (in the crates, the site, the skill,
  the plans and the top-level documents).
