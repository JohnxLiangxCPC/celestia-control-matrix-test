import { useEffect, useRef, useState, type ReactNode } from "react";
import { Failure, type Project } from "../api/client";
import { routes, type Page } from "../routes";
export type View = Project & {
  page: Page;
  range: { since: number; until: number };
  refresh: () => void;
};

export function Panel<T>({
  load,
  children,
  label,
}: {
  load: () => Promise<T>;
  children: (data: T) => ReactNode;
  label: string;
}) {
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
    <section aria-label={label}>
      <h2>{label}</h2>
      {error ? (
        <div role="alert">
          {error.message}{" "}
          <button
            onClick={() => {
              fail(undefined);
              retry(attempt + 1);
            }}
          >
            Retry
          </button>
        </div>
      ) : data === undefined ? (
        <p role="status">Loading…</p>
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
  head: string[];
  rows: ReactNode[][];
  page: Page;
}) {
  return rows.length ? (
    <div className="scroll">
      <table>
        <thead>
          <tr>
            {head.map((x) => (
              <th key={x}>{x}</th>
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
    <p className="empty">{routes[page][3]}</p>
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
  const ref = useRef<HTMLDialogElement>(null);
  const [busy, wait] = useState(false),
    [error, fail] = useState(""),
    [secret, show] = useState("");
  function close() {
    ref.current?.close();
    show("");
    fail("");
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
            <h2>Save your key now</h2>
            <p>This is the only time it will appear.</p>
            <code>{secret}</code>
            <button onClick={close}>Saved securely</button>
          </>
        ) : (
          <form
            onSubmit={async (e) => {
              e.preventDefault();
              if (busy) return;
              wait(true);
              fail("");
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
                  e instanceof Failure
                    ? e.message
                    : "Unable to confirm. Check the current state.",
                );
              } finally {
                wait(false);
              }
            }}
          >
            <h2>{label}</h2>
            <p>{impact}</p>
            <label>
              Reason
              <input name="reason" required maxLength={256} />
            </label>
            {error && <p role="alert">{error}</p>}
            <div className="row">
              <button type="button" disabled={busy} onClick={close}>
                Cancel
              </button>
              <button disabled={busy || !!error} className="primary">
                Confirm
              </button>
            </div>
          </form>
        )}
      </dialog>
    </>
  );
}
export const date = (s: string) => new Date(s).toLocaleString();
