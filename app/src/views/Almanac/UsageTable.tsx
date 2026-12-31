import { useEffect, useMemo, useState } from "react";
import { usageReport, type UsageFilter, type UsageReport } from "../../api/archive";

interface UsageTableProps {
  filter: UsageFilter;
  /** Bumped when a pin changes inside the view, so a pinned-only count does not go stale. */
  refreshKey?: number;
}

interface DayUsage {
  day: string;
  inputTokens: number | null;
  outputTokens: number | null;
  sessions: number;
}

type LoadState =
  | { state: "loading" }
  | { state: "error"; message: string }
  | { state: "ready"; report: UsageReport };

function tokenText(value: number | null): string {
  return value == null ? "unknown" : value.toLocaleString();
}

function dayText(day: string): string {
  const [year, month, date] = day.split("-").map(Number);
  if (!year || !month || !date) return day;
  return new Date(year, month - 1, date).toLocaleDateString("en-US", {
    weekday: "short",
    month: "short",
    day: "numeric",
    year: "numeric",
  });
}

function daysOf(report: UsageReport): DayUsage[] {
  const byDay = new Map<string, DayUsage>();
  for (const row of report.rows) {
    const day = byDay.get(row.day) ?? { day: row.day, inputTokens: null, outputTokens: null, sessions: 0 };
    if (row.input_tokens != null) day.inputTokens = (day.inputTokens ?? 0) + row.input_tokens;
    if (row.output_tokens != null) day.outputTokens = (day.outputTokens ?? 0) + row.output_tokens;
    day.sessions += row.sessions;
    byDay.set(row.day, day);
  }
  return [...byDay.values()].sort((a, b) => a.day.localeCompare(b.day));
}

/** The small honest usage table of the Almanac. It is deliberately a table first; the bar is only
 * a comparison shape, never the carrier of the numbers. */
export function UsageTable({ filter, refreshKey = 0 }: UsageTableProps) {
  const [load, setLoad] = useState<LoadState>({ state: "loading" });
  const filterKey = JSON.stringify(filter);

  useEffect(() => {
    let active = true;
    setLoad({ state: "loading" });
    usageReport(filter).then(
      (report) => {
        if (active) setLoad({ state: "ready", report });
      },
      (err: unknown) => {
        if (active) setLoad({ state: "error", message: err instanceof Error ? err.message : String(err) });
      },
    );
    return () => {
      active = false;
    };
    // filterKey is the stable form of the object; JSON key order is fixed where the object is made.
  }, [filterKey, refreshKey]);

  const report = load.state === "ready" ? load.report : null;
  const days = useMemo(() => (report ? daysOf(report) : []), [report]);
  const dayTotal = (day: DayUsage) => (day.inputTokens != null && day.outputTokens != null ? day.inputTokens + day.outputTokens : null);
  const maxTotal = Math.max(1, ...days.map((d) => dayTotal(d) ?? 0));

  return (
    <section className="almanac-usage" aria-labelledby="almanac-usage-title" data-testid="almanac-usage">
      <div className="almanac-usage__head">
        <h3 id="almanac-usage-title" className="almanac-usage__title">
          Token use
        </h3>
        {report && (
          <p className="almanac-usage__coverage" data-testid="almanac-usage-coverage">
            from {report.sessions_with_usage.toLocaleString()} of {report.sessions_total.toLocaleString()} chats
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
      {report && days.length === 0 && (
        <p className="almanac-usage__note">
          {report.sessions_total === 0 ? "No sessions in this view." : "No usable token counts in this view."}
        </p>
      )}

      {report && days.length > 0 && (
        <div className="almanac-usage__scroll" role="region" aria-label="Token use by day" tabIndex={0}>
          <table className="almanac-usage__table">
            <caption className="obs-visually-hidden">Input and output tokens by local day</caption>
            <thead>
              <tr>
                <th scope="col">Day</th>
                <th scope="col" className="almanac-usage__numeric">
                  Input
                </th>
                <th scope="col" className="almanac-usage__numeric">
                  Output
                </th>
                <th scope="col" className="almanac-usage__numeric">
                  Chats
                </th>
                <th scope="col">
                  <span className="obs-visually-hidden">Comparison</span>
                </th>
              </tr>
            </thead>
            <tbody>
              {days.map((day) => {
                const total = dayTotal(day);
                return (
                  <tr key={day.day} data-testid="almanac-usage-day">
                    <th scope="row">
                      <time dateTime={day.day}>{dayText(day.day)}</time>
                    </th>
                    <td className="almanac-usage__numeric" data-testid="almanac-usage-input">
                      {tokenText(day.inputTokens)}
                    </td>
                    <td className="almanac-usage__numeric">{tokenText(day.outputTokens)}</td>
                    <td className="almanac-usage__numeric">{day.sessions.toLocaleString()}</td>
                    <td className="almanac-usage__bar-cell" aria-hidden="true">
                      <span className="almanac-usage__bar">
                        {total != null && <span className="almanac-usage__bar-fill" style={{ width: `${(total / maxTotal) * 100}%` }} />}
                      </span>
                    </td>
                  </tr>
                );
              })}
            </tbody>
            <tfoot>
              <tr>
                <th scope="row">Total</th>
                <td className="almanac-usage__numeric" data-testid="almanac-usage-total-input">
                  {tokenText(report.input_tokens)}
                </td>
                <td className="almanac-usage__numeric">{tokenText(report.output_tokens)}</td>
                <td className="almanac-usage__numeric">{report.sessions_with_usage.toLocaleString()}</td>
                <td />
              </tr>
            </tfoot>
          </table>
        </div>
      )}
    </section>
  );
}
