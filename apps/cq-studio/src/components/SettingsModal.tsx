import { useEffect, useId, useRef, type ReactNode } from "react";
import { tr } from "../lib/i18n";

export interface SettingsModalProps {
  open: boolean;
  onClose: () => void;
  children: ReactNode;
  /** Another dialog of the same shape: its heading and close button. */
  title?: string;
  closeLabel?: string;
  /** A tap outside does not close it. */
  sticky?: boolean;
}

/**
 * Native modal `<dialog>`: focus trapping and Escape come from the browser.
 * Children stay mounted while closed so the stored theme still applies on load.
 */
export default function SettingsModal({ open, onClose, children, title, closeLabel, sticky }: SettingsModalProps) {
  const titleId = useId();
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
      aria-labelledby={titleId}
      onClose={onClose}
      // The body wrapper fills the dialog, so a click landing on the dialog itself is the backdrop.
      onClick={(e) => {
        if (!sticky && e.target === e.currentTarget) onClose();
      }}
    >
      <div className="settings-body">
        <div className="settings-head">
          <h2 id={titleId}>{title ?? tr("settings.title")}</h2>
          <button type="button" className="btn btn-xs" onClick={onClose}>
            {closeLabel ?? tr("settings.close")}
          </button>
        </div>
        {children}
      </div>
    </dialog>
  );
}
