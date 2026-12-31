import type { Message } from "../messages";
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
const failures: Partial<Record<number, Message>> = {
  400: "Check the values and try again.",
  401: "Your session is invalid or expired. Sign in again.",
  403: "Access denied. Request permission from a project owner.",
  404: "The requested resource was not found.",
  409: "This change conflicts with an existing record.",
  412: "The version changed. Refresh and review the latest changes.",
  413: "The request exceeds the size limit.",
  422: "Check the values and try again.",
  429: "Too many requests. Check usage before retrying.",
};
export class Failure extends Error {
  readonly key: Message;
  constructor(readonly status: number) {
    const key =
      failures[status] ??
      "Unable to reach the service. Refresh to check the current state.";
    super(key);
    this.key = key;
  }
}

export function failureMessage(
  error: unknown,
  fallback: Message = "Unable to reach the service. Refresh to check the current state.",
): Message {
  return error instanceof Failure ? error.key : fallback;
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
