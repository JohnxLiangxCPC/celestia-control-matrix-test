import { useLocale } from "../locale";
import { useState } from "react";
import { base, read, type Result } from "../api/client";
import { Confirm, Grid, Panel, type View } from "../components/shared";

type Queue = Result<"pendingReviews">;
type Hold = Queue["data"][number];
const filters = {
  all: "All pending",
  mine: "Assigned to me",
  unassigned: "Unassigned",
  overdue: "Overdue",
} as const;
const actions = {
  verify_usage: "Verify usage",
  contact_provider: "Contact provider",
  escalate: "Escalate",
} as const;

function Review({
  item,
  reviewers,
  view,
  done,
}: {
  item: Hold;
  reviewers: Queue["reviewers"];
  view: View;
  done: () => void;
}) {
  const { path, session, api } = view;
  const { t } = useLocale();
  const [owner, assign] = useState(item.assignee ?? session.actor);
  const [minutes, delay] = useState(1440);
  const [action, choose] = useState<keyof typeof actions>(
    item.next_action ?? "verify_usage",
  );
  const isOwner = session.role === "Owner";
  if (
    !isOwner &&
    (session.role !== "Admin" ||
      (item.assignee && session.actor !== item.assignee))
  )
    return <span>{t("Read only")}</span>;
  return (
    <details>
      <summary>{t(item.assignee ? "Update" : "Claim")}</summary>
      {isOwner ? (
        <label>
          {t("Reviewer")}
          <select value={owner} onChange={(e) => assign(e.target.value)}>
            {!reviewers.some((r) => r.id === owner) && (
              <option value={owner} disabled>
                {t("Choose a reviewer")}
              </option>
            )}
            {reviewers.map((r) => (
              <option key={r.id} value={r.id}>
                {r.name}
              </option>
            ))}
          </select>
        </label>
      ) : (
        <p>{t("Assign to me")}</p>
      )}
      <label>
        {t("Next action")}
        <select
          value={action}
          onChange={(e) => choose(e.target.value as keyof typeof actions)}
        >
          {Object.entries(actions).map(([key, title]) => (
            <option key={key} value={key}>
              {t(title)}
            </option>
          ))}
        </select>
      </label>
      <label>
        {t("Due in")}
        <select value={minutes} onChange={(e) => delay(Number(e.target.value))}>
          {(
            [
              [60, "1 hour"],
              [240, "4 hours"],
              [1440, "1 day"],
              [4320, "3 days"],
              [10080, "7 days"],
            ] as const
          ).map(([n, title]) => (
            <option key={n} value={n}>
              {t(title)}
            </option>
          ))}
        </select>
      </label>
      <Confirm
        label={t("Save review")}
        impact={t(
          minutes === 60
            ? "{action} · {owner} · due in {hours} hour. This will replace the deadline. No funds will move."
            : "{action} · {owner} · due in {hours} hours. This will replace the deadline. No funds will move.",
          {
            action: t(actions[action]),
            owner: reviewers.find((r) => r.id === owner)?.name ?? t("Me"),
            hours: minutes / 60,
          },
        )}
        run={async (reason) => {
          await read(
            api.PATCH(`${base}/reconciliations/{id}`, {
              params: {
                path: { ...path, id: item.id },
                header: { "If-Match": '"' + item.version + '"' },
              },
              body: {
                reason,
                confirm: true,
                assignee: owner,
                due_in_minutes: minutes,
                next_action: action,
              },
            }),
          );
        }}
        done={done}
      />
    </details>
  );
}

export function Reconciliation(view: View) {
  const { path, session, api } = view;
  const { t, date } = useLocale();
  const [filter, set] = useState<keyof typeof filters>("all");
  const [pages, move] = useState<string[]>([]);
  const [revision, bump] = useState(0);
  const [saved, notify] = useState(false);
  const after = pages.at(-1);
  return (
    <>
      <p>
        {t(
          "All pending holds, oldest first. Recording a review leaves balances unchanged.",
        )}
      </p>
      {saved && <p role="status">{t("Review saved. Funds remain on hold.")}</p>}
      <Panel
        key={filter + after + revision}
        label="Pending holds"
        load={() =>
          read(
            api.GET(`${base}/reconciliations`, {
              params: { path, query: { filter, after, limit: 25 } },
            }),
          )
        }
      >
        {({ data, next, reviewers, counts }) => (
          <>
            <div className="row">
              {(Object.keys(filters) as (keyof typeof filters)[]).map((key) => (
                <button
                  key={key}
                  aria-pressed={filter === key}
                  className={filter === key ? "primary" : ""}
                  onClick={() => {
                    move([]);
                    notify(false);
                    set(key);
                  }}
                >
                  {t(filters[key])} ({counts[key]})
                </button>
              ))}
            </div>
            <Grid
              page="reconciliation"
              head={[
                "Held since",
                "Amount",
                "Reviewer",
                "Next action",
                "Deadline",
                "Review",
              ]}
              rows={data.map((item) => [
                <details>
                  <summary>{date(item.created_at)}</summary>
                  <div>
                    {t("Reservation")} {item.id}
                  </div>
                  <div>
                    {t("Request")} {item.request_id}
                  </div>
                  {item.task_id && (
                    <div>
                      {t("Task")} {item.task_id}
                    </div>
                  )}
                </details>,
                item.estimate + " " + item.currency,
                item.assignee === session.actor
                  ? t("Me")
                  : (reviewers.find((r) => r.id === item.assignee)?.name ??
                    item.assignee ??
                    t("Unassigned")),
                item.next_action ? t(actions[item.next_action]) : "—",
                item.due_at ? (
                  <>
                    {item.overdue && <strong>{t("Overdue")} · </strong>}
                    {date(item.due_at)}
                  </>
                ) : (
                  "—"
                ),
                <Review
                  key={item.id + ":" + item.version}
                  item={item}
                  reviewers={reviewers}
                  view={view}
                  done={() => {
                    notify(true);
                    move([]);
                    bump((n) => n + 1);
                  }}
                />,
              ])}
            />
            {(next || after) && (
              <div className="row">
                <button
                  disabled={!after}
                  onClick={() => move(pages.slice(0, -1))}
                >
                  {t("Previous")}
                </button>
                <button
                  disabled={!next}
                  onClick={() => next && move([...pages, next])}
                >
                  {t("Next")}
                </button>
              </div>
            )}
          </>
        )}
      </Panel>
    </>
  );
}
