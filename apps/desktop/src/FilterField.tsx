import { useFilter } from "./filter";

/** What a screen draws in place of its lists when its filter keeps nothing. */
export function NoMatch() {
  const { query, leave } = useFilter();
  return (
    <div className="no-match">
      <p role="status">
        Nothing on this screen matches "<span className="mono">{query}</span>".
      </p>
      <button type="button" className="button" onClick={leave}>
        Clear filter<kbd>esc</kbd>
      </button>
    </div>
  );
}

/** The field of the title line that filters the screen on show by name, Worktree or port. */
export function FilterField() {
  const filter = useFilter();
  return (
    <div className="filter-field">
      <input
        ref={filter.field}
        type="text"
        aria-label="Filter this screen"
        placeholder="Filter by name, Worktree or port"
        autoComplete="off"
        spellCheck={false}
        value={filter.text}
        onChange={(event) => {
          filter.write(event.target.value);
        }}
        onFocus={(event) => {
          // The buttons of the field are no place to go back to.
          const from = event.relatedTarget;
          if (!event.currentTarget.parentElement?.contains(from)) {
            filter.cameFrom(from);
          }
        }}
        onKeyDown={(event) => {
          if (event.key === "ArrowDown") {
            event.preventDefault();
            filter.enterList();
          }
        }}
      />
      {filter.text === "" ? null : (
        <button
          type="button"
          className="filter-clear"
          aria-label="Clear the filter"
          onClick={() => {
            filter.write("");
            filter.field.current?.focus();
          }}
        >
          ×
        </button>
      )}
    </div>
  );
}
