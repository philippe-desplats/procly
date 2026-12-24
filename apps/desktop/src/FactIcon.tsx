/** The shapes of the icons in front of a fact, on a 16 by 16 grid, as the mockup draws them. */
const ICONS = {
  branch: (
    <>
      <circle cx="4.5" cy="3.75" r="1.5" />
      <circle cx="4.5" cy="12.25" r="1.5" />
      <circle cx="11.5" cy="5.25" r="1.5" />
      <path d="M4.5 5.25v5.5M11.5 6.75c0 3-7 2-7 4" />
    </>
  ),
  folder: (
    <path d="M1.75 4.5a1.5 1.5 0 0 1 1.5-1.5h2.6l1.5 1.5h5.4a1.5 1.5 0 0 1 1.5 1.5v5.5a1.5 1.5 0 0 1-1.5 1.5h-9.5a1.5 1.5 0 0 1-1.5-1.5z" />
  ),
};

export type FactIconName = keyof typeof ICONS;

/** The icon in front of a branch or a directory. Decorative: whoever draws it names the fact in words. */
export function FactIcon({ icon }: { icon: FactIconName }) {
  return (
    <svg className="fact-icon" viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      {ICONS[icon]}
    </svg>
  );
}
