import { useState } from "react";
import type { PhantomKind } from "@medcontour/protocol";
import type { HubCatalogController } from "../../framework";
import styles from "./CaseImportModal.module.css";

interface CaseImportModalProps {
  open: boolean;
  hub: HubCatalogController;
  onClose: () => void;
}

export function CaseImportModal({ open, hub, onClose }: CaseImportModalProps) {
  const [mode, setMode] = useState<"upload" | "phantom">("phantom");
  const [caseId, setCaseId] = useState("case-new-01");
  const [branch, setBranch] = useState("main");
  const [modality, setModality] = useState("CT");
  const [description, setDescription] = useState("Pelvis Planning CT");
  const [message, setMessage] = useState("Initial baseline contour set");
  const [phantomKind, setPhantomKind] = useState<PhantomKind>("pelvis");
  const [openAfter, setOpenAfter] = useState(true);
  const [niftiFile, setNiftiFile] = useState<{ name: string; bytes: Uint8Array } | null>(null);
  const [rtFile, setRtFile] = useState<{ name: string; bytes: Uint8Array } | null>(null);

  if (!open) return null;

  const handleFileChange = async (
    file: File | undefined,
    setter: (v: { name: string; bytes: Uint8Array } | null) => void
  ) => {
    if (!file) {
      setter(null);
      return;
    }
    const buf = await file.arrayBuffer();
    setter({ name: file.name, bytes: new Uint8Array(buf) });
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (mode === "upload") {
      if (!niftiFile) return;
      const created = await hub.importNewCase({
        caseId,
        branch,
        modality,
        description,
        message,
        niftiBytes: niftiFile.bytes,
        rtstructBytes: rtFile?.bytes ?? null,
      });
      if (created) {
        if (openAfter) {
          hub.openInEditor({ caseId: created.case_id, commitId: created.commit_id, branch });
        }
        onClose();
      }
      return;
    }

    const created = await hub.createPhantomCase({
      caseId,
      kind: phantomKind,
      description,
      message,
    });
    if (created) {
      if (openAfter) {
        hub.openInEditor({ caseId: created.case_id, commitId: created.commit_id, branch: "main" });
      }
      onClose();
    }
  };

  return (
    <div className={styles.backdrop} role="dialog" aria-modal="true" aria-label="Import new case">
      <div className={styles.modal}>
        <div className="roi-header">
          <h3 style={{ margin: 0, fontSize: 15 }}>New Vault Case</h3>
          <button type="button" className="btn" onClick={onClose}>
            Close
          </button>
        </div>

        <div className="btn-row">
          <button
            type="button"
            className={`btn ${mode === "phantom" ? "btn-active" : ""}`}
            onClick={() => setMode("phantom")}
          >
            Generate Phantom Case
          </button>
          <button
            type="button"
            className={`btn ${mode === "upload" ? "btn-active" : ""}`}
            onClick={() => setMode("upload")}
          >
            Upload NIfTI (+ RTSTRUCT)
          </button>
        </div>

        <form onSubmit={(e) => void handleSubmit(e)} className={styles.form}>
          <label className={styles.field}>
            <span>Case ID</span>
            <input
              className="text-input"
              value={caseId}
              onChange={(e) => setCaseId(e.target.value)}
              placeholder="pelvis-02"
              required
            />
          </label>

          {mode === "phantom" ? (
            <label className={styles.field}>
              <span>Phantom Preset</span>
              <select
                value={phantomKind}
                onChange={(e) => setPhantomKind(e.target.value as PhantomKind)}
              >
                <option value="pelvis">Pelvis (Prostate / Bladder / Rectum)</option>
                <option value="thorax">Thorax (Lungs / Heart / Tumor)</option>
                <option value="calibration">Calibration Phantom</option>
              </select>
            </label>
          ) : (
            <>
              <div className={styles.fieldRow}>
                <label className={styles.field}>
                  <span>Branch</span>
                  <input
                    className="text-input"
                    value={branch}
                    onChange={(e) => setBranch(e.target.value)}
                  />
                </label>
                <label className={styles.field}>
                  <span>Modality</span>
                  <input
                    className="text-input"
                    value={modality}
                    onChange={(e) => setModality(e.target.value)}
                  />
                </label>
              </div>
              <label className={styles.field}>
                <span>Volume NIfTI (.nii / .nii.gz)</span>
                <input
                  type="file"
                  accept=".nii,.nii.gz,.gz"
                  onChange={(e) => void handleFileChange(e.target.files?.[0], setNiftiFile)}
                  required
                />
              </label>
              <label className={styles.field}>
                <span>Optional RTSTRUCT (.dcm)</span>
                <input
                  type="file"
                  accept=".dcm"
                  onChange={(e) => void handleFileChange(e.target.files?.[0], setRtFile)}
                />
              </label>
            </>
          )}

          <label className={styles.field}>
            <span>Description</span>
            <input
              className="text-input"
              value={description}
              onChange={(e) => setDescription(e.target.value)}
            />
          </label>

          <label className={styles.field}>
            <span>Initial Commit Message</span>
            <input
              className="text-input"
              value={message}
              onChange={(e) => setMessage(e.target.value)}
            />
          </label>

          <label style={{ display: "flex", alignItems: "center", gap: 6, fontSize: 12 }}>
            <input
              type="checkbox"
              checked={openAfter}
              onChange={(e) => setOpenAfter(e.target.checked)}
            />
            Open in 4-pane Editor after creation
          </label>

          {hub.error && <div className="vault-error">{hub.error}</div>}

          <div className="btn-row" style={{ justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={onClose}>
              Cancel
            </button>
            <button
              type="submit"
              className="btn btn-active"
              disabled={hub.busy || (mode === "upload" && !niftiFile)}
            >
              {hub.busy ? "Creating..." : "Create & Commit"}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
