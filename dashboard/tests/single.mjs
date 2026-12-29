// Against the Compose project only. Keep tokens and key material out of artifacts.
import { chromium } from "@playwright/test";
import { execFileSync } from "node:child_process";
import { strict as assert } from "node:assert";
const id = "aaaaaaaa-0000-0000-0000-000000000000";
const token = execFileSync("bash", ["deploy/single/run.sh", "token"], { encoding: "utf8" }).trim();
const browser = await chromium.launch({executablePath:process.env.CHROME_BIN || "/usr/bin/chromium"});
try {
  const page = await browser.newPage();
  const url = "http://127.0.0.1:"+(process.env.ADMIN_PORT || "8081");
  await page.goto(url);
  await page.getByLabel("Organization ID").fill(id);
  await page.getByLabel("Project ID").fill(id);
  await page.getByLabel("Identity token").fill(token);
  await page.keyboard.press("Enter");
  await page.getByText("Project spend").waitFor();
  assert.equal(await page.title(), "Celestia");
  await page.getByText("Identity & keys").click();
  await page.getByText("Issue key", {exact:true}).first().click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Reason").fill("Synthetic browser verification");
  const issued = page.waitForResponse(r=>r.url().endsWith("/keys") && r.request().method()==="POST");
  await dialog.getByRole("button",{name:"Confirm"}).click();
  const body = await (await issued).json();
  assert.ok(body.key && body.id);
  try {
    assert.ok(await dialog.locator("code").textContent()===body.key);
    await dialog.getByText("Saved securely").click();
    await page.getByText("Trial request").click();
    await page.getByLabel("Project key").fill(body.key);
    await page.getByText("Send request").click();
    await page.getByText("hello",{exact:true}).waitFor();
    await page.getByText("Budget & usage").click();
    await page.getByText("text-v1",{exact:true}).first().waitFor();
    await page.reload();
    await page.getByLabel("Identity token").waitFor();
    assert.ok(!(await page.content()).includes(body.key));
  } finally {
    const res = await page.request.post(url+"/admin/v1/orgs/"+id+"/projects/"+id+"/keys/"+body.id+"/revoke",{
      headers:{Authorization:"Bearer "+token,"If-Match":'"1"'},
      data:{confirm:true,reason:"Browser cleanup"},
      maxRedirects:0
    });
    assert.equal(res.status(),200);
  }
  console.log("Compose browser sign-in, issue, trial, spending and refresh passed");
} finally {
  await browser.close();
}
