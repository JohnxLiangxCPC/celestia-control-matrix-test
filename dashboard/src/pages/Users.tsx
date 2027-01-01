import { useState } from "react";
import { read, type Result } from "../api/client";
import { Panel, Grid, Confirm, collect, type View } from "../components/shared";
import { useLocale } from "../locale";

export const members = "/admin/v1/orgs/{org}/members";
export type Member = Result<"getMembers">["data"][number];
export function getUsers({ api, path }: View) {
  return collect((cursor) =>
    read(api.GET(members, { params: { path, query: { cursor } } })),
  );
}
const roles = {
  developer: "Developer",
  admin: "Admin",
  auditor: "Auditor",
} as const;
function RoleEditor({ view, user }: { view: View; user?: Member }) {
  const { t } = useLocale();
  const [subject, setSubject] = useState(user?.subject ?? "");
  const [role, select] = useState(user?.role ?? "developer");
  const { api, path, refresh } = view;
  return (
    <div className="controls">
      {!user && (
        <label>
          {t("Identity subject")}
          <input
            value={subject}
            maxLength={256}
            autoComplete="off"
            onChange={(e) => setSubject(e.target.value)}
          />
        </label>
      )}
      <label>
        {t("Project role")}
        <select value={role} onChange={(e) => select(e.target.value)}>
          {Object.entries(roles).map(([value, title]) => (
            <option key={value} value={value}>
              {t(title)}
            </option>
          ))}
        </select>
      </label>
      {subject.trim() && role !== user?.role && (
        <Confirm
          label={t(user ? "Change role" : "Add user")}
          impact={t("Grant {role} to {subject} in this project.", {
            role: t(roles[role as keyof typeof roles]),
            subject: subject.trim(),
          })}
          done={refresh}
          run={async (reason) => {
            const body = { role, reason, confirm: true };
            if (user)
              await read(
                api.PATCH(`${members}/{id}`, {
                  params: {
                    path: { ...path, id: user.id },
                    header: { "If-Match": `"${user.version}"` },
                  },
                  body,
                }),
              );
            else
              await read(
                api.POST(members, {
                  params: { path },
                  body: { ...body, subject: subject.trim() },
                }),
              );
          }}
        />
      )}
    </div>
  );
}
export function UsersPage(view: View) {
  const { t, label } = useLocale();
  return (
    <>
      <section>
        <h2>{t("Add user")}</h2>
        <p>
          {t(
            "Use the subject from your identity provider. Role changes do not revoke existing keys.",
          )}
        </p>
        <RoleEditor view={view} />
      </section>
      <Panel label="Project users" load={() => getUsers(view)}>
        {(users) => (
          <Grid
            page="users"
            head={["Identity subject", "Project role", "User ID", "Actions"]}
            rows={users.map((u) => [
              u.subject,
              u.is_owner
                ? t("Owner")
                : u.role
                  ? label(u.role[0].toUpperCase() + u.role.slice(1))
                  : t("No project role"),
              u.id,
              !u.is_owner && u.role && Object.hasOwn(roles, u.role) ? (
                <RoleEditor key={u.id} user={u} view={view} />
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
