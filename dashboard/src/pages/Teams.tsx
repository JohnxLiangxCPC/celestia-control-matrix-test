import { useState } from "react";
import { base, read, type Result } from "../api/client";
import { Grid, Panel, collect, Confirm, type View } from "../components/shared";
import { getUsers, type Member } from "./Users";
import { useLocale } from "../locale";

export type Team = Result<"listTeams">["data"][number];
export function getTeams({ api, path }: View) {
  return collect((cursor) =>
    read(api.GET(`${base}/teams`, { params: { path, query: { cursor } } })),
  );
}
function Membership({
  view,
  users,
  team,
}: {
  view: View;
  users: Member[];
  team?: Team;
}) {
  const { api, path, refresh } = view;
  const { t } = useLocale();
  const [value, set] = useState(team?.name ?? "");
  const [members, select] = useState(team?.members ?? []);
  const name = value.trim();
  return (
    <>
      {!team && (
        <label>
          {t("Team name")}
          <input
            value={value}
            onChange={(e) => set(e.target.value)}
            maxLength={256}
          />
        </label>
      )}
      <fieldset className="choices">
        <legend>{t("Team members")}</legend>
        {users
          .filter((u) => u.is_owner || u.role)
          .map((u) => (
            <label key={u.id}>
              <input
                type="checkbox"
                checked={members.includes(u.id)}
                onChange={(e) =>
                  select(
                    e.target.checked
                      ? [...members, u.id]
                      : members.filter((id) => id !== u.id),
                  )
                }
              />
              {u.subject}
            </label>
          ))}
      </fieldset>
      {name && (
        <Confirm
          label={t(team ? "Save members" : "Create team")}
          impact={t(
            "Set {team} to {count} members. This does not change project roles.",
            { team: name, count: members.length },
          )}
          done={refresh}
          run={async (reason) => {
            const body = { members, reason, confirm: true };
            if (team)
              await read(
                api.PATCH(`${base}/teams/{id}`, {
                  params: {
                    path: { ...path, id: team.id },
                    header: { "If-Match": `"${team.version}"` },
                  },
                  body,
                }),
              );
            else
              await read(
                api.POST(`${base}/teams`, {
                  params: { path },
                  body: { ...body, name },
                }),
              );
          }}
        />
      )}
    </>
  );
}
export function Teams(view: View) {
  const { t } = useLocale();
  return (
    <Panel
      label="Project teams"
      load={() => Promise.all([getTeams(view), getUsers(view)])}
    >
      {([teams, users]) => (
        <>
          <Membership view={view} users={users} />
          <Grid
            page="teams"
            head={["Team name", "Team members", "Actions"]}
            rows={teams.map((team) => [
              team.name,
              team.members.length,
              <details key={team.id}>
                <summary>{t("Edit members")}</summary>
                <Membership team={team} users={users} view={view} />
              </details>,
            ])}
          />
        </>
      )}
    </Panel>
  );
}
