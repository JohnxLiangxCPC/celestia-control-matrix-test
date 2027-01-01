import { useLocale } from "../locale";
import { UsersPage } from "./Users";
import { Projects } from "./Projects";
import { Teams } from "./Teams";
import { Providers } from "./Providers";
import { Personal } from "./Developer";
import { Catalog } from "./Developer";
import { Guide } from "./Developer";
import { Deliveries } from "./Deliveries";
import { Budgets } from "./Budgets";
import { useState } from "react";
import { base, read, type Result } from "../api/client";
import { Grid, Panel, collect, type View } from "../components/shared";
import { Access, Trial } from "./Access";
import { Models } from "./Models";
import { Revisions } from "./Revisions";
import { Reconciliation } from "./Reconciliation";

type Usage = Result<"getProjectsProjectUsage">["data"];
function sum(amounts: string[]) {
  const scale = 10n ** 12n;
  const value = amounts.reduce((n, s) => {
    const [whole, fraction = ""] = s.replace(/^-/, "").split(".");
    return (
      n +
      BigInt(whole + fraction.padEnd(12, "0")) * (s.startsWith("-") ? -1n : 1n)
    );
  }, 0n);
  const abs = value < 0n ? -value : value;
  return (
    (value < 0n ? "-" : "") +
    String(abs / scale) +
    "." +
    String(abs % scale)
      .padStart(12, "0")
      .replace(/0{1,10}$/, "")
      .padEnd(2, "0")
  );
}
const dimensions = {
  model: "Model",
  provider: "Provider",
  key_prefix: "Key prefix",
  date: "Date (UTC)",
} as const;
type Dimension = keyof typeof dimensions;
function groupName(row: Usage[number], dimension: Dimension) {
  if (dimension === "date")
    return new Date(row.created_at).toISOString().slice(0, 10);
  return row[dimension] ?? null;
}

function Breakdown({
  items,
  select,
  dimension,
}: {
  items: Usage;
  select: (currency: string, group: string | null) => void;
  dimension: Dimension;
}) {
  const { t } = useLocale();
  const groups = new Map<string, Map<string | null, string[]>>();
  for (const row of items) {
    if (row.state !== "posted") continue;
    const values =
      groups.get(row.currency) ?? new Map<string | null, string[]>();
    const name = groupName(row, dimension);
    const amounts = values.get(name) ?? [];
    amounts.push(row.posted);
    values.set(name, amounts);
    groups.set(row.currency, values);
  }
  return (
    <Grid
      page="usage"
      head={[
        dimensions[dimension],
        "Currency",
        "Attempts",
        "Net charges",
        "Details",
      ]}
      rows={Array.from(groups).flatMap(([currency, values]) =>
        Array.from(values)
          .sort(([a], [b]) => (a ?? "").localeCompare(b ?? ""))
          .map(([name, amounts]) => [
            name ?? t("No key"),
            currency,
            String(amounts.length),
            sum(amounts),
            <button onClick={() => select(currency, name)}>
              {t("Inspect")} {name ?? t("No key")} · {currency}
            </button>,
          ]),
      )}
    />
  );
}

function Costs({ view, items }: { view: View; items: Usage }) {
  const { t, date, label } = useLocale();
  const [dimension, group] = useState<Dimension>("model");
  const [filter, choose] = useState<{
    currency: string;
    name: string | null;
  }>();
  const attempts = filter
    ? items.filter(
        (r) =>
          r.state === "posted" &&
          r.currency === filter.currency &&
          groupName(r, dimension) === filter.name,
      )
    : items;
  const { page, range } = view;
  return (
    <>
      {Array.from(new Set(items.map((r) => r.currency))).map((c) => {
        const rows = items.filter((r) => r.currency === c);
        const totals = [
          sum(rows.map((r) => r.posted)),
          sum(
            rows
              .filter((r) => ["held", "dispatched"].includes(r.state))
              .map((r) => r.estimate),
          ),
          sum(rows.filter((r) => r.state === "pending").map((r) => r.estimate)),
        ];
        const bins = Array.from({ length: 24 }, (_, i) =>
          rows.filter(
            (r) =>
              Math.floor(
                ((Date.parse(r.created_at) / 1000 - range.since) /
                  (range.until - range.since)) *
                  24,
              ) === i,
          ),
        );
        const values = bins.map((bin) => Number(sum(bin.map((r) => r.posted))));
        return (
          <div key={c}>
            <div className="stats">
              {(["Posted", "On hold", "Pending reconciliation"] as const).map(
                (name, i) => (
                  <div key={name}>
                    <small>{t(name)}</small>
                    <strong>
                      {totals[i]} <em>{c}</em>
                    </strong>
                  </div>
                ),
              )}
            </div>
            {rows.some((r) => r.state === "pending") && (
              <a href="#reconciliation">{t("Review pending holds →")}</a>
            )}
            <h3>{t("Posted charges over time")}</h3>
            <div
              className="bars"
              role="img"
              aria-label={t("Charges in {currency} across 24 time intervals", {
                currency: c,
              })}
            >
              {values.map((v, i) => (
                <i
                  key={i}
                  title={v + " " + c}
                  style={{
                    height:
                      (Math.abs(v) * 100) /
                        Math.max(...values.map(Math.abs), 0.000000000001) +
                      "%",
                  }}
                />
              ))}
            </div>
            <div className="row">
              <small>{date(new Date(range.since * 1000).toISOString())}</small>
              <small>{t("Now")}</small>
            </div>
          </div>
        );
      })}
      {page === "usage" && items.some((r) => r.state === "posted") && (
        <>
          <h3>
            {t("Posted charges by {dimension}", {
              dimension: t(dimensions[dimension]).replace(/^[A-Z]/, (c) =>
                c.toLowerCase(),
              ),
            })}
          </h3>
          <label>
            {t("Group charges by")}
            <select
              value={dimension}
              onChange={(e) => {
                group(e.target.value as Dimension);
                choose(undefined);
              }}
            >
              {Object.entries(dimensions).map(([key, name]) => (
                <option key={key} value={key}>
                  {t(name)}
                </option>
              ))}
            </select>
          </label>
          <Breakdown
            items={items}
            dimension={dimension}
            select={(currency, name) => choose({ currency, name })}
          />
          {filter && (
            <p role="status">
              {t("Showing")} {filter.name ?? t("No key")} · {filter.currency}{" "}
              <button onClick={() => choose(undefined)}>
                {t("Show all attempts")}
              </button>
            </p>
          )}
        </>
      )}
      <Grid
        page={page}
        head={[
          "Attempt time",
          "Rate",
          "State",
          "Estimate",
          "Posted",
          "Usage details",
        ]}
        rows={attempts
          .slice()
          .sort((a, b) => b.created_at.localeCompare(a.created_at))
          .map((r) => [
            date(r.created_at),
            r.rate_id,
            label(r.state),
            r.estimate,
            r.posted + " " + r.currency,
            r.attempt_id ? (
              <details>
                <summary>{t("View attempt")}</summary>
                <div>
                  {t("Request")} {r.request_id}
                </div>
                <div>
                  {t("Attempt")} {r.attempt_id}
                </div>
                <div>
                  {t("Provider")} {r.provider} · {t("Model")} {r.model}
                </div>
                <div>
                  {t("Key prefix")} {r.key_prefix ?? t("No key")}
                </div>
                {r.task_id && (
                  <div>
                    {t("Task")} {r.task_id}
                  </div>
                )}
                {r.hosted_tool && (
                  <div>
                    {t("Included tool fee")} · {r.hosted_tool} · {r.hosted_fee}{" "}
                    {r.currency}
                  </div>
                )}
                {r.output_tokens == null ? (
                  <div>{t("Usage unavailable")}</div>
                ) : (
                  <>
                    <div>
                      {t("Uncached input")} {r.input_uncached}
                    </div>
                    <div>
                      {t("Cached input")} {r.input_cached}
                    </div>
                    <div>
                      {t("Output (including reasoning)")} {r.output_tokens}
                    </div>
                  </>
                )}
              </details>
            ) : (
              "—"
            ),
          ])}
      />
    </>
  );
}
function Traces({ api, path, range, page }: View) {
  const { t, date, label } = useLocale();
  const [filter, set] = useState("All");
  return (
    <Panel
      label="Task activity"
      load={() =>
        collect((cursor) =>
          read(
            api.GET(`${base}/traces`, {
              params: { path, query: { ...range, cursor } },
            }),
          ),
        )
      }
    >
      {(rows) => {
        const groups = new Map<string, typeof rows>();
        for (const row of rows)
          groups.set(row.task_id, [...(groups.get(row.task_id) ?? []), row]);
        const filtered = Array.from(groups).filter(
          ([, events]) =>
            filter === "All" || events.some((r) => r.outcome === filter),
        );
        return (
          <>
            <select
              aria-label={t("Outcome")}
              onChange={(e) => set(e.target.value)}
              value={filter}
            >
              {["All", ...new Set(rows.map((r) => r.outcome))].map((x) => (
                <option key={x} value={x}>
                  {x === "All" ? t("All") : label(x)}
                </option>
              ))}
            </select>
            {!filtered.length && <p>{t("No matching traces.")}</p>}
            {filtered.map(([id, events]) => (
              <details key={id}>
                <summary>
                  {id} · {t("{count} events", { count: events.length })}
                </summary>
                <Grid
                  page={page}
                  head={["Time", "Trace", "Action", "Outcome"]}
                  rows={events
                    .sort((a, b) => a.created_at.localeCompare(b.created_at))
                    .map((r) => [
                      date(r.created_at),
                      r.trace_id,
                      r.action,
                      label(r.outcome),
                    ])}
                />
              </details>
            ))}
          </>
        );
      }}
    </Panel>
  );
}
export function Content(view: View) {
  const { t, date, label } = useLocale();
  const { page, path, api, range, session } = view;
  const query = (cursor: number) => ({
    params: { path, query: { ...range, cursor } },
  });
  switch (page) {
    case "guide":
      return <Guide {...view} />;
    case "catalog":
      return <Catalog {...view} />;
    case "personal":
      return <Personal {...view} />;
    case "providers":
      return <Providers {...view} />;
    case "teams":
      return <Teams {...view} />;
    case "projects":
      return <Projects {...view} />;
    case "users":
      return <UsersPage {...view} />;
    case "reconciliation":
      return <Reconciliation {...view} />;
    case "access":
      return <Access {...view} />;
    case "trial":
      return <Trial />;
    case "revisions":
      return <Revisions {...view} />;
    case "overview":
    case "usage":
      return (
        <>
          <Panel
            label="Project spend"
            load={() =>
              collect((cursor) => read(api.GET(`${base}/usage`, query(cursor))))
            }
          >
            {(items) => <Costs items={items} view={view} />}
          </Panel>
          {page === "overview" ? <Traces {...view} /> : <Budgets {...view} />}
        </>
      );
    case "traces":
      return <Traces {...view} />;
    case "audit":
      return (
        <>
          <Deliveries {...view} />
          <Panel
            label="Events"
            load={() =>
              collect((cursor) => read(api.GET(`${base}/audit`, query(cursor))))
            }
          >
            {(items) => (
              <Grid
                page={page}
                head={[
                  "Time",
                  "Actor",
                  "Action",
                  "Resource",
                  "Reason",
                  "Details",
                ]}
                rows={items.map((r) => [
                  date(r.created_at),
                  r.actor,
                  r.action,
                  r.resource,
                  r.reason ?? "—",
                  JSON.stringify(r.changes),
                ])}
              />
            )}
          </Panel>
        </>
      );
    default:
      return (
        <>
          {session.permissions.includes("Drafts") && (
            <Panel
              label="Published configuration"
              load={() =>
                read(api.GET(`${base}/current`, { params: { path } }))
              }
            >
              {(r) => (
                <>
                  {(page === "models"
                    ? ["providers", "routes", "fallbacks"]
                    : [page]
                  ).map((k) => (
                    <details key={k} open>
                      <summary>
                        {label(k)} · v{r.revision}
                      </summary>
                      <pre>{JSON.stringify(r.draft[k] ?? [], null, 2)}</pre>
                    </details>
                  ))}
                </>
              )}
            </Panel>
          )}
          {session.permissions.includes("Drafts") && (
            <Panel
              label={
                page === "models" ? "Model capabilities" : "Draft definitions"
              }
              load={() =>
                collect((cursor) => {
                  if (page === "models")
                    return read(api.GET(`${base}/models`, query(cursor)));
                  if (page === "tools")
                    return read(api.GET(`${base}/mcp-servers`, query(cursor)));
                  return read(api.GET(`${base}/agents`, query(cursor)));
                })
              }
            >
              {(items) => (
                <Grid
                  page={page}
                  head={["Name", "Version", "Enabled", "Capabilities"]}
                  rows={items.map((r) => [
                    r.name,
                    r.version,
                    t(r.enabled ? "Yes" : "No"),
                    JSON.stringify(r.settings.capabilities ?? []),
                  ])}
                />
              )}
            </Panel>
          )}
          {page === "models" && session.permissions.includes("Publish") && (
            <Models view={view} />
          )}
          {page === "models" && session.permissions.includes("Use") && (
            <a href="#trial">{t("Test a route with a trial request →")}</a>
          )}
          {page === "agents" && (
            <Panel
              label="Your tasks"
              load={() =>
                collect((cursor) =>
                  read(api.GET(`${base}/tasks`, query(cursor))),
                )
              }
            >
              {(items) => (
                <Grid
                  page={page}
                  head={["Task", "Agent", "State", "Version"]}
                  rows={items.map((task) => [
                    task.id,
                    task.agent_id,
                    label(task.state),
                    task.version,
                  ])}
                />
              )}
            </Panel>
          )}
        </>
      );
  }
}
