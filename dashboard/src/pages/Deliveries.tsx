import { useLocale } from "../locale";
import { useState } from "react";
import { base, read } from "../api/client";
import { Confirm, Panel, collect, Grid, type View } from "../components/shared";
export function Deliveries({ api, path, range, page, session }: View) {
  const { t, date, label, diagnostic } = useLocale();
  const [version, set] = useState(0);
  return (
    <>
      {version > 0 && (
        <p role="status">{t("Replay queued with the original event ID.")}</p>
      )}
      <Panel
        key={version}
        label="Webhook deliveries"
        load={() =>
          collect((cursor) =>
            read(
              api.GET(`${base}/deliveries`, {
                params: { path, query: { ...range, cursor } },
              }),
            ),
          )
        }
      >
        {(rows) =>
          rows.length ? (
            <Grid
              page={page}
              head={[
                "Event",
                "Destination ID",
                "State",
                "Attempts",
                "Last result",
                "Next attempt",
                "Actions",
              ]}
              rows={rows.map((r) => [
                <details>
                  <summary>{r.kind}</summary>
                  {r.event_id}
                </details>,
                r.sink,
                label(r.state),
                r.attempts,
                diagnostic(r.last_result ?? "—"),
                r.state === "queued" ? date(r.next_at) : "—",
                r.state === "failed" &&
                session.permissions.includes("Publish") ? (
                  <Confirm
                    label={t("Replay")}
                    impact={t(
                      "Requeue event {event} for destination {sink}. The receiver may have seen it already.",
                      { event: r.event_id, sink: r.sink },
                    )}
                    done={() => set((v) => v + 1)}
                    run={async (reason) => {
                      await read(
                        api.POST(`${base}/deliveries/{id}/replay`, {
                          params: {
                            path: { ...path, id: r.id },
                            header: { "If-Match": '"' + r.version + '"' },
                          },
                          body: { reason, confirm: true },
                        }),
                      );
                    }}
                  />
                ) : (
                  "—"
                ),
              ])}
            />
          ) : (
            <p>{t("No webhook deliveries in this period.")}</p>
          )
        }
      </Panel>
    </>
  );
}
