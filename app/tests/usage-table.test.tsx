import { render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import {
  MockArchiveClient,
  resetArchiveClient,
  setArchiveClient,
  type UsageReport,
  type UsageReportRow,
} from "../src/api/archive";
import { UsageTable } from "../src/views/Almanac/UsageTable";

function row(model: string, input: number | null, output: number | null): UsageReportRow {
  return {
    agent_id: "claude-code",
    model,
    input_tokens: input,
    output_tokens: output,
    sessions: 1,
    approximate: false,
  };
}

function report(rows: UsageReportRow[], sessionsTotal = rows.length): UsageReport {
  return { rows, sessions_with_usage: rows.length, sessions_total: sessionsTotal };
}

function show(given: UsageReport) {
  const client = new MockArchiveClient([], []);
  client.usage_report = async () => given;
  setArchiveClient(client);
  render(<UsageTable filter={{}} />);
}

async function agentInputText(): Promise<string | null> {
  await waitFor(() => expect(screen.getByTestId("almanac-usage-input")).toBeInTheDocument(), { timeout: 1000 });
  return screen.getByTestId("almanac-usage-input").textContent;
}

afterEach(() => {
  resetArchiveClient();
});

describe("UsageTable agent totals", () => {
  it("keeps the agent total unknown when a known row follows an unknown row", async () => {
    show(report([row("one", null, 10), row("two", 100, 20)]));
    expect(await agentInputText()).toBe("unknown");
  });

  it("keeps the agent total unknown when an unknown row follows a known row", async () => {
    show(report([row("one", 100, 20), row("two", null, 10)]));
    expect(await agentInputText()).toBe("unknown");
  });

  it("keeps a sum above the JSON safe integer range unknown", async () => {
    show(report([row("one", Number.MAX_SAFE_INTEGER, 20), row("two", 1, 20)]));
    expect(await agentInputText()).toBe("unknown");
  });

  it("names the full filtered scope and says why chats are left out", async () => {
    show(report([row("one", 100, 20)], 3));
    await waitFor(() => expect(screen.getByTestId("almanac-usage-coverage")).toBeInTheDocument(), { timeout: 1000 });
    expect(screen.getByTestId("almanac-usage-coverage")).toHaveTextContent("all chats that match your filters");
    expect(screen.getByText(/left out/)).toHaveTextContent(
      "because a complete count of their own tokens is not certain",
    );
  });

  it("keeps the whole model name in a title when the visible cell is shortened", async () => {
    const model = "claude-sonnet-5-5-extra-long-model-name-for-narrow-window-measurement";
    show(report([row(model, 100, 20)]));
    await waitFor(() => expect(screen.getByTestId("almanac-usage-model")).toBeInTheDocument(), { timeout: 1000 });
    const cell = screen.getByTestId("almanac-usage-model").querySelector("th");
    expect(cell).toHaveTextContent(model);
    expect(cell).toHaveAttribute("title", model);
  });
});
