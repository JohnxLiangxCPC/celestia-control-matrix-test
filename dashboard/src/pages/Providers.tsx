import { useState } from "react";
import { base, read, failureMessage, type Result } from "../api/client";
import { Panel, Confirm, type View } from "../components/shared";
import { useLocale } from "../locale";
import type { Message } from "../messages";

type Slot = Result<"listConnections">["data"][number];
function Connection({
  slot: s,
  view: { api, path, refresh },
}: {
  slot: Slot;
  view: View;
}) {
  const { t } = useLocale();
  const [credential, set] = useState(""),
    [enabled, toggle] = useState(s.enabled),
    [timeout, adjust] = useState(s.timeout),
    [status, show] = useState<Message>(),
    [busy, wait] = useState(false);
  const valid =
    Number.isInteger(timeout) &&
    timeout >= 1 &&
    timeout <= 300 &&
    (s.configured || !!credential);
  const verified = status === "Connection verified";
  async function send(operation: "test" | "save", reason: string) {
    const { origin, adapter, model, provider, slot } = s;
    const { ok } = await read(
      api.POST(`${base}/provider-access`, {
        params: { path, header: { "If-Match": `"${s.version}"` } },
        body: {
          origin,
          adapter,
          model,
          provider,
          slot,
          credential,
          timeout,
          enabled,
          operation,
          reason,
          confirm: true,
        },
      }),
    );
    if (!ok) {
      show("The provider rejected the check or could not be reached.");
      throw Error();
    }
  }
  return (
    <section>
      <h3>
        {s.provider} · {s.model}
      </h3>
      <code>
        {s.adapter} · {s.origin}
      </code>
      <p>
        {t(
          s.configured
            ? "Leave blank to keep the current key."
            : "Test the approved endpoint before enabling it.",
        )}
      </p>
      <fieldset className="controls" disabled={busy}>
        <label>
          {t("Upstream API key")}
          <input
            type="password"
            value={credential}
            autoComplete="off"
            maxLength={4096}
            onChange={(e) => {
              show(undefined);
              set(e.target.value);
            }}
          />
        </label>
        <label>
          {t("Timeout (seconds)")}
          <input
            type="number"
            min="1"
            max="300"
            value={timeout || ""}
            onChange={(e) => adjust(Number(e.target.value))}
          />
        </label>
        <label>
          <input
            type="checkbox"
            checked={enabled}
            onChange={(e) => toggle(e.target.checked)}
          />
          {t("Enabled")}
        </label>
        <button
          disabled={!valid}
          onClick={async () => {
            wait(true);
            show(undefined);
            try {
              await send("test", "Connection check");
              show("Connection verified");
            } catch (e) {
              show(
                failureMessage(
                  e,
                  "The provider rejected the check or could not be reached.",
                ),
              );
            } finally {
              wait(false);
            }
          }}
        >
          {t("Test connection")}
        </button>
        {valid && (!enabled || verified) && (
          <Confirm
            label={t("Save connection")}
            impact={t("Apply these settings to {name} for new requests.", {
              name: s.provider,
            })}
            done={refresh}
            run={(reason) => send("save", reason)}
          />
        )}
      </fieldset>
      {status && <p role={verified ? "status" : "alert"}>{t(status)}</p>}
    </section>
  );
}
export function Providers(view: View) {
  const { t } = useLocale();
  return (
    <Panel
      label="Providers"
      load={() =>
        read(
          view.api.GET(`${base}/provider-access`, {
            params: { path: view.path },
          }),
        )
      }
    >
      {({ data }) =>
        data.length ? (
          data.map((slot) => (
            <Connection key={slot.slot} view={view} slot={slot} />
          ))
        ) : (
          <p className="empty">
            {t(
              "No approved connections. Ask an operator to register a managed upstream.",
            )}
          </p>
        )
      }
    </Panel>
  );
}
