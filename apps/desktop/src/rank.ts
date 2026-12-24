/** Under this many characters typed, a destructive entry never comes first. */
const HELD_BACK = 4;

/** What a word starts after, in a label. */
const BETWEEN_WORDS = /[\s\-:./]/;

/** How well a label answers a query, and which of its letters answer it. */
interface Match {
  score: number;
  letters: number[];
}

/**
 * The match of `query` in `label`, `null` when its letters are not all there in order. A run of letters beats letters
 * spread over the label, a word start beats the middle of a word, and a short label beats a long one.
 */
function matchOf(query: string, label: string): Match | null {
  const wanted = query.toLowerCase().trim();
  const read = label.toLowerCase();
  const startsWord = (at: number): boolean => at === 0 || BETWEEN_WORDS.test(read.charAt(at - 1));
  const length = label.length * 0.05;
  const at = read.indexOf(wanted);
  if (at >= 0) {
    const place = at === 0 ? 40 : startsWord(at) ? 20 : 0;
    return { score: 100 + place - length, letters: Array.from({ length: wanted.length }, (_, i) => at + i) };
  }
  const left = wanted.replaceAll(/\s+/g, "");
  const letters: number[] = [];
  let score = 0;
  for (let i = 0; i < read.length && letters.length < left.length; i += 1) {
    if (read[i] === left[letters.length]) {
      score += startsWord(i) ? 6 : letters.at(-1) === i - 1 ? 4 : 1;
      if (letters.length === 0 && !startsWord(i)) {
        score -= 3;
      }
      letters.push(i);
    }
  }
  return letters.length < left.length ? null : { score: score - length, letters };
}

/** An entry that answers a query, with the letters of its label that do. */
export interface Ranked<Entry> {
  entry: Entry;
  letters: number[];
  /** Whether what is typed does not ask for this destructive entry, which Enter must then not reach by itself. */
  held: boolean;
}

/**
 * The entries that answer `query`, best first. A destructive entry is `held` and comes after every other while fewer
 * than 4 characters are typed, and whenever its label does not hold them side by side. It is listed even when nothing
 * else answers.
 */
export function rank<Entry extends { label: string; destructive?: boolean }>(
  query: string,
  entries: Entry[],
): Ranked<Entry>[] {
  const short = query.replaceAll(/\s+/g, "").length < HELD_BACK;
  const typed = query.toLowerCase().trim();
  const back = (entry: Entry): number =>
    entry.destructive === true && (short || !entry.label.toLowerCase().includes(typed)) ? 1 : 0;
  return entries
    .flatMap((entry) => {
      const match = matchOf(query, entry.label);
      return match === null ? [] : [{ entry, ...match }];
    })
    .toSorted((a, b) => back(a.entry) - back(b.entry) || b.score - a.score)
    .map(({ entry, letters }) => ({ entry, letters, held: back(entry) === 1 }));
}
