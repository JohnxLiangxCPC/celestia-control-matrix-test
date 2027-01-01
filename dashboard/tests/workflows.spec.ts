import { test, expect, type Locator, type Page } from "@playwright/test";
import { zhTW } from "../src/messages";
const id = "aaaaaaaa-0000-0000-0000-000000000000";
const secret = "one-time-synthetic-marker";
const roles = {
  Owner: [
    "Members",
    "Budgets",
    "Keys",
    "Publish",
    "OwnTasks",
    "Use",
    "Drafts",
    "Audit",
  ],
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

async function switchLanguage(
  page: Page,
  language: "zh-TW" | "en",
  scope: Page | Locator = page,
) {
  const toChinese = language === "zh-TW";
  await scope
    .getByRole("button", { name: toChinese ? "System settings" : "系統設定" })
    .click();
  const dialog = page.getByRole("dialog", { name: /System settings|系統設定/ });
  await expect(dialog.getByRole("radio")).toHaveCount(2);
  await dialog
    .getByRole("radio", { name: toChinese ? "繁體中文" : "English" })
    .check();
  await expect(dialog.getByRole("group")).toHaveAccessibleName(
    toChinese ? "語言" : "Language",
  );
  await expect(page.locator("html")).toHaveAttribute("lang", language);
  await dialog
    .getByRole("button", { name: toChinese ? "完成" : "Done" })
    .click();
}

test("system settings immediately translate sign-in validation and persist only the language", async ({
  page,
}) => {
  await page.goto("/");
  await page.getByLabel("Organization ID").fill("test");
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page.getByRole("alert")).toHaveText(
    "Enter a valid Organization ID.",
  );
  await switchLanguage(page, "zh-TW");
  await expect(page).toHaveTitle("登入 | Celestia");
  await expect(page.getByRole("alert")).toHaveText("請輸入有效的組織 ID。");
  await expect(page.getByLabel("組織 ID")).toHaveValue("test");
  await page.getByLabel("組織 ID").fill(id);
  await page.getByLabel("專案 ID").fill(id);
  await page.getByRole("button", { name: "登入" }).click();
  await expect(page.getByRole("alert")).toHaveText("請填寫身分權杖。");
  await page.route("**/admin/v1/**", (route) =>
    route.fulfill({ status: 401, json: {} }),
  );
  await page.getByLabel("身分權杖").fill("test-identity");
  await page.getByRole("button", { name: "登入" }).click();
  await expect(page.getByRole("alert")).toContainText("登入失敗");
  expect(
    await page.evaluate(() => [{ ...localStorage }, { ...sessionStorage }]),
  ).toEqual([{ "celestia.language": "zh-TW" }, {}]);
  await page.reload();
  await expect(page.getByLabel("身分權杖")).toHaveValue("");
  await switchLanguage(page, "en");
  await page.reload();
  await expect(page).toHaveTitle("Sign in | Celestia");
});

test("changing language preserves draft edits and translates every route without extra requests", async ({
  page,
}) => {
  const writes = await login(page, "Owner");
  const reads: string[] = [];
  page.on("request", (r) => reads.push(r.url()));
  await page.getByRole("link", { name: "Revisions" }).click();
  await page.getByText("Node status").first().click();
  await expect(page.getByText(/NACK/)).toBeVisible();
  await page.getByLabel("Draft JSON").fill("{");
  const count = reads.length;
  await switchLanguage(page, "zh-TW");
  expect(reads).toHaveLength(count);
  await expect(page.getByLabel("JSON 草稿")).toHaveValue("{");
  await expect(page.getByRole("alert")).toHaveText("請輸入 JSON 物件。");
  await expect(page.getByText(/版本不符/)).toBeVisible();
  await expect(page.locator("tbody tr").first()).toContainText("v2");
  await page.route("**/reconciliations**", (r) =>
    r.fulfill({
      json: {
        data: [],
        counts: { all: 0, mine: 0, overdue: 0, unassigned: 0 },
        reviewers: [],
        next: null,
      },
    }),
  );
  const names = [
    "總覽",
    "追蹤紀錄",
    "預算與用量",
    "對帳",
    "供應商管理",
    "模型管理",
    "MCP 工具",
    "代理程式與任務",
    "測試請求",
    "使用者管理",
    "團隊管理",
    "專案管理",
    "身分與金鑰",
    "我的金鑰",
    "可用模型",
    "API 使用指南",
    "版本管理",
    "稽核紀錄",
  ];
  await expect(page.locator("nav a")).toHaveText(names);
  for (const name of names) {
    await page.getByRole("link", { name, exact: true }).click();
    await expect(page).toHaveTitle(
      name === "總覽" ? "Celestia" : name + " | Celestia",
    );
    await expect(page.locator("h1")).toHaveText(name);
    await expect(page.getByText("載入中…")).toHaveCount(0);
    if (name === "總覽") {
      await expect(page.getByRole("img")).toHaveAccessibleName(
        "24 個時段的費用（USD）",
      );
      await page.getByText("檢視本次嘗試").click();
      await expect(
        page.getByText("已包含的工具費用 · web_search · 0.0002 USD"),
      ).toBeVisible();
    }
    if (name === "對帳")
      await expect(page.getByText("沒有符合條件的待對帳款項。")).toBeVisible();
  }
  await switchLanguage(page, "en");
  await expect(page).toHaveTitle("Audit log | Celestia");
  expect(writes).toEqual([]);
});

test("mobile settings translate denied access and trial errors without sending twice", async ({
  page,
}) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await login(page, "Developer");
  await switchLanguage(page, "zh-TW");
  await expect(page.getByRole("alert")).toHaveText(
    "無法存取此頁面。需要「稽核」權限。",
  );
  await page.getByRole("link", { name: "測試請求" }).click();
  const field = page.getByLabel("訊息");
  await expect(field).toHaveValue("請回覆一句問候語。");
  await field.fill("Hello 原文");
  await page.getByLabel("專案金鑰", { exact: true }).fill("test-project");
  let sends = 0;
  await page.route("**/v1/chat/completions", (r) => {
    sends++;
    expect(r.request().postDataJSON().messages[0].content).toBe("Hello 原文");
    return r.fulfill({ status: 429, json: {} });
  });
  await page.getByRole("button", { name: "傳送請求" }).click();
  await expect(page.getByRole("alert")).toContainText("請求過於頻繁");
  expect(
    await page.evaluate(() => document.body.scrollWidth),
  ).toBeLessThanOrEqual(390);
  await switchLanguage(page, "en");
  await expect(page.getByRole("alert")).toContainText("Too many requests");
  await expect(page.getByLabel("Message")).toHaveValue("Hello 原文");
  await expect(page.getByLabel("Project key", { exact: true })).toHaveValue(
    "test-project",
  );
  expect(sends).toBe(1);
});

test("localized read and confirmation failures retain retry and version protections", async ({
  page,
}) => {
  await login(page, "Owner");
  await page.route("**/usage?*", (r) => r.abort(), { times: 1 });
  await page.getByRole("button", { name: "Refresh" }).click();
  await expect(page.getByRole("alert")).toContainText("Unable to reach");
  await switchLanguage(page, "zh-TW");
  await expect(page.getByRole("alert")).toContainText("無法連線至服務");
  await page.getByRole("button", { name: "重試" }).click();
  await expect(page.getByText("檢視本次嘗試")).toBeVisible();
  await page.getByRole("link", { name: "版本管理" }).click();
  let writes = 0;
  await page.route("**/rollback", (route) => {
    writes++;
    expect(route.request().headers()["if-match"]).toBe('"2"');
    expect(route.request().postDataJSON().reason).toBe("版本衝突測試");
    return route.fulfill({
      status: 412,
      json: { error: { message: "untrusted detail" } },
    });
  });
  await page.getByRole("button", { name: "回復至 v1" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("原因").fill("版本衝突測試");
  await dialog.getByRole("button", { name: "確認" }).click();
  await expect(dialog.getByRole("alert")).toContainText("版本已變更");
  await switchLanguage(page, "en", dialog);
  await expect(dialog.getByRole("alert")).toContainText("The version changed");
  await expect(dialog.getByRole("button", { name: "Confirm" })).toBeDisabled();
  expect(writes).toBe(1);
});

test.describe("Chinese browser with storage disabled", () => {
  test.use({ locale: "zh-TW" });
  test("organization sign-in follows the browser and allows an in-memory override", async ({
    page,
  }) => {
    await page.addInitScript(() => {
      Object.defineProperty(window, "localStorage", {
        get() {
          throw new Error("unavailable");
        },
      });
    });
    await page.route("**/auth/session", (r) => r.fulfill({ status: 401 }));
    await page.route("/", async (r) => {
      const response = await r.fetch();
      await r.fulfill({
        response,
        body: (await response.text()).replace(
          "<head>",
          '<head><meta name="celestia-auth" content="oidc">',
        ),
      });
    });
    await page.goto("/");
    await expect(
      page.getByRole("link", { name: "使用組織帳號登入" }),
    ).toHaveAttribute("href", "/auth/login");
    await page.getByRole("button", { name: "系統設定" }).click();
    await page.getByRole("radio", { name: "English" }).check();
    await expect(page.getByRole("status")).toContainText(
      "Browser storage is unavailable",
    );
    await page.keyboard.press("Escape");
    await expect(
      page.getByRole("link", { name: "Sign in with your organization" }),
    ).toHaveAttribute("href", "/auth/login");
  });
});

test("Traditional Chinese retains all message parameters", () => {
  const fields = (text: string) => (text.match(/\{\w+\}/g) ?? []).sort();
  for (const [english, chinese] of Object.entries(zhTW)) {
    expect(chinese.trim(), english).not.toEqual("");
    expect(fields(chinese), english).toEqual(fields(english));
  }
});

test("T25A manage project roles with confirmation and version checks", async ({
  page,
}) => {
  await login(page, "Owner");
  const roles: string[] = [];
  await page.route("**/members**", (route) => {
    const r = route.request();
    if (r.method() === "GET")
      return route.fulfill({
        json: {
          data: [
            {
              id,
              subject: "member",
              role: "developer",
              version: 3,
              is_owner: false,
            },
          ],
          next_cursor: null,
        },
      });
    if (r.method() === "PATCH") expect(r.headers()["if-match"]).toBe('"3"');
    roles.push(r.postDataJSON().role);
    return route.fulfill({ json: { id, version: 4 } });
  });
  await page.getByRole("link", { name: "Users" }).click();
  await page.getByLabel("Identity subject").fill("colleague");
  await confirm(page, "Add user");
  await expect(page.getByLabel("Identity subject")).toHaveValue("");
  await page
    .locator("tbody")
    .getByLabel("Project role")
    .selectOption("auditor");
  await confirm(page, "Change role");
  await expect.poll(() => roles.slice()).toEqual(["developer", "auditor"]);
});
test("T25D credential is write only and changes require a fresh check", async ({
  page,
}) => {
  await login(page, "Owner");
  const calls: string[] = [];
  await page.route("**/provider-access", (r) => {
    const req = r.request();
    if (req.method() === "GET")
      return r.fulfill({
        json: {
          data: [
            {
              provider: "studio",
              adapter: "openai_compatible",
              slot: 0,
              origin: "https://example.invalid",
              model: "test",
              timeout: 14,
              version: 3,
              configured: false,
              enabled: false,
            },
          ],
        },
      });
    const v = req.postDataJSON();
    expect(req.headers()["if-match"]).toBe('"3"');
    expect(v.credential).toBe(secret);
    calls.push(v.operation);
    return r.fulfill({ json: { ok: true } });
  });
  await page.getByRole("link", { name: "Providers" }).click();
  const field = page.getByLabel("Upstream API key");
  await expect(field).toHaveAttribute("type", "password");
  await field.fill(secret);
  await page.getByLabel("Enabled").check();
  await expect(
    page.getByRole("button", { name: "Save connection" }),
  ).toHaveCount(0);
  await page.getByRole("button", { name: "Test connection" }).click();
  await expect(page.getByText("Connection verified")).toBeVisible();
  await confirm(page, "Save connection");
  await expect(field).toHaveValue("");
  expect(calls).toEqual(["test", "save"]);
  await expect(page.locator("body")).not.toContainText(secret);
});
test("T25E route and grant remain local until validated and confirmed", async ({
  page,
}) => {
  const writes = await login(page, "Owner");
  await page.route("**/inventory", (r) =>
    r.fulfill({
      json: {
        nodes: ["east"],
        data: [{ provider: "studio", model: "tiny", rate_id: "r1" }],
        adapters: ["openai_compatible"],
        references: ["vault://studio"],
      },
    }),
  );
  await page.route("**/members**", (r) =>
    r.fulfill({
      json: {
        data: [{ id, role: "developer", subject: "dev" }],
        next_cursor: null,
      },
    }),
  );
  await page.getByRole("link", { name: "Model Management" }).click();
  await page.getByLabel("Model alias").fill("tiny");
  await page.getByLabel("dev", { exact: true }).check();
  await page.getByRole("button", { name: "Stage route and grants" }).click();
  const draft = JSON.parse(await page.getByLabel("Draft JSON").inputValue());
  expect(draft.policies).toEqual([
    { principal: id, allow: ["model:tiny"], deny: [] },
  ]);
  expect(draft.routes.tiny[0].rate_id).toBe("r1");
  expect(writes).toEqual([]);
  await page.getByText("Validate draft").click();
  await confirm(page, "Publish");
  await expect.poll(() => writes.slice()).toEqual(["validate", "publish"]);
});
test("T25F submits exact decimal limits and team membership", async ({
  page,
}) => {
  await login(page, "Owner");
  await page.route("**/members**", (r) =>
    r.fulfill({
      json: {
        data: [{ id, subject: "demo", role: "developer" }],
        next_cursor: null,
      },
    }),
  );
  await page.route("**/teams**", (r) =>
    r.fulfill({
      json: { data: [{ id, name: "Ops", members: [id] }], next_cursor: null },
    }),
  );
  await page.getByRole("link", { name: "Identity & keys" }).click();
  await page.getByLabel("Restrict to team").selectOption(id);
  await page.getByLabel("Key owner").selectOption(id);
  await page.getByLabel("Key budget").fill("1.000000000001");
  await page.getByLabel("Requests per minute").fill("2");
  await page.getByLabel("Tokens per minute").fill("2000");
  const post = page.waitForRequest(
    (r) => r.method() === "POST" && r.url().endsWith("/keys"),
  );
  await confirm(page, "Issue key");
  expect((await post).postDataJSON().limits).toEqual({
    budget: "1.000000000001",
    currency: "USD",
    rpm: 2,
    tpm: 2000,
    team_id: id,
  });
});
test("T25G developer sees personal grants and safe examples only", async ({
  page,
}) => {
  await login(page, "Developer");
  await page.route("**/my-models", (r) =>
    r.fulfill({ json: { data: ["team-small"] } }),
  );
  await page.getByRole("link", { name: "My keys" }).click();
  await expect(
    page.getByText("Ask a project owner to issue your first key."),
  ).toBeVisible();
  await expect(page.getByRole("button", { name: "Issue key" })).toHaveCount(0);
  await page.getByRole("link", { name: "Available models" }).click();
  await expect(page.getByText("team-small")).toBeVisible();
  await page.locator("main").getByRole("link", { name: "API guide" }).click();
  for (const lang of ["Python", "Node.js", "curl", "Agents SDK"]) {
    await page.getByLabel("Example language").selectOption(lang);
    const code = page.locator("pre");
    await expect(code).toContainText("CELESTIA_API_KEY");
    await expect(code).toContainText("team-small");
    await expect(code).not.toContainText("test-identity");
    await expect(code).toContainText("/v1");
  }
  await expect(page.locator("pre")).toContainText("OpenAIResponsesModel");
});
test("T25H Responses trial omits cookies, disables storage and displays output blocks", async ({
  page,
}) => {
  await login(page, "Developer");
  await page.getByRole("link", { name: "Trial request" }).click();
  await page.setViewportSize({ width: 320, height: 720 });
  await page.getByLabel("API endpoint").selectOption("responses");
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth),
  ).toBeLessThanOrEqual(320);
  await page
    .context()
    .addCookies([{ name: "session", value: "not-for-data", url: page.url() }]);
  let sent = 0;
  await page.route("**/v1/responses", (r) => {
    sent++;
    const req = r.request();
    expect(req.headers().authorization).toBe("Bearer test-project");
    expect(req.headers().cookie).toBeUndefined();
    expect(req.postDataJSON()).toEqual({
      model: "review",
      store: false,
      max_output_tokens: 64,
      input: "Hi",
    });
    return r.fulfill({
      json: {
        status: "completed",
        usage: { total_tokens: 9 },
        output: [
          { type: "reasoning" },
          {
            type: "message",
            role: "assistant",
            content: [
              { type: "output_text", text: "Hi, " },
              { type: "output_text", text: "there!" },
            ],
          },
        ],
      },
    });
  });
  await page.getByLabel("Project key", { exact: true }).fill("test-project");
  await page.getByLabel("Message").fill("Hi");
  await page.getByRole("button", { name: "Send request" }).click();
  await expect(page.getByText("Hi, there!")).toBeVisible();
  await switchLanguage(page, "zh-TW");
  await expect(page.getByText("權杖總數：9")).toBeVisible();
  expect(sent).toBe(1);
});
