import { useState } from "react";
import { base, read } from "../api/client";
import {
  Confirm,
  Panel,
  collect,
  Grid,
  date,
  type View,
} from "../components/shared";
export function Deliveries({ api, path, range, page, session }: View) {
  const [version, set] = useState(0);
  return (
    <>
      {version > 0 && (
        <p role="status">Replay queued with the original event ID.</p>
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
                r.state,
                r.attempts,
                r.last_result ?? "—",
                r.state === "queued" ? date(r.next_at) : "—",
                r.state === "failed" &&
                session.permissions.includes("Publish") ? (
                  <Confirm
                    label="Replay"
                    impact={`Requeue event ${r.event_id} for destination ${r.sink}. The receiver may have seen it already.`}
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
            <p>No webhook deliveries in this period.</p>
          )
        }
      </Panel>
    </>
  );
}
