// Real same-origin browser. Report only static checkpoints and HTTP status codes.
import { chromium, expect } from "@playwright/test";
import { execFileSync } from "node:child_process";
const id = "aaaaaaaa-0000-0000-0000-000000000000";
const url = "http://127.0.0.1:" + (process.env.ADMIN_PORT || "8081");
let stage = "browser startup",
  http = 0;
let browser;
try {
  const token = execFileSync("bash", ["deploy/single/run.sh", "token"], {
    encoding: "utf8",
  }).trim();
  browser = await chromium.launch({
    executablePath: process.env.CHROME_BIN || "/usr/bin/chromium",
  });
  const page = await browser.newPage();
  page.on("response", (r) => {
    if (r.status() >= 400) http = r.status();
  });
  stage = "login page";
  await page.goto(url);
  await expect(page).toHaveTitle("Sign in | Celestia");
  await page.getByLabel("Organization ID").fill(id);
  await page.getByLabel("Project ID").fill(id);
  await page.getByLabel("Identity token").fill(token);
  stage = "owner sign-in";
  await page.getByRole("button", { name: "Sign in" }).click();
  await expect(page).toHaveTitle("Celestia");
  await expect(
    page.getByRole("heading", { name: "Project spend" }),
  ).toBeVisible();
  stage = "key confirmation";
  await page.getByRole("link", { name: "Identity & keys" }).click();
  await page.getByRole("button", { name: "Issue key" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Reason").fill("Synthetic browser verification");
  stage = "issuance response";
  const [result] = await Promise.all([
    page.waitForResponse(
      (r) => r.url().endsWith("/keys") && r.request().method() === "POST",
    ),
    dialog.getByRole("button", { name: "Confirm" }).click(),
  ]);
  if (result.status() !== 200) throw Error();
  const body = await result.json();
  if (!body.key || !body.id) throw Error();
  try {
    stage = "one-time display";
    await expect(dialog.locator("code")).toHaveText(body.key);
    await dialog.getByText("Saved securely").click();
    await expect(dialog).toHaveCount(0);
    stage = "trial form";
    await page.getByRole("link", { name: "Trial request" }).click();
    await expect(page).toHaveTitle("Trial request | Celestia");
    stage = "project key field";
    await page.getByLabel("Project key", { exact: true }).fill(body.key);
    stage = "trial result";
    await page.getByRole("button", { name: "Send request" }).click();
    await expect(page.locator("output")).toHaveText("hello");
    stage = "usage page";
    await page.getByRole("link", { name: "Budget & usage" }).click();
    await expect(
      page.getByRole("cell", { name: "text-v1", exact: true }).first(),
    ).toBeVisible();
    stage = "refresh masking";
    await page.reload();
    await expect(page).toHaveTitle("Sign in | Celestia");
    await expect(page.getByLabel("Identity token")).toHaveValue("");
    if ((await page.content()).includes(body.key)) throw Error();
    stage = "key cleanup";
  } finally {
    const res = await page.request.post(
      url +
        "/admin/v1/orgs/" +
        id +
        "/projects/" +
        id +
        "/keys/" +
        body.id +
        "/revoke",
      {
        headers: { Authorization: "Bearer " + token, "If-Match": '"1"' },
        data: { confirm: true, reason: "Browser cleanup" },
        maxRedirects: 0,
      },
    );
    if (res.status() !== 200) {
      http = res.status();
      throw Error();
    }
  }
  console.log(
    "Compose browser sign-in, issue, trial, spending and refresh passed",
  );
} catch {
  console.error(
    "::error::Browser verification failed at " +
      stage +
      (http ? " (HTTP " + http + ")" : ""),
  );
  process.exitCode = 1;
} finally {
  await browser?.close();
}
