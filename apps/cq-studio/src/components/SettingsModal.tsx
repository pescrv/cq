import { useEffect, useRef, type ReactNode } from "react";

export interface SettingsModalProps {
  open: boolean;
  onClose: () => void;
  children: ReactNode;
}

/**
 * Native modal `<dialog>`: focus trapping and Escape come from the browser.
 * Children stay mounted while closed so the stored theme still applies on load.
 */
export default function SettingsModal({ open, onClose, children }: SettingsModalProps) {
  const ref = useRef<HTMLDialogElement | null>(null);

  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    if (open && !dialog.open) dialog.showModal();
    else if (!open && dialog.open) dialog.close();
  }, [open]);

  return (
    <dialog
      ref={ref}
      className="settings-dialog"
      aria-labelledby="cq-settings-title"
      onClose={onClose}
      // The body wrapper fills the dialog, so a click landing on the dialog itself is the backdrop.
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="settings-body">
        <div className="settings-head">
          <h2 id="cq-settings-title">Settings</h2>
          <button type="button" className="btn btn-xs" onClick={onClose}>
            Close
          </button>
        </div>
        {children}
      </div>
    </dialog>
  );
}
