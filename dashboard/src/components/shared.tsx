import { useLocale } from "../locale";
import type { Message } from "../messages";
import { SystemSettings } from "./SystemSettings";
import {
  useEffect,
  useRef,
  useState,
  type ComponentProps,
  type ReactNode,
} from "react";
import { Failure, failureMessage, type Project } from "../api/client";
import { routes, type Page } from "../routes";
export type View = Project & {
  page: Page;
  range: { since: number; until: number };
  refresh: () => void;
};

// Keep the browser's constraint checks, but render their messages in the selected language.
const fieldNames: Record<string, Message> = {
  org: "Organization ID",
  project: "Project ID",
  token: "Identity token",
  key: "Project key",
  alias: "Model alias",
  message: "Message",
  reason: "Reason",
};
export function ValidatedForm({ children, ...props }: ComponentProps<"form">) {
  const { t } = useLocale();
  const [invalid, setInvalid] = useState<{
    field: Message;
    mismatch: boolean;
  }>();
  return (
    <form
      {...props}
      onInvalid={(event) => {
        event.preventDefault();
        const first = event.currentTarget.querySelector<
          HTMLInputElement | HTMLTextAreaElement
        >(":invalid");
        if (first) {
          first.focus();
          setInvalid({
            field: fieldNames[first.name],
            mismatch: first.validity.patternMismatch,
          });
        }
      }}
      onInput={() => setInvalid(undefined)}
    >
      {children}
      {invalid && (
        <p role="alert">
          {t(
            invalid.mismatch
              ? "Enter a valid {field}."
              : "{field} is required.",
            { field: t(invalid.field) },
          )}
        </p>
      )}
    </form>
  );
}

export function Panel<T>({
  load,
  children,
  label,
}: {
  load: () => Promise<T>;
  children: (data: T) => ReactNode;
  label: Message;
}) {
  const { t } = useLocale();
  const [data, set] = useState<T>(),
    [error, fail] = useState<Error>(),
    [attempt, retry] = useState(0);
  useEffect(() => {
    let active = true;
    load().then(
      (v) => {
        if (active) set(v);
      },
      (e) => {
        if (active) fail(e);
      },
    );
    return () => {
      active = false;
    };
  }, [attempt]);
  return (
    <section aria-label={t(label)}>
      <h2>{t(label)}</h2>
      {error ? (
        <div role="alert">
          {t(failureMessage(error))}{" "}
          <button
            onClick={() => {
              fail(undefined);
              retry(attempt + 1);
            }}
          >
            {t("Retry")}
          </button>
        </div>
      ) : data === undefined ? (
        <p role="status">{t("Loading…")}</p>
      ) : (
        children(data)
      )}
    </section>
  );
}
export async function collect<T>(
  get: (cursor: number) => Promise<{ data: T[]; next_cursor: number | null }>,
) {
  const all: T[] = [];
  let cursor: number | null = 0;
  while (cursor !== null) {
    const page: { data: T[]; next_cursor: number | null } = await get(cursor);
    all.push(...page.data);
    if (page.next_cursor !== null && page.next_cursor <= cursor)
      throw new Failure(0);
    cursor = page.next_cursor;
  }
  return all;
}
export function Grid({
  head,
  rows,
  page,
}: {
  head: (Message | "")[];
  rows: ReactNode[][];
  page: Page;
}) {
  const { t } = useLocale();
  return rows.length ? (
    <div className="scroll">
      <table>
        <thead>
          <tr>
            {head.map((x) => (
              <th key={x}>{x && t(x)}</th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((row, i) => (
            <tr key={i}>
              {row.map((v, j) => (
                <td key={j}>{v}</td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  ) : (
    <p className="empty">{t(routes[page][3])}</p>
  );
}
export function Confirm({
  label,
  impact,
  run,
  done,
}: {
  label: string;
  impact: string;
  run: (reason: string) => Promise<string | void>;
  done: () => void;
}) {
  const { t } = useLocale();
  const ref = useRef<HTMLDialogElement>(null);
  const [busy, wait] = useState(false),
    [error, fail] = useState<Message>(),
    [secret, show] = useState("");
  function close() {
    ref.current?.close();
    show("");
    fail(undefined);
    if (secret) done();
  }
  return (
    <>
      <button className="primary" onClick={() => ref.current?.showModal()}>
        {label}
      </button>
      <dialog
        aria-label={label}
        ref={ref}
        onCancel={(e) => {
          e.preventDefault();
          if (!busy) close();
        }}
      >
        {secret ? (
          <>
            <h2>{t("Save your key now")}</h2>
            <p>{t("This is the only time it will appear.")}</p>
            <code>{secret}</code>
            <button onClick={close}>{t("Saved securely")}</button>
          </>
        ) : (
          <ValidatedForm
            onSubmit={async (e) => {
              e.preventDefault();
              if (busy) return;
              wait(true);
              fail(undefined);
              const reason = String(
                new FormData(e.currentTarget).get("reason"),
              );
              try {
                const key = await run(reason);
                if (key) show(key);
                else {
                  close();
                  done();
                }
              } catch (e) {
                fail(
                  failureMessage(
                    e,
                    "Unable to confirm. Check the current state.",
                  ),
                );
              } finally {
                wait(false);
              }
            }}
          >
            <h2>{label}</h2>
            <p>{impact}</p>
            <label>
              {t("Reason")}
              <input name="reason" required maxLength={256} />
            </label>
            {error && <p role="alert">{t(error)}</p>}
            <div className="row">
              <button type="button" disabled={busy} onClick={close}>
                {t("Cancel")}
              </button>
              <button disabled={busy || !!error} className="primary">
                {t("Confirm")}
              </button>
            </div>
          </ValidatedForm>
        )}
        {error && <SystemSettings />}
      </dialog>
    </>
  );
}
