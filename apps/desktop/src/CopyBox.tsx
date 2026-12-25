import { useCopy } from "./Toast";

/**
 * A command to copy: the box shows exactly what the Copy button puts on the clipboard, and keeps the line breaks of a
 * text that spans lines. Every copy box of the app is this one, in one style. `action` names what is copied, on a button
 * that stands where "Copy" alone would not say it.
 */
export function CopyBox({ text, action = "Copy" }: { text: string; action?: string }) {
  const copy = useCopy();
  return (
    <div className="copybox">
      <code className="mono">{text}</code>
      <button
        type="button"
        className="copybox-button"
        onClick={() => {
          copy(text, "Copied the command");
        }}
      >
        {action}
      </button>
    </div>
  );
}
