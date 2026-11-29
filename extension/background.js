// Splits Browser Extension — Background Service Worker (MV3)
// Author: fakhrulhakimy | License: MIT
// Supports Brave, Microsoft Edge, and Google Chrome

const NATIVE_HOST = "com.fakhrulhakimy.splits";

const DEFAULT_SETTINGS = {
  enabled: true,
  minSizeBytes: 1024 * 1024, // 1 MB
  extensions: [
    "zip", "rar", "7z", "tar", "gz", "xz",
    "exe", "msi", "msix", "iso", "img",
    "mp4", "mkv", "webm", "avi", "mov",
    "mp3", "flac", "wav", "pdf", "apk", "bin", "dmg", "deb", "rpm"
  ],
  excludedDomains: []
};

// Short-lived cache of request headers captured before Chromium hands off to downloads API
const headerCache = new Map();
const HEADER_TTL_MS = 30_000;

function pruneHeaderCache() {
  const now = Date.now();
  for (const [url, entry] of headerCache.entries()) {
    if (now - entry.ts > HEADER_TTL_MS) {
      headerCache.delete(url);
    }
  }
}

// Pre-capture outgoing request headers (Referer, Authorization, User-Agent)
chrome.webRequest.onBeforeSendHeaders.addListener(
  (details) => {
    if (!details.url.startsWith("http")) return;
    const headers = {};
    let referer = null;
    let userAgent = null;
    for (const h of details.requestHeaders || []) {
      const lower = h.name.toLowerCase();
      if (lower === "referer") referer = h.value;
      else if (lower === "user-agent") userAgent = h.value;
      else if (lower === "authorization" || lower === "accept") {
        headers[h.name] = h.value;
      }
    }
    headerCache.set(details.url, {
      ts: Date.now(),
      referer,
      userAgent,
      headers
    });
    if (headerCache.size > 400) pruneHeaderCache();
  },
  { urls: ["<all_urls>"] },
  ["requestHeaders", "extraHeaders"]
);

async function getSettings() {
  const stored = await chrome.storage.sync.get(DEFAULT_SETTINGS);
  return { ...DEFAULT_SETTINGS, ...stored };
}

function getExtensionFromFilenameOrUrl(filename, url) {
  const candidate = filename || (() => {
    try {
      return new URL(url).pathname.split("/").pop() || "";
    } catch {
      return "";
    }
  })();
  const dot = candidate.lastIndexOf(".");
  if (dot === -1) return "";
  return candidate.slice(dot + 1).toLowerCase();
}

function isDomainExcluded(url, excludedDomains) {
  try {
    const host = new URL(url).hostname.toLowerCase();
    return excludedDomains.some((d) => {
      const clean = d.trim().toLowerCase();
      return clean && (host === clean || host.endsWith("." + clean));
    });
  } catch {
    return false;
  }
}

async function getCookieHeader(url) {
  try {
    const cookies = await chrome.cookies.getAll({ url });
    if (!cookies || cookies.length === 0) return null;
    return cookies.map((c) => `${c.name}=${c.value}`).join("; ");
  } catch {
    return null;
  }
}

function sendNative(message) {
  return new Promise((resolve) => {
    try {
      chrome.runtime.sendNativeMessage(NATIVE_HOST, message, (response) => {
        if (chrome.runtime.lastError) {
          resolve({ ok: false, error: chrome.runtime.lastError.message });
        } else {
          resolve(response || { ok: false, error: "Empty response" });
        }
      });
    } catch (err) {
      resolve({ ok: false, error: String(err) });
    }
  });
}

async function recordCapture(entry) {
  const { recentCaptures = [] } = await chrome.storage.local.get({ recentCaptures: [] });
  recentCaptures.unshift({ ...entry, ts: Date.now() });
  await chrome.storage.local.set({ recentCaptures: recentCaptures.slice(0, 15) });
}

async function handoffToSplits(url, filename, refererHint) {
  const cached = headerCache.get(url) || {};
  const cookies = await getCookieHeader(url);
  const payload = {
    url,
    filename: filename || null,
    referer: refererHint || cached.referer || null,
    userAgent: cached.userAgent || navigator.userAgent,
    cookies,
    headers: cached.headers || {},
    startImmediately: true
  };
  return sendNative({ action: "capture", payload });
}

// Intercept browser downloads seamlessly with zero-loss fallback
chrome.downloads.onCreated.addListener(async (item) => {
  const url = item.finalUrl || item.url;
  if (!url || (!url.startsWith("http://") && !url.startsWith("https://"))) {
    return;
  }

  const settings = await getSettings();
  if (!settings.enabled) return;
  if (isDomainExcluded(url, settings.excludedDomains)) return;

  const suggestedName = item.filename ? item.filename.split(/[\\/]/).pop() : "";
  const ext = getExtensionFromFilenameOrUrl(suggestedName, url);
  const extMatch = ext && settings.extensions.includes(ext);
  const sizeMatch = item.fileSize > 0 && item.fileSize >= settings.minSizeBytes;

  if (!extMatch && !sizeMatch) {
    return;
  }

  // Pause browser download while we hand off to Splits; resume if Splits declines
  try {
    await chrome.downloads.pause(item.id);
  } catch {
    // Some instant downloads cannot be paused
  }

  const resp = await handoffToSplits(url, suggestedName || null, item.referrer || null);

  if (resp && resp.ok) {
    try {
      await chrome.downloads.cancel(item.id);
      await chrome.downloads.erase({ id: item.id });
    } catch {
      // Ignore cleanup errors
    }
    await recordCapture({
      filename: resp.data?.filename || suggestedName || url,
      url,
      status: "captured"
    });
  } else {
    // Graceful fallback: let the browser complete the download
    try {
      await chrome.downloads.resume(item.id);
    } catch {
      // Already completed or cancelled
    }
  }
});

// Context Menu: "Download with Splits"
chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.create({
    id: "splits-download-link",
    title: "Download with Splits",
    contexts: ["link", "image", "audio", "video"]
  });
});

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  if (info.menuItemId !== "splits-download-link") return;
  const targetUrl = info.linkUrl || info.srcUrl;
  if (!targetUrl || !targetUrl.startsWith("http")) return;

  const resp = await handoffToSplits(targetUrl, null, tab?.url || null);
  if (resp && resp.ok) {
    await recordCapture({
      filename: resp.data?.filename || targetUrl,
      url: targetUrl,
      status: "captured"
    });
  }
});

// Handle messages from popup/options
chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
  if (msg.type === "ping") {
    sendNative({ action: "ping" }).then(sendResponse);
    return true;
  }
  if (msg.type === "syncRules") {
    sendNative({ action: "rules" }).then(async (resp) => {
      if (resp?.ok && resp.data) {
        await chrome.storage.sync.set({
          enabled: resp.data.captureEnabled,
          minSizeBytes: resp.data.minCaptureSizeBytes,
          extensions: resp.data.captureExtensions,
          excludedDomains: resp.data.excludedDomains
        });
      }
      sendResponse(resp);
    });
    return true;
  }
});
