import { Fragment, useEffect, useMemo, useRef, useState } from "react";
import { EXPORT_SOURCES } from "../../api/agents";
import { usageReport, type UsageFilter, type UsageReport, type UsageReportRow } from "../../api/archive";

interface UsageTableProps {
  filter: UsageFilter;
  /** Bumped when a pin changes inside the view, so a pinned-only count does not go stale. */
  refreshKey?: number;
}

interface AgentUsage {
  agentId: string;
  inputTokens: number | null;
  outputTokens: number | null;
  sessions: number;
  approximate: boolean;
  models: UsageReportRow[];
}

type LoadState =
  | { state: "loading" }
  | { state: "error"; message: string }
  | { state: "ready"; report: UsageReport };

function tokenText(value: number | null, approximate = false): string {
  return value == null ? "unknown" : `${approximate ? "about " : ""}${value.toLocaleString()}`;
}

function addToken(total: number | null, value: number | null, first: boolean): number | null {
  if (value == null || !Number.isSafeInteger(value)) return null;
  if (total == null) return first ? value : null;
  const sum = total + value;
  return Number.isSafeInteger(sum) ? sum : null;
}

/** Rows arrive by agent and model. The visible agent row is the sum of exactly those rows; input is
 * never added across agents because its cache meaning differs between agents. */
function agentsOf(report: UsageReport): AgentUsage[] {
  const agents = new Map<string, AgentUsage>();
  for (const row of report.rows) {
    const agent = agents.get(row.agent_id) ?? {
      agentId: row.agent_id,
      inputTokens: null,
      outputTokens: null,
      sessions: 0,
      approximate: row.approximate,
      models: [],
    };
    const first = agent.models.length === 0;
    agent.inputTokens = addToken(agent.inputTokens, row.input_tokens, first);
    agent.outputTokens = addToken(agent.outputTokens, row.output_tokens, first);
    agent.sessions += row.sessions;
    agent.models.push(row);
    agents.set(row.agent_id, agent);
  }
  return [...agents.values()].sort((a, b) => a.agentId.localeCompare(b.agentId));
}

/** The small honest usage table of the Almanac. */
export function UsageTable({ filter, refreshKey = 0 }: UsageTableProps) {
  const [load, setLoad] = useState<LoadState>({ state: "loading" });
  const request = useRef(0);
  const filterKey = JSON.stringify(filter);

  useEffect(() => {
    let active = true;
    const ticket = ++request.current;
    setLoad({ state: "loading" });
    const timer = window.setTimeout(() => {
      usageReport(filter).then(
        (report) => {
          if (active && ticket === request.current) setLoad({ state: "ready", report });
        },
        (err: unknown) => {
          if (active && ticket === request.current) {
            setLoad({ state: "error", message: err instanceof Error ? err.message : String(err) });
          }
        },
      );
    }, 150);
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
    // filterKey is the stable form of the object; JSON key order is fixed where the object is made.
  }, [filterKey, refreshKey]);

  const report = load.state === "ready" ? load.report : null;
  const agents = useMemo(() => (report ? agentsOf(report) : []), [report]);
  const leftOut = report ? Math.max(0, report.sessions_total - report.sessions_with_usage) : 0;

  return (
    <section className="almanac-usage" aria-labelledby="almanac-usage-title" data-testid="almanac-usage">
      <div className="almanac-usage__head">
        <h3 id="almanac-usage-title" className="almanac-usage__title">
          Token use
        </h3>
        {report && (
          <p className="almanac-usage__coverage" data-testid="almanac-usage-coverage">
            {report.sessions_with_usage.toLocaleString()} of {report.sessions_total.toLocaleString()} chats counted, all chats
            that match your filters.
            {leftOut > 0 &&
              ` ${leftOut.toLocaleString()} ${leftOut === 1 ? "chat is" : "chats are"} left out because a complete count of their own tokens is not certain.`}
          </p>
        )}
      </div>

      {load.state === "loading" && (
        <p className="almanac-usage__note" role="status">
          Counting token use...
        </p>
      )}
      {load.state === "error" && (
        <p className="almanac-usage__note almanac-usage__note--error" role="alert">
          Could not count token use. {load.message}
        </p>
      )}
      {report && agents.length === 0 && (
        <p className="almanac-usage__note">
          {report.sessions_total === 0
            ? "No sessions match your filters."
            : "Token use is unknown for the chats that match your filters."}
        </p>
      )}

      {report && agents.length > 0 && (
        <div className="almanac-usage__scroll" role="region" aria-label="Token use by agent" tabIndex={0}>
          <table className="almanac-usage__table">
            <caption className="obs-visually-hidden">Input as reported and output tokens by agent and model</caption>
            <colgroup>
              <col />
              <col className="almanac-usage__col-input" />
              <col className="almanac-usage__col-output" />
              <col className="almanac-usage__col-chats" />
            </colgroup>
            <thead>
              <tr>
                <th scope="col">Agent</th>
                <th scope="col" className="almanac-usage__numeric">Input as reported</th>
                <th scope="col" className="almanac-usage__numeric">Output</th>
                <th scope="col" className="almanac-usage__numeric">Chats</th>
              </tr>
            </thead>
            <tbody>
              {agents.map((agent) => {
                const knownModels = agent.models.filter((row) => row.model != null);
                const unknownModel = agent.models.find((row) => row.model == null);
                const modelRows = unknownModel && knownModels.length > 0 ? [...knownModels, unknownModel] : knownModels;
                return (
                  <Fragment key={agent.agentId}>
                    <tr className="almanac-usage__agent-row" data-testid="almanac-usage-agent">
                      <th scope="row">{EXPORT_SOURCES.find((s) => s.id === agent.agentId)?.name ?? agent.agentId}</th>
                      <td className="almanac-usage__numeric" data-testid="almanac-usage-input">
                        {tokenText(agent.inputTokens, agent.approximate)}
                      </td>
                      <td className="almanac-usage__numeric">{tokenText(agent.outputTokens, agent.approximate)}</td>
                      <td className="almanac-usage__numeric">{agent.sessions.toLocaleString()}</td>
                    </tr>
                    {modelRows.map((row) => (
                      <tr key={`${agent.agentId}-${row.model ?? "unknown"}`} className="almanac-usage__model-row" data-testid="almanac-usage-model">
                        <th scope="row" title={row.model ?? undefined}>{row.model ?? "Model unknown"}</th>
                        <td className="almanac-usage__numeric">{tokenText(row.input_tokens, row.approximate)}</td>
                        <td className="almanac-usage__numeric">{tokenText(row.output_tokens, row.approximate)}</td>
                        <td className="almanac-usage__numeric">{row.sessions.toLocaleString()}</td>
                      </tr>
                    ))}
                  </Fragment>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}
