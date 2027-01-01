import { useState } from "react";
import { base, read } from "../api/client";
import { Panel, Grid, type View } from "../components/shared";
import { useLocale } from "../locale";
import { Access } from "./Access";
import type { Message } from "../messages";
export function Personal(view: View) {
  const { t } = useLocale();
  return (
    <>
      <p>
        {t(
          "Rotate an assigned key to receive a replacement with the same grants, limits and expiration.",
        )}
      </p>
      <Access {...view} />
    </>
  );
}
function models({ api, path }: View) {
  return read(api.GET(`${base}/my-models`, { params: { path } }));
}
export function Catalog(view: View) {
  const { t } = useLocale();
  return (
    <Panel label="Available models" load={() => models(view)}>
      {({ data }) => (
        <>
          <p>
            {t(
              "Use a project key with a matching model grant. Check /v1/models for the aliases available to that key.",
            )}
          </p>
          <Grid
            page="catalog"
            head={["Model alias", "Actions"]}
            rows={data.map((alias) => [
              <code>{alias}</code>,
              <a href="#guide">{t("API guide")}</a>,
            ])}
          />
        </>
      )}
    </Panel>
  );
}
const endpoint = location.origin + "/v1";
function examples(alias: string) {
  const url = JSON.stringify(endpoint),
    model = JSON.stringify(alias);
  const client = `api_key=os.environ["CELESTIA_API_KEY"], base_url=${url}, max_retries=0, timeout=30`;
  const shell = (s: string) => "'" + s.replaceAll("'", "'\\''") + "'";
  return {
    Python: `import os
from openai import OpenAI

client = OpenAI(${client})
result = client.responses.create(
    model=${model}, input="Hello", store=False, max_output_tokens=64
)
print(result.output_text)`,
    "Node.js": `import OpenAI from "openai";

const client = new OpenAI({
  apiKey: process.env.CELESTIA_API_KEY,
  baseURL: ${url}, maxRetries: 0, timeout: 30000
});
const result = await client.responses.create({
  model: ${model}, input: "Hello", store: false, max_output_tokens: 64
});
console.log(result.output_text);`,
    curl: `curl -sS --max-time 30 ${shell(endpoint + "/responses")} \\
  -H "Authorization: Bearer $CELESTIA_API_KEY" \\
  -H "Content-Type: application/json" \\
  -d ${shell(JSON.stringify({ model: alias, input: "Hello", store: false, max_output_tokens: 64 }))}`,
    "Agents SDK": `import asyncio, os
from agents import Agent, Runner, ModelSettings, OpenAIResponsesModel, set_tracing_disabled
from openai import AsyncOpenAI

set_tracing_disabled(True)
async def main():
    async with AsyncOpenAI(${client}) as api:
        agent = Agent(
            name="Assistant", model=OpenAIResponsesModel(${model}, api),
            model_settings=ModelSettings(store=False, max_tokens=64),
        )
        result = await Runner.run(agent, "Hello", max_turns=1)
        print(result.final_output)

asyncio.run(main())`,
  };
}
function Samples({ aliases }: { aliases: string[] }) {
  const { t } = useLocale();
  const [alias, pick] = useState(aliases[0]),
    [format, select] = useState<keyof ReturnType<typeof examples>>("Python"),
    [status, show] = useState<Message>();
  const options = examples(alias);
  const code = options[format];
  return (
    <>
      <p>
        {t("Base URL")} · <code>{endpoint}</code>
      </p>
      <p>
        {t(
          "Set CELESTIA_API_KEY in your application environment. Never use an upstream key here.",
        )}
      </p>
      {!aliases.length ? (
        <p>
          {t("Choose a model to see the examples.")}{" "}
          <a href="#catalog">{t("Available models")}</a>
        </p>
      ) : (
        <>
          <div className="controls">
            <label>
              {t("Model alias")}
              <select
                value={alias}
                onChange={(e) => {
                  pick(e.target.value);
                  show(undefined);
                }}
              >
                {aliases.map((v) => (
                  <option key={v}>{v}</option>
                ))}
              </select>
            </label>
            <label>
              {t("Example language")}
              <select
                value={format}
                onChange={(e) => {
                  select(e.target.value as typeof format);
                  show(undefined);
                }}
              >
                {Object.keys(options).map((v) => (
                  <option key={v}>{v}</option>
                ))}
              </select>
            </label>
            <button
              onClick={async () => {
                try {
                  await navigator.clipboard.writeText(code);
                  show("Copied");
                } catch {
                  show("Select the example and copy it manually.");
                }
              }}
            >
              {t("Copy example")}
            </button>
          </div>
          <output>{status && t(status)}</output>
          <pre>{code}</pre>
          <a href="#trial">{t("Test a route with a trial request →")}</a>
        </>
      )}
    </>
  );
}
export function Guide(view: View) {
  return (
    <Panel label="API guide" load={() => models(view)}>
      {({ data }) => <Samples aliases={data} />}
    </Panel>
  );
}
