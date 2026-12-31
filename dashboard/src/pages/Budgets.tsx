import { useLocale } from "../locale";
import { useState } from "react";
import { base, read, type Result } from "../api/client";
import { Confirm, Grid, Panel, collect, type View } from "../components/shared";

type Window = Result<"getProjectsProjectBalances">["data"][number];

function Editor({
  item,
  view,
  done,
}: {
  item: Window;
  view: View;
  done: () => void;
}) {
  const { t, date } = useLocale();
  const percents = (values: number[]) =>
    values.map((n) => n + "%").join(", ") || t("None");
  const [text, set] = useState(item.thresholds.join(", "));
  const entries = text.trim() ? text.split(",").map((n) => n.trim()) : [];
  const thresholds = entries.map(Number).sort((a, b) => a - b);
  const valid =
    entries.length <= 10 &&
    entries.every((t) => /^(?:[1-9]\d?|100)$/.test(t)) &&
    new Set(thresholds).size === entries.length;
  if (!view.session.permissions.includes("Budgets"))
    return <span>{percents(item.thresholds)}</span>;
  return (
    <details>
      <summary>
        {t("Edit alerts")} · {percents(item.thresholds)}
      </summary>
      <label>
        {t("Thresholds (%)")}
        <input
          value={text}
          onChange={(e) => set(e.target.value)}
          placeholder="80, 95"
        />
      </label>
      <p>
        {t(
          "Use up to ten different whole percentages, separated by commas. Clear to disable.",
        )}
      </p>
      {valid ? (
        <Confirm
          label={t("Save thresholds")}
          impact={t(
            "Alerts for {currency} starting {date} will use {thresholds}. The spending limit stays the same.",
            {
              currency: item.currency,
              date: date(item.starts_at),
              thresholds: percents(thresholds),
            },
          )}
          run={async (reason) => {
            await read(
              view.api.PATCH(`${base}/balances/{id}/warnings`, {
                params: {
                  path: { ...view.path, id: item.id },
                  header: { "If-Match": '"' + item.warning_version + '"' },
                },
                body: { reason, confirm: true, thresholds },
              }),
            );
          }}
          done={done}
        />
      ) : (
        <p role="alert">{t("Choose distinct values from 1 to 100.")}</p>
      )}
    </details>
  );
}

export function Budgets(view: View) {
  const { t, date } = useLocale();
  const { api, path, range, page } = view;
  const [revision, set] = useState(0);
  return (
    <>
      {revision > 0 && <p role="status">{t("Budget alerts saved.")}</p>}
      <Panel
        key={revision}
        label="Project budget windows"
        load={() =>
          collect((cursor) =>
            read(
              api.GET(`${base}/balances`, {
                params: { path, query: { ...range, cursor } },
              }),
            ),
          )
        }
      >
        {(items) => (
          <>
            {items
              .filter((r) => r.crossed.length)
              .map((r) => (
                <p key={r.id} role="status">
                  <strong>
                    {r.currency} · {date(r.starts_at)}
                  </strong>{" "}
                  {t("reached {thresholds} during this period.", {
                    thresholds: r.crossed.map((n) => n + "%").join(", "),
                  })}
                </p>
              ))}
            <p>
              {t(
                "Available funds exclude posted charges and all holds, including pending reconciliation. Each alert is recorded once per period.",
              )}
            </p>
            <Grid
              page={page}
              head={[
                "Start",
                "Currency",
                "Limit",
                "Spent",
                "Held",
                "Available",
                "Overspent",
                "Alerts",
              ]}
              rows={items.map((r) => [
                date(r.starts_at),
                r.currency,
                r.ceiling,
                r.spent,
                r.held,
                r.available,
                r.overage,
                <Editor item={r} view={view} done={() => set((v) => v + 1)} />,
              ])}
            />
          </>
        )}
      </Panel>
    </>
  );
}
