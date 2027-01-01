import { SystemSettings } from "./components/SystemSettings";
import { ValidatedForm } from "./components/shared";
import { useLocale } from "./locale";
import type { Message } from "./messages";
import { useState, useEffect } from "react";
import { Orbit, LogOut, RefreshCw, ChevronRight, Folder } from "lucide-react";
import { brand, title } from "./brand";
import { routes, type Page } from "./routes";
import { connect, read, base, type Project } from "./api/client";
import { Content } from "./pages/Content";
const logo = (
  <strong className="brand">
    <Orbit aria-hidden size={28} />
    {brand}
  </strong>
);
const oidc = Boolean(
  document.querySelector('meta[name="celestia-auth"][content="oidc"]'),
);
const current = () => location.hash.slice(1) || "overview";
export function App() {
  const { t, label } = useLocale();
  const [user, set] = useState<Project>(),
    [error, fail] = useState<Message>(),
    [busy, wait] = useState(false);
  const [selected, go] = useState(current),
    [days, period] = useState(7),
    [time, tick] = useState(Date.now);
  const page = Object.hasOwn(routes, selected) ? (selected as Page) : undefined;
  const name = t(page ? routes[page][0] : "Page not found");
  useEffect(() => {
    const change = () => go(current());
    window.addEventListener("hashchange", change);
    return () => window.removeEventListener("hashchange", change);
  }, []);
  useEffect(() => {
    document.title = title(
      !user ? t("Sign in") : page === "overview" ? undefined : name,
    );
  }, [user, name, t]);
  useEffect(() => {
    if (!oidc) return;
    const controller = new AbortController();
    let expiry: number | undefined;
    async function restore() {
      try {
        const response = await fetch("/auth/session", {
          cache: "no-store",
          redirect: "error",
          signal: controller.signal,
        });
        if (response.status === 401) return;
        if (!response.ok) throw Error();
        const { org, project, remaining } = await response.json();
        const api = connect();
        const path = { org, project };
        const session = await read(
          api.GET(`${base}/session`, { params: { path } }),
        );
        if (controller.signal.aborted) return;
        set({ api, path, session });
        expiry = window.setTimeout(() => {
          set(undefined);
          fail("Your session expired. Sign in again.");
        }, remaining * 1000);
      } catch {
        if (!controller.signal.aborted)
          fail("Could not restore access. Sign in again.");
      }
    }
    void restore();
    return () => {
      controller.abort();
      window.clearTimeout(expiry);
    };
  }, []);
  async function logout() {
    if (oidc) {
      try {
        const response = await fetch("/auth/logout", {
          method: "POST",
          redirect: "error",
        });
        if (!response.ok) throw Error();
        location.replace("/");
      } catch {
        fail(
          "Sign-out was not confirmed. Close this browser and contact your administrator.",
        );
      }
    }
    set(undefined);
  }
  if (!user && oidc)
    return (
      <main className="signin">
        <section>
          {logo}
          <h1>{t("Sign in")}</h1>
          <p>{t("Use your organization account to access this project.")}</p>
          {error && <p role="alert">{t(error)}</p>}
          <a className="primary" href="/auth/login">
            {t("Sign in with your organization")}
          </a>
          <SystemSettings />
        </section>
      </main>
    );
  if (!user)
    return (
      <main className="signin">
        <section>
          {logo}
          <h1>{t("Sign in")}</h1>
          <p>{t("Connect to a project with your identity token.")}</p>
          <ValidatedForm
            autoComplete="off"
            onSubmit={async (e) => {
              e.preventDefault();
              if (busy) return;
              wait(true);
              fail(undefined);
              const values = new FormData(e.currentTarget),
                path = {
                  org: String(values.get("org")),
                  project: String(values.get("project")),
                };
              const api = connect(String(values.get("token")));
              try {
                const session = await read(
                  api.GET(`${base}/session`, { params: { path } }),
                );
                set({ api, path, session });
              } catch {
                fail(
                  "Sign-in failed. Check your project and token, then try again.",
                );
              } finally {
                wait(false);
              }
            }}
          >
            <label>
              {t("Organization ID")}
              <input required name="org" pattern="[0-9a-fA-F\-]{36}" />
            </label>
            <label>
              {t("Project ID")}
              <input required name="project" pattern="[0-9a-fA-F\-]{36}" />
            </label>
            <label>
              {t("Identity token")}
              <input type="password" autoComplete="off" required name="token" />
            </label>
            {error && <p role="alert">{t(error)}</p>}
            <button className="primary" disabled={busy}>
              {t(busy ? "Connecting…" : "Sign in")}
            </button>
          </ValidatedForm>
          <SystemSettings />
        </section>
      </main>
    );
  const { session } = user,
    until = Math.floor(time / 1000) + 1;
  const refresh = () => tick(Date.now());
  return (
    <div className="shell">
      <aside>
        <a href="#overview">{logo}</a>
        <nav aria-label={brand}>
          {(Object.keys(routes) as Page[]).map((key) => {
            const [name, Icon] = routes[key];
            return (
              <div key={key}>
                {key === "overview" ? (
                  <small>{t("Monitor")}</small>
                ) : key === "providers" ? (
                  <small>{t("Gateway")}</small>
                ) : key === "users" ? (
                  <small>{t("Access management")}</small>
                ) : key === "personal" ? (
                  <small>{t("Developer center")}</small>
                ) : key === "revisions" ? (
                  <small>{t("Administration")}</small>
                ) : null}
                <a
                  href={"#" + key}
                  aria-current={page === key ? "page" : undefined}
                >
                  <Icon size={17} />
                  {t(name)}
                </a>
              </div>
            );
          })}
        </nav>
        <button className="logout" onClick={logout}>
          <LogOut size={16} /> {t("Sign out")}
        </button>
      </aside>
      <main>
        <header>
          <Folder size={17} />
          <span className="project-name" title={user.path.project}>
            {session.name}
          </span>
          <ChevronRight className="breadcrumb" size={14} />
          <span className="breadcrumb">{name}</span>
          <b>{label(session.role)}</b>
          <SystemSettings />
        </header>
        <article>
          <div className="row">
            <h1>{name}</h1>
            {![
              "reconciliation",
              "users",
              "teams",
              "projects",
              "providers",
              "guide",
              "personal",
              "catalog",
            ].includes(page ?? "") && (
              <select
                aria-label={t("Time range")}
                value={days}
                onChange={(e) => {
                  period(Number(e.target.value));
                  refresh();
                }}
              >
                {[1, 7, 30, 90].map((d) => (
                  <option key={d} value={d}>
                    {d === 1
                      ? t("Last 24 hours")
                      : t("Last {days} days", { days: d })}
                  </option>
                ))}
              </select>
            )}
            <button aria-label={t("Refresh")} onClick={refresh}>
              <RefreshCw size={16} />
            </button>
          </div>
          {!page ? (
            <p>
              {t("Return to")} <a href="#overview">{brand}</a>
            </p>
          ) : !session.permissions.includes(routes[page][2]) ? (
            <section role="alert">
              {t("Access denied. This page requires {permission} permission.", {
                permission: label(routes[page][2]),
              })}
            </section>
          ) : (
            <Content
              key={page + time}
              {...user}
              page={page}
              range={{ since: until - days * 86400, until }}
              refresh={refresh}
            />
          )}
        </article>
      </main>
    </div>
  );
}
