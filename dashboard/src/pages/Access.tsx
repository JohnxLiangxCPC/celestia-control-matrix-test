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
import { getTeams, type Team } from "./Teams";
import { getUsers, type Member } from "./Users";
function IssueForm({
  view: { api, path, session, refresh },
  teams,
  users,
}: {
  view: View;
  teams: Team[];
  users: Member[];
}) {
  const { t, label } = useLocale();
  const [grant, set] = useState("model:review"),
    [principal, select] = useState(session.actor),
    [team, restrict] = useState(""),
    [hours, lifetime] = useState(24),
    [rpm, rates] = useState(""),
    [tpm, tokens] = useState(""),
    [budget, amount] = useState(""),
    [currency, unit] = useState("USD");
  const members = teams.find((x) => x.id === team)?.members;
  const choices = users.filter(
    (u) =>
      (u.is_owner ||
        ["admin", "developer", "service"].includes(u.role ?? "")) &&
      (!members || members.includes(u.id)),
  );
  const valid =
    !!principal &&
    (!members || members.includes(principal)) &&
    Number.isInteger(hours) &&
    hours > 0 &&
    hours <= 8760 &&
    [rpm, tpm].every(
      (x) => !x || (/^[1-9]\d*$/.test(x) && Number(x) <= 2147483647),
    ) &&
    (!budget ||
      (/^\d{1,18}(\.\d{1,12})?$/.test(budget) &&
        Number(budget) > 0 &&
        /^[A-Z]{3}$/.test(currency))) &&
    grant
      .split(",")
      .every((g) => /^(model|agent|tool):[^*\s]+$/.test(g.trim()));
  return (
    <>
      <p>{session.permissions.map(label).join(" · ")}</p>
      <div className="controls">
        {teams.length > 0 && (
          <label>
            {t("Restrict to team")}
            <select
              value={team}
              onChange={(e) => {
                restrict(e.target.value);
                select(e.target.value ? "" : session.actor);
              }}
            >
              <option value="">{t("None")}</option>
              {teams.map((x) => (
                <option key={x.id} value={x.id}>
                  {x.name}
                </option>
              ))}
            </select>
          </label>
        )}
        {users.length > 0 && (
          <label>
            {t("Key owner")}
            <select value={principal} onChange={(e) => select(e.target.value)}>
              <option value="">—</option>
              {choices.map((x) => (
                <option key={x.id} value={x.id}>
                  {x.subject}
                </option>
              ))}
            </select>
          </label>
        )}
        <label>
          {t("Grants for new keys")}
          <input value={grant} onChange={(e) => set(e.target.value)} />
        </label>
        <label>
          {t("Lifetime in hours")}
          <input
            type="number"
            min="1"
            max="8760"
            value={hours || ""}
            onChange={(e) => lifetime(Number(e.target.value))}
          />
        </label>
        <label>
          {t("Key budget")}
          <input
            inputMode="decimal"
            value={budget}
            onChange={(e) => amount(e.target.value)}
          />
        </label>
        <label>
          {t("Currency")}
          <input
            maxLength={3}
            value={currency}
            onChange={(e) => unit(e.target.value.toUpperCase())}
          />
        </label>
        <label>
          {t("Requests per minute")}
          <input
            type="number"
            min="1"
            value={rpm}
            onChange={(e) => rates(e.target.value)}
          />
        </label>
        <label>
          {t("Tokens per minute")}
          <input
            type="number"
            min="1"
            value={tpm}
            onChange={(e) => tokens(e.target.value)}
          />
        </label>
      </div>
      <p>
        {t(
          "Empty limits inherit project controls. Token limits reserve the input and output ceilings for each model attempt.",
        )}
      </p>
      {valid ? (
        <Confirm
          label={t("Issue key")}
          impact={t("Grant {grant} to {actor} for {hours} hours.", {
            grant,
            actor:
              choices.find((x) => x.id === principal)?.subject ?? principal,
            hours,
          })}
          done={refresh}
          run={async (reason) =>
            (
              await read(
                api.POST(`${base}/keys`, {
                  params: {
                    path,
                    header: { "Idempotency-Key": crypto.randomUUID() },
                  },
                  body: {
                    principal,
                    permissions: grant.split(",").map((s) => s.trim()),
                    expires_ms: Date.now() + hours * 3600000,
                    reason,
                    confirm: true,
                    limits: {
                      team_id: team || undefined,
                      rpm: rpm ? Number(rpm) : undefined,
                      tpm: tpm ? Number(tpm) : undefined,
                      ...(budget ? { budget, currency } : {}),
                    },
                  },
                }),
              )
            ).key ?? undefined
          }
        />
      ) : (
        <p role="alert">{t("Check the values and try again.")}</p>
      )}
    </>
  );
}
export function Access(view: View) {
  const { session, api, path, refresh, page } = view;
  const { t, date } = useLocale();
  const [horizon, filter] = useState(0);
  const [tick, advance] = useState(() => performance.now());
  useEffect(() => {
    const timer = setInterval(() => advance(performance.now()), 15000);
    return () => clearInterval(timer);
  }, []);
  return (
    <>
      {page !== "personal" && (
        <Panel
          label="Effective permissions"
          load={() =>
            session.permissions.includes("Members")
              ? Promise.all([getUsers(view), getTeams(view)])
              : Promise.resolve<[Member[], Team[]]>([[], []])
          }
        >
          {([users, teams]) => (
            <IssueForm view={view} users={users} teams={teams} />
          )}
        </Panel>
      )}
      <Panel
        label={page === "personal" ? "My keys" : "Project keys"}
        load={async () =>
          collect(async (cursor) => {
            const result = await read(
              api.GET(
                page === "personal" ? `${base}/my-keys` : `${base}/keys`,
                { params: { path, query: { cursor } } },
              ),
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
            remaining_budget: k.remaining,
            remaining:
              Date.parse(k.expires_at) -
              Date.parse(k.server_time) -
              Math.max(0, tick - k.received),
          }));
          const soon = timed
            .filter(
              (k) =>
                !k.revoked_at &&
                !k.paused &&
                !k.rotated &&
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
                  head={[
                    "Prefix",
                    "Expires",
                    "Status",
                    "Owner and grants",
                    "Minute limits",
                    "Remaining budget",
                    "Attempts and charges",
                    "Actions",
                  ]}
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
                      ) : k.paused ? (
                        t("Paused")
                      ) : k.rotated ? (
                        t("Rotated")
                      ) : k.remaining <= (horizon || 7) * 86400000 ? (
                        <strong>
                          {t("Expires in {time}", { time: countdown })}
                        </strong>
                      ) : (
                        t("Active")
                      ),
                      <span>
                        {k.principal} {k.team_id} · {k.permissions?.join(", ")}
                      </span>,
                      `RPM ${k.rpm ?? "—"} · TPM ${k.tpm ?? "—"}`,
                      k.budget
                        ? `${k.remaining_budget} / ${k.budget} ${k.currency}`
                        : "—",
                      [
                        k.attempts ?? 0,
                        ...Object.entries(k.charges ?? {}).map(
                          ([currency, amount]) => amount + " " + currency,
                        ),
                      ].join(" · "),
                      active && (
                        <div className="row">
                          {page !== "personal" && !k.rotated && (
                            <Confirm
                              label={t(k.paused ? "Resume" : "Pause")}
                              impact={t("Update access for {prefix}.", {
                                prefix: k.prefix,
                              })}
                              done={refresh}
                              run={async (reason) => {
                                await read(
                                  api.POST(`${base}/keys/{id}/pause`, {
                                    params: { path: p, header },
                                    body: {
                                      reason,
                                      confirm: true,
                                      paused: !k.paused,
                                    },
                                  }),
                                );
                              }}
                            />
                          )}
                          {!k.paused && !k.rotated && (
                            <Confirm
                              label={t("Rotate")}
                              impact={t(
                                "Replace {prefix} immediately with grants {grant} for {principal}.",
                                {
                                  prefix: k.prefix,
                                  grant: k.permissions?.join(", ") ?? "—",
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
                                          "Idempotency-Key":
                                            crypto.randomUUID(),
                                        },
                                      },
                                      body: {
                                        reason,
                                        confirm: true,
                                        principal: k.principal,
                                        permissions: k.permissions,
                                        expires_ms: Date.parse(k.expires_at),
                                        grace_ms: 0,
                                      },
                                    }),
                                  )
                                ).key ?? undefined
                              }
                            />
                          )}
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
  const [responses, choose] = useState(false),
    [tokens, record] = useState<number>();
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
          record(undefined);
          fail(undefined);
          const form = new FormData(e.currentTarget);
          try {
            const res = await fetch(
              responses ? "/v1/responses" : "/v1/chat/completions",
              {
                credentials: "omit",
                method: "POST",
                cache: "no-store",
                redirect: "error",
                headers: {
                  Authorization: "Bearer " + form.get("key"),
                  "Content-Type": "application/json",
                },
                body: JSON.stringify(
                  responses
                    ? {
                        model: form.get("alias"),
                        input: form.get("message"),
                        store: false,
                        max_output_tokens: 64,
                      }
                    : {
                        model: form.get("alias"),
                        messages: [
                          { role: "user", content: form.get("message") },
                        ],
                      },
                ),
              },
            );
            if (!res.ok) {
              if (res.status === 401)
                return fail("This key is invalid or expired.");
              if (res.status === 403)
                return fail("The key does not have access to this model.");
              if (
                res.status === 429 &&
                (await res.json().catch(() => null))?.error?.code ===
                  "budget_exceeded"
              )
                return fail("The available budget is insufficient.");
              throw new Failure(res.status);
            }
            const data = await res.json();
            const texts: string[] = [];
            if (responses && Array.isArray(data?.output)) {
              for (const item of data.output) {
                if (
                  item?.type !== "message" ||
                  item.role !== "assistant" ||
                  !Array.isArray(item.content)
                )
                  continue;
                for (const part of item.content)
                  if (
                    part?.type === "output_text" &&
                    typeof part.text === "string"
                  )
                    texts.push(part.text);
              }
              if (data.status === "incomplete")
                fail("The model returned an incomplete response.");
            }
            const text = responses
              ? texts.join("")
              : data?.choices?.[0]?.message?.content;
            if (Number.isSafeInteger(data?.usage?.total_tokens))
              record(data.usage.total_tokens);
            if (typeof text === "string" && text) show(text);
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
          {t("API endpoint")}
          <select
            disabled={busy}
            value={responses ? "responses" : "chat"}
            onChange={(e) => {
              choose(e.target.value === "responses");
              show("");
              fail(undefined);
              record(undefined);
            }}
          >
            <option value="chat">
              Chat Completions · /v1/chat/completions
            </option>
            <option value="responses">Responses · /v1/responses</option>
          </select>
        </label>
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
      {tokens !== undefined && (
        <p>{t("Total tokens: {count}", { count: tokens })}</p>
      )}
    </section>
  );
}
