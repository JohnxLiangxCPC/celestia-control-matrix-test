import { useState } from "react";
import { base, read, type Result } from "../api/client";
import { Panel, type View } from "../components/shared";
import { useLocale } from "../locale";
import { Editor } from "./Revisions";
import { getUsers, type Member } from "./Users";

type Inventory = Result<"getModelInventory">;
type Current = Result<"getProjectsProjectCurrent">;
type Target = Inventory["data"][number] & { weight: number; priority: number };
type Draft = {
  providers: Record<string, { adapter: string; secret_ref: string }>;
  routes: Record<string, Target[]>;
  policies: { principal: string; allow: string[]; deny: string[] }[];
  nodes: string[];
};
function Form({
  view,
  inventory,
  users,
  current,
}: {
  view: View;
  inventory: Inventory;
  users: Member[];
  current: Current;
}) {
  const { t } = useLocale();
  const [alias, rename] = useState("");
  const [draft, stage] = useState(
    () =>
      ({
        scope: { org_id: view.path.org, project_id: view.path.project },
        nodes: [],
        providers: {},
        routes: {},
        tools: [],
        agents: [],
        fallbacks: {},
        policies: [],
        ...current.draft,
      }) as Draft,
  );
  const [review, setReview] = useState(false);
  if (!inventory.data.length)
    return (
      <p>
        {t(
          "No model prices registered. Ask an operator to configure the inventory.",
        )}
      </p>
    );
  if (
    !draft.routes ||
    !draft.providers ||
    !Array.isArray(draft.policies) ||
    !Array.isArray(draft.nodes)
  )
    return (
      <p role="alert">{t("The editor needs a valid project revision.")}</p>
    );
  return (
    <>
      <p>
        {t(
          "Existing targets and explicit denials are preserved. Review the draft and validate before publishing.",
        )}
      </p>
      <label>
        {t("Model alias")}
        <input
          list="route-names"
          value={alias}
          maxLength={128}
          onChange={(e) => rename(e.target.value)}
        />
      </label>
      <datalist id="route-names">
        {Object.keys(draft.routes).map((name) => (
          <option key={name} value={name} />
        ))}
      </datalist>
      <TargetForm
        key={alias}
        alias={alias}
        inventory={inventory}
        users={users}
        draft={draft}
        stage={(next) => {
          stage(next);
          setReview(true);
        }}
      />
      {review && (
        <section>
          <h3>{t("Review staged changes")}</h3>
          <Editor
            key={JSON.stringify(draft)}
            view={view}
            revision={current.revision}
            draft={current.draft}
            initial={draft}
          />
        </section>
      )}
    </>
  );
}
function TargetForm({
  draft,
  alias,
  inventory,
  users,
  stage,
}: {
  draft: Draft;
  alias: string;
  inventory: Inventory;
  users: Member[];
  stage: (d: Draft) => void;
}) {
  const { t } = useLocale();
  const targets = Object.hasOwn(draft.routes, alias) ? draft.routes[alias] : [];
  const [index, pick] = useState(
    Math.max(
      0,
      inventory.data.findIndex((x) =>
        targets.some(
          (r) =>
            x.provider === r.provider &&
            x.model === r.model &&
            x.rate_id === r.rate_id,
        ),
      ),
    ),
  );
  const target = inventory.data[index];
  const provider = Object.hasOwn(draft.providers, target.provider)
    ? draft.providers[target.provider]
    : undefined;
  const grant = "model:" + alias;
  const [nodes, assign] = useState(draft.nodes);
  const [allowed, select] = useState(
    draft.policies
      .filter((p) => p.allow.includes(grant))
      .map((p) => p.principal),
  );
  const [reference, bind] = useState(inventory.references[0]);
  const [adapter, adapt] = useState(inventory.adapters[0]);
  const match = targets.find(
    (r) => r.provider === target.provider && r.model === target.model,
  );
  const [priority, rank] = useState(match?.priority ?? 0),
    [weight, setWeight] = useState(match?.weight ?? 1);
  function apply() {
    const next = structuredClone(draft);
    if (!provider)
      next.providers[target.provider] = { adapter, secret_ref: reference };
    next.nodes = nodes;
    const route = { ...target, priority, weight };
    next.routes[alias] = match
      ? targets.map((r) => (r === match ? route : r))
      : [...targets, route];
    for (const u of users) {
      const policy = next.policies.find((p) => p.principal === u.id);
      if (policy) {
        policy.allow = policy.allow.filter((p) => p !== grant);
        if (allowed.includes(u.id) && !policy.deny.includes(grant))
          policy.allow.push(grant);
      } else if (allowed.includes(u.id))
        next.policies.push({ principal: u.id, allow: [grant], deny: [] });
    }
    stage(next);
  }
  const valid =
    /^[a-zA-Z0-9][a-zA-Z0-9_./-]*$/.test(alias) &&
    nodes.length > 0 &&
    !!(provider || (adapter && reference)) &&
    [priority, weight].every(
      (v) => Number.isInteger(v) && v >= 0 && v <= 65535,
    ) &&
    weight > 0;
  return (
    <>
      <div className="controls">
        <label>
          {t("Target and price version")}
          <select
            value={index}
            onChange={(e) => {
              const i = Number(e.target.value),
                x = inventory.data[i],
                r = targets.find(
                  (y) => x.provider === y.provider && x.model === y.model,
                );
              pick(i);
              rank(r?.priority ?? 0);
              setWeight(r?.weight ?? 1);
            }}
          >
            {inventory.data.map((x, i) => (
              <option key={i} value={i}>
                {x.provider} · {x.model} · {x.rate_id}
              </option>
            ))}
          </select>
        </label>
        {provider ? (
          <code>
            {provider.adapter} · {provider.secret_ref}
          </code>
        ) : (
          <>
            <label>
              {t("Adapter")}
              <select value={adapter} onChange={(e) => adapt(e.target.value)}>
                {inventory.adapters.map((v) => (
                  <option key={v}>{v}</option>
                ))}
              </select>
            </label>
            <label>
              {t("Credential reference")}
              <select value={reference} onChange={(e) => bind(e.target.value)}>
                {inventory.references.map((v) => (
                  <option key={v}>{v}</option>
                ))}
              </select>
            </label>
          </>
        )}
        <label>
          {t("Priority")}
          <input
            type="number"
            min="0"
            max="65535"
            value={priority}
            onChange={(e) => rank(Number(e.target.value))}
          />
        </label>
        <label>
          {t("Weight")}
          <input
            type="number"
            min="1"
            max="65535"
            value={weight}
            onChange={(e) => setWeight(Number(e.target.value))}
          />
        </label>
      </div>
      <fieldset className="choices">
        <legend>{t("Target nodes")}</legend>
        {inventory.nodes.map((n) => (
          <label key={n}>
            <input
              type="checkbox"
              checked={nodes.includes(n)}
              onChange={(e) =>
                assign(
                  e.target.checked
                    ? [...nodes, n]
                    : nodes.filter((x) => x !== n),
                )
              }
            />
            {n}
          </label>
        ))}
      </fieldset>
      <fieldset className="choices">
        <legend>{t("Model access")}</legend>
        {users.map((u) => (
          <label key={u.id}>
            <input
              type="checkbox"
              checked={allowed.includes(u.id)}
              disabled={draft.policies.some(
                (p) => p.principal === u.id && p.deny.includes(grant),
              )}
              onChange={(e) =>
                select(
                  e.target.checked
                    ? [...allowed, u.id]
                    : allowed.filter((x) => x !== u.id),
                )
              }
            />
            {u.subject}
          </label>
        ))}
      </fieldset>
      <button disabled={!valid} onClick={apply}>
        {t("Stage route and grants")}
      </button>
    </>
  );
}
export function Models({ view }: { view: View }) {
  const params = { path: view.path };
  return (
    <Panel
      label="Route editor"
      load={() =>
        Promise.all([
          read(view.api.GET(`${base}/current`, { params })),
          read(view.api.GET(`${base}/inventory`, { params })),
          getUsers(view),
        ])
      }
    >
      {([current, inventory, users]) => (
        <Form
          view={view}
          current={current}
          inventory={inventory}
          users={users.filter(
            (u) =>
              u.is_owner ||
              ["admin", "developer", "service"].includes(u.role ?? ""),
          )}
        />
      )}
    </Panel>
  );
}
