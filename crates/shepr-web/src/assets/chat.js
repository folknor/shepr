// The Rust renderer supplies styled spans, link targets, list markers and
// copy text. Browser nodes never interpret transcript text as markup.
function spans(parent, parts) {
  for (const part of parts) {
    let node = document.createTextNode(part.text);
    for (const tag of ['code', 'strong', 'em', 's', 'a']) {
      if (!({code:part.code,strong:part.bold,em:part.italic,s:part.strike,a:part.href})[tag]) continue;
      const wrap = document.createElement(tag);
      if (tag === 'a') {
        wrap.href = part.href;
        wrap.target = '_blank';
        wrap.rel = 'noopener noreferrer';
      }
      wrap.append(node);
      node = wrap;
    }
    parent.append(node);
  }
}

export function render(doc, copy = false) {
  const body = document.createElement('div');
  body.className = 'markdown';
  for (const b of doc.blocks) {
    const tag = b.rule ? 'hr' : b.code ? 'pre' : b.heading ? 'h' + b.heading : 'div';
    const row = document.createElement(tag);
    row.style.marginInlineStart = Math.min(b.depth + b.quotes, 6) + 'em';
    if (b.quotes) row.className = 'quoted';
    spans(row, b.text);
    if (b.table.length) {
      const scroller = document.createElement('div');
      scroller.className = 'scroll-table';
      const table = document.createElement('table');
      for (const cells of b.table) {
        const tr = table.insertRow();
        for (const cell of cells) {
          const td = document.createElement(tr.rowIndex ? 'td' : 'th');
          spans(td, cell);
          tr.append(td);
        }
      }
      scroller.append(table);
      row.append(scroller);
    }
    body.append(row);
  }
  if (copy && navigator.clipboard) {
    const button = document.createElement('button');
    button.textContent = 'Copy reply';
    button.onclick = async () => {
      try {
        await navigator.clipboard.writeText(doc.plain);
        button.textContent = 'Copied';
      } catch { button.textContent = 'Copy failed'; }
      setTimeout(() => { button.textContent = 'Copy reply'; }, 1800);
    };
    body.append(button);
  }
  return body;
}
