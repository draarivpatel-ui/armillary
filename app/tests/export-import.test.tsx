import { afterEach, describe, expect, it } from "vitest";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { installIpcShim, type IpcShim } from "../src/presentation/ipcShim";
import { FieldGuideView, type AgentModel } from "../src/views/FieldGuide";

const agents: AgentModel[] = [
  {
    id: "chatgpt-export",
    name: "ChatGPT export",
    vendor: "OpenAI",
    family: "openai",
    kind: "cloud",
    installed: false,
    coverage: ["history"],
    detection_note: "Import a downloaded export file from the button above.",
  },
];

let shim: IpcShim | null = null;

function core(handler: (command: string, args: Record<string, unknown>) => unknown): IpcShim {
  shim = installIpcShim((command, args) => {
    if (command === "aider_project_files_status") return false;
    if (command === "import_diagnostics") return [];
    return handler(command, args);
  });
  return shim;
}

afterEach(() => {
  shim?.uninstall();
  shim = null;
});

describe("export file import in the Field Guide", () => {
  it("shows the preview before anything is imported, then the plain result", async () => {
    const calls: Array<{ command: string; args: Record<string, unknown> }> = [];
    const fake = core((command, args) => {
      calls.push({ command, args });
      if (command === "export_file_preview") {
        return {
          status: "preview",
          preview: {
            path: "/tmp/invented.zip",
            fileName: "invented.zip",
            service: "chatgpt",
            serviceName: "ChatGPT",
            conversations: 3,
            newConversations: 2,
            firstAt: Date.UTC(2026, 2, 15, 10, 0),
            lastAt: Date.UTC(2026, 2, 18, 11, 30),
            damaged: 1,
            branchMessages: 4,
            files: 2,
          },
        };
      }
      if (command === "export_file_import") {
        return {
          status: "done",
          service: "chatgpt",
          serviceName: "ChatGPT",
          conversations: 3,
          storedConversations: 3,
          newConversations: 2,
          reimportedConversations: 1,
          branchSessions: 1,
          branchMessages: 4,
          damaged: 1,
          batches: 1,
        };
      }
      return null;
    });
    render(<FieldGuideView initialAgents={agents} />);

    await userEvent.click(screen.getByTestId("import-export-file-button"));
    expect(await screen.findByTestId("export-preview")).toBeInTheDocument();
    expect(screen.getByText(/ChatGPT export, invented.zip, 3 conversations, 2 new/)).toBeInTheDocument();
    expect(screen.getByText(/Mar 15, 2026/)).toBeInTheDocument();
    expect(screen.getByText("1 damaged conversation will be skipped.")).toBeInTheDocument();
    expect(screen.getByText(/4 messages on branches that are not current/)).toBeInTheDocument();
    expect(calls.some((c) => c.command === "export_file_import")).toBe(false);

    await userEvent.click(screen.getByTestId("export-preview-import"));
    expect(await screen.findByTestId("export-import-result")).toHaveTextContent(
      "2 new conversations, 1 conversation already there, 1 damaged conversation was skipped, 4 messages kept in branches not current.",
    );
    expect(calls.find((c) => c.command === "export_file_import")?.args).toEqual({ path: "/tmp/invented.zip" });
    expect(fake.listenerCount("export-import:progress")).toBeGreaterThan(0);
  });

  it("cancel sends only the cancel command and the import does not freeze the page", async () => {
    let finish: (value: unknown) => void = () => {};
    core((command) => {
      if (command === "export_file_preview") {
        return {
          status: "preview",
          preview: {
            path: "/tmp/invented.json",
            fileName: "invented.json",
            service: "claude",
            serviceName: "Claude",
            conversations: 2,
            newConversations: 2,
            firstAt: null,
            lastAt: null,
            damaged: 0,
            branchMessages: 0,
            files: 1,
          },
        };
      }
      if (command === "export_file_import") {
        return new Promise((resolve) => {
          finish = resolve;
        });
      }
      return null;
    });
    render(<FieldGuideView initialAgents={agents} />);
    await userEvent.click(screen.getByTestId("import-export-file-button"));
    await userEvent.click(await screen.findByTestId("export-preview-import"));
    expect(await screen.findByTestId("export-importing")).toBeInTheDocument();

    await userEvent.click(screen.getByTestId("export-import-cancel"));
    await waitFor(() => expect(shim?.calls.some((c) => c.command === "export_file_import_cancel")).toBe(true));
    finish(Promise.reject({ code: "cancelled", message: "Import cancelled." }));
    expect(await screen.findByTestId("export-import-result")).toHaveTextContent("Import cancelled.");
  });
});
