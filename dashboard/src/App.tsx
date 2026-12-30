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
  const [user, set] = useState<Project>(),
    [error, fail] = useState(""),
    [busy, wait] = useState(false);
  const [selected, go] = useState(current),
    [days, period] = useState(7),
    [time, tick] = useState(Date.now);
  const page = Object.hasOwn(routes, selected) ? (selected as Page) : undefined;
  const name = page ? routes[page][0] : "Page not found";
  useEffect(() => {
    const change = () => go(current());
    window.addEventListener("hashchange", change);
    return () => window.removeEventListener("hashchange", change);
  }, []);
  useEffect(() => {
    document.title = title(
      !user ? "Sign in" : page === "overview" ? undefined : name,
    );
  }, [user, name]);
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
          <h1>Sign in</h1>
          <p>Use your organization account to access this project.</p>
          {error && <p role="alert">{error}</p>}
          <a className="primary" href="/auth/login">
            Sign in with your organization
          </a>
        </section>
      </main>
    );
  if (!user)
    return (
      <main className="signin">
        <section>
          {logo}
          <h1>Sign in</h1>
          <p>Connect to a project with your identity token.</p>
          <form
            autoComplete="off"
            onSubmit={async (e) => {
              e.preventDefault();
              if (busy) return;
              wait(true);
              fail("");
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
              Organization ID
              <input required name="org" pattern="[0-9a-fA-F\-]{36}" />
            </label>
            <label>
              Project ID
              <input required name="project" pattern="[0-9a-fA-F\-]{36}" />
            </label>
            <label>
              Identity token
              <input type="password" autoComplete="off" required name="token" />
            </label>
            {error && <p role="alert">{error}</p>}
            <button className="primary" disabled={busy}>
              {busy ? "Connecting…" : "Sign in"}
            </button>
          </form>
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
                  <small>Monitor</small>
                ) : key === "models" ? (
                  <small>Gateway</small>
                ) : key === "access" ? (
                  <small>Administration</small>
                ) : null}
                <a
                  href={"#" + key}
                  aria-current={page === key ? "page" : undefined}
                >
                  <Icon size={17} />
                  {name}
                </a>
              </div>
            );
          })}
        </nav>
        <button className="logout" onClick={logout}>
          <LogOut size={16} /> Sign out
        </button>
      </aside>
      <main>
        <header>
          <Folder size={17} />
          <span title={user.path.project}>{session.name}</span>
          <ChevronRight size={14} />
          {name}
          <b>{session.role}</b>
        </header>
        <article>
          <div className="row">
            <h1>{name}</h1>
            {page !== "reconciliation" && (
              <select
                aria-label="Time range"
                value={days}
                onChange={(e) => {
                  period(Number(e.target.value));
                  refresh();
                }}
              >
                {[1, 7, 30, 90].map((d) => (
                  <option key={d} value={d}>
                    Last {d === 1 ? "24 hours" : d + " days"}
                  </option>
                ))}
              </select>
            )}
            <button aria-label="Refresh" onClick={refresh}>
              <RefreshCw size={16} />
            </button>
          </div>
          {!page ? (
            <p>
              Return to <a href="#overview">{brand}</a>
            </p>
          ) : !session.permissions.includes(routes[page][2]) ? (
            <section role="alert">
              Access denied. This page requires {routes[page][2]} permission.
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
