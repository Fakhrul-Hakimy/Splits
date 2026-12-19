import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  AppConfig,
  AppInfo,
  BulkCaptureRequest,
  BulkDownloadResult,
  CaptureRequest,
  ChecksumResult,
  DetectedBrowser,
  DownloadTask,
  EngineEvent,
  OpenExtensionResult,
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

type ModalKind =
  | null
  | "add"
  | "bulk"
  | "settings"
  | "extension"
  | "about"
  | "refresh"
  | "checksum"
  | "updates"
  | "properties";

const state = {
  tasks: [] as DownloadTask[],
  selectedId: null as string | null,
  filter: "all" as FilterKey,
  search: "",
  config: null as AppConfig | null,
  appInfo: null as AppInfo | null,
  quickFolders: null as QuickFolders | null,
  detectedBrowsers: [] as DetectedBrowser[],
  selectedBrowserId: "chrome" as string,
  extHelperMsg: null as string | null,
  pendingCapture: null as CaptureRequest | null,
  pendingBulkCapture: null as BulkCaptureRequest | null,
  addSaveDir: "" as string,
  bulkSaveDir: "" as string,
  bulkUrlsText: "" as string,
  bulkStartImmediately: true,
  bulkSubmitting: false,
  contextMenu: null as null | { x: number; y: number; taskId: string },
  modal: null as ModalKind,
  checksumResult: null as ChecksumResult | null,
  updateInfo: null as UpdateCheckResult | null,
  updateChecking: false,
  updateError: null as string | null,
  updateProgress: null as UpdateProgress | null,
  updateInstalling: false,
  extensionUpdating: false,
  extensionUpdateMsg: null as string | null,
};

// Persistent table row references keyed by task.id so live 5Hz progress updates
// mutate cells in-place and NEVER destroy buttons or rows mid-click.
const rowMap = new Map<string, HTMLTableRowElement>();
let renderedSegmentTaskId: string | null = null;
let renderedSegmentCount = -1;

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

function isTaskActive(status: DownloadTask["status"]): boolean {
  return status === "downloading" || status === "queued" || status === "probing";
}

function getPreferredSaveDir(): string {
  if (state.config?.rememberLastSaveDir && state.config.lastSaveDir?.trim()) {
    return state.config.lastSaveDir;
  }
  return state.config?.downloadDir || "";
}

function rememberLocalSaveDir(saveDir: string) {
  const trimmed = saveDir.trim();
  if (trimmed && state.config && state.config.rememberLastSaveDir) {
    state.config.lastSaveDir = trimmed;
  }
}

interface ParsedBulkUrls {
  urls: string[];
  invalidCount: number;
  expandedFromRange: boolean;
}

function expandUrlRanges(line: string): { expanded: string[]; usedRange: boolean } {
  // Supports IDM-style numeric range tokens like https://example.com/game.part[01-10].rar
  const match = line.match(/\[(\d+)-(\d+)\]/);
  if (!match || match.index == null) {
    return { expanded: [line], usedRange: false };
  }
  const startRaw = match[1];
  const endRaw = match[2];
  const startNum = parseInt(startRaw, 10);
  const endNum = parseInt(endRaw, 10);
  const padWidth = startRaw.length > 1 && startRaw.startsWith("0") ? startRaw.length : 0;
  const step = startNum <= endNum ? 1 : -1;
  const count = Math.abs(endNum - startNum) + 1;
  if (count > 500) {
    return { expanded: [line], usedRange: false };
  }
  const prefix = line.slice(0, match.index);
  const suffix = line.slice(match.index + match[0].length);
  const out: string[] = [];
  for (let i = 0; i < count; i++) {
    const n = startNum + i * step;
    const token = padWidth > 0 ? String(n).padStart(padWidth, "0") : String(n);
    out.push(`${prefix}${token}${suffix}`);
  }
  return { expanded: out, usedRange: true };
}

function parseBulkUrls(raw: string): ParsedBulkUrls {
  const seen = new Set<string>();
  const urls: string[] = [];
  let invalidCount = 0;
  let expandedFromRange = false;

  const lines = raw.split(/\r?\n/);
  for (const rawLine of lines) {
    const trimmed = rawLine.trim();
    if (!trimmed || trimmed.startsWith("#")) continue;

    // Split whitespace-separated tokens on the same line if someone pasted space-separated URLs
    const tokens = trimmed.split(/\s+/);
    for (const token of tokens) {
      if (!token) continue;
      const { expanded, usedRange } = expandUrlRanges(token);
      if (usedRange) expandedFromRange = true;
      for (const candidate of expanded) {
        try {
          const parsed = new URL(candidate);
          if (parsed.protocol === "http:" || parsed.protocol === "https:") {
            const href = parsed.toString();
            if (!seen.has(href)) {
              seen.add(href);
              urls.push(href);
            }
          } else {
            invalidCount++;
          }
        } catch {
          invalidCount++;
        }
      }
    }
  }

  return { urls, invalidCount, expandedFromRange };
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
        return isTaskActive(t.status);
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

function renderQuickFolderPills(currentDir: string): string {
  const qf = state.quickFolders;
  if (!qf) return "";

  const standardPaths = new Set([qf.downloads, qf.desktop, qf.videos, qf.documents]);
  const lastDir = state.config?.rememberLastSaveDir ? state.config.lastSaveDir : null;
  const pill = (label: string, path: string, title?: string) =>
    `<button type="button" class="folder-pill ${currentDir === path ? "active" : ""}" data-folder="${escapeHtml(path)}" title="${escapeHtml(title || path)}">${escapeHtml(label)}</button>`;

  const lastPill =
    lastDir && !standardPaths.has(lastDir)
      ? pill("Last Used", lastDir, `Last selected folder: ${lastDir}`)
      : "";

  const rememberedHint =
    lastDir && currentDir === lastDir && lastDir !== state.config?.downloadDir
      ? `<div class="folder-hint">Remembered last download folder — no need to pick again for multi-part files</div>`
      : "";

  return `
    <div class="quick-folders">
      ${lastPill}
      ${pill("Downloads", qf.downloads)}
      ${pill("Desktop", qf.desktop)}
      ${pill("Videos", qf.videos)}
      ${pill("Documents", qf.documents)}
    </div>
    ${rememberedHint}
  `;
}

// Mount the static application shell ONCE so interactive controls are never destroyed during 5Hz progress ticks
const CONTACT_EMAIL = "fakhrulhakimy93@gmail.com";
const BUG_MAILTO = `mailto:${CONTACT_EMAIL}?subject=${encodeURIComponent("Splits Bug Report")}`;

function mountShell() {
  const root = document.getElementById("app");
  if (!root) return;

  root.innerHTML = `
    <div class="layout">
      <header class="toolbar">
        <div class="toolbar-group">
          <div class="brand">
            <span class="brand-badge">S</span>
            <span>Splits</span>
          </div>
          <button class="btn btn-primary" id="btn-add" title="Add a single download URL">
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>
            <span>Add URL</span>
          </button>
          <button class="btn" id="btn-bulk" title="Queue multiple URLs or numbered parts at once">
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M8 6h13M8 12h13M8 18h13M3 6h.01M3 12h.01M3 18h.01"/></svg>
            <span>Bulk Download</span>
          </button>
        </div>
        <div class="toolbar-group">
          <button class="btn btn-ghost" id="btn-extension" title="Install or manage browser extension">
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"/></svg>
            <span>Extension</span>
          </button>
          <button class="btn btn-ghost" id="btn-updates" title="Check for app & extension updates">
            <span class="update-dot hidden" id="update-dot"></span>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg>
            <span>Updates</span>
          </button>
          <button class="btn btn-ghost" id="btn-settings" title="Configure downloads, speed limit, and folders">
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.604.852.997 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/></svg>
            <span>Settings</span>
          </button>
          <button class="btn btn-ghost" id="btn-about" title="About Splits & Report a Bug">
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><line x1="12" y1="16" x2="12" y2="12"/><line x1="12" y1="8" x2="12.01" y2="8"/></svg>
            <span>About</span>
          </button>
        </div>
      </header>

      <div class="main-body">
        <aside class="sidebar">
          <div class="sidebar-nav">
            <div class="sidebar-section">Status</div>
            ${navItemHtml("all", "All Downloads")}
            ${navItemHtml("downloading", "Active")}
            ${navItemHtml("paused", "Paused / Failed")}
            ${navItemHtml("completed", "Completed")}
            <div class="sidebar-section">Categories</div>
            ${navItemHtml("programs", "Programs")}
            ${navItemHtml("compressed", "Compressed")}
            ${navItemHtml("videos", "Videos")}
            ${navItemHtml("documents", "Documents")}
            ${navItemHtml("music", "Music")}
          </div>

          <div class="sidebar-footer">
            <div class="bug-card">
              <div class="bug-card-title">Report a Bug</div>
              <div class="bug-card-desc">Found an issue or feedback? Email the developer:</div>
              <div class="bug-email-row">
                <a class="bug-email-link" href="${BUG_MAILTO}" title="Email ${CONTACT_EMAIL}">${CONTACT_EMAIL}</a>
                <button type="button" class="bug-copy-btn" id="btn-copy-bug-email" title="Copy email address">Copy</button>
              </div>
            </div>
          </div>
        </aside>

        <main class="content">
          <div class="action-bar">
            <div class="search-wrap">
              <svg class="search-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><circle cx="11" cy="11" r="8"/><line x1="21" y1="21" x2="16.65" y2="16.65"/></svg>
              <input class="search-input" id="search-input" type="text" placeholder="Filter by filename or URL..." value="" />
            </div>

            <div class="action-controls">
              <button class="btn btn-sm" id="btn-resume" disabled title="Resume selected download">Resume</button>
              <button class="btn btn-sm" id="btn-pause" disabled title="Pause selected download">Pause</button>
              <button class="btn btn-sm hidden" id="btn-open-folder" title="Show selected file in Explorer">Folder</button>
              <button class="btn btn-sm hidden" id="btn-checksum" title="Verify SHA-256 / MD5 checksum">SHA-256</button>
              <button class="btn btn-sm hidden" id="btn-refresh-url" title="Update expired download URL">Refresh URL</button>
              <button class="btn btn-sm btn-danger" id="btn-delete" disabled title="Remove selected download from list">Delete</button>
              <div class="toolbar-sep"></div>
              <button class="btn btn-sm" id="btn-pause-all" title="Pause all active downloads">Pause All</button>
              <button class="btn btn-sm" id="btn-resume-all" title="Resume all paused/failed downloads">Resume All</button>
            </div>
          </div>

          <div class="table-wrap" id="table-wrap">
            <div class="empty-state" id="empty-state">
              <h3>No downloads here yet</h3>
              <p>Click <strong>Add URL</strong>, <strong>Bulk Download</strong>, or download any file in Brave, Edge, Chrome, or Opera with the Splits extension.</p>
            </div>
            <table class="download-table hidden" id="download-table">
              <thead>
                <tr>
                  <th>File Name</th>
                  <th>Size</th>
                  <th>Progress</th>
                  <th>Status</th>
                  <th>Speed</th>
                  <th>ETA</th>
                  <th>Streams</th>
                  <th style="text-align:right;">Action</th>
                </tr>
              </thead>
              <tbody id="download-tbody"></tbody>
            </table>
          </div>

          <div id="segment-panel-container"></div>
        </main>
      </div>

      <footer class="statusbar">
        <div>
          IPC Bridge: <strong id="stat-ipc">127.0.0.1:—</strong> &nbsp;|&nbsp;
          Active: <strong id="stat-active">0</strong> &nbsp;|&nbsp;
          Total Speed: <strong id="stat-speed">—</strong>
        </div>
        <div>
          Splits v<span id="stat-version">0.7.4</span> &nbsp;•&nbsp;
          <a class="status-link" href="${BUG_MAILTO}" title="Report a bug via email">Report Bug (${CONTACT_EMAIL})</a> &nbsp;•&nbsp;
          <strong id="stat-author">fakhrulhakimy</strong> (MIT)
        </div>
      </footer>
    </div>
    <div id="modal-root"></div>
    <div id="context-menu-root"></div>
  `;

  bindStaticEvents();
}

function navItemHtml(key: FilterKey, label: string): string {
  return `<div class="nav-item ${state.filter === key ? "active" : ""}" data-filter="${key}">
    <span>${label}</span>
    <span class="nav-count" data-count="${key}">0</span>
  </div>`;
}

function createTaskRow(task: DownloadTask): HTMLTableRowElement {
  const tr = document.createElement("tr");
  tr.className = "download-row";
  tr.dataset.id = task.id;
  tr.innerHTML = `
    <td class="filename-cell">
      <div class="filename-text"></div>
      <div class="url-sub"></div>
    </td>
    <td class="col-size"></td>
    <td>
      <div class="progress-bar-bg">
        <div class="progress-bar-fill"></div>
      </div>
      <div class="progress-meta"></div>
    </td>
    <td><span class="status-pill"></span></td>
    <td class="col-speed"></td>
    <td class="col-eta"></td>
    <td class="col-streams"></td>
    <td class="actions-cell">
      <button type="button" class="row-action-btn"></button>
    </td>
  `;
  updateTaskRow(tr, task);
  return tr;
}

function updateTaskRow(tr: HTMLTableRowElement, task: DownloadTask) {
  const pct =
    task.totalBytes && task.totalBytes > 0
      ? Math.min(100, (task.downloadedBytes / task.totalBytes) * 100)
      : task.status === "completed"
        ? 100
        : 0;

  tr.classList.toggle("selected", task.id === state.selectedId);

  const fnameEl = tr.querySelector(".filename-text") as HTMLElement | null;
  if (fnameEl && fnameEl.textContent !== task.filename) {
    fnameEl.textContent = task.filename;
    fnameEl.title = task.filename;
  }

  const subText = task.errorMessage || task.url;
  const subEl = tr.querySelector(".url-sub") as HTMLElement | null;
  if (subEl && subEl.textContent !== subText) {
    subEl.textContent = subText;
    subEl.title = task.url;
  }

  const sizeStr = formatBytes(task.totalBytes ?? task.downloadedBytes);
  const sizeEl = tr.querySelector(".col-size");
  if (sizeEl && sizeEl.textContent !== sizeStr) sizeEl.textContent = sizeStr;

  const fillEl = tr.querySelector(".progress-bar-fill") as HTMLElement | null;
  if (fillEl) {
    const w = `${pct.toFixed(1)}%`;
    if (fillEl.style.width !== w) fillEl.style.width = w;
    fillEl.classList.toggle("completed", task.status === "completed");
  }

  const metaStr = `${pct.toFixed(1)}% (${formatBytes(task.downloadedBytes)})`;
  const metaEl = tr.querySelector(".progress-meta");
  if (metaEl && metaEl.textContent !== metaStr) metaEl.textContent = metaStr;

  const statusEl = tr.querySelector(".status-pill");
  if (statusEl) {
    const cls = `status-pill status-${task.status}`;
    if (statusEl.className !== cls) statusEl.className = cls;
    if (statusEl.textContent !== task.status) statusEl.textContent = task.status;
  }

  const speedStr = formatSpeed(task.speedBps);
  const speedEl = tr.querySelector(".col-speed");
  if (speedEl && speedEl.textContent !== speedStr) speedEl.textContent = speedStr;

  const etaStr = formatEta(task.etaSeconds);
  const etaEl = tr.querySelector(".col-eta");
  if (etaEl && etaEl.textContent !== etaStr) etaEl.textContent = etaStr;

  const streamsStr =
    task.status === "downloading"
      ? `${task.activeConnections}/${task.maxSegments}`
      : String(task.segments.length || "—");
  const streamsEl = tr.querySelector(".col-streams");
  if (streamsEl && streamsEl.textContent !== streamsStr) streamsEl.textContent = streamsStr;

  const actionBtn = tr.querySelector(".row-action-btn") as HTMLButtonElement | null;
  if (actionBtn) {
    if (isTaskActive(task.status)) {
      if (actionBtn.dataset.action !== "pause") {
        actionBtn.dataset.action = "pause";
        actionBtn.textContent = "Pause";
        actionBtn.className = "row-action-btn row-action-pause";
      }
    } else if (task.status === "completed") {
      if (actionBtn.dataset.action !== "open") {
        actionBtn.dataset.action = "open";
        actionBtn.textContent = "Open";
        actionBtn.className = "row-action-btn row-action-open";
      }
    } else {
      if (actionBtn.dataset.action !== "resume") {
        actionBtn.dataset.action = "resume";
        actionBtn.textContent = "Resume";
        actionBtn.className = "row-action-btn row-action-resume";
      }
    }
  }
}

function updateToolbar() {
  const selected = getSelectedTask();
  const btnResume = document.getElementById("btn-resume") as HTMLButtonElement | null;
  const btnPause = document.getElementById("btn-pause") as HTMLButtonElement | null;
  const btnDelete = document.getElementById("btn-delete") as HTMLButtonElement | null;
  const btnOpenFolder = document.getElementById("btn-open-folder");
  const btnChecksum = document.getElementById("btn-checksum");
  const btnRefresh = document.getElementById("btn-refresh-url");
  const btnUpdates = document.getElementById("btn-updates");
  const updateDot = document.getElementById("update-dot");

  if (btnResume) {
    btnResume.disabled = !selected || selected.status === "completed" || isTaskActive(selected.status);
  }
  if (btnPause) {
    btnPause.disabled = !selected || !isTaskActive(selected.status);
  }
  if (btnDelete) {
    btnDelete.disabled = !selected;
  }

  const showCompletedBtns = Boolean(selected && selected.status === "completed");
  btnOpenFolder?.classList.toggle("hidden", !showCompletedBtns);
  btnChecksum?.classList.toggle("hidden", !showCompletedBtns);

  const showRefreshBtn = Boolean(
    selected && (selected.status === "failed" || selected.status === "paused")
  );
  btnRefresh?.classList.toggle("hidden", !showRefreshBtn);

  const hasUpdate = Boolean(state.updateInfo?.updateAvailable);
  btnUpdates?.classList.toggle("btn-has-update", hasUpdate);
  updateDot?.classList.toggle("hidden", !hasUpdate);
}

function updateSidebar() {
  const counts: Record<FilterKey, number> = {
    all: state.tasks.length,
    downloading: state.tasks.filter((t) => isTaskActive(t.status)).length,
    completed: state.tasks.filter((t) => t.status === "completed").length,
    paused: state.tasks.filter((t) => t.status === "paused" || t.status === "failed").length,
    compressed: state.tasks.filter((t) => t.category === "compressed").length,
    videos: state.tasks.filter((t) => t.category === "videos").length,
    programs: state.tasks.filter((t) => t.category === "programs").length,
    documents: state.tasks.filter((t) => t.category === "documents").length,
    music: state.tasks.filter((t) => t.category === "music").length,
  };

  document.querySelectorAll<HTMLElement>(".nav-item").forEach((el) => {
    const key = el.dataset.filter as FilterKey | undefined;
    if (!key) return;
    el.classList.toggle("active", state.filter === key);
    const countEl = el.querySelector(".nav-count");
    const nextVal = String(counts[key] ?? 0);
    if (countEl && countEl.textContent !== nextVal) {
      countEl.textContent = nextVal;
    }
  });
}

function updateStatusBar() {
  const totalSpeed = state.tasks.reduce(
    (sum, t) => sum + (t.status === "downloading" ? t.speedBps : 0),
    0
  );
  const activeCount = state.tasks.filter((t) => isTaskActive(t.status)).length;

  const ipcEl = document.getElementById("stat-ipc");
  if (ipcEl) ipcEl.textContent = `127.0.0.1:${state.appInfo?.ipcPort ?? "—"}`;
  const activeEl = document.getElementById("stat-active");
  if (activeEl) activeEl.textContent = String(activeCount);
  const speedEl = document.getElementById("stat-speed");
  if (speedEl) speedEl.textContent = formatSpeed(totalSpeed);
  const verEl = document.getElementById("stat-version");
  if (verEl) verEl.textContent = state.appInfo?.version ?? "0.7.4";
  const authorEl = document.getElementById("stat-author");
  if (authorEl) authorEl.textContent = state.appInfo?.author ?? "fakhrulhakimy";
}

function updateTable() {
  const emptyEl = document.getElementById("empty-state");
  const tableEl = document.getElementById("download-table");
  const tbody = document.getElementById("download-tbody");
  if (!emptyEl || !tableEl || !tbody) return;

  const filtered = getFilteredTasks();
  if (filtered.length === 0) {
    emptyEl.classList.remove("hidden");
    tableEl.classList.add("hidden");
    if (tbody.childNodes.length > 0) {
      tbody.innerHTML = "";
    }
    return;
  }

  emptyEl.classList.add("hidden");
  tableEl.classList.remove("hidden");

  const visibleIds = new Set<string>();
  for (const t of filtered) visibleIds.add(t.id);

  // Prune rows from rowMap that no longer exist in state.tasks at all
  const allIds = new Set(state.tasks.map((t) => t.id));
  for (const id of Array.from(rowMap.keys())) {
    if (!allIds.has(id)) {
      rowMap.delete(id);
    }
  }

  // Remove any DOM children no longer in the filtered view
  for (const child of Array.from(tbody.children)) {
    const id = (child as HTMLElement).dataset.id;
    if (!id || !visibleIds.has(id)) {
      child.remove();
    }
  }

  // Reconcile rows in exact order, reusing existing <tr> DOM elements in-place
  for (let i = 0; i < filtered.length; i++) {
    const task = filtered[i];
    let tr = rowMap.get(task.id);
    if (!tr) {
      tr = createTaskRow(task);
      rowMap.set(task.id, tr);
    } else {
      updateTaskRow(tr, task);
    }

    const currentAtIndex = tbody.children[i];
    if (currentAtIndex !== tr) {
      tbody.insertBefore(tr, currentAtIndex || null);
    }
  }
}

function updateSegmentPanel() {
  const container = document.getElementById("segment-panel-container");
  if (!container) return;

  const selected = getSelectedTask();
  if (!selected) {
    if (renderedSegmentTaskId !== null) {
      container.innerHTML = "";
      renderedSegmentTaskId = null;
      renderedSegmentCount = -1;
    }
    return;
  }

  const segs = selected.segments;
  const segCount = segs.length;

  // Fast path: update segment fills & header text in-place
  if (renderedSegmentTaskId === selected.id && renderedSegmentCount === segCount) {
    const fnameEl = container.querySelector(".seg-filename");
    if (fnameEl && fnameEl.textContent !== selected.filename) {
      fnameEl.textContent = selected.filename;
    }
    const pathEl = container.querySelector(".seg-filepath");
    if (pathEl && pathEl.textContent !== selected.filePath) {
      pathEl.textContent = selected.filePath;
    }
    const fills = container.querySelectorAll<HTMLElement>(".segment-fill");
    if (segCount > 0 && fills.length === segCount) {
      for (let i = 0; i < segCount; i++) {
        const s = segs[i];
        const total = Math.max(1, s.endByte - s.startByte + 1);
        const pct = Math.min(100, (s.downloadedBytes / total) * 100);
        const fill = fills[i];
        fill.style.width = `${pct.toFixed(1)}%`;
        fill.className = `segment-fill ${s.finished ? "finished" : s.active ? "active" : ""}`;
        const slot = fill.parentElement;
        if (slot) slot.title = `Segment #${s.id + 1}: ${pct.toFixed(1)}%`;
      }
      return;
    } else if (segCount === 0 && fills.length === 1) {
      const fill = fills[0];
      fill.style.width = selected.status === "completed" ? "100%" : "0%";
      fill.className = `segment-fill ${selected.status === "completed" ? "finished" : ""}`;
      return;
    }
  }

  // Full render of segment inspector panel (only when selection or segment count changes)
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
      : `<div class="segment-slot"><div class="segment-fill ${selected.status === "completed" ? "finished" : ""}" style="width:${selected.status === "completed" ? 100 : 0}%"></div></div>`;

  container.innerHTML = `
    <div class="segment-panel">
      <div class="segment-header">
        <div><strong class="seg-filename">${escapeHtml(selected.filename)}</strong> — Dynamic Work-Stealing Segments (${segs.length || 1})</div>
        <div class="seg-filepath" style="color:var(--text-muted)">${escapeHtml(selected.filePath)}</div>
      </div>
      <div class="segment-bar-track">${barHtml}</div>
    </div>
  `;
  renderedSegmentTaskId = selected.id;
  renderedSegmentCount = segCount;
}

function renderLive() {
  updateToolbar();
  updateSidebar();
  updateTable();
  updateSegmentPanel();
  updateStatusBar();
}

function updateBulkLiveSummary() {
  const textarea = document.getElementById("bulk-urls") as HTMLTextAreaElement | null;
  if (!textarea) return;
  state.bulkUrlsText = textarea.value;
  const parsed = parseBulkUrls(state.bulkUrlsText);

  const summaryEl = document.getElementById("bulk-summary");
  if (summaryEl) {
    const warnHtml =
      parsed.invalidCount > 0
        ? `<span class="bulk-warn">${parsed.invalidCount} invalid ${parsed.invalidCount === 1 ? "line" : "lines"} skipped</span>`
        : "";
    summaryEl.innerHTML = `<span><strong>${parsed.urls.length}</strong> valid ${parsed.urls.length === 1 ? "URL" : "URLs"} detected</span>${warnHtml}`;
  }

  const previewEl = document.getElementById("bulk-preview");
  if (previewEl) {
    if (parsed.expandedFromRange && parsed.urls.length > 0) {
      const sample = parsed.urls.slice(0, 8).map(escapeHtml).join("<br/>");
      const more =
        parsed.urls.length > 8
          ? `<br/><span style="color:#60a5fa;">...and ${parsed.urls.length - 8} more</span>`
          : "";
      previewEl.innerHTML = sample + more;
      previewEl.classList.remove("hidden");
    } else {
      previewEl.classList.add("hidden");
      previewEl.innerHTML = "";
    }
  }

  const submitBtn = document.getElementById("modal-bulk-submit") as HTMLButtonElement | null;
  const startNowEl = document.getElementById("bulk-start-now") as HTMLInputElement | null;
  const startNow = startNowEl ? startNowEl.checked : state.bulkStartImmediately;
  if (submitBtn) {
    submitBtn.disabled = state.bulkSubmitting || parsed.urls.length === 0;
    if (state.bulkSubmitting) {
      submitBtn.textContent = "Adding Downloads...";
    } else {
      const verb = startNow ? "Start" : "Queue";
      submitBtn.textContent =
        parsed.urls.length > 0
          ? `${verb} ${parsed.urls.length} ${parsed.urls.length === 1 ? "Download" : "Downloads"}`
          : `${verb} Downloads`;
    }
  }
}

function renderModal() {
  const modalRoot = document.getElementById("modal-root");
  if (!modalRoot) return;

  if (!state.modal) {
    modalRoot.innerHTML = "";
    return;
  }

  let html = "";

  if (state.modal === "add") {
    const cap = state.pendingCapture;
    const defaultDir = state.addSaveDir || getPreferredSaveDir();

    html = `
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
            ${renderQuickFolderPills(defaultDir)}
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
  } else if (state.modal === "bulk") {
    const defaultDir = state.bulkSaveDir || getPreferredSaveDir();
    const segs = state.pendingBulkCapture?.maxSegments ?? state.config?.defaultSegments ?? 16;
    const curConcurrent = state.config?.maxConcurrentDownloads ?? 4;
    const concOptions = [
      { val: 1, label: "1 — Sequential (100% speed per file)" },
      { val: 2, label: "2 — Parallel (2 files at once)" },
      { val: 3, label: "3 — Parallel (3 files at once)" },
      { val: 4, label: "4 — Parallel (4 files at once)" },
      { val: 6, label: "6 — Parallel (6 files at once)" },
      { val: 8, label: "8 — Parallel (8 files at once)" },
    ];
    if (!concOptions.some((o) => o.val === curConcurrent)) {
      concOptions.push({ val: curConcurrent, label: `${curConcurrent} — Parallel (${curConcurrent} files at once)` });
      concOptions.sort((a, b) => a.val - b.val);
    }

    html = `
      <div class="modal-backdrop" id="modal-backdrop">
        <div class="modal modal-wide">
          <h2>Bulk Download</h2>
          <p style="color:var(--text-muted);font-size:12px;margin-bottom:12px;line-height:1.45;">
            Paste multiple URLs (one per line) or use a numbered range like <code>https://site.com/archive.part[01-05].rar</code>.
            Each file uses multi-segment acceleration — pick <strong>1 (Sequential)</strong> for full speed on one file at a time, or <strong>Parallel</strong> to download several simultaneously.
          </p>
          <div class="form-row">
            <div class="bulk-label-row">
              <label>Download URLs</label>
              <div class="bulk-tools">
                <button type="button" class="btn-mini" id="btn-bulk-paste">Paste Clipboard</button>
                <button type="button" class="btn-mini" id="btn-bulk-import">Import .txt</button>
                <button type="button" class="btn-mini" id="btn-bulk-clear">Clear</button>
                <input type="file" id="bulk-file-input" accept=".txt,.lst,text/plain" class="hidden" />
              </div>
            </div>
            <textarea id="bulk-urls" class="bulk-textarea" rows="7" placeholder="https://example.com/file.part1.rar&#10;https://example.com/file.part2.rar&#10;https://example.com/file.part[03-08].rar">${escapeHtml(state.bulkUrlsText)}</textarea>
            <div class="bulk-summary" id="bulk-summary"></div>
            <div class="bulk-preview hidden" id="bulk-preview"></div>
          </div>
          <div class="form-row">
            <label>Save Location (shared for all files)</label>
            <div class="input-with-btn">
              <input id="bulk-savedir" type="text" value="${escapeHtml(defaultDir)}" />
              <button type="button" class="btn" id="btn-bulk-browse">Browse...</button>
            </div>
            ${renderQuickFolderPills(defaultDir)}
          </div>
          <div class="form-grid">
            <div class="form-row">
              <label>Max Streams per File (1–32)</label>
              <input id="bulk-segments" type="number" min="1" max="32" value="${segs}" />
            </div>
            <div class="form-row">
              <label>Concurrent Downloads</label>
              <select id="bulk-concurrent">
                ${concOptions
                  .map(
                    (o) =>
                      `<option value="${o.val}" ${o.val === curConcurrent ? "selected" : ""}>${escapeHtml(o.label)}</option>`
                  )
                  .join("")}
              </select>
            </div>
          </div>
          <label class="checkbox-row" style="margin-bottom:0;">
            <input id="bulk-start-now" type="checkbox" ${state.bulkStartImmediately ? "checked" : ""} />
            Start downloads immediately
          </label>
          <div class="modal-actions">
            <button class="btn" id="modal-close">Cancel</button>
            <button class="btn btn-primary" id="modal-bulk-submit">Start Downloads</button>
          </div>
        </div>
      </div>
    `;
  } else if (state.modal === "settings" && state.config) {
    const c = state.config;
    html = `
      <div class="modal-backdrop" id="modal-backdrop">
        <div class="modal">
          <h2>Splits Settings</h2>
          <div class="form-row">
            <label>Default Download Directory</label>
            <div class="input-with-btn">
              <input id="set-dir" type="text" value="${escapeHtml(c.downloadDir)}" />
              <button type="button" class="btn" id="btn-set-browse">Browse...</button>
            </div>
            ${
              c.lastSaveDir && c.lastSaveDir !== c.downloadDir
                ? `<div style="font-size:11px;color:var(--text-muted);margin-top:4px;">Last used folder: <strong>${escapeHtml(c.lastSaveDir)}</strong></div>`
                : ""
            }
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
            <input id="set-remember-dir" type="checkbox" ${c.rememberLastSaveDir ? "checked" : ""} />
            Remember last selected download folder automatically (ideal for multi-part files)
          </label>
          <label class="checkbox-row">
            <input id="set-categorize" type="checkbox" ${c.categorizeByType ? "checked" : ""} />
            Organize downloads into category subfolders (Videos, Programs, Compressed, etc.)
          </label>
          <label class="checkbox-row">
            <input id="set-autostart" type="checkbox" ${c.startWithWindows ? "checked" : ""} />
            Start Splits automatically when Windows starts (minimized to system tray)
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
  } else if (state.modal === "extension") {
    const browsers: DetectedBrowser[] =
      state.detectedBrowsers.length > 0
        ? state.detectedBrowsers
        : [
            { id: "brave", name: "Brave", extensionsUrl: "brave://extensions", installed: false },
            { id: "edge", name: "Microsoft Edge", extensionsUrl: "edge://extensions", installed: false },
            { id: "chrome", name: "Google Chrome", extensionsUrl: "chrome://extensions", installed: false },
            { id: "opera", name: "Opera", extensionsUrl: "opera://extensions", installed: false },
            { id: "opera_gx", name: "Opera GX", extensionsUrl: "opera://extensions", installed: false },
          ];
    const activeBrowser =
      browsers.find((b) => b.id === state.selectedBrowserId) ||
      browsers.find((b) => b.installed) ||
      browsers[0];
    state.selectedBrowserId = activeBrowser.id;

    const browserOptions = browsers
      .map(
        (b) =>
          `<option value="${escapeHtml(b.id)}" ${b.id === activeBrowser.id ? "selected" : ""}>${escapeHtml(b.name)}${b.installed ? " (Detected)" : ""}</option>`
      )
      .join("");

    html = `
      <div class="modal-backdrop" id="modal-backdrop">
        <div class="modal modal-wide">
          <h2>Browser Extension Setup (v${escapeHtml(state.appInfo?.extensionVersion ?? "0.7.4")})</h2>
          <p style="color:var(--text-muted);line-height:1.5;margin-bottom:12px;">
            Splits automatically syncs the latest extension and registers Native Messaging for
            <strong>Brave, Microsoft Edge, Google Chrome, Opera, and Opera GX</strong>.
            Select your browser below and click <strong>Open Extension Setup</strong>.
          </p>
          <div class="form-row">
            <label>Choose Your Browser</label>
            <div class="input-with-btn">
              <select id="ext-browser-select">${browserOptions}</select>
              <button type="button" class="btn btn-primary" id="btn-open-browser-setup">Open Extension Setup</button>
            </div>
          </div>
          <div class="form-row">
            <label>Auto-Synced Extension Folder</label>
            <div class="code-box">${escapeHtml(state.appInfo?.extensionDir ?? "extension")}</div>
            <div class="toolbar-group" style="margin-top:8px;flex-wrap:wrap;">
              <button type="button" class="btn" id="btn-copy-ext-url">Copy ${escapeHtml(activeBrowser.extensionsUrl)}</button>
              <button type="button" class="btn" id="btn-copy-ext-dir">Copy Folder Path</button>
            </div>
          </div>
          ${
            state.extHelperMsg
              ? `<div style="font-size:12px;color:#4ade80;margin-bottom:8px;line-height:1.45;">${escapeHtml(state.extHelperMsg)}</div>`
              : ""
          }
          <ol style="padding-left:18px;color:var(--text-muted);line-height:1.7;font-size:12.5px;">
            <li>Click <strong>Open Extension Setup</strong> (opens a guided setup tab in ${escapeHtml(activeBrowser.name)} and copies <code>${escapeHtml(activeBrowser.extensionsUrl)}</code>)</li>
            <li>In ${escapeHtml(activeBrowser.name)}, press <code>Ctrl+L</code> → <code>Ctrl+V</code> → <code>Enter</code> to open Extensions</li>
            <li>Turn on <strong>Developer mode</strong> → click <strong>Load unpacked</strong> → paste the extension folder path (<code>Ctrl+V</code>)</li>
          </ol>
          <div class="modal-actions">
            <button class="btn" id="btn-open-ext-dir">Open Extension Folder</button>
            <button class="btn btn-primary" id="modal-close">Done</button>
          </div>
        </div>
      </div>
    `;
  } else if (state.modal === "refresh") {
    const selected = getSelectedTask();
    html = `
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
  } else if (state.modal === "checksum") {
    const res = state.checksumResult;
    html = `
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
  } else if (state.modal === "updates") {
    const info = state.updateInfo;
    const curVer = state.appInfo?.version ?? "0.7.4";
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

    html = `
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
  } else if (state.modal === "properties") {
    const t = getSelectedTask();
    if (t) {
      html = `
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
  } else if (state.modal === "about") {
    html = `
      <div class="modal-backdrop" id="modal-backdrop">
        <div class="modal">
          <h2>About Splits</h2>
          <p style="margin-bottom:10px;line-height:1.5;">
            <strong>Splits v${state.appInfo?.version ?? "0.7.4"}</strong> — High-Speed Open-Source Download Manager built in Rust.
          </p>
          <div class="code-box" style="margin-bottom:12px;line-height:1.6;">
            Registered Author: fakhrulhakimy<br/>
            Contact / Bug Reports: ${CONTACT_EMAIL}<br/>
            License: MIT License (Open Source)<br/>
            Copyright © 2026 fakhrulhakimy<br/>
            Engine: splits-core (Rust + Tokio + Reqwest + Direct Positional I/O)
          </div>
          <p style="color:var(--text-muted);font-size:12px;line-height:1.5;">
            Features dynamic work-stealing multi-segment downloading, bulk downloads, zero-merge disk writes, crash-safe SQLite resume, and Brave/Edge/Chrome/Opera Native Messaging capture.
          </p>
          <div class="contact-box">
            <div>
              <div style="font-size:11.5px;font-weight:600;color:#fff;margin-bottom:2px;">Report a Bug or Send Feedback</div>
              <a href="${BUG_MAILTO}">${CONTACT_EMAIL}</a>
            </div>
            <button type="button" class="btn btn-sm" id="btn-about-copy-email">Copy Email</button>
          </div>
          <div class="modal-actions">
            <button class="btn btn-primary" id="modal-close">Close</button>
          </div>
        </div>
      </div>
    `;
  }

  modalRoot.innerHTML = html;
  bindModalEvents();
}

function renderContextMenu() {
  const ctxRoot = document.getElementById("context-menu-root");
  if (!ctxRoot) return;

  const cm = state.contextMenu;
  if (!cm) {
    ctxRoot.innerHTML = "";
    return;
  }
  const task = state.tasks.find((t) => t.id === cm.taskId);
  if (!task) {
    ctxRoot.innerHTML = "";
    return;
  }

  const isCompleted = task.status === "completed";
  const isActive = isTaskActive(task.status);
  const canResume = !isCompleted && !isActive;
  const left = Math.min(cm.x, window.innerWidth - 235);
  const top = Math.min(cm.y, window.innerHeight - 360);

  ctxRoot.innerHTML = `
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

  bindContextMenuEvents();
}

async function pauseTaskById(id: string) {
  try {
    await invoke("pause_download", { id });
  } catch (err) {
    alert(`Failed to pause download: ${err}`);
  }
}

async function resumeTaskById(id: string) {
  try {
    await invoke("resume_download", { id });
  } catch (err) {
    alert(`Failed to resume download: ${err}`);
  }
}

function bindStaticEvents() {
  document.getElementById("btn-add")?.addEventListener("click", () => {
    state.pendingCapture = null;
    state.addSaveDir = getPreferredSaveDir();
    state.modal = "add";
    renderModal();
  });

  document.getElementById("btn-bulk")?.addEventListener("click", () => {
    state.pendingBulkCapture = null;
    state.bulkSaveDir = getPreferredSaveDir();
    state.bulkUrlsText = "";
    state.bulkStartImmediately = true;
    state.bulkSubmitting = false;
    state.modal = "bulk";
    renderModal();
  });

  document.getElementById("btn-settings")?.addEventListener("click", async () => {
    state.config = await invoke<AppConfig>("get_settings");
    state.modal = "settings";
    renderModal();
  });

  document.getElementById("btn-updates")?.addEventListener("click", async () => {
    state.modal = "updates";
    renderModal();
    if (!state.updateInfo && !state.updateChecking) {
      await runUpdateCheck();
    }
  });

  document.getElementById("btn-extension")?.addEventListener("click", async () => {
    state.detectedBrowsers = await invoke<DetectedBrowser[]>("detect_browsers");
    if (!state.detectedBrowsers.some((b) => b.id === state.selectedBrowserId)) {
      const firstInstalled = state.detectedBrowsers.find((b) => b.installed);
      state.selectedBrowserId = firstInstalled?.id || state.detectedBrowsers[0]?.id || "chrome";
    }
    state.extHelperMsg = null;
    state.modal = "extension";
    renderModal();
  });

  const copyBugBtn = document.getElementById("btn-copy-bug-email");
  copyBugBtn?.addEventListener("click", () => {
    navigator.clipboard?.writeText(CONTACT_EMAIL).catch(() => {});
    copyBugBtn.textContent = "Copied!";
    setTimeout(() => {
      copyBugBtn.textContent = "Copy";
    }, 1800);
  });

  document.getElementById("btn-about")?.addEventListener("click", () => {
    state.modal = "about";
    renderModal();
  });

  document.getElementById("btn-refresh-url")?.addEventListener("click", () => {
    state.modal = "refresh";
    renderModal();
  });

  document.getElementById("btn-resume")?.addEventListener("click", async () => {
    if (state.selectedId) {
      await resumeTaskById(state.selectedId);
    }
  });

  document.getElementById("btn-pause")?.addEventListener("click", async () => {
    if (state.selectedId) {
      await pauseTaskById(state.selectedId);
    }
  });

  document.getElementById("btn-delete")?.addEventListener("click", async () => {
    if (state.selectedId) {
      try {
        await invoke("delete_download", { id: state.selectedId, deleteFiles: false });
        state.selectedId = null;
        renderLive();
      } catch (err) {
        alert(`Failed to delete download: ${err}`);
      }
    }
  });

  document.getElementById("btn-pause-all")?.addEventListener("click", async () => {
    try {
      await invoke("pause_all");
    } catch (err) {
      alert(`Failed to pause downloads: ${err}`);
    }
  });

  document.getElementById("btn-resume-all")?.addEventListener("click", async () => {
    try {
      await invoke("resume_all");
    } catch (err) {
      alert(`Failed to resume downloads: ${err}`);
    }
  });

  document.getElementById("btn-open-folder")?.addEventListener("click", () => {
    const sel = getSelectedTask();
    if (sel) invoke("open_file_location", { path: sel.filePath });
  });

  document.getElementById("btn-checksum")?.addEventListener("click", async () => {
    const sel = getSelectedTask();
    if (!sel) return;
    await openChecksumModal(sel.filePath);
  });

  const searchInput = document.getElementById("search-input") as HTMLInputElement | null;
  searchInput?.addEventListener("input", () => {
    state.search = searchInput.value;
    updateTable();
  });

  document.querySelectorAll<HTMLElement>(".nav-item").forEach((el) => {
    el.addEventListener("click", () => {
      state.filter = (el.dataset.filter as FilterKey) || "all";
      renderLive();
    });
  });

  const tableWrap = document.getElementById("table-wrap");
  tableWrap?.addEventListener("click", async (e) => {
    const target = e.target as HTMLElement | null;
    if (!target) return;

    const actionBtn = target.closest(".row-action-btn") as HTMLButtonElement | null;
    const row = target.closest(".download-row") as HTMLTableRowElement | null;
    if (!row || !row.dataset.id) return;

    const taskId = row.dataset.id;
    state.selectedId = taskId;
    if (state.contextMenu) {
      state.contextMenu = null;
      renderContextMenu();
    }

    if (actionBtn) {
      e.stopPropagation();
      const action = actionBtn.dataset.action;
      renderLive();
      if (action === "pause") {
        await pauseTaskById(taskId);
      } else if (action === "resume") {
        await resumeTaskById(taskId);
      } else if (action === "open") {
        const task = state.tasks.find((t) => t.id === taskId);
        if (task) {
          await invoke("open_downloaded_file", { path: task.filePath });
        }
      }
      return;
    }

    renderLive();
  });

  tableWrap?.addEventListener("dblclick", (e) => {
    const target = e.target as HTMLElement | null;
    if (!target || target.closest(".row-action-btn")) return;
    const row = target.closest(".download-row") as HTMLTableRowElement | null;
    if (!row || !row.dataset.id) return;
    const task = state.tasks.find((t) => t.id === row.dataset.id);
    if (task?.status === "completed") {
      invoke("open_downloaded_file", { path: task.filePath });
    }
  });

  tableWrap?.addEventListener("contextmenu", (e) => {
    const target = e.target as HTMLElement | null;
    const row = target?.closest(".download-row") as HTMLTableRowElement | null;
    if (!row || !row.dataset.id) return;
    e.preventDefault();
    e.stopPropagation();
    const id = row.dataset.id;
    state.selectedId = id;
    state.contextMenu = { x: e.clientX, y: e.clientY, taskId: id };
    renderLive();
    renderContextMenu();
  });
}

async function openChecksumModal(filePath: string) {
  state.checksumResult = null;
  state.modal = "checksum";
  renderModal();
  try {
    state.checksumResult = await invoke<ChecksumResult>("verify_checksum", {
      path: filePath,
      expected: null,
    });
    if (state.modal === "checksum") renderModal();
  } catch (err) {
    alert(`Checksum error: ${err}`);
    state.modal = null;
    renderModal();
  }
}

function closeModal() {
  state.pendingCapture = null;
  state.pendingBulkCapture = null;
  state.modal = null;
  renderModal();
}

function bindModalEvents() {
  document.getElementById("modal-close")?.addEventListener("click", closeModal);

  document.getElementById("modal-backdrop")?.addEventListener("click", (e) => {
    if ((e.target as HTMLElement).id === "modal-backdrop") {
      closeModal();
    }
  });

  // Add URL modal
  if (state.modal === "add") {
    document.getElementById("btn-browse-folder")?.addEventListener("click", async () => {
      const input = document.getElementById("add-savedir") as HTMLInputElement | null;
      const cur = input?.value || state.addSaveDir;
      const picked = await invoke<string | null>("pick_folder", { defaultDir: cur || null });
      if (picked) {
        state.addSaveDir = picked;
        if (input) input.value = picked;
        document.querySelectorAll(".folder-pill").forEach((p) => {
          p.classList.toggle("active", (p as HTMLElement).dataset.folder === picked);
        });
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
      const segments =
        parseInt((document.getElementById("add-segments") as HTMLInputElement).value, 10) || 16;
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
        if (saveDir) rememberLocalSaveDir(saveDir);
        state.selectedId = task.id;
        closeModal();
        renderLive();
      } catch (err) {
        alert(`Failed to add download: ${err}`);
      }
    });
  }

  // Bulk Download modal
  if (state.modal === "bulk") {
    const textarea = document.getElementById("bulk-urls") as HTMLTextAreaElement | null;
    textarea?.addEventListener("input", updateBulkLiveSummary);

    document.getElementById("bulk-start-now")?.addEventListener("change", (e) => {
      state.bulkStartImmediately = (e.target as HTMLInputElement).checked;
      updateBulkLiveSummary();
    });

    document.getElementById("btn-bulk-paste")?.addEventListener("click", async () => {
      if (!textarea) return;
      try {
        const text = await navigator.clipboard.readText();
        if (text.trim()) {
          textarea.value = textarea.value.trim()
            ? `${textarea.value.trim()}\n${text.trim()}`
            : text.trim();
          updateBulkLiveSummary();
        }
      } catch {
        alert("Unable to read clipboard. Please paste directly with Ctrl+V.");
      }
    });

    const fileInput = document.getElementById("bulk-file-input") as HTMLInputElement | null;
    document.getElementById("btn-bulk-import")?.addEventListener("click", () => {
      fileInput?.click();
    });
    fileInput?.addEventListener("change", async () => {
      const file = fileInput.files?.[0];
      if (!file || !textarea) return;
      const text = await file.text();
      if (text.trim()) {
        textarea.value = textarea.value.trim()
          ? `${textarea.value.trim()}\n${text.trim()}`
          : text.trim();
        updateBulkLiveSummary();
      }
      fileInput.value = "";
    });

    document.getElementById("btn-bulk-clear")?.addEventListener("click", () => {
      if (!textarea) return;
      textarea.value = "";
      updateBulkLiveSummary();
      textarea.focus();
    });

    document.getElementById("btn-bulk-browse")?.addEventListener("click", async () => {
      const input = document.getElementById("bulk-savedir") as HTMLInputElement | null;
      const cur = input?.value || state.bulkSaveDir;
      const picked = await invoke<string | null>("pick_folder", { defaultDir: cur || null });
      if (picked) {
        state.bulkSaveDir = picked;
        if (input) input.value = picked;
        document.querySelectorAll(".folder-pill").forEach((p) => {
          p.classList.toggle("active", (p as HTMLElement).dataset.folder === picked);
        });
      }
    });

    document.querySelectorAll<HTMLElement>(".folder-pill").forEach((pill) => {
      pill.addEventListener("click", () => {
        const folder = pill.dataset.folder || "";
        state.bulkSaveDir = folder;
        const input = document.getElementById("bulk-savedir") as HTMLInputElement | null;
        if (input) input.value = folder;
        document.querySelectorAll(".folder-pill").forEach((p) => p.classList.remove("active"));
        pill.classList.add("active");
      });
    });

    document.getElementById("modal-bulk-submit")?.addEventListener("click", async () => {
      if (!textarea || state.bulkSubmitting) return;
      const parsed = parseBulkUrls(textarea.value);
      if (parsed.urls.length === 0) return;

      const saveDir = (document.getElementById("bulk-savedir") as HTMLInputElement).value.trim();
      const segments =
        parseInt((document.getElementById("bulk-segments") as HTMLInputElement).value, 10) || 16;
      const concurrent =
        parseInt((document.getElementById("bulk-concurrent") as HTMLSelectElement).value, 10) ||
        state.config?.maxConcurrentDownloads ||
        4;
      const startImmediately = (document.getElementById("bulk-start-now") as HTMLInputElement)
        .checked;
      const cap = state.pendingBulkCapture;

      state.bulkSubmitting = true;
      updateBulkLiveSummary();

      try {
        if (state.config && state.config.maxConcurrentDownloads !== concurrent) {
          state.config = await invoke<AppConfig>("update_settings", {
            config: { ...state.config, maxConcurrentDownloads: concurrent },
          });
        }
        const requests: CaptureRequest[] = parsed.urls.map((url) => ({
          url,
          filename: null,
          saveDir: saveDir || null,
          maxSegments: segments,
          cookies: cap?.cookies || null,
          referer: cap?.referer || null,
          userAgent: cap?.userAgent || null,
          headers: cap?.headers || {},
          startImmediately,
        }));

        const res = await invoke<BulkDownloadResult>("add_bulk_downloads", { requests });
        if (saveDir) rememberLocalSaveDir(saveDir);
        if (res.added.length > 0) {
          state.selectedId = res.added[0].id;
        }
        state.bulkSubmitting = false;
        state.bulkUrlsText = "";
        closeModal();
        renderLive();

        if (res.failed.length > 0) {
          alert(
            `Queued ${res.added.length} downloads. ${res.failed.length} URL(s) failed:\n` +
              res.failed
                .slice(0, 5)
                .map((f) => `• ${f.url}: ${f.error}`)
                .join("\n")
          );
        }
      } catch (err) {
        state.bulkSubmitting = false;
        updateBulkLiveSummary();
        alert(`Bulk download failed: ${err}`);
      }
    });

    updateBulkLiveSummary();
    textarea?.focus();
  }

  // Settings modal
  if (state.modal === "settings") {
    document.getElementById("btn-set-browse")?.addEventListener("click", async () => {
      const input = document.getElementById("set-dir") as HTMLInputElement | null;
      const picked = await invoke<string | null>("pick_folder", {
        defaultDir: input?.value || null,
      });
      if (picked && input) {
        input.value = picked;
      }
    });

    document.getElementById("modal-settings-save")?.addEventListener("click", async () => {
      if (!state.config) return;
      const updated: AppConfig = {
        ...state.config,
        downloadDir: (document.getElementById("set-dir") as HTMLInputElement).value.trim(),
        defaultSegments:
          parseInt((document.getElementById("set-segments") as HTMLInputElement).value, 10) || 8,
        maxConcurrentDownloads:
          parseInt((document.getElementById("set-concurrent") as HTMLInputElement).value, 10) || 4,
        globalSpeedLimitBps:
          (parseInt((document.getElementById("set-speed") as HTMLInputElement).value, 10) || 0) *
          1024,
        minCaptureSizeBytes:
          (parseInt((document.getElementById("set-minsize") as HTMLInputElement).value, 10) || 0) *
          1024,
        rememberLastSaveDir: (document.getElementById("set-remember-dir") as HTMLInputElement)
          .checked,
        categorizeByType: (document.getElementById("set-categorize") as HTMLInputElement).checked,
        startWithWindows: (document.getElementById("set-autostart") as HTMLInputElement).checked,
        minimizeToTray: (document.getElementById("set-tray") as HTMLInputElement).checked,
        captureEnabled: (document.getElementById("set-capture") as HTMLInputElement).checked,
        autoCheckUpdates: (document.getElementById("set-autocheck") as HTMLInputElement).checked,
        autoInstallUpdates: (document.getElementById("set-autoinstall") as HTMLInputElement)
          .checked,
      };
      state.config = await invoke<AppConfig>("update_settings", { config: updated });
      closeModal();
    });
  }

  // Extension modal
  if (state.modal === "extension") {
    const browserSelect = document.getElementById("ext-browser-select") as HTMLSelectElement | null;
    browserSelect?.addEventListener("change", () => {
      state.selectedBrowserId = browserSelect.value || "chrome";
      state.extHelperMsg = null;
      renderModal();
    });

    document.getElementById("btn-open-ext-dir")?.addEventListener("click", () => {
      invoke("open_extension_folder");
    });

    document.getElementById("btn-copy-ext-url")?.addEventListener("click", () => {
      const b = state.detectedBrowsers.find((x) => x.id === state.selectedBrowserId);
      const url = b?.extensionsUrl || "chrome://extensions";
      navigator.clipboard?.writeText(url).catch(() => {});
      state.extHelperMsg = `Copied "${url}" to clipboard — paste it into your browser address bar (Ctrl+L, Ctrl+V, Enter)!`;
      renderModal();
    });

    document.getElementById("btn-copy-ext-dir")?.addEventListener("click", () => {
      const extDir = state.appInfo?.extensionDir || "";
      if (extDir) {
        navigator.clipboard?.writeText(extDir).catch(() => {});
        state.extHelperMsg = `Copied "${extDir}" to clipboard — click Load unpacked and press Ctrl+V!`;
        renderModal();
      }
    });

    document.getElementById("btn-open-browser-setup")?.addEventListener("click", async () => {
      const browserId = browserSelect?.value || state.selectedBrowserId || "chrome";
      state.selectedBrowserId = browserId;
      try {
        const res = await invoke<OpenExtensionResult>("open_browser_extensions_page", {
          browserId,
        });
        navigator.clipboard?.writeText(res.extensionsUrl).catch(() => {});
        if (res.launched) {
          state.extHelperMsg = `Opened setup guide in ${res.browserName} & copied "${res.extensionsUrl}" — press Ctrl+L, Ctrl+V, Enter in ${res.browserName} to jump straight to Extensions!`;
        } else {
          state.extHelperMsg = `${res.browserName} wasn't found in a standard install folder. Copied "${res.extensionsUrl}" to clipboard — open ${res.browserName}, paste it in the address bar, then load the folder above.`;
        }
        renderModal();
      } catch (err) {
        state.extHelperMsg = `Could not launch browser: ${err}`;
        renderModal();
      }
    });
  }

  // Updates modal
  if (state.modal === "updates") {
    document.getElementById("btn-check-updates")?.addEventListener("click", async () => {
      await runUpdateCheck();
    });

    document.getElementById("btn-update-extension")?.addEventListener("click", async () => {
      const extUrl = state.updateInfo?.latestRelease?.extensionUrl;
      if (!extUrl) return;
      state.extensionUpdating = true;
      state.extensionUpdateMsg = "Downloading & extracting latest extension...";
      renderModal();
      try {
        const newVer = await invoke<string>("update_extension", { extensionUrl: extUrl });
        state.appInfo = await invoke<AppInfo>("get_app_info");
        state.extensionUpdateMsg = `Extension updated to v${newVer}! Click Reload in brave://extensions, edge://extensions, chrome://extensions, or opera://extensions.`;
      } catch (err) {
        state.extensionUpdateMsg = `Extension update failed: ${err}`;
      } finally {
        state.extensionUpdating = false;
        if (state.modal === "updates") renderModal();
      }
    });

    document.getElementById("btn-skip-update")?.addEventListener("click", closeModal);

    document.getElementById("btn-install-update")?.addEventListener("click", async () => {
      const latest = state.updateInfo?.latestRelease;
      if (!latest?.installerUrl || !latest?.installerName) return;
      state.updateInstalling = true;
      state.updateProgress = {
        downloadedBytes: 0,
        totalBytes: latest.installerSize,
        percent: 0,
        stage: "downloading",
      };
      renderModal();
      try {
        await invoke("install_update", {
          installerUrl: latest.installerUrl,
          installerName: latest.installerName,
          silent: false,
        });
      } catch (err) {
        state.updateInstalling = false;
        state.updateError = String(err);
        if (state.modal === "updates") renderModal();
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
  }

  // Refresh URL modal
  if (state.modal === "refresh") {
    document.getElementById("modal-refresh-submit")?.addEventListener("click", async () => {
      const newUrl = (document.getElementById("refresh-url-input") as HTMLInputElement).value.trim();
      if (!state.selectedId || !newUrl) return;
      try {
        await invoke("refresh_url", { id: state.selectedId, newUrl, newCookies: null });
        closeModal();
      } catch (err) {
        alert(`Failed to refresh URL: ${err}`);
      }
    });
  }

  // Properties modal
  if (state.modal === "properties") {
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
      if (sel) await openChecksumModal(sel.filePath);
    });
  }

  // About modal
  if (state.modal === "about") {
    const aboutCopyBtn = document.getElementById("btn-about-copy-email");
    aboutCopyBtn?.addEventListener("click", () => {
      navigator.clipboard?.writeText(CONTACT_EMAIL).catch(() => {});
      aboutCopyBtn.textContent = "Copied!";
      setTimeout(() => {
        aboutCopyBtn.textContent = "Copy Email";
      }, 1800);
    });
  }
}

function bindContextMenuEvents() {
  document.querySelectorAll<HTMLElement>(".ctx-item").forEach((item) => {
    item.addEventListener("click", async (e) => {
      e.stopPropagation();
      const action = item.dataset.ctx;
      const taskId = state.contextMenu?.taskId;
      const task = state.tasks.find((t) => t.id === taskId);
      state.contextMenu = null;
      renderContextMenu();

      if (!task || !action) return;

      if (action === "open") {
        await invoke("open_downloaded_file", { path: task.filePath });
      } else if (action === "folder") {
        await invoke("open_file_location", { path: task.filePath });
      } else if (action === "resume") {
        await resumeTaskById(task.id);
      } else if (action === "pause") {
        await pauseTaskById(task.id);
      } else if (action === "refresh") {
        state.modal = "refresh";
        renderModal();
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
        renderLive();
      } else if (action === "copy-url") {
        navigator.clipboard?.writeText(task.url).catch(() => {});
      } else if (action === "copy-path") {
        navigator.clipboard?.writeText(task.filePath).catch(() => {});
      } else if (action === "checksum") {
        await openChecksumModal(task.filePath);
      } else if (action === "remove") {
        await invoke("delete_download", { id: task.id, deleteFiles: false });
        if (state.selectedId === task.id) state.selectedId = null;
        renderLive();
      } else if (action === "delete-file") {
        await invoke("delete_download", { id: task.id, deleteFiles: true });
        if (state.selectedId === task.id) state.selectedId = null;
        renderLive();
      } else if (action === "properties") {
        state.modal = "properties";
        renderModal();
      }
    });
  });
}

async function runUpdateCheck() {
  state.updateChecking = true;
  state.updateError = null;
  if (state.modal === "updates") renderModal();
  try {
    state.updateInfo = await invoke<UpdateCheckResult>("check_for_updates");
  } catch (err) {
    state.updateError = String(err);
  } finally {
    state.updateChecking = false;
    updateToolbar();
    if (state.modal === "updates") renderModal();
  }
}

async function bootstrap() {
  mountShell();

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
      renderContextMenu();
    }
  });
  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && (state.contextMenu || state.modal)) {
      if (state.contextMenu) {
        state.contextMenu = null;
        renderContextMenu();
      }
      if (state.modal) {
        closeModal();
      }
    }
  });

  state.appInfo = await invoke<AppInfo>("get_app_info");
  state.config = await invoke<AppConfig>("get_settings");
  state.quickFolders = await invoke<QuickFolders>("get_quick_folders");
  state.detectedBrowsers = await invoke<DetectedBrowser[]>("detect_browsers");
  const firstDetected = state.detectedBrowsers.find((b) => b.installed);
  state.selectedBrowserId = firstDetected?.id || state.detectedBrowsers[0]?.id || "chrome";
  state.tasks = await invoke<DownloadTask[]>("list_downloads");
  if (!state.selectedId && state.tasks.length > 0) {
    state.selectedId = state.tasks[0].id;
  }
  renderLive();

  await listen<UpdateCheckResult>("splits://update-checked", (event) => {
    state.updateInfo = event.payload;
    updateToolbar();
    if (state.modal === "updates") renderModal();
  });

  await listen<UpdateProgress>("splits://update-progress", (event) => {
    state.updateProgress = event.payload;
    if (state.modal === "updates") renderModal();
  });

  await listen<EngineEvent>("splits://engine-event", (event) => {
    const ev = event.payload;
    if (ev.type === "taskAdded") {
      state.tasks = [ev.task, ...state.tasks.filter((t) => t.id !== ev.task.id)];
      if (!state.selectedId) {
        state.selectedId = ev.task.id;
      }
      renderLive();
    } else if (ev.type === "taskUpdated" || ev.type === "taskCompleted") {
      const idx = state.tasks.findIndex((t) => t.id === ev.task.id);
      if (idx >= 0) {
        state.tasks[idx] = ev.task;
      } else {
        state.tasks.unshift(ev.task);
      }
      renderLive();
    } else if (ev.type === "taskRemoved") {
      state.tasks = state.tasks.filter((t) => t.id !== ev.id);
      if (state.selectedId === ev.id) {
        state.selectedId = state.tasks[0]?.id ?? null;
      }
      renderLive();
    } else if (ev.type === "capturePrompt") {
      state.pendingCapture = ev.request;
      state.addSaveDir = ev.request.saveDir || getPreferredSaveDir();
      state.modal = "add";
      renderModal();
    } else if (ev.type === "captureBulkPrompt") {
      state.pendingBulkCapture = ev.request;
      state.bulkSaveDir = ev.request.saveDir || getPreferredSaveDir();
      state.bulkUrlsText = (ev.request.urls || []).join("\n");
      state.bulkStartImmediately = ev.request.startImmediately ?? true;
      state.bulkSubmitting = false;
      state.modal = "bulk";
      renderModal();
    }
  });
}

bootstrap();
