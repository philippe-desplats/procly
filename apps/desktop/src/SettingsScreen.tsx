import { type ReactNode, useEffect, useId, useRef, useState } from "react";

import { APP_VERSION } from "./app-version";
import { FactIcon, type FactIconName } from "./FactIcon";
import {
  type DetectedApps,
  detectedApps,
  failureOf,
  loadOpenAtLogin,
  loadSettings,
  openNotificationSettings,
  saveOpenAtLogin,
  saveSettings,
  type Settings,
  setNotifyOnFailure,
} from "./settings";
import { TitleBar } from "./TitleBar";

/** The value of the pop-up entry that asks for a name to be typed. */
const OTHER = "__other__";

/** The value of the pop-up entry that clears the app. */
const NONE = "";

/**
 * The Settings screen. Every change applies at once, there is no Save button. The "General", "Notifications" and
 * "Open with" sections live here, the others come with the behaviour they set. Under them, the release of the app and
 * the one of the Daemon, `null` while doctor named none.
 */
export function SettingsScreen({
  focusEditor,
  daemonVersion,
}: {
  focusEditor: boolean;
  daemonVersion: string | null;
}) {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [apps, setApps] = useState<DetectedApps | null>(null);
  const [openAtLogin, setOpenAtLogin] = useState<boolean | null>(null);
  const [error, setError] = useState<string | null>(null);
  /** Whether the last attempt to turn "Notify on failure" on was refused, which the line below the switch says. */
  const [refused, setRefused] = useState(false);

  useEffect(() => {
    let stopped = false;
    Promise.all([loadSettings(), detectedApps(), loadOpenAtLogin()])
      .then(([loaded, detected, login]) => {
        if (!stopped) {
          setSettings(loaded);
          setApps(detected);
          setOpenAtLogin(login);
        }
      })
      .catch((reason: unknown) => {
        if (!stopped) {
          setError(failureOf(reason).message);
        }
      });
    return () => {
      stopped = true;
    };
  }, []);

  function apply(next: Settings): void {
    setSettings(next);
    setError(null);
    // The choice stays on screen when the file cannot be written: Rust holds it until the app quits.
    saveSettings(next).catch((reason: unknown) => {
      setError(failureOf(reason).message);
    });
  }

  /** Asks the system to switch Open at login, and shows the state the system ends up in, whatever was asked. */
  function switchOpenAtLogin(enabled: boolean): void {
    setError(null);
    saveOpenAtLogin(enabled)
      .then(setOpenAtLogin)
      .catch((reason: unknown) => {
        setError(failureOf(reason).message);
        loadOpenAtLogin()
          .then(setOpenAtLogin)
          .catch(() => {
            // The switch keeps what it showed, and the error above says why it did not change.
          });
      });
  }

  /**
   * Asks Rust to turn "Notify on failure" on or off. Rust asks for the permission when it is turned on, and the switch
   * shows what it ends up as, which is off when the permission was refused.
   */
  function switchNotifications(enabled: boolean): void {
    setError(null);
    setRefused(false);
    setNotifyOnFailure(enabled)
      .then((on) => {
        setSettings((current) => (current === null ? current : { ...current, notify_on_failure: on }));
        setRefused(enabled && !on);
      })
      .catch((reason: unknown) => {
        setError(failureOf(reason).message);
      });
  }

  function showNotificationSettings(): void {
    setError(null);
    openNotificationSettings().catch((reason: unknown) => {
      setError(failureOf(reason).message);
    });
  }

  return (
    <section aria-label="Settings">
      <TitleBar title="Settings" under="Changes apply at once." />
      <div className="settings">
        {error === null ? null : (
          <p role="alert" className="error">
            {error}
          </p>
        )}
        {settings === null || apps === null || openAtLogin === null ? null : (
          <section aria-labelledby="general">
            <h3 id="general" className="settings-heading">
              General
            </h3>
            <div className="settings-group">
              <SwitchRow
                icon="dock"
                label="Show in Dock while the window is open"
                help="Procly stays in the menu bar when the window is closed."
                checked={settings.show_in_dock}
                onChange={(show_in_dock) => {
                  apply({ ...settings, show_in_dock });
                }}
              />
              <SwitchRow
                icon="power"
                label="Open at login"
                checked={openAtLogin}
                onChange={switchOpenAtLogin}
              />
            </div>
          </section>
        )}
        {settings === null ? null : (
          <section aria-labelledby="notifications">
            <h3 id="notifications" className="settings-heading">
              Notifications
            </h3>
            <div className="settings-group">
              <SwitchRow
                icon="bell"
                label="Notify on failure"
                help="A banner tells you when a failure enters Needs you while Procly is in the background. macOS decides whether the banner shows: allow Procly in System Settings > Notifications."
                checked={settings.notify_on_failure}
                onChange={switchNotifications}
                extra={
                  <>
                    {refused ? (
                      <p role="alert" className="error">
                        Notifications are not allowed for Procly, so Notify on failure stays off. Allow them
                        in System Settings &gt; Notifications, then turn it on again.
                      </p>
                    ) : null}
                    <button type="button" className="button" onClick={showNotificationSettings}>
                      <FactIcon icon="external" />
                      Open notification settings
                    </button>
                  </>
                }
              />
            </div>
          </section>
        )}
        {settings === null || apps === null ? null : (
          <section aria-labelledby="open-with">
            <h3 id="open-with" className="settings-heading">
              Open with
            </h3>
            {apps.editors.length === 0 && apps.terminals.length === 0 ? (
              <p className="settings-note">
                No installed app was detected, so each field takes the name of an app as text. Outside macOS
                this is not guaranteed.
              </p>
            ) : null}
            <div className="settings-group">
              <AppField
                icon="code"
                label="Editor"
                help="Open in Editor ⌘E opens the Worktree with it."
                value={settings.editor}
                detected={apps.editors}
                allowNone
                focus={focusEditor}
                onChange={(editor) => {
                  apply({ ...settings, editor });
                }}
              />
              <AppField
                icon="terminal"
                label="Terminal"
                help="Open in Terminal ⌘T opens a window in the Worktree."
                value={settings.terminal}
                detected={apps.terminals}
                allowNone={false}
                focus={false}
                onChange={(terminal) => {
                  // A terminal cannot be none: a cleared name keeps the one in use.
                  if (terminal !== null) {
                    apply({ ...settings, terminal });
                  }
                }}
              />
            </div>
          </section>
        )}
        <p className="settings-foot">
          {`Procly ${APP_VERSION}${daemonVersion === null ? "" : ` · Daemon ${daemonVersion}`}`}
        </p>
      </div>
    </section>
  );
}

/**
 * One row of a group: the label of a setting, what it says about itself under it, and its control at the end. The
 * control is described by the text of the row, which `controlId` ties to it.
 */
function Row({
  icon,
  controlId,
  label,
  help,
  extra,
  sub = false,
  children,
}: {
  /** What the setting is about, drawn before its words. A row that belongs to the one above has none. */
  icon?: FactIconName;
  controlId: string;
  label: string;
  help?: string | undefined;
  /** What follows the text of the row in its column, such as a refusal and the button that helps with it. */
  extra?: ReactNode;
  /** A row that belongs to the one above, such as the name of an app that is typed. */
  sub?: boolean;
  children: ReactNode;
}) {
  return (
    <div className={sub ? "settings-row settings-row-sub" : "settings-row"}>
      {icon === undefined ? null : (
        <span className="settings-icon">
          <FactIcon icon={icon} />
        </span>
      )}
      <div className="settings-text">
        <label className="settings-label" htmlFor={controlId}>
          {label}
        </label>
        {help === undefined ? null : (
          <p id={helpId(controlId)} className="settings-help">
            {help}
          </p>
        )}
      </div>
      {children}
      {/* After the control, which Tab then reaches first, and on a line of its own under the text. */}
      {extra === undefined ? null : <div className="settings-extra">{extra}</div>}
    </div>
  );
}

/** The id of the text under the label of the row whose control is `controlId`. */
function helpId(controlId: string): string {
  return `${controlId}-help`;
}

/** A setting that is on or off, drawn as a checkbox that reads as a switch to a screen reader. */
function SwitchRow({
  icon,
  label,
  help,
  extra,
  checked,
  onChange,
}: {
  icon: FactIconName;
  label: string;
  help?: string;
  extra?: ReactNode;
  checked: boolean;
  onChange: (checked: boolean) => void;
}) {
  const id = useId();
  return (
    <Row icon={icon} controlId={id} label={label} help={help} extra={extra}>
      <input
        id={id}
        type="checkbox"
        role="switch"
        className="switch"
        aria-describedby={help === undefined ? undefined : helpId(id)}
        checked={checked}
        onChange={(event) => {
          onChange(event.target.checked);
        }}
      />
    </Row>
  );
}

/**
 * One app: a pop-up of the detected ones and "Other…", which takes any app name as free text. Where nothing is
 * detected, as on Linux, it is the free text alone.
 */
function AppField({
  icon,
  label,
  help,
  value,
  detected,
  allowNone,
  focus,
  onChange,
}: {
  icon: FactIconName;
  label: string;
  help: string;
  value: string | null;
  detected: string[];
  allowNone: boolean;
  focus: boolean;
  onChange: (value: string | null) => void;
}) {
  const [other, setOther] = useState(false);
  const [draft, setDraft] = useState(value ?? "");
  const popup = useRef<HTMLSelectElement>(null);
  const text = useRef<HTMLInputElement>(null);

  // The field the developer was sent to is ready to be changed.
  useEffect(() => {
    if (focus) {
      (text.current ?? popup.current)?.focus();
    }
  }, [focus]);

  const typed = detected.length === 0 || other || (value !== null && !detected.includes(value));

  function type(name: string): void {
    setDraft(name);
    if (name.trim() !== "") {
      onChange(name);
    } else if (allowNone) {
      onChange(null);
    }
  }

  const id = `${label}-app`;
  const nameId = `${id}-name`;
  const nameField = (
    <input
      id={detected.length === 0 ? id : nameId}
      ref={text}
      type="text"
      className="control"
      aria-label={`${label} app name`}
      aria-describedby={detected.length === 0 ? helpId(id) : undefined}
      placeholder="App name"
      spellCheck={false}
      value={draft}
      onChange={(event) => {
        type(event.target.value);
      }}
    />
  );

  if (detected.length === 0) {
    return (
      <Row icon={icon} controlId={id} label={label} help={help}>
        {nameField}
      </Row>
    );
  }
  return (
    <>
      <Row icon={icon} controlId={id} label={label} help={help}>
        <select
          id={id}
          ref={popup}
          className="control"
          aria-describedby={helpId(id)}
          value={typed ? OTHER : (value ?? NONE)}
          onChange={(event) => {
            const choice = event.target.value;
            if (choice === OTHER) {
              setOther(true);
              setDraft("");
              return;
            }
            setOther(false);
            onChange(choice === NONE ? null : choice);
          }}
        >
          {allowNone ? <option value={NONE}>None</option> : null}
          {detected.map((name) => (
            <option key={name} value={name}>
              {name}
            </option>
          ))}
          <option value={OTHER}>Other…</option>
        </select>
      </Row>
      {typed ? (
        <Row controlId={nameId} label={`${label} app name`} sub>
          {nameField}
        </Row>
      ) : null}
    </>
  );
}
