/** The icons of the tools of the drawer, as the mockup draws them, on a 16 by 16 grid. */
const ICONS = {
  refresh: ["M13.25 8a5.25 5.25 0 1 1-1.55-3.7", "M12.25 1.75v3h-3"],
  find: ["M2.75 7a4.25 4.25 0 1 0 8.5 0a4.25 4.25 0 1 0-8.5 0", "m10.25 10.25 3.25 3.25"],
  wrap: ["M2.5 4h11M2.5 8h9a2 2 0 0 1 0 4H8.5", "m10 10.5-1.5 1.5 1.5 1.5M2.5 12h3"],
  follow: ["M8 2.5v8M4.75 7.5 8 10.75l3.25-3.25M3.5 13.5h9"],
  copy: [
    "M7 5.25h4.5a1.75 1.75 0 0 1 1.75 1.75v4.5a1.75 1.75 0 0 1-1.75 1.75H7a1.75 1.75 0 0 1-1.75-1.75V7A1.75 1.75 0 0 1 7 5.25",
    "M10.75 5.25v-1a1.5 1.5 0 0 0-1.5-1.5h-5a1.5 1.5 0 0 0-1.5 1.5v5a1.5 1.5 0 0 0 1.5 1.5h1",
  ],
  show: ["m4.5 9.75 3.5-3.5 3.5 3.5"],
  hide: ["m4.5 6.25 3.5 3.5 3.5-3.5"],
};

/**
 * A tool of the bar of the drawer, drawn as an icon so that the tabs keep the room. `label` is its accessible name and,
 * unless `title` says more, its tooltip.
 */
export function ToolButton({
  icon,
  label,
  title = label,
  onClick,
  ...state
}: {
  icon: keyof typeof ICONS;
  label: string;
  title?: string;
  onClick: () => void;
  "aria-pressed"?: boolean;
  "aria-expanded"?: boolean;
  /** Whether a tool whose name changes with its state is on. */
  "data-on"?: boolean;
}) {
  return (
    <button type="button" className="tool" aria-label={label} title={title} onClick={onClick} {...state}>
      <svg viewBox="0 0 16 16" aria-hidden="true">
        {ICONS[icon].map((path) => (
          <path key={path} d={path} />
        ))}
      </svg>
    </button>
  );
}
