import React, { useEffect, useRef, useState } from "react";

/** One confirmation for removing the open session, in the same form as archive deletion. */
export function RemoveSessionDialog({
  onCancel,
  onConfirm,
  trigger,
}: {
  onCancel: () => void;
  onConfirm: () => Promise<void>;
  trigger: React.RefObject<HTMLButtonElement | null>;
}): React.ReactElement {
  const cancelRef = useRef<HTMLButtonElement | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    const previous = trigger.current;
    cancelRef.current?.focus();
    return () => previous?.focus();
  }, [trigger]);
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.stopPropagation();
      if (!busy) onCancel();
    };
    document.addEventListener("keydown", onKey, true);
    return () => document.removeEventListener("keydown", onKey, true);
  }, [busy, onCancel]);
  const confirm = () => {
    setBusy(true);
    setError(null);
    onConfirm().catch((err: unknown) => {
      setBusy(false);
      const message = err && typeof err === "object" && "message" in err ? String((err as { message: unknown }).message) : String(err);
      setError(`The session was not fully removed. ${message}`);
    });
  };
  return (
    <div className="delete-confirm__scrim">
      <div
        className="delete-confirm"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="remove-session-title"
        aria-describedby="remove-session-body"
        onKeyDown={(event) => event.stopPropagation()}
      >
        <h2 id="remove-session-title" className="delete-confirm__title">
          Remove this session from the archive?
        </h2>
        <p id="remove-session-body" className="delete-confirm__body">
          This removes the session, its messages, its title and its search entries.
          Only Armillary's archive changes; the agent's own file stays, but Armillary does not read it in again. This cannot be undone.
        </p>
        {error ? (
          <p className="delete-confirm__error" role="alert">
            {error}
          </p>
        ) : null}
        <div className="delete-confirm__actions">
          <button ref={cancelRef} type="button" className="obs-button" onClick={onCancel} disabled={busy}>
            Cancel
          </button>
          <button type="button" className="obs-button obs-button--destructive" onClick={confirm} disabled={busy}>
            Remove from archive
          </button>
        </div>
      </div>
    </div>
  );
}
