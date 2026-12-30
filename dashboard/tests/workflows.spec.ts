import { test, expect, type Page } from "@playwright/test";
const id = "aaaaaaaa-0000-0000-0000-000000000000";
const secret = "one-time-synthetic-marker";
const roles = {
  Owner: ["Budgets", "Keys", "Publish", "OwnTasks", "Use", "Drafts", "Audit"],
  Developer: ["Use", "OwnTasks"],
  Auditor: ["Audit"],
};
async function login(page: Page, role: keyof typeof roles) {
  const writes: string[] = [];
  await page.route("**/admin/v1/**", async (route) => {
    const request = route.request(),
      path = new URL(request.url()).pathname.split("/").at(-1);
    expect(request.headers().authorization).toBe("Bearer test-identity");
    if (request.method() === "POST") {
      expect(request.postDataJSON().confirm).toBe(path !== "validate");
      writes.push(String(path));
      if (path === "keys")
        return route.fulfill({ json: { id, key: secret, status: "issued" } });
      expect(request.headers()["if-match"]).toBe('"2"');
      return route.fulfill({
        json:
          path === "validate"
            ? { valid: true, digest: "test" }
            : { revision: 3, digest: "test" },
      });
    }
    if (path === "session")
      return route.fulfill({
        json: {
          actor: id,
          name: "Review project",
          role,
          permissions: roles[role],
        },
      });
    if (path === "current")
      return route.fulfill({
        json: { revision: 2, draft: { nodes: ["east"] } },
      });
    if (path === "status")
      return route.fulfill({
        json: {
          applied: false,
          nodes: [{ node: "east", accepted: false, reason: "wrong version" }],
        },
      });
    const data =
      path === "revisions"
        ? [1, 2].map((id) => ({ id, created_at: "2026-01-01" }))
        : path === "usage"
          ? [
              {
                provider: "local",
                model: "text",
                key_prefix: "test-01",
                request_id: id,
                attempt_id: id,
                task_id: id,
                input_uncached: "95",
                hosted_tool: "web_search",
                hosted_fee: "0.0002",
                input_cached: "5",
                output_tokens: "31",
                posted: "0.003600000000",
                state: "posted",
                estimate: "0.10",
                created_at: "2026-01-01",
                currency: "USD",
              },
            ]
          : [];
    return route.fulfill({ json: { data, next_cursor: null } });
  });
  await page.goto("/");
  await expect(page).toHaveTitle("Sign in | Celestia");
  await page.getByLabel("Organization ID").fill(id);
  await page.getByLabel("Project ID").fill(id);
  await page.getByLabel("Identity token").fill("test-identity");
  await page.keyboard.press("Enter");
  await expect(page).toHaveTitle("Celestia");
  await expect(
    page.getByRole("navigation", { name: "Celestia" }),
  ).toBeVisible();
  return writes;
}
async function confirm(page: Page, action: string) {
  await page.getByRole("button", { name: action }).click();
  await page.getByRole("dialog").getByLabel("Reason").fill("Planned change");
  await page.getByRole("button", { name: "Confirm" }).click();
}
test("owner checks rollout, publishes and rolls back with version guards", async ({
  page,
}) => {
  const writes = await login(page, "Owner");
  await expect(
    page.getByText("0.0036 USD", { exact: true }).first(),
  ).toBeVisible();
  await page.getByText("Model Management", { exact: true }).click();
  await expect(page).toHaveTitle("Model Management | Celestia");
  await page.getByText("Revisions", { exact: true }).click();
  await page.getByText("Node status").first().click();
  await expect(page.getByText("Incomplete")).toBeVisible();
  await expect(page.getByText(/NACK/)).toBeVisible();
  await page.getByText("Validate draft").click();
  await confirm(page, "Publish");
  await expect.poll(() => writes.slice()).toEqual(["validate", "publish"]);
  await expect(page.getByRole("dialog")).toHaveCount(0);
  await confirm(page, "Roll back to v1");
  await expect
    .poll(() => writes.slice())
    .toEqual(["validate", "publish", "rollback"]);
});
test("issued key disappears after refresh and never enters browser storage", async ({
  page,
}) => {
  await login(page, "Owner");
  await page.getByText("Identity & keys").click();
  await confirm(page, "Issue key");
  await expect(page.getByText(secret)).toBeVisible();
  expect(
    await page.evaluate(() => [
      JSON.stringify(localStorage),
      JSON.stringify(sessionStorage),
    ]),
  ).toEqual(["{}", "{}"]);
  await page.reload();
  await expect(page).toHaveTitle("Sign in | Celestia");
  await expect(page.locator("body")).not.toContainText(secret);
  await expect(page.getByLabel("Identity token")).toHaveValue("");
});
test("developer can test a route and cannot manage keys", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  const writes = await login(page, "Developer");
  await expect(page.getByRole("alert")).toContainText("Access denied");
  await page.getByText("Identity & keys").click();
  await expect(page.getByRole("alert")).toContainText("Keys");
  await page.getByText("Trial request").click();
  await page.route("**/v1/chat/completions", (route) => {
    expect(route.request().headers().authorization).toBe("Bearer test-project");
    return route.fulfill({
      json: { choices: [{ message: { content: "hello" } }] },
    });
  });
  await page.getByLabel("Project key", { exact: true }).fill("test-project");
  await page.getByText("Send request").click();
  await expect(page.getByText("hello")).toBeVisible();
  expect(writes).toEqual([]);
  expect(
    await page.evaluate(() => document.body.scrollWidth),
  ).toBeLessThanOrEqual(390);
});
test("auditor sees partial failure, can retry, and has no write controls", async ({
  page,
}) => {
  const writes = await login(page, "Auditor");
  await expect(
    page.getByText("0.0036 USD", { exact: true }).first(),
  ).toBeVisible();
  await page.route("**/usage?*", (route) => route.abort(), { times: 1 });
  await page.getByRole("button", { name: "Refresh" }).click();
  await expect(page.getByText("No matching traces.")).toBeVisible();
  await page.getByText("Retry", { exact: true }).click();
  await expect(
    page.getByText("0.0036 USD", { exact: true }).first(),
  ).toBeVisible();
  await expect(page.getByRole("alert")).toHaveCount(0);
  await page.getByText("Revisions", { exact: true }).click();
  await expect(page.getByText("v1")).toBeVisible();
  await expect(
    page.getByRole("button", { name: /Publish|Roll back/ }),
  ).toHaveCount(0);
  await page.getByText("Trial request").click();
  await expect(page.getByRole("alert")).toContainText("Access denied");
  expect(writes).toEqual([]);
});

test("auditor can inspect per-attempt token categories", async ({ page }) => {
  await login(page, "Auditor");
  await page.getByRole("link", { name: "Budget & usage" }).click();
  await page.getByText("View attempt").click();
  for (const label of [
    "Task " + id,
    "Cached input 5",
    "Included tool fee · web_search · 0.0002 USD",
    "Uncached input 95",
    "Output (including reasoning) 31",
  ]) {
    await expect(page.getByText(label, { exact: true })).toBeVisible();
  }
});

for (const role of ["Owner", "Auditor"] as const) {
  test(role + " pending hold workflow", async ({ page }) => {
    await login(page, role);
    let writes = 0;
    let claimed = false;
    await page.route("**/reconciliations**", async (route) => {
      const req = route.request();
      if (req.method() === "PATCH") {
        expect(req.headers()["if-match"]).toBe('"0"');
        expect(req.postDataJSON()).toEqual({
          confirm: true,
          reason: "Planned change",
          due_in_minutes: 60,
          next_action: "escalate",
          assignee: id,
        });
        writes++;
        claimed = true;
        return route.fulfill({
          json: {
            id,
            assignee: id,
            next_action: "escalate",
            due_at: "2026-01-01",
            version: 1,
          },
        });
      }
      const filter = new URL(req.url()).searchParams.get("filter");
      const hold = {
        id,
        request_id: id,
        task_id: null,
        created_at: "2026-01-01",
        currency: "USD",
        estimate: "0.05",
        assignee: claimed ? id : null,
        due_at: claimed ? "2026-01-01" : null,
        overdue: claimed,
        next_action: claimed ? "escalate" : null,
        version: claimed ? 1 : 0,
      };
      return route.fulfill({
        json: {
          data: filter === "mine" && !claimed ? [] : [hold],
          reviewers: role === "Owner" ? [{ id, name: "Reviewer" }] : [],
          next: null,
          counts: {
            all: 1,
            mine: +claimed,
            unassigned: +!claimed,
            overdue: +claimed,
          },
        },
      });
    });
    await page.getByRole("link", { name: "Reconciliation" }).click();
    await expect(page.getByLabel("Time range")).toHaveCount(0);
    await expect(page.getByText("0.05 USD")).toBeVisible();
    await page.getByRole("button", { name: "Assigned to me (0)" }).click();
    await expect(
      page.getByText("No pending holds match this filter."),
    ).toBeVisible();
    await page.getByRole("button", { name: "All pending (1)" }).click();
    if (role === "Owner") {
      await page.getByText("Claim", { exact: true }).click();
      await page.getByLabel("Next action").selectOption("escalate");
      await page.getByLabel("Due in").selectOption("60");
      await confirm(page, "Save review");
      await expect(
        page.getByText("Review saved. Funds remain on hold."),
      ).toBeVisible();
      await expect(
        page.getByRole("button", { name: "Overdue (1)" }),
      ).toBeVisible();
      expect(writes).toBe(1);
    } else {
      await expect(page.getByText("Read only", { exact: true })).toBeVisible();
      await expect(page.getByText("Claim", { exact: true })).toHaveCount(0);
      expect(writes).toBe(0);
    }
  });
}

test("owners can change alerts without changing the budget", async ({
  page,
}) => {
  await login(page, "Owner");
  let thresholds = [80, 95];
  await page.route("**/balances/**/warnings", async (route) => {
    const request = route.request();
    expect(request.headers()["if-match"]).toBe('"1"');
    thresholds = request.postDataJSON().thresholds;
    await route.fulfill({ json: { version: 2 } });
  });
  await page.route("**/balances?*", (route) =>
    route.fulfill({
      json: {
        data: [
          {
            id,
            starts_at: "2026-01-01",
            ends_at: "2026-02-01",
            currency: "USD",
            ceiling: "100",
            held: "10",
            spent: "72",
            available: "18",
            overage: "0",
            crossed: [80],
            warning_version: 1,
            thresholds,
          },
        ],
        next_cursor: null,
      },
    }),
  );
  await page.getByRole("link", { name: "Budget & usage" }).click();
  await expect(page.getByText(/reached 80% during/)).toBeVisible();
  await page.getByText(/Edit alerts/).click();
  const field = page.getByLabel("Thresholds (%)");
  await field.fill("90,90");
  await expect(page.getByText(/Choose distinct/)).toBeVisible();
  await field.fill("95, 70");
  await confirm(page, "Save thresholds");
  await expect(page.getByText("Budget alerts saved.")).toBeVisible();
  expect(thresholds).toEqual([70, 95]);
});

test("spend breakdown keeps exact currency totals and links back to attempts", async ({
  page,
}) => {
  await login(page, "Auditor");
  const row = {
    id,
    attempt_id: id,
    state: "posted",
    posted: "0.200000000001",
    currency: "USD",
    provider: "local",
    model: "text",
    key_prefix: null,
    created_at: "2026-01-02T00:15:00+01:00",
  };
  await page.route("**/usage?*", (route) =>
    route.fulfill({
      json: {
        data: [
          row,
          { ...row, posted: "-0.000000000002", key_prefix: "test-key" },
          { ...row, posted: "17.00", currency: "EUR" },
          { ...row, state: "pending", posted: "0", estimate: "1" },
        ],
        next_cursor: null,
      },
    }),
  );
  await page.getByRole("link", { name: "Budget & usage" }).click();
  const group = page.getByLabel("Group charges by");
  await expect(
    page.getByRole("cell", { name: "0.199999999999", exact: true }),
  ).toBeVisible();
  for (const [dimension, name] of [
    ["provider", "local"],
    ["date", "2026-01-01"],
    ["key_prefix", "No key"],
  ]) {
    await group.selectOption(dimension);
    await expect(
      page.getByRole("button", { name: "Inspect " + name + " · EUR" }),
    ).toBeVisible();
  }
  await page.getByRole("button", { name: "Inspect No key · USD" }).click();
  await expect(page.getByText("View attempt")).toHaveCount(1);
  await page.getByText("Show all attempts").click();
  await expect(page.getByText("View attempt")).toHaveCount(4);
});

test("server-based key expiry filters include only active keys and keep rotation available", async ({
  page,
}) => {
  await login(page, "Owner");
  const key = {
    id,
    server_time: "2001-01-01T00:00:00Z",
    expires_at: "2001-01-01T02:00:00Z",
    prefix: "soon",
    version: 1,
    principal: id,
    revoked_at: null,
  };
  await page.route("**/keys*", (route) =>
    route.fulfill({
      json: {
        data: [
          key,
          { ...key, prefix: "later", expires_at: "2001-01-10T00:00:00Z" },
          { ...key, prefix: "disabled", revoked_at: key.server_time },
          { ...key, prefix: "past", expires_at: key.server_time },
        ],
        next_cursor: null,
      },
    }),
  );
  await page.getByText("Identity & keys").click();
  await expect(
    page.getByText(/1 active key expires within 7 days/),
  ).toBeVisible();
  await page.getByLabel("Expiry filter").selectOption("1");
  await expect(page.getByText("Expires in 2 hr")).toBeVisible();
  await expect(page.getByText(/disabled|later|past/)).toHaveCount(0);
  await page.getByRole("button", { name: "Rotate" }).click();
  await expect(page.getByRole("dialog")).toContainText("Replace soon");
});
test("failed webhook replay uses the original delivery version", async ({
  page,
}) => {
  await login(page, "Owner");
  let queued = false;
  await page.route("**/deliveries**", (route) => {
    const request = route.request();
    if (request.method() === "POST") {
      expect(request.headers()["if-match"]).toBe('"3"');
      expect(request.postDataJSON().reason).toBe("Planned change");
      queued = true;
      return route.fulfill({ json: { event_id: id } });
    }
    return route.fulfill({
      json: {
        data: [
          {
            id,
            sink: id,
            event_id: id,
            kind: "usage.overrun",
            version: 3,
            state: queued ? "queued" : "failed",
            attempts: 5,
            last_result: "http_503",
            next_at: "2026-01-01",
          },
        ],
        next_cursor: null,
      },
    });
  });
  await page.getByText("Audit log", { exact: true }).click();
  await expect(page.getByText("http_503")).toBeVisible();
  await confirm(page, "Replay");
  await expect(page.getByText("queued", { exact: true })).toBeVisible();
  await expect(page.getByRole("button", { name: "Replay" })).toHaveCount(0);
});

test("organization sessions use cookies and expire without storing credentials", async ({
  page,
}) => {
  let logged = false;
  await page.route("**/*", async (route) => {
    const request = route.request();
    const path = new URL(request.url()).pathname;
    if (path === "/") {
      const response = await route.fetch();
      return route.fulfill({
        response,
        body: (await response.text()).replace(
          "<head>",
          '<head><meta name="celestia-auth" content="oidc">',
        ),
      });
    }
    if (path.startsWith("/auth/") || path.startsWith("/admin/")) {
      expect(request.headers().authorization).toBeUndefined();
      if (path === "/auth/session")
        return logged
          ? route.fulfill({ json: { org: id, project: id, remaining: 2 } })
          : route.fulfill({ status: 401 });
      if (path === "/auth/logout") {
        logged = false;
        return route.fulfill({ status: 204 });
      }
      if (path.endsWith("/session"))
        return route.fulfill({
          json: {
            actor: id,
            role: "Auditor",
            permissions: ["Audit"],
            name: "Review project",
          },
        });
      return route.fulfill({ json: { data: [], next_cursor: null } });
    }
    return route.continue();
  });
  await page.goto("/");
  const link = page.getByRole("link", {
    name: "Sign in with your organization",
  });
  await expect(link).toHaveAttribute("href", "/auth/login");
  await expect(page.getByLabel("Identity token")).toHaveCount(0);
  logged = true;
  await page.reload();
  await page.getByText("Sign out").click();
  await expect(link).toBeVisible();
  expect(logged).toBe(false);
  logged = true;
  await page.reload();
  await expect(page.getByText("Sign out")).toBeVisible();
  await expect(
    page.getByText("Your session expired. Sign in again."),
  ).toBeVisible();
});

test("loading a local draft preserves review and never publishes automatically", async ({
  page,
}) => {
  const writes = await login(page, "Owner");
  await page.getByText("Revisions", { exact: true }).click();
  const field = page.getByLabel("Load local draft");
  const draft = {
    scope: { org_id: id, project_id: id },
    nodes: ["east"],
    policies: [],
    tools: [],
    providers: {},
    routes: {},
    agents: [],
    fallbacks: {},
  };
  const file = (payload: unknown) => ({
    name: "draft.json",
    mimeType: "application/json",
    buffer: Buffer.from(JSON.stringify(payload)),
  });
  await field.setInputFiles(
    file({ ...draft, scope: { org_id: id, project_id: "another" } }),
  );
  await expect(page.getByText(/Choose a draft JSON file/)).toBeVisible();
  await field.setInputFiles(file(draft));
  await expect(page.getByText(/Local draft loaded/)).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Publish", exact: true }),
  ).toHaveCount(0);
  expect(writes).toEqual([]);
  await page.getByText("Validate draft").click();
  await expect(
    page.getByRole("button", { name: "Publish", exact: true }),
  ).toBeVisible();
  expect(writes).toEqual(["validate"]);
});
