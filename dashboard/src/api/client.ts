import createClient from "openapi-fetch";
import type { paths, operations } from "./generated/schema";
export const base = "/admin/v1/orgs/{org}/projects/{project}";
export type Scope = { org: string; project: string };
export type Result<T extends keyof operations> =
  operations[T]["responses"][200]["content"]["application/json"];
export type Session = Result<"getProjectsProjectSession">;
export type Permission = Session["permissions"][number];
export function connect(token?: string) {
  return createClient<paths>({
    baseUrl: location.origin,
    cache: "no-store",
    redirect: "error",
    credentials: "same-origin",
    headers: token ? { Authorization: "Bearer " + token } : undefined,
  });
}
export class Failure extends Error {
  constructor(readonly status: number) {
    super(
      status === 403
        ? "Access denied. Request permission from a project owner."
        : status === 401
          ? "Your session is invalid or expired. Sign in again."
          : status === 412
            ? "The version changed. Refresh and review the latest changes."
            : status === 422
              ? "Check the values and try again."
              : status === 409
                ? "This change conflicts with an existing record."
                : "Unable to reach the service. Refresh to check the current state.",
    );
  }
}
export async function read<T>(
  operation: Promise<{ response: Response; data?: T }>,
): Promise<T> {
  const result = await operation.catch(() => {
    throw new Failure(0);
  });
  if (!result.response.ok || result.data === undefined)
    throw new Failure(result.response.status);
  return result.data;
}
export type Project = {
  api: ReturnType<typeof connect>;
  path: Scope;
  session: Session;
};
