import {
  BookOpen,
  Boxes,
  KeySquare,
  Cable,
  UsersRound,
  FolderKanban,
  Users,
  LayoutDashboard,
  ClipboardList,
  Layers,
  Blocks,
  Bot,
  KeyRound,
  ChartNoAxesCombined,
  GitBranch,
  ScrollText,
  Activity,
  Send,
} from "lucide-react";
import type { Permission } from "./api/client";

export const routes = {
  overview: ["Overview", LayoutDashboard, "Audit", "No usage in this period."],
  traces: ["Traces", Activity, "Audit", "No traces match these filters."],
  usage: [
    "Budget & usage",
    ChartNoAxesCombined,
    "Audit",
    "No budget windows or charges in this period.",
  ],
  reconciliation: [
    "Reconciliation",
    ClipboardList,
    "Audit",
    "No pending holds match this filter.",
  ],
  providers: [
    "Providers",
    Cable,
    "Members",
    "No approved connections. Ask an operator to register a managed upstream.",
  ],
  models: ["Model Management", Layers, "Drafts", "No model routes configured."],
  tools: ["MCP tools", Blocks, "Drafts", "No registered tools."],
  agents: ["Agents & tasks", Bot, "OwnTasks", "No tasks in this period."],
  trial: [
    "Trial request",
    Send,
    "Use",
    "Enter a model alias and a project key.",
  ],
  users: ["Users", Users, "Members", "No users found."],
  teams: ["Teams", UsersRound, "Members", "No teams yet."],
  projects: ["Projects", FolderKanban, "Members", "No projects found."],
  access: ["Identity & keys", KeyRound, "Keys", "No keys have been issued."],
  personal: [
    "My keys",
    KeySquare,
    "Use",
    "Ask a project owner to issue your first key.",
  ],
  catalog: [
    "Available models",
    Boxes,
    "Use",
    "No model grants in the current revision.",
  ],
  guide: ["API guide", BookOpen, "Use", "Choose a model to see the examples."],
  revisions: ["Revisions", GitBranch, "Audit", "No revisions in this period."],
  audit: ["Audit log", ScrollText, "Audit", "No events in this period."],
} as const satisfies Record<
  string,
  readonly [string, unknown, Permission, string]
>;
export type Page = keyof typeof routes;
