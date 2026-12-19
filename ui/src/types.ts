export type DownloadStatus =
  | "queued"
  | "probing"
  | "downloading"
  | "paused"
  | "completed"
  | "failed"
  | "cancelled";

export type FileCategory =
  | "compressed"
  | "documents"
  | "music"
  | "programs"
  | "videos"
  | "general";

export interface SegmentState {
  id: number;
  startByte: number;
  endByte: number;
  downloadedBytes: number;
  active: boolean;
  finished: boolean;
}

export interface DownloadTask {
  id: string;
  url: string;
  finalUrl: string | null;
  filename: string;
  saveDir: string;
  filePath: string;
  category: FileCategory;
  status: DownloadStatus;
  totalBytes: number | null;
  downloadedBytes: number;
  speedBps: number;
  etaSeconds: number | null;
  supportsRange: boolean;
  maxSegments: number;
  activeConnections: number;
  segments: SegmentState[];
  etag: string | null;
  lastModified: string | null;
  mimeType: string | null;
  errorMessage: string | null;
  createdAt: string;
  completedAt: string | null;
}

export interface AppConfig {
  downloadDir: string;
  categorizeByType: boolean;
  maxConcurrentDownloads: number;
  defaultSegments: number;
  globalSpeedLimitBps: number;
  ipcPort: number;
  minimizeToTray: boolean;
  startWithWindows: boolean;
  captureEnabled: boolean;
  minCaptureSizeBytes: number;
  captureExtensions: string[];
  excludedDomains: string[];
  autoCheckUpdates: boolean;
  autoInstallUpdates: boolean;
  lastSaveDir: string | null;
  rememberLastSaveDir: boolean;
  autostartInitialized?: boolean;
}

export interface ReleaseEntry {
  version: string;
  tagName: string;
  name: string;
  notes: string;
  publishedAt: string;
  htmlUrl: string;
  isPrerelease: boolean;
  installerUrl: string | null;
  installerName: string | null;
  installerSize: number | null;
  extensionUrl: string | null;
  extensionName: string | null;
  extensionSize: number | null;
}

export interface UpdateCheckResult {
  currentVersion: string;
  latestVersion: string;
  updateAvailable: boolean;
  latestRelease: ReleaseEntry | null;
  releases: ReleaseEntry[];
  checkedAt: string;
}

export interface UpdateProgress {
  downloadedBytes: number;
  totalBytes: number | null;
  percent: number;
  stage: string;
}

export interface AppInfo {
  name: string;
  version: string;
  author: string;
  license: string;
  ipcPort: number;
  extensionDir: string;
  extensionVersion: string | null;
}

export interface ChecksumResult {
  sha256: string;
  md5: string;
  matchesExpected: boolean | null;
}

export interface QuickFolders {
  downloads: string;
  desktop: string;
  videos: string;
  documents: string;
}

export interface DetectedBrowser {
  id: string;
  name: string;
  extensionsUrl: string;
  installed: boolean;
}

export interface OpenExtensionResult {
  extDir: string;
  extensionsUrl: string;
  browserName: string;
  launched: boolean;
}

export interface CaptureRequest {
  url: string;
  filename?: string | null;
  saveDir?: string | null;
  referer?: string | null;
  userAgent?: string | null;
  cookies?: string | null;
  headers?: Record<string, string>;
  maxSegments?: number | null;
  startImmediately?: boolean | null;
  videoQuality?: string | null;
  promptUser?: boolean | null;
}

export interface BulkCaptureRequest {
  urls: string[];
  saveDir?: string | null;
  referer?: string | null;
  userAgent?: string | null;
  cookies?: string | null;
  headers?: Record<string, string>;
  maxSegments?: number | null;
  startImmediately?: boolean | null;
  promptUser?: boolean | null;
}

export interface BulkDownloadError {
  url: string;
  error: string;
}

export interface BulkDownloadResult {
  added: DownloadTask[];
  failed: BulkDownloadError[];
}

export type EngineEvent =
  | { type: "taskAdded"; task: DownloadTask }
  | { type: "taskUpdated"; task: DownloadTask }
  | { type: "taskRemoved"; id: string }
  | { type: "taskCompleted"; task: DownloadTask }
  | { type: "taskFailed"; id: string; error: string }
  | { type: "capturePrompt"; request: CaptureRequest }
  | { type: "captureBulkPrompt"; request: BulkCaptureRequest };
