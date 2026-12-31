/** A song sent to a position that is counted without it, as the backend expects. */
export interface Move {
  id: number;
  index: number;
}

/** The order after dragging a song to the place of another one. */
export function moved(order: readonly number[], id: number, to: number): number[] {
  const others = order.filter((other) => other !== id);
  return others.toSpliced(to, 0, id);
}

export function swapped(order: readonly number[], first: number, second: number): number[] {
  return order.map((id) => (id === first ? second : id === second ? first : id));
}

/**
 * Moves that take the show to `wanted`. `all` also has the songs still being prepared, which are not
 * on the screen: they stay after the same song. Songs that no longer exist are ignored.
 */
export function movesTo(all: readonly number[], wanted: readonly number[]): Move[] {
  const kept = wanted.filter((id) => all.includes(id));
  const moves: Move[] = [];
  let order = [...all];
  for (const [place, id] of kept.entries()) {
    const shown = order.filter((other) => kept.includes(other));
    const here = shown[place];
    if (here === undefined || here === id) {
      continue;
    }
    // Everything before `here` is already in place, so the song comes from after it.
    const index = order.indexOf(here);
    moves.push({ id, index });
    order = moved(order, id, index);
  }
  // One song dragged down would otherwise be all the others going up.
  const [first, ...others] = kept.filter((id, place) => {
    const without = (list: readonly number[]) => list.filter((other) => other !== id).join();
    const shown = all.filter((other) => kept.includes(other));
    return shown[place] !== id && without(shown) === without(kept);
  });
  if (moves.length > 1 && first !== undefined && others.length === 0) {
    const rest = all.filter((other) => other !== first);
    const after = kept[kept.indexOf(first) + 1];
    return [{ id: first, index: after === undefined ? rest.length : rest.indexOf(after) }];
  }
  return moves;
}
