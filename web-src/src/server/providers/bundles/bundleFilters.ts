import { arrayMove } from "@dnd-kit/sortable";

// The server expects a complete order. Filtered-out bundles keep their slots.
export function moveVisibleBundle<T extends { id: string }>(
  bundles: T[],
  visible: T[],
  from: number,
  to: number,
): T[] {
  const moved = arrayMove(visible, from, to);
  if (visible.length === bundles.length) return moved;
  const ids = new Set(visible.map(bundle => bundle.id));
  let next = 0;
  return bundles.map(bundle => ids.has(bundle.id) ? moved[next++] : bundle);
}
