import { useId, type ReactNode } from "react";

/** A section of a screen: its heading, what it says about what it holds, an action at the end, then what it holds. */
export function Section({
  title,
  label,
  badges,
  meta,
  action,
  className,
  children,
}: {
  title: string;
  /** The name of the region, when it is not the heading. */
  label?: string;
  badges?: ReactNode;
  meta?: string;
  action?: ReactNode;
  className?: string;
  children: ReactNode;
}) {
  const heading = useId();
  return (
    <section
      className={className === undefined ? "section" : `section ${className}`}
      aria-label={label}
      aria-labelledby={label === undefined ? heading : undefined}
    >
      <header className="section-head">
        <h3 id={heading} className="section-title">
          {title}
        </h3>
        {badges}
        {meta === undefined ? null : <span className="section-meta">{meta}</span>}
        {action === undefined ? null : <span className="section-action">{action}</span>}
      </header>
      {children}
    </section>
  );
}
