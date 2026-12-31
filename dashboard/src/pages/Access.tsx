import { useLocale } from "../locale";
import type { Message } from "../messages";
import { useEffect, useState } from "react";
import { base, read, Failure, failureMessage } from "../api/client";
import {
  Confirm,
  Grid,
  Panel,
  collect,
  ValidatedForm,
  type View,
} from "../components/shared";
export function Access({ session, api, path, refresh, page }: View) {
  const { t, date, label } = useLocale();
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
        <h2>{t("Effective permissions")}</h2>
        <p>{session.permissions.map(label).join(" · ")}</p>
        <label>
          {t("Grants for new keys")}
          <input value={grant} onChange={(e) => set(e.target.value)} />
        </label>
        <div className="row">
          <p>{t("Valid for 24 hours")}</p>
          <Confirm
            label={t("Issue key")}
            impact={t("Grant {grant} to {actor} for 24 hours.", {
              grant,
              actor: session.actor,
            })}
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
                {t("Expiry filter")}
                <select
                  value={horizon}
                  onChange={(e) => filter(Number(e.target.value))}
                >
                  <option value={0}>{t("All keys")}</option>
                  <option value={1}>{t("Next 24 hours")}</option>
                  <option value={7}>{t("Next 7 days")}</option>
                  <option value={30}>{t("Next 30 days")}</option>
                </select>
              </label>
              <p role="status">
                {t(
                  soon.length === 1
                    ? "{count} active key expires within {period}. Times follow the server clock."
                    : "{count} active keys expire within {period}. Times follow the server clock.",
                  {
                    count: soon.length,
                    period:
                      horizon === 1
                        ? t("24 hours")
                        : t("{count} days", { count: horizon || 7 }),
                  },
                )}
              </p>
              {horizon && !soon.length ? (
                <p>{t("No active keys expire in this period.")}</p>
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
                          ? t("{count} min", { count: minutes })
                          : minutes <= 1440
                            ? t("{count} hr", {
                                count: Math.ceil(minutes / 60),
                              })
                            : t("{count} days", {
                                count: Math.ceil(minutes / 1440),
                              });
                    return [
                      k.prefix + "••••",
                      date(k.expires_at),
                      k.revoked_at ? (
                        t("Revoked")
                      ) : !active ? (
                        t("Expired")
                      ) : k.remaining <= (horizon || 7) * 86400000 ? (
                        <strong>
                          {t("Expires in {time}", { time: countdown })}
                        </strong>
                      ) : (
                        t("Active")
                      ),
                      active && (
                        <div className="row">
                          <Confirm
                            label={t("Rotate")}
                            impact={t(
                              "Replace {prefix} immediately with grants {grant} for {principal}.",
                              {
                                prefix: k.prefix,
                                grant,
                                principal: k.principal,
                              },
                            )}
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
                            label={t("Revoke")}
                            impact={t(
                              "Immediately disable {prefix} for {principal}.",
                              { prefix: k.prefix, principal: k.principal },
                            )}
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
  const { t } = useLocale();
  const [message, edit] = useState<string>();
  const [error, fail] = useState<Message>();
  const [reply, show] = useState(""),
    [busy, wait] = useState(false);
  return (
    <section>
      <h2>{t("Test a model route")}</h2>
      <ValidatedForm
        autoComplete="off"
        onSubmit={async (e) => {
          e.preventDefault();
          if (busy) return;
          wait(true);
          show("");
          fail(undefined);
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
            if (typeof text === "string") show(text);
            else fail("Invalid response from gateway.");
          } catch (e) {
            fail(
              failureMessage(e, "Trial failed. Check usage before retrying."),
            );
          } finally {
            wait(false);
          }
        }}
      >
        <label>
          {t("Project key")}
          <input autoComplete="off" required name="key" type="password" />
        </label>
        <label>
          {t("Model alias")}
          <input name="alias" required defaultValue="review" />
        </label>
        <label>
          {t("Message")}
          <textarea
            name="message"
            required
            value={message ?? t("Reply with a greeting.")}
            onChange={(e) => edit(e.target.value)}
          />
        </label>
        <p>
          {t(
            "This request can spend project funds. Check the selected route before sending.",
          )}
        </p>
        <button className="primary" disabled={busy}>
          {t(busy ? "Sending…" : "Send request")}
        </button>
      </ValidatedForm>
      {error && <p role="alert">{t(error)}</p>}
      <output>{reply}</output>
    </section>
  );
}
