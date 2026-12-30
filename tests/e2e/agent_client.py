"""Run both official OpenAI Agents SDK loops on an explicitly local client."""

from importlib.metadata import version

from agents import (
    Agent,
    ModelSettings,
    OpenAIResponsesModel,
    Runner,
    function_tool,
    set_tracing_disabled,
)
from openai import AsyncOpenAI


async def exercise(port, key):
    assert version("openai-agents") == "0.30.0"
    assert version("openai") == "3.76.1"
    set_tracing_disabled(True)
    invocations = []

    @function_tool
    def lookup(number: int) -> str:
        """Find the fixture value."""
        invocations.append(number)
        return str(number)

    url = f"http://127.0.0.1:{int(port)}/v1"
    async with AsyncOpenAI(api_key=key, base_url=url, max_retries=0, timeout=10) as api:
        agent = Agent(
            name="Local test",
            instructions="Call lookup once.",
            model=OpenAIResponsesModel("review", api),
            model_settings=ModelSettings(store=False, max_tokens=80),
            tools=[lookup],
        )
        for stream in [False, True]:
            if stream:
                run = Runner.run_streamed(agent, "lookup 7", max_turns=2)
                seen = []
                async for event in run.stream_events():
                    if event.type == "raw_response_event":
                        seen.append(event.data.type)
                assert seen.count("response.completed") == 2
                assert "response.function_call_arguments.delta" in seen
                assert "response.output_text.delta" in seen
            else:
                run = await Runner.run(agent, "lookup 7", max_turns=2)
            assert run.final_output == "ready"
            assert len(run.raw_responses) == 2
            assert run.context_wrapper.usage.total_tokens == 26
    assert invocations == [7, 7]
