import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  AppConfig,
  AppInfo,
  CaptureRequest,
  ChecksumResult,
  DetectedBrowser,
  DownloadTask,
  EngineEvent,
  QuickFolders,
  UpdateCheckResult,
  UpdateProgress,
} from "./types";

type FilterKey =
  | "all"
  | "downloading"
  | "completed"
  | "paused"
  | "compressed"
  | "videos"
  | "programs"
  | "documents"
  | "music";

const state = {
  tasks: [] as DownloadTask[],
  selectedId: null as string | null,
  filter: "all" as FilterKey,
  search: "",
  config: null as AppConfig | null,
  appInfo: null as AppInfo | null,
  quickFolders: null as QuickFolders | null,
  detectedBrowsers: [] as DetectedBrowser[],
  extHelperMsg: null as string | null,
  pendingCapture: null as CaptureRequest | null,
  addSaveDir: "" as string,
  contextMenu: null as null | { x: number; y: number; taskId: string },
  modal: null as null | "add" | "settings" | "extension" | "about" | "refresh" | "checksum" | "updates" | "properties",
  checksumResult: null as ChecksumResult | null,
  updateInfo: null as UpdateCheckResult | null,
  updateChecking: false,
  updateError: null as string | null,
  updateProgress: null as UpdateProgress | null,
  updateInstalling: false,
  extensionUpdating: false,
  extensionUpdateMsg: null as string | null,
};

function formatBytes(bytes: number | null | undefined): string {
  if (bytes == null || bytes < 0) return "—";
  if (bytes === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1);
  const val = bytes / Math.pow(1024, i);
  return `${val >= 100 ? val.toFixed(0) : val >= 10 ? val.toFixed(1) : val.toFixed(2)} ${units[i]}`;
}

function formatSpeed(bps: number): string {
  if (!bps || bps <= 0) return "—";
  return `${formatBytes(bps)}/s`;
}

function formatEta(secs: number | null): string {
  if (secs == null) return "—";
  if (secs <= 0) return "Done";
  const h = Math.floor(secs / 3600);
  const m = Math.floor((secs % 3600) / 60);
  const s = secs % 60;
  if (h > 0) return `${h}h ${m}m`;
  if (m > 0) return `${m}m ${s}s`;
  return `${s}s`;
}

function escapeHtml(str: string): string {
  return str
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function getFilteredTasks(): DownloadTask[] {
  return state.tasks.filter((t) => {
    if (state.search.trim()) {
      const q = state.search.toLowerCase();
      if (!t.filename.toLowerCase().includes(q) && !t.url.toLowerCase().includes(q)) {
        return false;
      }
    }
    switch (state.filter) {
      case "all":
        return true;
      case "downloading":
        return t.status === "downloading" || t.status === "probing" || t.status === "queued";
      case "completed":
        return t.status === "completed";
      case "paused":
        return t.status === "paused" || t.status === "failed";
      default:
        return t.category === state.filter;
    }
  });
}

function getSelectedTask(): DownloadTask | undefined {
  return state.tasks.find((t) => t.id === state.selectedId);
}

function render() {
  const root = document.getElementById("app");
  if (!root) return;

  const filtered = getFilteredTasks();
  const selected = getSelectedTask();
  const totalSpeed = state.tasks.reduce((sum, t) => sum + (t.status === "downloading" ? t.speedBps : 0), 0);
  const activeCount = state.tasks.filter((t) => t.status === "downloading").length;

  const counts = {
    all: state.tasks.length,
    downloading: state.tasks.filter((t) => ["downloading", "probing", "queued"].includes(t.status)).length,
    completed: state.tasks.filter((t) => t.status === "completed").length,
    paused: state.tasks.filter((t) => ["paused", "failed"].includes(t.status)).length,
    compressed: state.tasks.filter((t) => t.category === "compressed").length,
    videos: state.tasks.filter((t) => t.category === "videos").length,
    programs: state.tasks.filter((t) => t.category === "programs").length,
    documents: state.tasks.filter((t) => t.category === "documents").length,
    music: state.tasks.filter((t) => t.category === "music").length,
  };

  root.innerHTML = `
    <div class="layout">
      <header class="toolbar">
        <div class="toolbar-group">
          <div class="brand">
            <span class="brand-badge">S</span>
            <span>Splits</span>
          </div>
          <button class="btn btn-primary" id="btn-add">+ Add URL</button>
          <button class="btn" id="btn-resume" ${!selected || selected.status === "completed" || selected.status === "downloading" ? "disabled" : ""}>Resume</button>
          <button class="btn" id="btn-pause" ${!selected || !["downloading", "queued", "probing"].includes(selected.status) ? "disabled" : ""}>Pause</button>
          <button class="btn btn-danger" id="btn-delete" ${!selected ? "disabled" : ""}>Delete</button>
          ${selected && selected.status === "completed" ? `<button class="btn" id="btn-open-folder">Show in Folder</button><button class="btn" id="btn-checksum">SHA-256</button>` : ""}
          ${selected && (selected.status === "failed" || selected.status === "paused") ? `<button class="btn" id="btn-refresh-url">Refresh URL</button>` : ""}
        </div>
        <div class="toolbar-group">
          <button class="btn ${state.updateInfo?.updateAvailable ? "btn-has-update" : ""}" id="btn-updates">
            ${state.updateInfo?.updateAvailable ? `<span class="update-dot"></span>` : ""}
            Updates
          </button>
          <button class="btn" id="btn-extension">Browser Extension</button>
          <button class="btn" id="btn-settings">Settings</button>
          <button class="btn" id="btn-about">About</button>
        </div>
      </header>

      <div class="main-body">
        <aside class="sidebar">
          <div class="sidebar-section">Status</div>
          ${navItem("all", "All Downloads", counts.all)}
          ${navItem("downloading", "Active", counts.downloading)}
          ${navItem("paused", "Paused / Failed", counts.paused)}
          ${navItem("completed", "Completed", counts.completed)}
          <div class="sidebar-section">Categories</div>
          ${navItem("programs", "Programs", counts.programs)}
          ${navItem("compressed", "Compressed", counts.compressed)}
          ${navItem("videos", "Videos", counts.videos)}
          ${navItem("documents", "Documents", counts.documents)}
          ${navItem("music", "Music", counts.music)}
        </aside>

        <main class="content">
          <div class="search-bar">
            <input class="search-input" id="search-input" type="text" placeholder="Filter by filename or URL..." value="${escapeHtml(state.search)}" />
            <div class="toolbar-group">
              <button class="btn" id="btn-pause-all">Pause All</button>
              <button class="btn" id="btn-resume-all">Resume All</button>
            </div>
          </div>

          <div class="table-wrap">
            ${
              filtered.length === 0
                ? `<div class="empty-state">
                    <h3>No downloads here yet</h3>
                    <p>Click <strong>+ Add URL</strong> or download any file in Brave, Edge, or Chrome with the Splits extension.</p>
                   </div>`
                : `<table class="download-table">
                    <thead>
                      <tr>
                        <th>File Name</th>
                        <th>Size</th>
                        <th>Progress</th>
                        <th>Status</th>
                        <th>Speed</th>
                        <th>ETA</th>
                        <th>Streams</th>
                      </tr>
                    </thead>
                    <tbody>
                      ${filtered.map(renderRow).join("")}
                    </tbody>
                  </table>`
            }
          </div>

          ${selected ? renderSegmentInspector(selected) : ""}
        </main>
      </div>

      <footer class="statusbar">
        <div>
          IPC Bridge: <strong>127.0.0.1:${state.appInfo?.ipcPort ?? "—"}</strong> &nbsp;|&nbsp;
          Active: <strong>${activeCount}</strong> &nbsp;|&nbsp;
          Total Speed: <strong>${formatSpeed(totalSpeed)}</strong>
        </div>
        <div>
          Splits v${state.appInfo?.version ?? "0.1.0"} &nbsp;•&nbsp; Registered to <strong>${state.appInfo?.author ?? "fakhrulhakimy"}</strong> (MIT)
        </div>
      </footer>
    </div>
    ${renderModal()}
    ${renderContextMenu()}
  `;

  bindEvents();
}

function navItem(key: FilterKey, label: string, count: number): string {
  return `<div class="nav-item ${state.filter === key ? "active" : ""}" data-filter="${key}">
    <span>${label}</span>
    <span class="nav-count">${count}</span>
  </div>`;
}

function renderRow(task: DownloadTask): string {
  const pct =
    task.totalBytes && task.totalBytes > 0
      ? Math.min(100, (task.downloadedBytes / task.totalBytes) * 100)
      : task.status === "completed"
        ? 100
        : 0;
  const isSelected = task.id === state.selectedId;
  return `
    <tr class="download-row ${isSelected ? "selected" : ""}" data-id="${task.id}">
      <td class="filename-cell">
        <div class="filename-text" title="${escapeHtml(task.filename)}">${escapeHtml(task.filename)}</div>
        <div class="url-sub" title="${escapeHtml(task.url)}">${escapeHtml(task.errorMessage || task.url)}</div>
      </td>
      <td>${formatBytes(task.totalBytes ?? task.downloadedBytes)}</td>
      <td>
        <div class="progress-bar-bg">
          <div class="progress-bar-fill ${task.status === "completed" ? "completed" : ""}" style="width:${pct.toFixed(1)}%"></div>
        </div>
        <div class="progress-meta">${pct.toFixed(1)}% (${formatBytes(task.downloadedBytes)})</div>
      </td>
      <td><span class="status-pill status-${task.status}">${task.status}</span></td>
      <td>${formatSpeed(task.speedBps)}</td>
      <td>${formatEta(task.etaSeconds)}</td>
      <td>${task.status === "downloading" ? `${task.activeConnections}/${task.maxSegments}` : task.segments.length || "—"}</td>
    </tr>
  `;
}

function renderSegmentInspector(task: DownloadTask): string {
  const segs = task.segments;
  const barHtml =
    segs.length > 0
      ? segs
          .map((s) => {
            const total = Math.max(1, s.endByte - s.startByte + 1);
            const pct = Math.min(100, (s.downloadedBytes / total) * 100);
            const cls = s.finished ? "finished" : s.active ? "active" : "";
            return `<div class="segment-slot" title="Segment #${s.id + 1}: ${pct.toFixed(1)}%">
              <div class="segment-fill ${cls}" style="width:${pct.toFixed(1)}%"></div>
            </div>`;
          })
          .join("")
      : `<div class="segment-slot"><div class="segment-fill ${task.status === "completed" ? "finished" : ""}" style="width:${task.status === "completed" ? 100 : 0}%"></div></div>`;

  return `
    <div class="segment-panel">
      <div class="segment-header">
        <div><strong>${escapeHtml(task.filename)}</strong> — Dynamic Work-Stealing Segments (${segs.length || 1})</div>
        <div style="color:var(--text-muted)">${escapeHtml(task.filePath)}</div>
      </div>
      <div class="segment-bar-track">${barHtml}</div>
    </div>
  `;
}

function renderModal(): string {
  if (!state.modal) return "";

  if (state.modal === "add") {
    const cap = state.pendingCapture;
    const defaultDir = state.addSaveDir || state.config?.downloadDir || "";
    const qf = state.quickFolders;
    const pill = (label: string, path: string) =>
      `<button type="button" class="folder-pill ${defaultDir === path ? "active" : ""}" data-folder="${escapeHtml(path)}">${label}</button>`;

    return `
      <div class="modal-backdrop" id="modal-backdrop">
        <div class="modal">
          <h2>${cap ? "Save Download with Splits" : "Add New Download"}</h2>
          <div class="form-row">
            <label>Download URL</label>
            <input id="add-url" type="text" placeholder="https://example.com/file.zip" value="${escapeHtml(cap?.url ?? "")}" autofocus />
          </div>
          <div class="form-grid">
            <div class="form-row">
              <label>File Name</label>
              <input id="add-filename" type="text" placeholder="Auto-detect" value="${escapeHtml(cap?.filename ?? "")}" />
            </div>
            <div class="form-row">
              <label>Max Streams (1–32)</label>
              <input id="add-segments" type="number" min="1" max="32" value="${cap?.maxSegments ?? state.config?.defaultSegments ?? 16}" />
            </div>
          </div>
          <div class="form-row">
            <label>Save Location</label>
            <div class="input-with-btn">
              <input id="add-savedir" type="text" value="${escapeHtml(defaultDir)}" />
              <button type="button" class="btn" id="btn-browse-folder">Browse...</button>
            </div>
            ${
              qf
                ? `<div class="quick-folders">
                     ${pill("Downloads", qf.downloads)}
                     ${pill("Desktop", qf.desktop)}
                     ${pill("Videos", qf.videos)}
                     ${pill("Documents", qf.documents)}
                   </div>`
                : ""
            }
          </div>
          ${
            cap?.videoQuality
              ? `<div style="font-size:12px;color:#60a5fa;margin-bottom:8px;">Video Quality: <strong>${escapeHtml(cap.videoQuality)}</strong></div>`
              : ""
          }
          <div class="modal-actions">
            <button class="btn" id="modal-close">Cancel</button>
            <button class="btn btn-primary" id="modal-add-submit">Start Download</button>
          </div>
        </div>
      </div>
    `;
  }

  if (state.modal === "settings" && state.config) {
    const c = state.config;
    return `
      <div class="modal-backdrop" id="modal-backdrop">
        <div class="modal">
          <h2>Splits Settings</h2>
          <div class="form-row">
            <label>Default Download Directory</label>
            <input id="set-dir" type="text" value="${escapeHtml(c.downloadDir)}" />
          </div>
          <div class="form-grid">
            <div class="form-row">
              <label>Default Segments per File (1–32)</label>
              <input id="set-segments" type="number" min="1" max="32" value="${c.defaultSegments}" />
            </div>
            <div class="form-row">
              <label>Max Concurrent Downloads (1–16)</label>
              <input id="set-concurrent" type="number" min="1" max="16" value="${c.maxConcurrentDownloads}" />
            </div>
          </div>
          <div class="form-grid">
            <div class="form-row">
              <label>Global Speed Limit (KB/s, 0 = Unlimited)</label>
              <input id="set-speed" type="number" min="0" value="${Math.floor(c.globalSpeedLimitBps / 1024)}" />
            </div>
            <div class="form-row">
              <label>Min Browser Auto-Capture Size (KB)</label>
              <input id="set-minsize" type="number" min="0" value="${Math.floor(c.minCaptureSizeBytes / 1024)}" />
            </div>
          </div>
          <label class="checkbox-row">
            <input id="set-categorize" type="checkbox" ${c.categorizeByType ? "checked" : ""} />
            Organize downloads into category subfolders (Videos, Programs, Compressed, etc.)
          </label>
          <label class="checkbox-row">
            <input id="set-tray" type="checkbox" ${c.minimizeToTray ? "checked" : ""} />
            Minimize to System Tray when closing window
          </label>
          <label class="checkbox-row">
            <input id="set-capture" type="checkbox" ${c.captureEnabled ? "checked" : ""} />
            Enable automatic browser download capture
          </label>
          <label class="checkbox-row">
            <input id="set-autocheck" type="checkbox" ${c.autoCheckUpdates ? "checked" : ""} />
            Automatically check for updates on startup
          </label>
          <label class="checkbox-row">
            <input id="set-autoinstall" type="checkbox" ${c.autoInstallUpdates ? "checked" : ""} />
            Automatically download & install updates in background
          </label>
          <div class="modal-actions">
            <button class="btn" id="modal-close">Cancel</button>
            <button class="btn btn-primary" id="modal-settings-save">Save Settings</button>
          </div>
        </div>
      </div>
    `;
  }

  if (state.modal === "extension") {
    const browserBtns =
      state.detectedBrowsers.length > 0
        ? state.detectedBrowsers
            .map(
              (b) =>
                `<button class="btn btn-primary btn-install-browser" data-browser="${escapeHtml(b.id)}">Open ${escapeHtml(b.name)} Extensions</button>`
            )
            .join("")
        : "";
    return `
      <div class="modal-backdrop" id="modal-backdrop">
        <div class="modal modal-wide">
          <h2>Brave / Edge / Chrome Extension (v${escapeHtml(state.appInfo?.extensionVersion ?? "0.6.2")})</h2>
          <p style="color:var(--text-muted);line-height:1.5;margin-bottom:12px;">
            Splits automatically syncs the latest extension to the folder below on every install and app update.
            Load it <strong>once</strong> in your browser and future updates will apply automatically!
          </p>
          <div class="form-row">
            <label>Auto-Synced Extension Folder</label>
            <div class="code-box">${escapeHtml(state.appInfo?.extensionDir ?? "extension")}</div>
          </div>
          ${
            browserBtns
              ? `<div class="toolbar-group" style="flex-wrap:wrap;margin:10px 0;">${browserBtns}</div>`
              : ""
          }
          ${
            state.extHelperMsg
              ? `<div style="font-size:12px;color:#4ade80;margin-bottom:8px;">${escapeHtml(state.extHelperMsg)}</div>`
              : ""
          }
          <ol style="padding-left:18px;color:var(--text-muted);line-height:1.7;font-size:12.5px;">
            <li>Click your browser button above (the folder path is copied to your clipboard automatically)</li>
            <li>Turn on <strong>Developer mode</strong> → click <strong>Load unpacked</strong> → paste the path (<code>Ctrl+V</code>)</li>
          </ol>
          <div class="modal-actions">
            <button class="btn" id="btn-open-ext-dir">Open Extension Folder</button>
            <button class="btn btn-primary" id="modal-close">Done</button>
          </div>
        </div>
      </div>
    `;
  }

  if (state.modal === "refresh") {
    const selected = getSelectedTask();
    return `
      <div class="modal-backdrop" id="modal-backdrop">
        <div class="modal">
          <h2>Refresh Expired Download URL</h2>
          <p style="color:var(--text-muted);margin-bottom:12px;line-height:1.4;">
            Paste a fresh URL for <strong>${escapeHtml(selected?.filename ?? "")}</strong>. Splits will resume from the exact already-downloaded byte offsets!
          </p>
          <div class="form-row">
            <label>New Download URL</label>
            <input id="refresh-url-input" type="text" value="${escapeHtml(selected?.url ?? "")}" />
          </div>
          <div class="modal-actions">
            <button class="btn" id="modal-close">Cancel</button>
            <button class="btn btn-primary" id="modal-refresh-submit">Update & Resume</button>
          </div>
        </div>
      </div>
    `;
  }

  if (state.modal === "checksum") {
    const res = state.checksumResult;
    return `
      <div class="modal-backdrop" id="modal-backdrop">
        <div class="modal">
          <h2>File Integrity Checksums</h2>
          ${
            res
              ? `<div class="form-row"><label>SHA-256</label><div class="code-box">${res.sha256}</div></div>
                 <div class="form-row"><label>MD5</label><div class="code-box">${res.md5}</div></div>`
              : `<p style="color:var(--text-muted);">Computing SHA-256 & MD5 checksums...</p>`
          }
          <div class="modal-actions">
            <button class="btn btn-primary" id="modal-close">Close</button>
          </div>
        </div>
      </div>
    `;
  }

  if (state.modal === "updates") {
    const info = state.updateInfo;
    const curVer = state.appInfo?.version ?? "0.1.0";
    const cfg = state.config;
    const latest = info?.latestRelease;
    const prog = state.updateProgress;

    const releaseCards =
      info && info.releases.length > 0
        ? info.releases
            .map((rel) => {
              const isNew = info.updateAvailable && rel.version === info.latestVersion;
              const isCurrent = rel.version === curVer;
              const badge = isNew
                ? `<span class="status-pill status-completed">New Update</span>`
                : isCurrent
                  ? `<span class="status-pill status-downloading">Installed</span>`
                  : `<span class="status-pill status-queued">Previous</span>`;
              const dateStr = rel.publishedAt ? rel.publishedAt.slice(0, 10) : "";
              return `
                <div class="release-card ${isNew ? "is-new" : ""}">
                  <div class="release-card-header">
                    <div><strong>${escapeHtml(rel.name)}</strong> <span style="color:var(--text-muted);font-size:11.5px;">(${escapeHtml(rel.tagName)} • ${dateStr})</span></div>
                    ${badge}
                  </div>
                  <div class="release-notes">${escapeHtml(rel.notes || "No release notes provided.")}</div>
                </div>
              `;
            })
            .join("")
        : `<p style="color:var(--text-muted);font-size:12px;">Click <strong>Check for Updates</strong> to load the latest release and previous version logs from GitHub.</p>`;

    return `
      <div class="modal-backdrop" id="modal-backdrop">
        <div class="modal modal-wide">
          <h2>Updates & Version History</h2>

          <div class="update-status-card">
            <div>
              <div>Installed App: <strong>v${escapeHtml(curVer)}</strong> &nbsp;•&nbsp; Extension: <strong>v${escapeHtml(state.appInfo?.extensionVersion ?? "—")}</strong></div>
              <div style="font-size:11.5px;color:var(--text-muted);margin-top:2px;">
                ${
                  state.updateChecking
                    ? "Checking GitHub Releases..."
                    : state.updateError
                      ? `Check failed: ${escapeHtml(state.updateError)}`
                      : state.extensionUpdateMsg
                        ? escapeHtml(state.extensionUpdateMsg)
                        : info
                          ? info.updateAvailable
                            ? `New version v${escapeHtml(info.latestVersion)} is available!`
                            : `You are up to date (v${escapeHtml(info.latestVersion)}).`
                          : "Not checked yet."
                }
              </div>
            </div>
            <div class="toolbar-group">
              ${
                latest?.extensionUrl
                  ? `<button class="btn" id="btn-update-extension" ${state.extensionUpdating ? "disabled" : ""}>
                       ${state.extensionUpdating ? "Updating Ext..." : "Update Extension"}
                     </button>`
                  : ""
              }
              <button class="btn" id="btn-check-updates" ${state.updateChecking || state.updateInstalling ? "disabled" : ""}>
                ${state.updateChecking ? "Checking..." : "Check for Updates"}
              </button>
            </div>
          </div>

          ${
            info?.updateAvailable && latest
              ? `<div class="update-banner">
                  <div class="update-banner-top">
                    <div>
                      <strong>Update Available: v${escapeHtml(latest.version)}</strong>
                      ${latest.installerSize ? `<span style="color:var(--text-muted);font-size:11.5px;margin-left:6px;">(${formatBytes(latest.installerSize)})</span>` : ""}
                    </div>
                    <div class="toolbar-group">
                      <button class="btn" id="btn-skip-update" ${state.updateInstalling ? "disabled" : ""}>Not Now</button>
                      <button class="btn btn-primary" id="btn-install-update" ${state.updateInstalling || !latest.installerUrl ? "disabled" : ""}>
                        ${state.updateInstalling ? "Updating..." : "Update Now"}
                      </button>
                    </div>
                  </div>
                  ${
                    prog
                      ? `<div class="progress-bar-bg" style="width:100%;margin-top:6px;">
                           <div class="progress-bar-fill" style="width:${prog.percent.toFixed(1)}%"></div>
                         </div>
                         <div class="progress-meta" style="margin-top:4px;">
                           ${prog.stage === "launching" ? "Launching installer..." : `Downloading update: ${prog.percent.toFixed(1)}% (${formatBytes(prog.downloadedBytes)})`}
                         </div>`
                      : ""
                  }
                </div>`
              : ""
          }

          ${
            cfg
              ? `<label class="checkbox-row">
                   <input id="upd-autocheck" type="checkbox" ${cfg.autoCheckUpdates ? "checked" : ""} />
                   Automatically check for updates on startup
                 </label>
                 <label class="checkbox-row">
                   <input id="upd-autoinstall" type="checkbox" ${cfg.autoInstallUpdates ? "checked" : ""} />
                   Automatically download & install updates without asking
                 </label>`
              : ""
          }

          <div style="font-size:12px;font-weight:600;color:var(--text-muted);margin-top:10px;">
            Release & Previous Version Logs
          </div>
          <div class="release-list">${releaseCards}</div>

          <div class="modal-actions">
            <button class="btn btn-primary" id="modal-close">Close</button>
          </div>
        </div>
      </div>
    `;
  }

  if (state.modal === "properties") {
    const t = getSelectedTask();
    if (!t) return "";
    return `
      <div class="modal-backdrop" id="modal-backdrop">
        <div class="modal modal-wide">
          <h2>Download Properties</h2>
          <table class="prop-table">
            <tr><td>File Name</td><td><strong>${escapeHtml(t.filename)}</strong></td></tr>
            <tr><td>Status</td><td><span class="status-pill status-${t.status}">${t.status}</span></td></tr>
            <tr><td>Category</td><td style="text-transform:capitalize;">${escapeHtml(t.category)}</td></tr>
            <tr><td>Size</td><td>${formatBytes(t.totalBytes ?? t.downloadedBytes)} (${formatBytes(t.downloadedBytes)} downloaded)</td></tr>
            <tr><td>Save Path</td><td>${escapeHtml(t.filePath)}</td></tr>
            <tr><td>Source URL</td><td>${escapeHtml(t.url)}</td></tr>
            ${t.finalUrl && t.finalUrl !== t.url ? `<tr><td>Final URL</td><td>${escapeHtml(t.finalUrl)}</td></tr>` : ""}
            <tr><td>Streams</td><td>${t.maxSegments} max (${t.segments.length || 1} segments) • Resume supported: ${t.supportsRange ? "Yes" : "No"}</td></tr>
            ${t.mimeType ? `<tr><td>MIME Type</td><td>${escapeHtml(t.mimeType)}</td></tr>` : ""}
            ${t.etag ? `<tr><td>ETag</td><td>${escapeHtml(t.etag)}</td></tr>` : ""}
            <tr><td>Created</td><td>${escapeHtml(new Date(t.createdAt).toLocaleString())}</td></tr>
            ${t.completedAt ? `<tr><td>Completed</td><td>${escapeHtml(new Date(t.completedAt).toLocaleString())}</td></tr>` : ""}
            ${t.errorMessage ? `<tr><td>Error</td><td style="color:#f87171;">${escapeHtml(t.errorMessage)}</td></tr>` : ""}
          </table>
          <div class="modal-actions">
            <button class="btn" id="prop-copy-url">Copy URL</button>
            <button class="btn" id="prop-open-folder">Show in Explorer</button>
            ${t.status === "completed" ? `<button class="btn" id="prop-checksum">Verify SHA-256</button>` : ""}
            <button class="btn btn-primary" id="modal-close">Close</button>
          </div>
        </div>
      </div>
    `;
  }

  if (state.modal === "about") {
    return `
      <div class="modal-backdrop" id="modal-backdrop">
        <div class="modal">
          <h2>About Splits</h2>
          <p style="margin-bottom:10px;line-height:1.5;">
            <strong>Splits v${state.appInfo?.version ?? "0.1.0"}</strong> — High-Speed Open-Source Download Manager built in Rust.
          </p>
          <div class="code-box" style="margin-bottom:12px;line-height:1.6;">
            Registered Author: fakhrulhakimy<br/>
            License: MIT License (Open Source)<br/>
            Copyright © 2026 fakhrulhakimy<br/>
            Engine: splits-core (Rust + Tokio + Reqwest + Direct Positional I/O)
          </div>
          <p style="color:var(--text-muted);font-size:12px;line-height:1.5;">
            Features dynamic work-stealing multi-segment downloading, zero-merge disk writes, crash-safe SQLite resume, and Brave/Edge/Chrome Native Messaging capture.
          </p>
          <div class="modal-actions">
            <button class="btn btn-primary" id="modal-close">Close</button>
          </div>
        </div>
      </div>
    `;
  }

  return "";
}

function renderContextMenu(): string {
  const cm = state.contextMenu;
  if (!cm) return "";
  const task = state.tasks.find((t) => t.id === cm.taskId);
  if (!task) return "";

  const isCompleted = task.status === "completed";
  const isActive = ["downloading", "queued", "probing"].includes(task.status);
  const canResume = !isCompleted && task.status !== "downloading";
  const left = Math.min(cm.x, window.innerWidth - 235);
  const top = Math.min(cm.y, window.innerHeight - 360);

  return `
    <div class="context-menu" id="splits-context-menu" style="left:${Math.max(6, left)}px;top:${Math.max(6, top)}px;">
      <button class="ctx-item" data-ctx="open" ${!isCompleted ? "disabled" : ""}><span>Open</span></button>
      <button class="ctx-item" data-ctx="folder"><span>Show in Explorer</span></button>
      <div class="ctx-sep"></div>
      <button class="ctx-item" data-ctx="resume" ${!canResume ? "disabled" : ""}><span>Resume Download</span></button>
      <button class="ctx-item" data-ctx="pause" ${!isActive ? "disabled" : ""}><span>Pause Download</span></button>
      <button class="ctx-item" data-ctx="refresh" ${isCompleted ? "disabled" : ""}><span>Refresh Download URL</span></button>
      <button class="ctx-item" data-ctx="redownload"><span>Redownload</span></button>
      <div class="ctx-sep"></div>
      <button class="ctx-item" data-ctx="copy-url"><span>Copy Download URL</span></button>
      <button class="ctx-item" data-ctx="copy-path"><span>Copy File Path</span></button>
      <button class="ctx-item" data-ctx="checksum" ${!isCompleted ? "disabled" : ""}><span>Verify SHA-256 / MD5</span></button>
      <div class="ctx-sep"></div>
      <button class="ctx-item" data-ctx="remove"><span>Remove from List</span></button>
      <button class="ctx-item danger" data-ctx="delete-file"><span>Delete File & Remove</span></button>
      <div class="ctx-sep"></div>
      <button class="ctx-item" data-ctx="properties"><span>Properties</span></button>
    </div>
  `;
}

function bindEvents() {
  document.getElementById("btn-add")?.addEventListener("click", () => {
    state.pendingCapture = null;
    state.addSaveDir = state.config?.downloadDir || "";
    state.modal = "add";
    render();
  });
  document.getElementById("btn-settings")?.addEventListener("click", async () => {
    state.config = await invoke<AppConfig>("get_settings");
    state.modal = "settings";
    render();
  });
  document.getElementById("btn-updates")?.addEventListener("click", async () => {
    state.modal = "updates";
    render();
    if (!state.updateInfo && !state.updateChecking) {
      await runUpdateCheck();
    }
  });
  document.getElementById("btn-check-updates")?.addEventListener("click", async () => {
    await runUpdateCheck();
  });
  document.getElementById("btn-update-extension")?.addEventListener("click", async () => {
    const extUrl = state.updateInfo?.latestRelease?.extensionUrl;
    if (!extUrl) return;
    state.extensionUpdating = true;
    state.extensionUpdateMsg = "Downloading & extracting latest extension...";
    render();
    try {
      const newVer = await invoke<string>("update_extension", { extensionUrl: extUrl });
      state.appInfo = await invoke<AppInfo>("get_app_info");
      state.extensionUpdateMsg = `Extension updated to v${newVer}! Click Reload in brave://extensions or edge://extensions.`;
    } catch (err) {
      state.extensionUpdateMsg = `Extension update failed: ${err}`;
    } finally {
      state.extensionUpdating = false;
      render();
    }
  });
  document.getElementById("btn-skip-update")?.addEventListener("click", () => {
    state.modal = null;
    render();
  });
  document.getElementById("btn-install-update")?.addEventListener("click", async () => {
    const latest = state.updateInfo?.latestRelease;
    if (!latest?.installerUrl || !latest?.installerName) return;
    state.updateInstalling = true;
    state.updateProgress = { downloadedBytes: 0, totalBytes: latest.installerSize, percent: 0, stage: "downloading" };
    render();
    try {
      await invoke("install_update", {
        installerUrl: latest.installerUrl,
        installerName: latest.installerName,
        silent: false,
      });
    } catch (err) {
      state.updateInstalling = false;
      state.updateError = String(err);
      render();
    }
  });
  document.getElementById("upd-autocheck")?.addEventListener("change", async (e) => {
    if (!state.config) return;
    state.config = await invoke<AppConfig>("update_settings", {
      config: { ...state.config, autoCheckUpdates: (e.target as HTMLInputElement).checked },
    });
  });
  document.getElementById("upd-autoinstall")?.addEventListener("change", async (e) => {
    if (!state.config) return;
    state.config = await invoke<AppConfig>("update_settings", {
      config: { ...state.config, autoInstallUpdates: (e.target as HTMLInputElement).checked },
    });
  });
  document.getElementById("btn-extension")?.addEventListener("click", () => {
    state.modal = "extension";
    render();
  });
  document.getElementById("btn-about")?.addEventListener("click", () => {
    state.modal = "about";
    render();
  });
  document.getElementById("btn-refresh-url")?.addEventListener("click", () => {
    state.modal = "refresh";
    render();
  });

  document.getElementById("btn-resume")?.addEventListener("click", async () => {
    if (state.selectedId) await invoke("resume_download", { id: state.selectedId });
  });
  document.getElementById("btn-pause")?.addEventListener("click", async () => {
    if (state.selectedId) await invoke("pause_download", { id: state.selectedId });
  });
  document.getElementById("btn-delete")?.addEventListener("click", async () => {
    if (state.selectedId) {
      await invoke("delete_download", { id: state.selectedId, deleteFiles: false });
      state.selectedId = null;
    }
  });
  document.getElementById("btn-pause-all")?.addEventListener("click", () => invoke("pause_all"));
  document.getElementById("btn-resume-all")?.addEventListener("click", () => invoke("resume_all"));

  document.getElementById("btn-open-folder")?.addEventListener("click", () => {
    const sel = getSelectedTask();
    if (sel) invoke("open_file_location", { path: sel.filePath });
  });

  document.getElementById("btn-checksum")?.addEventListener("click", async () => {
    const sel = getSelectedTask();
    if (!sel) return;
    state.checksumResult = null;
    state.modal = "checksum";
    render();
    try {
      state.checksumResult = await invoke<ChecksumResult>("verify_checksum", {
        path: sel.filePath,
        expected: null,
      });
      render();
    } catch (err) {
      alert(`Checksum error: ${err}`);
      state.modal = null;
      render();
    }
  });

  document.getElementById("btn-open-ext-dir")?.addEventListener("click", () => {
    invoke("open_extension_folder");
  });

  document.querySelectorAll<HTMLElement>(".btn-install-browser").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const browserId = btn.dataset.browser || "chrome";
      try {
        const extPath = await invoke<string>("open_browser_extensions_page", { browserId });
        navigator.clipboard?.writeText(extPath).catch(() => {});
        state.extHelperMsg = `Opened extensions page & copied "${extPath}" to clipboard — just click Load unpacked and press Ctrl+V!`;
        render();
      } catch (err) {
        state.extHelperMsg = `Could not launch browser: ${err}`;
        render();
      }
    });
  });

  const searchInput = document.getElementById("search-input") as HTMLInputElement | null;
  searchInput?.addEventListener("input", () => {
    state.search = searchInput.value;
    const pos = searchInput.selectionStart;
    render();
    const next = document.getElementById("search-input") as HTMLInputElement | null;
    if (next && pos != null) {
      next.focus();
      next.setSelectionRange(pos, pos);
    }
  });

  document.querySelectorAll<HTMLElement>(".nav-item").forEach((el) => {
    el.addEventListener("click", () => {
      state.filter = (el.dataset.filter as FilterKey) || "all";
      render();
    });
  });

  document.querySelectorAll<HTMLElement>(".download-row").forEach((el) => {
    el.addEventListener("click", () => {
      state.selectedId = el.dataset.id || null;
      state.contextMenu = null;
      render();
    });
    el.addEventListener("dblclick", () => {
      const task = state.tasks.find((t) => t.id === el.dataset.id);
      if (task?.status === "completed") {
        invoke("open_downloaded_file", { path: task.filePath });
      }
    });
    el.addEventListener("contextmenu", (e) => {
      e.preventDefault();
      e.stopPropagation();
      const id = el.dataset.id || null;
      if (!id) return;
      state.selectedId = id;
      state.contextMenu = { x: e.clientX, y: e.clientY, taskId: id };
      render();
    });
  });

  document.querySelectorAll<HTMLElement>(".ctx-item").forEach((item) => {
    item.addEventListener("click", async (e) => {
      e.stopPropagation();
      const action = item.dataset.ctx;
      const taskId = state.contextMenu?.taskId;
      const task = state.tasks.find((t) => t.id === taskId);
      state.contextMenu = null;
      if (!task || !action) {
        render();
        return;
      }

      if (action === "open") {
        await invoke("open_downloaded_file", { path: task.filePath });
      } else if (action === "folder") {
        await invoke("open_file_location", { path: task.filePath });
      } else if (action === "resume") {
        await invoke("resume_download", { id: task.id });
      } else if (action === "pause") {
        await invoke("pause_download", { id: task.id });
      } else if (action === "refresh") {
        state.modal = "refresh";
      } else if (action === "redownload") {
        const added = await invoke<DownloadTask>("add_download", {
          request: {
            url: task.url,
            filename: task.filename,
            saveDir: task.saveDir,
            maxSegments: task.maxSegments,
            startImmediately: true,
          },
        });
        state.selectedId = added.id;
      } else if (action === "copy-url") {
        navigator.clipboard?.writeText(task.url).catch(() => {});
      } else if (action === "copy-path") {
        navigator.clipboard?.writeText(task.filePath).catch(() => {});
      } else if (action === "checksum") {
        state.checksumResult = null;
        state.modal = "checksum";
        render();
        try {
          state.checksumResult = await invoke<ChecksumResult>("verify_checksum", {
            path: task.filePath,
            expected: null,
          });
        } catch (err) {
          alert(`Checksum error: ${err}`);
          state.modal = null;
        }
      } else if (action === "remove") {
        await invoke("delete_download", { id: task.id, deleteFiles: false });
        if (state.selectedId === task.id) state.selectedId = null;
      } else if (action === "delete-file") {
        await invoke("delete_download", { id: task.id, deleteFiles: true });
        if (state.selectedId === task.id) state.selectedId = null;
      } else if (action === "properties") {
        state.modal = "properties";
      }
      render();
    });
  });

  document.getElementById("prop-copy-url")?.addEventListener("click", () => {
    const sel = getSelectedTask();
    if (sel) navigator.clipboard?.writeText(sel.url).catch(() => {});
  });
  document.getElementById("prop-open-folder")?.addEventListener("click", () => {
    const sel = getSelectedTask();
    if (sel) invoke("open_file_location", { path: sel.filePath });
  });
  document.getElementById("prop-checksum")?.addEventListener("click", async () => {
    const sel = getSelectedTask();
    if (!sel) return;
    state.checksumResult = null;
    state.modal = "checksum";
    render();
    try {
      state.checksumResult = await invoke<ChecksumResult>("verify_checksum", {
        path: sel.filePath,
        expected: null,
      });
      render();
    } catch (err) {
      alert(`Checksum error: ${err}`);
      state.modal = null;
      render();
    }
  });

  document.getElementById("modal-close")?.addEventListener("click", () => {
    state.pendingCapture = null;
    state.modal = null;
    render();
  });

  document.getElementById("modal-backdrop")?.addEventListener("click", (e) => {
    if ((e.target as HTMLElement).id === "modal-backdrop") {
      state.pendingCapture = null;
      state.modal = null;
      render();
    }
  });

  document.getElementById("btn-browse-folder")?.addEventListener("click", async () => {
    const cur = (document.getElementById("add-savedir") as HTMLInputElement)?.value || state.addSaveDir;
    const picked = await invoke<string | null>("pick_folder", { defaultDir: cur || null });
    if (picked) {
      state.addSaveDir = picked;
      const input = document.getElementById("add-savedir") as HTMLInputElement | null;
      if (input) input.value = picked;
    }
  });

  document.querySelectorAll<HTMLElement>(".folder-pill").forEach((pill) => {
    pill.addEventListener("click", () => {
      const folder = pill.dataset.folder || "";
      state.addSaveDir = folder;
      const input = document.getElementById("add-savedir") as HTMLInputElement | null;
      if (input) input.value = folder;
      document.querySelectorAll(".folder-pill").forEach((p) => p.classList.remove("active"));
      pill.classList.add("active");
    });
  });

  document.getElementById("modal-add-submit")?.addEventListener("click", async () => {
    const url = (document.getElementById("add-url") as HTMLInputElement).value.trim();
    const filename = (document.getElementById("add-filename") as HTMLInputElement).value.trim();
    const segments = parseInt((document.getElementById("add-segments") as HTMLInputElement).value, 10) || 16;
    const saveDir = (document.getElementById("add-savedir") as HTMLInputElement).value.trim();
    if (!url) return;
    const cap = state.pendingCapture;
    try {
      const task = await invoke<DownloadTask>("add_download", {
        request: {
          url,
          filename: filename || null,
          saveDir: saveDir || null,
          maxSegments: segments,
          cookies: cap?.cookies || null,
          referer: cap?.referer || null,
          userAgent: cap?.userAgent || null,
          headers: cap?.headers || {},
          videoQuality: cap?.videoQuality || null,
          startImmediately: true,
        },
      });
      state.selectedId = task.id;
      state.pendingCapture = null;
      state.modal = null;
      render();
    } catch (err) {
      alert(`Failed to add download: ${err}`);
    }
  });

  document.getElementById("modal-settings-save")?.addEventListener("click", async () => {
    if (!state.config) return;
    const updated: AppConfig = {
      ...state.config,
      downloadDir: (document.getElementById("set-dir") as HTMLInputElement).value.trim(),
      defaultSegments: parseInt((document.getElementById("set-segments") as HTMLInputElement).value, 10) || 8,
      maxConcurrentDownloads: parseInt((document.getElementById("set-concurrent") as HTMLInputElement).value, 10) || 4,
      globalSpeedLimitBps:
        (parseInt((document.getElementById("set-speed") as HTMLInputElement).value, 10) || 0) * 1024,
      minCaptureSizeBytes:
        (parseInt((document.getElementById("set-minsize") as HTMLInputElement).value, 10) || 0) * 1024,
      categorizeByType: (document.getElementById("set-categorize") as HTMLInputElement).checked,
      minimizeToTray: (document.getElementById("set-tray") as HTMLInputElement).checked,
      captureEnabled: (document.getElementById("set-capture") as HTMLInputElement).checked,
      autoCheckUpdates: (document.getElementById("set-autocheck") as HTMLInputElement).checked,
      autoInstallUpdates: (document.getElementById("set-autoinstall") as HTMLInputElement).checked,
    };
    state.config = await invoke<AppConfig>("update_settings", { config: updated });
    state.modal = null;
    render();
  });

  document.getElementById("modal-refresh-submit")?.addEventListener("click", async () => {
    const newUrl = (document.getElementById("refresh-url-input") as HTMLInputElement).value.trim();
    if (!state.selectedId || !newUrl) return;
    try {
      await invoke("refresh_url", { id: state.selectedId, newUrl, newCookies: null });
      state.modal = null;
      render();
    } catch (err) {
      alert(`Failed to refresh URL: ${err}`);
    }
  });
}

async function runUpdateCheck() {
  state.updateChecking = true;
  state.updateError = null;
  render();
  try {
    state.updateInfo = await invoke<UpdateCheckResult>("check_for_updates");
  } catch (err) {
    state.updateError = String(err);
  } finally {
    state.updateChecking = false;
    render();
  }
}

async function bootstrap() {
  // Disable WebView2's default browser context menu outside text inputs so Splits feels 100% native
  window.addEventListener("contextmenu", (e) => {
    const tag = (e.target as HTMLElement)?.tagName;
    if (tag !== "INPUT" && tag !== "TEXTAREA") {
      e.preventDefault();
    }
  });
  window.addEventListener("click", () => {
    if (state.contextMenu) {
      state.contextMenu = null;
      render();
    }
  });
  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && (state.contextMenu || state.modal)) {
      state.contextMenu = null;
      state.modal = null;
      render();
    }
  });

  state.appInfo = await invoke<AppInfo>("get_app_info");
  state.config = await invoke<AppConfig>("get_settings");
  state.quickFolders = await invoke<QuickFolders>("get_quick_folders");
  state.detectedBrowsers = await invoke<DetectedBrowser[]>("detect_browsers");
  state.tasks = await invoke<DownloadTask[]>("list_downloads");
  render();

  await listen<UpdateCheckResult>("splits://update-checked", (event) => {
    state.updateInfo = event.payload;
    render();
  });

  await listen<UpdateProgress>("splits://update-progress", (event) => {
    state.updateProgress = event.payload;
    render();
  });

  await listen<EngineEvent>("splits://engine-event", (event) => {
    const ev = event.payload;
    if (ev.type === "taskAdded") {
      state.tasks = [ev.task, ...state.tasks.filter((t) => t.id !== ev.task.id)];
    } else if (ev.type === "taskUpdated" || ev.type === "taskCompleted") {
      const idx = state.tasks.findIndex((t) => t.id === ev.task.id);
      if (idx >= 0) {
        state.tasks[idx] = ev.task;
      } else {
        state.tasks.unshift(ev.task);
      }
    } else if (ev.type === "taskRemoved") {
      state.tasks = state.tasks.filter((t) => t.id !== ev.id);
      if (state.selectedId === ev.id) state.selectedId = null;
    } else if (ev.type === "capturePrompt") {
      state.pendingCapture = ev.request;
      state.addSaveDir = ev.request.saveDir || state.config?.downloadDir || "";
      state.modal = "add";
    }
    render();
  });
}

bootstrap();
