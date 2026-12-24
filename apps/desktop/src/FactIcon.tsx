/** The shapes of the line icons of the window, on a 16 by 16 grid, as the mockup draws them. */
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
  lease: (
    <>
      <path d="M5.5 2.5v3M10.5 2.5v3" />
      <path d="M3.75 5.5h8.5v2a4.25 4.25 0 0 1-8.5 0z" />
      <path d="M8 11.75v2" />
    </>
  ),
  database: (
    <>
      <ellipse cx="8" cy="3.75" rx="5" ry="1.75" />
      <path d="M3 3.75v8.5c0 .97 2.24 1.75 5 1.75s5-.78 5-1.75v-8.5" />
      <path d="M3 8c0 .97 2.24 1.75 5 1.75S13 8.97 13 8" />
    </>
  ),
  volume: (
    <>
      <rect x="2.25" y="3.25" width="11.5" height="9.5" rx="2" />
      <path d="M2.25 9.25h11.5M11 11h.01" />
    </>
  ),
  container: (
    <>
      <rect x="1.75" y="4.25" width="12.5" height="7.5" rx="1.5" />
      <path d="M5 4.25v7.5M8 4.25v7.5M11 4.25v7.5" />
    </>
  ),
  dock: (
    <>
      <rect x="1.75" y="2.75" width="12.5" height="10.5" rx="2" />
      <path d="M4.75 10.5h6.5" />
    </>
  ),
  power: (
    <>
      <path d="M8 1.75v5.5" />
      <path d="M4.6 3.9a5 5 0 1 0 6.8 0" />
    </>
  ),
  bell: (
    <>
      <path d="M4 11.25V7a4 4 0 0 1 8 0v4.25l1.25 1.25H2.75z" />
      <path d="M6.5 14h3" />
    </>
  ),
  code: <path d="m5.5 4.5-3.5 3.5 3.5 3.5M10.5 4.5l3.5 3.5-3.5 3.5" />,
  terminal: (
    <>
      <rect x="1.75" y="2.75" width="12.5" height="10.5" rx="2" />
      <path d="m4.75 6.25 2 1.75-2 1.75M8.5 10h2.75" />
    </>
  ),
  refresh: (
    <>
      <path d="M13.25 8a5.25 5.25 0 1 1-1.55-3.7" />
      <path d="M12.25 1.75v3h-3" />
    </>
  ),
  eye: (
    <>
      <path d="M1.75 8s2.25-4.25 6.25-4.25S14.25 8 14.25 8 12 12.25 8 12.25 1.75 8 1.75 8z" />
      <circle cx="8" cy="8" r="1.75" />
    </>
  ),
  agent: (
    <>
      <rect x="2.75" y="4.25" width="10.5" height="8" rx="2.25" />
      <path d="M8 4.25v-2M6 8.25v.5M10 8.25v.5M1 7.75v2M15 7.75v2" />
    </>
  ),
  chevron: <path d="m4.5 6.25 3.5 3.5 3.5-3.5" />,
  check: <path d="m3.25 8.5 3 3 6.5-7" />,
  external: (
    <>
      <path d="M9.25 2.75h4v4M13.25 2.75 7.5 8.5" />
      <path d="M11.75 9.5v2.25a1.5 1.5 0 0 1-1.5 1.5h-6a1.5 1.5 0 0 1-1.5-1.5v-6a1.5 1.5 0 0 1 1.5-1.5H6.5" />
    </>
  ),
  play: <path d="M5.25 3.4v9.2a.6.6 0 0 0 .9.5l7-4.6a.6.6 0 0 0 0-1L6.15 2.9a.6.6 0 0 0-.9.5z" />,
  restart: (
    <>
      <path d="M2.75 8a5.25 5.25 0 1 0 1.55-3.7" />
      <path d="M3.75 1.75v3h3" />
    </>
  ),
};

export type FactIconName = keyof typeof ICONS;

/** A line icon, in front of a fact or of a row. Decorative: whoever draws it says in words what it stands for. */
export function FactIcon({ icon }: { icon: FactIconName }) {
  return (
    <svg className="fact-icon" data-icon={icon} viewBox="0 0 16 16" aria-hidden="true" focusable="false">
      {ICONS[icon]}
    </svg>
  );
}
