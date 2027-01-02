import { afterEach, describe, expect, it } from "vitest";
import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { EXPORT_SOURCES } from "../src/api/agents";
import { installIpcShim, type IpcShim } from "../src/presentation/ipcShim";
import { FieldGuideView } from "../src/views/FieldGuide";

let shim: IpcShim | undefined;

function setup(pick: () => unknown) {
  shim = installIpcShim((command) => {
    if (command === "aider_project_files_status") return false;
    if (command === "import_diagnostics") return [];
    if (command === "export_file_import") return pick();
    return null;
  });
  return render(<FieldGuideView initialAgents={EXPORT_SOURCES} />);
}

afterEach(() => {
  shim?.uninstall();
  shim = undefined;
});

const button = () => screen.getByRole("button", { name: "Import an export file" });

describe("chosen export imports", () => {
  it("keeps file sources out of agent totals, Cloud and kind chips", async () => {
    render(<FieldGuideView initialAgents={[
      ...EXPORT_SOURCES, { id: "sample", kind: "cloud", name: "Sample", vendor: "Example", family: "other" },
    ]} />);
    expect(screen.getByRole("group", { name: "Registry summary" })).toHaveTextContent(/^1\s*agents/);
    const cloud = screen.getByRole("button", { name: /^Cloud/ });
    expect(cloud).toHaveTextContent(/Cloud\s*1$/);
    expect(screen.queryByRole("button", { name: /^Export files/ })).not.toBeInTheDocument();
    await userEvent.click(cloud);
    expect(screen.queryByTestId("agent-card-claude-export")).not.toBeInTheDocument();
    expect(screen.getByTestId("agent-card-sample")).toBeInTheDocument();
  });

  it("reports oversized chats separately and omits zero counts", async () => {
    setup(() => ({ added: 0, existing: 0, grown: 0, removed: 0, damaged: 1, tooLarge: 2, changed: 0, otherAnswers: 0 }));
    await userEvent.click(button());
    expect(await screen.findByText("2 chats too large, 1 chat could not be read.")).toHaveAttribute("role", "status");
  });

  it("names chats and groups large counts in the result", async () => {
    setup(() => ({ added: 3000, existing: 0, grown: 0, removed: 12, damaged: 0, tooLarge: 0, changed: 0, otherAnswers: 1001 }));
    await userEvent.click(button());
    expect(await screen.findByText("3,000 new chats, 12 removed chats left out, 1,001 other answers left out.")).toHaveAttribute("role", "status");
  });

  it("says when two chats got new messages", async () => {
    setup(() => ({ added: 0, existing: 0, grown: 2, removed: 0, damaged: 0, tooLarge: 0, changed: 0, otherAnswers: 0 }));
    await userEvent.click(button());
    expect(await screen.findByText("2 chats got new messages.")).toHaveAttribute("role", "status");
  });

  it("says when one chat got new messages", async () => {
    setup(() => ({ added: 0, existing: 0, grown: 1, removed: 0, damaged: 0, tooLarge: 0, changed: 0, otherAnswers: 0 }));
    await userEvent.click(button());
    expect(await screen.findByText("1 chat got new messages.")).toHaveAttribute("role", "status");
  });

  it("opens only on request and never passes a path to the core", async () => {
    setup(() => ({ added: 2, existing: 1, grown: 3, changed: 1, removed: 1, damaged: 1, tooLarge: 0, otherAnswers: 4 }));
    expect(shim?.calls.some((c) => c.command.startsWith("export_file"))).toBe(false);
    expect(screen.getByTestId("agent-card-chatgpt-export")).toHaveAccessibleName(/not watched/);
    expect(screen.getByTestId("agent-card-claude-export")).toHaveTextContent("not live");
    button().focus();
    await userEvent.keyboard("{Enter}");
    const result = await screen.findByText("2 new chats, 1 chat already there, 3 chats got new messages, 1 changed chat (first copy kept), 1 removed chat left out, 1 chat could not be read, 4 other answers left out.");
    expect(result).toHaveAttribute("role", "status");
    expect(button()).toHaveFocus();
    expect(shim?.calls.filter((c) => c.command.startsWith("export_file"))).toEqual([{ command: "export_file_import", args: {} }]);
  });

  it("keeps one job across navigation, announces progress and cancels from the keyboard", async () => {
    let stop!: (reason: unknown) => void;
    const view = setup(() => new Promise((_, reject) => { stop = reject; }));
    await userEvent.dblClick(button());
    expect(shim?.calls.filter((c) => c.command === "export_file_import")).toHaveLength(1);
    act(() => { shim?.emit("export-import:progress", 50); });
    view.unmount();
    render(<FieldGuideView initialAgents={EXPORT_SOURCES} />);
    const cancel = screen.getByRole("button", { name: "Cancel import" });
    expect(cancel).toHaveAccessibleDescription("50 conversations read.");
    cancel.focus();
    await userEvent.keyboard(" ");
    await waitFor(() => expect(shim?.calls.some((c) => c.command === "export_file_import_cancel")).toBe(true));
    stop({ code: "cancelled", message: "Import cancelled." });
    expect(await screen.findByText("Import cancelled.")).toHaveAttribute("role", "status");
    expect(button()).toHaveFocus();
  });

  it("distinguishes dismissal from a damaged export", async () => {
    let opened = false;
    setup(() => {
      if (opened) throw { code: "invalid_input", message: "The export is damaged." };
      opened = true;
      return null;
    });
    await userEvent.click(button());
    expect(await screen.findByText("No file chosen.")).toBeInTheDocument();
    await userEvent.click(button());
    expect(await screen.findByText("The export is damaged.")).toHaveAttribute("role", "status");
  });

  it("does not offer a working picker without the core", () => {
    render(<FieldGuideView initialAgents={EXPORT_SOURCES} />);
    expect(button()).toBeDisabled();
  });
});
