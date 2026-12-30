import { useEffect, useState } from "react";
import { base, read, Failure } from "../api/client";
import {
  Confirm,
  Grid,
  Panel,
  collect,
  date,
  type View,
} from "../components/shared";
export function Access({ session, api, path, refresh, page }: View) {
  const [horizon, filter] = useState(0);
  const [tick, advance] = useState(() => performance.now());
  useEffect(() => {
    const timer = setInterval(() => advance(performance.now()), 15000);
    return () => clearInterval(timer);
  }, []);
  const [grant, set] = useState("model:review");
  const newKey = (reason: string, principal: string) => ({
    reason,
    confirm: true,
    principal,
    expires_ms: Date.now() + 86400000,
    permissions: grant.split(",").map((s) => s.trim()),
  });
  return (
    <>
      <section>
        <h2>Effective permissions</h2>
        <p>{session.permissions.join(" · ")}</p>
        <label>
          Grants for new keys
          <input value={grant} onChange={(e) => set(e.target.value)} />
        </label>
        <div className="row">
          <p>Valid for 24 hours</p>
          <Confirm
            label="Issue key"
            impact={
              "Grant " + grant + " to " + session.actor + " for 24 hours."
            }
            run={async (reason) =>
              (
                await read(
                  api.POST(`${base}/keys`, {
                    params: {
                      path,
                      header: { "Idempotency-Key": crypto.randomUUID() },
                    },
                    body: newKey(reason, session.actor),
                  }),
                )
              ).key ?? undefined
            }
            done={refresh}
          />
        </div>
      </section>
      <Panel
        label="Project keys"
        load={async () =>
          collect(async (cursor) => {
            const result = await read(
              api.GET(`${base}/keys`, { params: { path, query: { cursor } } }),
            );
            const received = performance.now();
            return {
              ...result,
              data: result.data.map((k) => ({ ...k, received })),
            };
          })
        }
      >
        {(keys) => {
          const timed = keys.map((k) => ({
            ...k,
            remaining:
              Date.parse(k.expires_at) -
              Date.parse(k.server_time) -
              Math.max(0, tick - k.received),
          }));
          const soon = timed
            .filter(
              (k) =>
                !k.revoked_at &&
                k.remaining > 0 &&
                k.remaining <= (horizon || 7) * 86400000,
            )
            .sort((a, b) => a.remaining - b.remaining);
          return (
            <>
              <label>
                Expiry filter
                <select
                  value={horizon}
                  onChange={(e) => filter(Number(e.target.value))}
                >
                  <option value={0}>All keys</option>
                  <option value={1}>Next 24 hours</option>
                  <option value={7}>Next 7 days</option>
                  <option value={30}>Next 30 days</option>
                </select>
              </label>
              <p role="status">
                {soon.length} active{" "}
                {soon.length === 1 ? "key expires" : "keys expire"} within{" "}
                {horizon === 1 ? "24 hours" : (horizon || 7) + " days"}. Times
                follow the server clock.
              </p>
              {horizon && !soon.length ? (
                <p>No active keys expire in this period.</p>
              ) : (
                <Grid
                  page={page}
                  head={["Prefix", "Expires", "Status", "Actions"]}
                  rows={(horizon ? soon : timed).map((k) => {
                    const p = { ...path, id: k.id },
                      header = { "If-Match": '"' + k.version + '"' },
                      active = !k.revoked_at && k.remaining > 0,
                      minutes = Math.ceil(k.remaining / 60000),
                      countdown =
                        minutes <= 60
                          ? minutes + " min"
                          : minutes <= 1440
                            ? Math.ceil(minutes / 60) + " hr"
                            : Math.ceil(minutes / 1440) + " days";
                    return [
                      k.prefix + "••••",
                      date(k.expires_at),
                      k.revoked_at ? (
                        "Revoked"
                      ) : !active ? (
                        "Expired"
                      ) : k.remaining <= (horizon || 7) * 86400000 ? (
                        <strong>Expires in {countdown}</strong>
                      ) : (
                        "Active"
                      ),
                      active && (
                        <div className="row">
                          <Confirm
                            label="Rotate"
                            impact={
                              "Replace " +
                              k.prefix +
                              " immediately with grants " +
                              grant +
                              " for " +
                              k.principal +
                              "."
                            }
                            done={refresh}
                            run={async (reason) =>
                              (
                                await read(
                                  api.POST(`${base}/keys/{id}/rotate`, {
                                    params: {
                                      path: p,
                                      header: {
                                        ...header,
                                        "Idempotency-Key": crypto.randomUUID(),
                                      },
                                    },
                                    body: {
                                      ...newKey(reason, k.principal),
                                      grace_ms: 0,
                                    },
                                  }),
                                )
                              ).key ?? undefined
                            }
                          />
                          <Confirm
                            label="Revoke"
                            impact={
                              "Immediately disable " +
                              k.prefix +
                              " for " +
                              k.principal +
                              "."
                            }
                            done={refresh}
                            run={async (reason) => {
                              await read(
                                api.POST(`${base}/keys/{id}/revoke`, {
                                  params: { path: p, header },
                                  body: { reason, confirm: true },
                                }),
                              );
                            }}
                          />
                        </div>
                      ),
                    ];
                  })}
                />
              )}
            </>
          );
        }}
      </Panel>
    </>
  );
}
export function Trial() {
  const [reply, show] = useState(""),
    [busy, wait] = useState(false);
  return (
    <section>
      <h2>Test a model route</h2>
      <form
        autoComplete="off"
        onSubmit={async (e) => {
          e.preventDefault();
          if (busy) return;
          wait(true);
          show("");
          const form = new FormData(e.currentTarget);
          try {
            const res = await fetch("/v1/chat/completions", {
              method: "POST",
              cache: "no-store",
              redirect: "error",
              headers: {
                Authorization: "Bearer " + form.get("key"),
                "Content-Type": "application/json",
              },
              body: JSON.stringify({
                model: form.get("alias"),
                messages: [{ role: "user", content: form.get("message") }],
              }),
            });
            if (!res.ok) throw new Failure(res.status);
            const data = await res.json();
            const text = data?.choices?.[0]?.message?.content;
            show(
              typeof text === "string"
                ? text
                : "Invalid response from gateway.",
            );
          } catch (e) {
            show(
              e instanceof Failure
                ? e.message
                : "Trial failed. Check usage before retrying.",
            );
          } finally {
            wait(false);
          }
        }}
      >
        <label>
          Project key
          <input autoComplete="off" required name="key" type="password" />
        </label>
        <label>
          Model alias
          <input name="alias" required defaultValue="review" />
        </label>
        <label>
          Message
          <textarea
            name="message"
            required
            defaultValue="Reply with a greeting."
          />
        </label>
        <p>
          This request can spend project funds. Check the selected route before
          sending.
        </p>
        <button className="primary" disabled={busy}>
          {busy ? "Sending…" : "Send request"}
        </button>
      </form>
      <output>{reply}</output>
    </section>
  );
}
