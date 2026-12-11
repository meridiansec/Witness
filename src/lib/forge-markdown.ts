export function renderForgeMarkdown(value: string): string {
  const lines = value.replace(/\r\n?|\r/g, "\n").split("\n");
  const blocks: string[] = [];
  let paragraph: string[] = [];
  let listOpen = false;
  const flushParagraph = () => {
    if (!paragraph.length) return;
    blocks.push(`<p>${renderMarkdownInline(paragraph.join("\n"))}</p>`);
    paragraph = [];
  };
  const closeList = () => {
    if (!listOpen) return;
    blocks.push("</ul>");
    listOpen = false;
  };

  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index] ?? "";
    const fence = openingFence(line);
    if (fence) {
      flushParagraph();
      closeList();
      const body: string[] = [];
      index += 1;
      while (index < lines.length && !isClosingFence(lines[index] ?? "", fence.marker)) {
        body.push(lines[index] ?? "");
        index += 1;
      }
      blocks.push(renderCodeBlock(body.join("\n"), fence.info));
      continue;
    }
    const headerCells = splitTableRow(line);
    const separatorCells = splitTableRow(lines[index + 1] ?? "");
    if (
      headerCells &&
      separatorCells &&
      !isTableSeparator(headerCells) &&
      headerCells.length === separatorCells.length &&
      isTableSeparator(separatorCells)
    ) {
      flushParagraph();
      closeList();
      const alignments = separatorCells.map(tableAlignment);
      const rows = [headerCells];
      index += 2;
      while (index < lines.length) {
        const rowLine = lines[index] ?? "";
        if (!rowLine.trim()) break;
        const row = splitTableRow(rowLine);
        if (!row || isTableSeparator(row)) break;
        rows.push(row);
        index += 1;
      }
      index -= 1;
      blocks.push(renderTable(rows, alignments));
      continue;
    }
    if (/^\s{0,3}(?:(?:-[ \t]*){3,}|(?:\*[ \t]*){3,}|(?:_[ \t]*){3,})$/.test(line)) {
      flushParagraph();
      closeList();
      blocks.push("<hr>");
      continue;
    }
    const pointer = /^\s*(?:[-*•])\s+(.+)$/.exec(line);
    if (pointer) {
      flushParagraph();
      if (!listOpen) {
        blocks.push("<ul>");
        listOpen = true;
      }
      blocks.push(`<li>${renderMarkdownInline(pointer[1])}</li>`);
    } else if (!line.trim()) {
      flushParagraph();
      closeList();
    } else {
      const heading = /^(#{1,3})\s+(.+)$/.exec(line);
      closeList();
      if (heading) {
        flushParagraph();
        const level = heading[1]?.length ?? 1;
        blocks.push(`<h${level}>${renderMarkdownInline(heading[2] ?? "")}</h${level}>`);
      } else {
        paragraph.push(line);
      }
    }
  }
  flushParagraph();
  closeList();
  return blocks.join("");
}

export function escapeMarkdownHtml(value: string): string {
  return value.replace(
    /[&<>"']/g,
    (character) =>
      ({
        "&": "&amp;",
        "<": "&lt;",
        ">": "&gt;",
        '"': "&quot;",
        "'": "&#39;",
      })[character] ?? character,
  );
}

function renderMarkdownInline(value: string): string {
  const token = /`([^`\n]+)`|\[\[artifact:([0-9a-fA-F-]{1,64})\|([^\]\n]+)\]\]|\*\*([^*\n]+)\*\*|\*([^*\n]+)\*|_([^_\n]+)_/g;
  let output = "";
  let cursor = 0;
  let match: RegExpExecArray | null;
  while ((match = token.exec(value))) {
    output += escapeMarkdownHtml(value.slice(cursor, match.index));
    if (match[1] !== undefined) output += renderInlineCode(match[1]);
    else if (match[2] !== undefined) output += `<button type="button" class="artifact-pill" data-artifact-id="${match[2]}">${escapeMarkdownHtml(match[3] ?? "")}</button>`;
    else if (match[4] !== undefined) output += `<strong>${escapeMarkdownHtml(match[4])}</strong>`;
    else output += `<em>${escapeMarkdownHtml(match[5] ?? match[6] ?? "")}</em>`;
    cursor = match.index + match[0].length;
  }
  output += escapeMarkdownHtml(value.slice(cursor));
  return output.replace(/\n/g, "<br>");
}

function openingFence(line: string): { marker: string; info: string } | null {
  const match = /^(?: {0,3})(`{3,})([^`]*)$/.exec(line);
  if (!match) return null;
  return { marker: match[1] ?? "```", info: (match[2] ?? "").trim() };
}

function isClosingFence(line: string, marker: string): boolean {
  const match = /^(?: {0,3})(`{3,})[ \t]*$/.exec(line);
  return Boolean(match && (match[1]?.length ?? 0) >= marker.length);
}

const copyCodeIcon = `<svg viewBox="0 0 24 24" fill="none" aria-hidden="true"><rect x="8" y="8" width="11" height="11" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/></svg>`;

function copyCodeButton(): string {
  return `<button type="button" class="markdown-copy" aria-label="Copy code">${copyCodeIcon}</button>`;
}

function renderInlineCode(code: string): string {
  return `<code class="markdown-inline-code">${escapeMarkdownHtml(code)}</code>`;
}

export function markdownCodeFromCopyEvent(event: Event): string | null {
  const target = event.target;
  if (!(target instanceof Element)) return null;
  const button = target.closest(".markdown-copy");
  if (button instanceof HTMLButtonElement) {
    return button.closest(".markdown-code")?.querySelector("code")?.textContent ?? "";
  }
  const inline = target.closest("code.markdown-inline-code");
  if (inline) return inline.textContent ?? "";
  return null;
}

function renderCodeBlock(code: string, info: string): string {
  const language = info.split(/\s+/)[0] ?? "";
  const safeLanguage = /^[\w.+#-]+$/.test(language) ? language : "";
  const label = safeLanguage ? `<span class="markdown-code-lang">${escapeMarkdownHtml(safeLanguage)}</span>` : "";
  return `<div class="markdown-code"><div class="markdown-code-toolbar">${label}${copyCodeButton()}</div><pre><code>${escapeMarkdownHtml(code)}</code></pre></div>`;
}

function splitTableRow(line: string): string[] | null {
  const trimmed = line.trim();
  if (!trimmed.includes("|")) return null;
  let text = trimmed;
  if (text.startsWith("|")) text = text.slice(1);
  if (text.endsWith("|")) text = text.slice(0, -1);
  const cells: string[] = [];
  let current = "";
  for (let index = 0; index < text.length; index += 1) {
    if (text[index] === "\\" && text[index + 1] === "|") {
      current += "|";
      index += 1;
    } else if (text[index] === "|") {
      cells.push(current.trim());
      current = "";
    } else {
      current += text[index];
    }
  }
  cells.push(current.trim());
  return cells.length >= 2 ? cells : null;
}

function isTableSeparator(cells: string[]): boolean {
  return cells.every((cell) => /^:?-{3,}:?$/.test(cell));
}

function tableAlignment(cell: string): string {
  const left = cell.startsWith(":");
  const right = cell.endsWith(":");
  if (left && right) return "center";
  if (right) return "right";
  return "left";
}

function renderTable(rows: string[][], alignments: string[]): string {
  const width = alignments.length;
  const cells = (row: string[], tag: "th" | "td") =>
    Array.from({ length: width }, (_, index) => {
      const align = alignments[index] ?? "left";
      return `<${tag} style="text-align:${align}">${renderMarkdownInline(row[index] ?? "")}</${tag}>`;
    }).join("");
  const head = `<tr>${cells(rows[0] ?? [], "th")}</tr>`;
  const body = rows
    .slice(1)
    .map((row) => `<tr>${cells(row, "td")}</tr>`)
    .join("");
  return `<div class="markdown-table"><table><thead>${head}</thead>${body ? `<tbody>${body}</tbody>` : ""}</table></div>`;
}
