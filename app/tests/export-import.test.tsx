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
  it("opens only on request and never passes a path to the core", async () => {
    setup(() => ({ added: 2, existing: 1, grown: 3, removed: 1, damaged: 1, otherAnswers: 4 }));
    expect(shim?.calls.some((c) => c.command.startsWith("export_file"))).toBe(false);
    expect(screen.getByTestId("agent-card-chatgpt-export")).toHaveAccessibleName(/not watched/);
    expect(screen.getByTestId("agent-card-claude-export")).toHaveTextContent("not live");
    button().focus();
    await userEvent.keyboard("{Enter}");
    const result = await screen.findByText(/2 new, 1 already there, 3 extended, 1 skipped as damaged, 1 kept removed, 4 other answers left out/);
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
