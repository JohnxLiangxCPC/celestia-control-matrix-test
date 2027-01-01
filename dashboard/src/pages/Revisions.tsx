import { useLocale } from "../locale";
import type { Message } from "../messages";
import { useState } from "react";
import { base, failureMessage, read, type Result } from "../api/client";
import { Confirm, Grid, Panel, collect, type View } from "../components/shared";

type Current = Result<"getProjectsProjectCurrent">;
export function Editor({
  draft,
  revision,
  view,
  initial,
}: { view: View; initial?: Current["draft"] } & Current) {
  const { api, path, refresh, session } = view;
  const { t } = useLocale();
  const [text, set] = useState(JSON.stringify(initial ?? draft, null, 2)),
    [valid, mark] = useState(""),
    [message, show] = useState<Message>();
  let parsed: Current["draft"] | undefined;
  try {
    const value = JSON.parse(text);
    if (value && typeof value === "object" && !Array.isArray(value))
      parsed = value;
  } catch {
    /* Invalid edits are never submitted. */
  }
  const params = {
    path: { ...path, revision: revision + 1 },
    header: { "If-Match": '"' + revision + '"' },
  };
  return (
    <>
      <label className="draft-file">
        {t("Load local draft")}
        <input
          type="file"
          accept=".json,application/json"
          onChange={async (e) => {
            const file = e.currentTarget.files?.[0];
            e.currentTarget.value = "";
            if (!file) return;
            mark("");
            try {
              if (file.size > 256 * 1024) throw Error();
              const imported = JSON.parse(await file.text());
              if (
                imported?.scope?.org_id !== path.org ||
                imported.scope.project_id !== path.project ||
                !Array.isArray(imported.tools) ||
                !Array.isArray(imported.policies) ||
                !imported.routes ||
                !imported.providers ||
                !Array.isArray(imported.nodes)
              )
                throw Error();
              set(JSON.stringify(imported, null, 2));
              show("Local draft loaded. Review changes before validation.");
            } catch {
              show("Choose a draft JSON file for this project up to 256 KiB.");
            }
          }}
        />
      </label>
      <label>
        {t("Draft JSON")}
        <textarea
          rows={9}
          value={text}
          spellCheck={false}
          onChange={(e) => {
            set(e.target.value);
            mark("");
            show(undefined);
          }}
        />
      </label>
      {parsed ? (
        <details>
          <summary>
            {t("Changes from revision {revision}", { revision })}
          </summary>
          {Array.from(
            new Set([...Object.keys(parsed), ...Object.keys(draft)]),
          ).map((key) =>
            JSON.stringify(parsed[key]) !== JSON.stringify(draft[key]) ? (
              <pre key={key}>
                {key +
                  "\n− " +
                  JSON.stringify(draft[key]) +
                  "\n+ " +
                  JSON.stringify(parsed[key])}
              </pre>
            ) : null,
          )}
        </details>
      ) : (
        <p role="alert">{t("Enter a JSON object.")}</p>
      )}
      <div className="row">
        <button
          disabled={!parsed}
          onClick={async () => {
            try {
              const result = await read(
                api.POST(`${base}/revisions/{revision}/validate`, {
                  params,
                  body: {
                    draft: parsed!,
                    reason: "Review draft",
                    confirm: false,
                  },
                }),
              );
              if (result.valid) {
                mark(text);
                show("Validated");
              } else {
                mark("");
                show(
                  "Draft validation failed. Review the changes and try again.",
                );
              }
            } catch (e) {
              mark("");
              show(failureMessage(e));
            }
          }}
        >
          {t("Validate draft")}
        </button>
        <output>{message && t(message)}</output>
        {parsed && valid === text && (
          <Confirm
            label={t("Publish")}
            impact={t(
              "Replace revision {revision} for {project} on all targeted nodes.",
              { revision, project: session.name },
            )}
            done={refresh}
            run={async (reason) => {
              await read(
                api.POST(`${base}/revisions/{revision}/publish`, {
                  params,
                  body: { draft: parsed, reason, confirm: true },
                }),
              );
            }}
          />
        )}
      </div>
    </>
  );
}
function Status({
  view: { api, path },
  revision,
}: {
  view: View;
  revision: number;
}) {
  const { t, diagnostic } = useLocale();
  const [open, toggle] = useState(false);
  return (
    <details onToggle={(e) => toggle(e.currentTarget.open)}>
      <summary>{t("Node status")}</summary>
      {open && (
        <Panel
          label="Acknowledgements"
          load={() =>
            read(
              api.GET(`${base}/revisions/{revision}/status`, {
                params: { path: { ...path, revision } },
              }),
            )
          }
        >
          {(s) => (
            <>
              <b>
                {t(
                  s.applied &&
                    s.nodes.length &&
                    s.nodes.every((n) => n.accepted === true)
                    ? "Applied"
                    : "Incomplete",
                )}
              </b>
              {s.nodes.map((n) => (
                <p key={String(n.node)}>
                  {String(n.node)} · {n.accepted ? "ACK" : "NACK"}{" "}
                  {diagnostic(String(n.reason ?? ""))}
                </p>
              ))}
            </>
          )}
        </Panel>
      )}
    </details>
  );
}
export function Revisions(view: View) {
  const { t, date } = useLocale();
  const { session, api, path, page, range, refresh } = view;
  function history(latest?: number) {
    return (
      <Panel
        label="Publication history"
        load={() =>
          collect((cursor) =>
            read(
              api.GET(`${base}/revisions`, {
                params: { path, query: { ...range, cursor } },
              }),
            ),
          )
        }
      >
        {(list) => (
          <Grid
            page={page}
            head={["Version", "Published", "Rollout", ""]}
            rows={list.toReversed().map((r) => [
              "v" + r.id,
              date(r.created_at),
              <Status view={view} revision={r.id} />,
              latest !== undefined && latest > r.id && (
                <Confirm
                  label={t("Roll back to v{revision}", { revision: r.id })}
                  impact={t(
                    "Publish v{revision} as a new revision in {project}. Revoked keys remain disabled.",
                    { revision: r.id, project: session.name },
                  )}
                  done={refresh}
                  run={async (reason) => {
                    await read(
                      api.POST(`${base}/revisions/{revision}/rollback`, {
                        params: {
                          path: { ...path, revision: r.id },
                          header: { "If-Match": '"' + latest + '"' },
                        },
                        body: { reason, confirm: true },
                      }),
                    );
                  }}
                />
              ),
            ])}
          />
        )}
      </Panel>
    );
  }
  return session.permissions.includes("Publish") ? (
    <Panel
      label="Configuration"
      load={() => read(api.GET(`${base}/current`, { params: { path } }))}
    >
      {(r) => (
        <>
          <Editor view={view} {...r} />
          {history(r.revision)}
        </>
      )}
    </Panel>
  ) : (
    history()
  );
}
