export const HEX_BYTES_PER_ROW = 16;

export const HEX_MAX_SCROLL_HEIGHT = 15_000_000;

const HEX_BYTE = Array.from({ length: 256 }, (_, value) => value.toString(16).padStart(2, "0"));

export function hexByte(value: number): string {
  return HEX_BYTE[value & 0xff];
}

export function hexRowCount(length: number): number {
  return Math.ceil(Math.max(0, length) / HEX_BYTES_PER_ROW);
}

export function hexOffset(offset: number): string {
  return offset.toString(16).padStart(8, "0");
}

export type HexRow = {
  index: number;
  offset: number;
  hex: string[];
  ascii: string;
};

export function hexRow(bytes: Uint8Array, index: number): HexRow {
  const offset = index * HEX_BYTES_PER_ROW;
  const end = Math.min(bytes.length, offset + HEX_BYTES_PER_ROW);
  const hex: string[] = [];
  let ascii = "";
  for (let at = offset; at < end; at += 1) {
    const value = bytes[at];
    hex.push(HEX_BYTE[value]);
    ascii += value >= 32 && value < 127 ? String.fromCharCode(value) : ".";
  }
  return { index, offset, hex, ascii };
}

export function hexRows(bytes: Uint8Array, start: number, end: number): HexRow[] {
  const last = Math.min(end, hexRowCount(bytes.length));
  const rows: HexRow[] = [];
  for (let index = Math.max(0, start); index < last; index += 1) rows.push(hexRow(bytes, index));
  return rows;
}

export type HexViewport = {
  scrollTop: number;
  viewportHeight: number;
  rowHeight: number;
  rowCount: number;
  overscan?: number;
  maxHeight?: number;
};

export type HexWindow = {
  spacerHeight: number;
  start: number;
  end: number;
  offsetY: number;
  topRow: number;
  scaled: boolean;
};

function scrollGeometry({ viewportHeight, rowHeight, rowCount, maxHeight = HEX_MAX_SCROLL_HEIGHT }: HexViewport) {
  const total = rowCount * rowHeight;
  const scaled = total > maxHeight;
  const spacerHeight = scaled ? maxHeight : total;
  const scrollable = Math.max(0, spacerHeight - viewportHeight);
  const pageRows = viewportHeight / rowHeight;
  const maxTopRow = Math.max(0, rowCount - pageRows);
  return { scaled, spacerHeight, scrollable, pageRows, maxTopRow };
}

export function hexTopRow(viewport: HexViewport): number {
  const { scaled, scrollable, maxTopRow } = scrollGeometry(viewport);
  if (!scaled) return Math.min(maxTopRow, Math.max(0, viewport.scrollTop / viewport.rowHeight));
  if (scrollable <= 0) return 0;
  return (Math.min(scrollable, Math.max(0, viewport.scrollTop)) / scrollable) * maxTopRow;
}

export function hexScrollTopForTopRow(topRow: number, viewport: HexViewport): number {
  const { scaled, scrollable, maxTopRow } = scrollGeometry(viewport);
  const row = Math.min(maxTopRow, Math.max(0, topRow));
  if (!scaled) return row * viewport.rowHeight;
  return maxTopRow > 0 ? (row / maxTopRow) * scrollable : 0;
}

export function hexWindow(viewport: HexViewport): HexWindow {
  const overscan = viewport.overscan ?? 6;
  const { scaled, spacerHeight, pageRows } = scrollGeometry(viewport);
  const topRow = hexTopRow(viewport);
  const first = Math.floor(topRow);
  const start = Math.max(0, first - overscan);
  const end = Math.min(viewport.rowCount, Math.ceil(topRow + pageRows) + overscan);
  const offsetY = scaled
    ? Math.max(0, viewport.scrollTop) - (topRow - start) * viewport.rowHeight
    : start * viewport.rowHeight;
  return { spacerHeight, start, end, offsetY, topRow, scaled };
}

export function hexScrollTopToReveal(row: number, viewport: HexViewport): number | null {
  const { pageRows } = scrollGeometry(viewport);
  const topRow = hexTopRow(viewport);
  if (row < topRow) return hexScrollTopForTopRow(row, viewport);
  if (row + 1 > topRow + pageRows) return hexScrollTopForTopRow(row + 1 - pageRows, viewport);
  return null;
}

export type HexRange = { start: number; end: number };

export function hexSelectionRange(anchor: number | null, focus: number | null, length: number): HexRange | null {
  if (anchor === null || focus === null || length <= 0) return null;
  const last = length - 1;
  const start = Math.min(last, Math.max(0, Math.min(anchor, focus)));
  const end = Math.min(last, Math.max(0, Math.max(anchor, focus)));
  return { start, end };
}

export function formatHexRange(bytes: Uint8Array, range: HexRange): string {
  const chunks: string[] = [];
  const chunkSize = 64 * 1024;
  for (let from = range.start; from <= range.end; from += chunkSize) {
    const to = Math.min(range.end + 1, from + chunkSize);
    let text = "";
    for (let at = from; at < to; at += 1) text += at === range.start ? HEX_BYTE[bytes[at]] : ` ${HEX_BYTE[bytes[at]]}`;
    chunks.push(text);
  }
  return chunks.join("");
}

export function moveHexCursor(
  cursor: number,
  key: string,
  length: number,
  pageRows: number,
  toEdge = false,
): number | null {
  if (length <= 0) return null;
  const last = length - 1;
  const page = Math.max(1, Math.floor(pageRows)) * HEX_BYTES_PER_ROW;
  const rowStart = cursor - (cursor % HEX_BYTES_PER_ROW);
  let next: number;
  switch (key) {
    case "ArrowLeft": next = cursor - 1; break;
    case "ArrowRight": next = cursor + 1; break;
    case "ArrowUp": next = cursor - HEX_BYTES_PER_ROW; break;
    case "ArrowDown": next = cursor + HEX_BYTES_PER_ROW; break;
    case "PageUp": next = cursor - page; break;
    case "PageDown": next = cursor + page; break;
    case "Home": next = toEdge ? 0 : rowStart; break;
    case "End": next = toEdge ? last : rowStart + HEX_BYTES_PER_ROW - 1; break;
    default: return null;
  }
  if ((key === "ArrowUp" || key === "PageUp") && next < 0) next = cursor % HEX_BYTES_PER_ROW;
  if ((key === "ArrowDown" || key === "PageDown") && next > last) {
    const lastRowStart = last - (last % HEX_BYTES_PER_ROW);
    next = Math.min(last, lastRowStart + (cursor % HEX_BYTES_PER_ROW));
  }
  return Math.min(last, Math.max(0, next));
}
