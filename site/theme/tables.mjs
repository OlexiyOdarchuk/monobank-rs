// Every Markdown table gets a box of its own, so that a wide one scrolls inside it and not
// the whole page. A wrapper, because `display: block` on the table itself can take the
// table's role away from screen readers. The box is written as a named, focusable region;
// MarkdownContent.astro takes that away from a box with nothing to scroll.
// A Sätteri plugin factory: one instance per file.
export function tables({ fileURL }) {
  const prefix = fileURL?.pathname.includes('/content/docs/en/') ? 'Table' : 'Таблиця';
  const seen = new Map();
  return {
    name: 'mono-tables',
    element: {
      filter: ['table'],
      visit(node, ctx) {
        ctx.wrapNode(node, {
          type: 'element',
          tagName: 'div',
          properties: tableBox(prefix, headings(node, ctx), seen),
          children: [],
        });
      },
    },
  };
}

/** The texts of the cells of the table's first row. */
function headings(node, ctx) {
  const elements = (parent) => parent.children.filter((child) => child.type === 'element');
  let row = node;
  while (row && row.tagName !== 'tr') row = elements(row)[0];
  return row ? elements(row).map((cell) => ctx.textContent(cell).trim()).filter(Boolean) : [];
}

/** Named after its columns; a second table with the same ones gets a number. */
function tableBox(prefix, columns, seen) {
  const name = columns.length ? `${prefix}: ${columns.join(', ')}` : prefix;
  const count = (seen.get(name) ?? 0) + 1;
  seen.set(name, count);
  return {
    className: ['mono-table'],
    tabIndex: 0,
    role: 'region',
    ariaLabel: count > 1 ? `${name} (${count})` : name,
  };
}
