import { useState } from "react";
import { read } from "../api/client";
import { Panel, Grid, Confirm, collect, type View } from "../components/shared";
import { useLocale } from "../locale";

const projects = "/admin/v1/orgs/{org}/projects";
export function Projects({ path, api, refresh }: View) {
  const { t } = useLocale();
  const [value, set] = useState("");
  const name = value.trim();
  return (
    <>
      <section>
        <h2>{t("Create project")}</h2>
        <p>
          {t(
            "New projects need a gateway binding, pricing and budgets before use.",
          )}
        </p>
        <div className="controls">
          <label>
            {t("Project name")}
            <input
              maxLength={256}
              value={value}
              onChange={(e) => set(e.target.value)}
            />
          </label>
          {name && (
            <Confirm
              label={t("Create project")}
              impact={t("Create {name} in this organization.", { name })}
              run={async (reason) => {
                await read(
                  api.POST(projects, {
                    params: { path },
                    body: { name, reason, confirm: true },
                  }),
                );
              }}
              done={refresh}
            />
          )}
        </div>
      </section>
      <Panel
        label="Organization projects"
        load={() =>
          collect((cursor) =>
            read(api.GET(projects, { params: { path, query: { cursor } } })),
          )
        }
      >
        {(items) => (
          <Grid
            page="projects"
            head={["Name", "Project ID", "Version", "Status"]}
            rows={items.map((p) => [
              p.name,
              p.id,
              p.version,
              p.id === path.project ? (
                <strong>{t("Current project")}</strong>
              ) : (
                "—"
              ),
            ])}
          />
        )}
      </Panel>
    </>
  );
}
