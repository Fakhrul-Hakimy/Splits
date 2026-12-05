// Splits Browser Extension — Background Service Worker (MV3)
// Author: fakhrulhakimy | License: MIT
// Supports Brave, Microsoft Edge, Google Chrome, and Opera / Opera GX
// Features: Auto-intercept downloads, bulk link capture, cookie/header forwarding, YouTube & HLS/MP4 video sniffer

const NATIVE_HOST = "com.fakhrulhakimy.splits";

const DEFAULT_SETTINGS = {
  enabled: true,
  videoSnifferEnabled: true,
  minSizeBytes: 1024 * 1024, // 1 MB
  extensions: [
    "zip", "rar", "7z", "tar", "gz", "xz",
    "exe", "msi", "msix", "iso", "img",
    "mp4", "mkv", "webm", "avi", "mov",
    "mp3", "flac", "wav", "pdf", "apk", "bin", "dmg", "deb", "rpm"
  ],
  excludedDomains: []
};

// Cache of request headers captured before Chromium hands off to downloads API or media sniffer
const headerCache = new Map();
const HEADER_TTL_MS = 5 * 60_000; // 5 minutes so video downloads clicked later keep exact iframe Referer/Origin

// Per-tab detected video/audio streams: Map<tabId, Map<dedupKey, MediaEntry>>
const tabMedia = new Map();

// YouTube itag quality/format map
const YT_ITAGS = {
  18: { label: "MP4 360p (Video+Audio)", ext: "mp4", quality: 360, kind: "video" },
  22: { label: "MP4 720p (Video+Audio)", ext: "mp4", quality: 720, kind: "video" },
  134: { label: "MP4 360p (Video)", ext: "mp4", quality: 360, kind: "video" },
  135: { label: "MP4 480p (Video)", ext: "mp4", quality: 480, kind: "video" },
  136: { label: "MP4 720p (Video)", ext: "mp4", quality: 720, kind: "video" },
  137: { label: "MP4 1080p (Video)", ext: "mp4", quality: 1080, kind: "video" },
  140: { label: "M4A Audio (128k)", ext: "m4a", quality: 128, kind: "audio" },
  247: { label: "WebM 720p (Video)", ext: "webm", quality: 720, kind: "video" },
  248: { label: "WebM 1080p (Video)", ext: "webm", quality: 1080, kind: "video" },
  251: { label: "WebM Audio (Opus)", ext: "webm", quality: 160, kind: "audio" },
  271: { label: "WebM 1440p (2K)", ext: "webm", quality: 1440, kind: "video" },
  298: { label: "MP4 720p60 (Video)", ext: "mp4", quality: 721, kind: "video" },
  299: { label: "MP4 1080p60 (Video)", ext: "mp4", quality: 1081, kind: "video" },
  302: { label: "WebM 720p60 (Video)", ext: "webm", quality: 721, kind: "video" },
  303: { label: "WebM 1080p60 (Video)", ext: "webm", quality: 1081, kind: "video" },
  313: { label: "WebM 2160p (4K)", ext: "webm", quality: 2160, kind: "video" },
  398: { label: "AV1 720p (Video)", ext: "mp4", quality: 720, kind: "video" },
  399: { label: "AV1 1080p (Video)", ext: "mp4", quality: 1080, kind: "video" },
  401: { label: "AV1 2160p (4K)", ext: "mp4", quality: 2160, kind: "video" }
};

function pruneHeaderCache() {
  const now = Date.now();
  for (const [url, entry] of headerCache.entries()) {
    if (now - entry.ts > HEADER_TTL_MS) {
      headerCache.delete(url);
    }
  }
}

function sanitizeTitle(title) {
  return (title || "video")
    .replace(/\s*-\s*YouTube$/i, "")
    .replace(/[<>:"/\\|?*\x00-\x1f]/g, "_")
    .replace(/\s+/g, " ")
    .trim()
    .slice(0, 120) || "video";
}

function getSortedTabMedia(tabId) {
  const map = tabMedia.get(tabId);
  if (!map) return [];
  return Array.from(map.values()).sort((a, b) => {
    if (a.kind !== b.kind) return a.kind === "video" ? -1 : 1;
    if ((b.quality || 0) !== (a.quality || 0)) return (b.quality || 0) - (a.quality || 0);
    return (b.size || 0) - (a.size || 0);
  });
}

function notifyTabMedia(tabId) {
  const streams = getSortedTabMedia(tabId);
  chrome.action.setBadgeText({ tabId, text: streams.length > 0 ? String(streams.length) : "" });
  chrome.action.setBadgeBackgroundColor({ tabId, color: "#2563eb" });
  chrome.tabs.sendMessage(tabId, { type: "mediaUpdated", streams }).catch(() => {});
}

// Clear detected media on tab close or full navigation
chrome.tabs.onRemoved.addListener((tabId) => {
  tabMedia.delete(tabId);
});

chrome.tabs.onUpdated.addListener((tabId, changeInfo) => {
  if (changeInfo.url) {
    tabMedia.delete(tabId);
    chrome.action.setBadgeText({ tabId, text: "" });
  }
});

// Pre-capture outgoing request headers (Referer, Origin, Authorization, User-Agent)
const onBeforeSendHeadersListener = (details) => {
  if (!details.url.startsWith("http")) return;
  const headers = {};
  let referer = null;
  let origin = null;
  let userAgent = null;
  for (const h of details.requestHeaders || []) {
    const lower = h.name.toLowerCase();
    if (lower === "referer") referer = h.value;
    else if (lower === "origin") origin = h.value;
    else if (lower === "user-agent") userAgent = h.value;
    else if (lower === "authorization" || lower === "accept") {
      headers[h.name] = h.value;
    }
  }
  if (origin) {
    headers["Origin"] = origin;
  }
  headerCache.set(details.url, {
    ts: Date.now(),
    referer,
    origin,
    userAgent,
    headers
  });
  if (headerCache.size > 1200) pruneHeaderCache();
};

try {
  chrome.webRequest.onBeforeSendHeaders.addListener(
    onBeforeSendHeadersListener,
    { urls: ["<all_urls>"] },
    ["requestHeaders", "extraHeaders"]
  );
} catch {
  // Fallback for Chromium/Opera builds that reject extraHeaders
  chrome.webRequest.onBeforeSendHeaders.addListener(
    onBeforeSendHeadersListener,
    { urls: ["<all_urls>"] },
    ["requestHeaders"]
  );
}

// Fast pre-header sniffer: catches YouTube videoplayback (including SABR/POST) & .m3u8 immediately
chrome.webRequest.onBeforeRequest.addListener(
  (details) => {
    if (details.tabId < 0 || !details.url.startsWith("http")) return;
    const url = details.url;
    if (url.includes("googlevideo.com/videoplayback")) {
      try {
        const parsed = new URL(url);
        const itag = parseInt(parsed.searchParams.get("itag") || "0", 10);
        if (!itag) return;
        const clen = parseInt(parsed.searchParams.get("clen") || "0", 10);
        const mime = parsed.searchParams.get("mime") || "";
        parsed.searchParams.delete("range");
        parsed.searchParams.delete("rn");
        parsed.searchParams.delete("rbuf");
        const meta = YT_ITAGS[itag] || {
          label: mime.includes("audio") ? `Audio (itag ${itag})` : `Video (itag ${itag})`,
          ext: mime.includes("webm") ? "webm" : mime.includes("audio") ? "m4a" : "mp4",
          quality: 0,
          kind: mime.includes("audio") ? "audio" : "video"
        };
        const entry = {
          key: `yt-${itag}-${clen}`,
          url: parsed.toString(),
          label: meta.label,
          ext: meta.ext,
          kind: meta.kind,
          quality: meta.quality,
          size: clen,
          mime,
          isHls: false
        };
        if (!tabMedia.has(details.tabId)) tabMedia.set(details.tabId, new Map());
        const map = tabMedia.get(details.tabId);
        if (!map.has(entry.key)) {
          map.set(entry.key, entry);
          notifyTabMedia(details.tabId);
        }
      } catch {}
    }
  },
  { urls: ["*://*.googlevideo.com/videoplayback*"] }
);

// IDM-style Network Media Sniffer (YouTube videoplayback, HLS .m3u8, MP4/WebM/Audio streams)
chrome.webRequest.onHeadersReceived.addListener(
  (details) => {
    if (details.tabId < 0 || !details.url.startsWith("http")) return;
    if (details.statusCode < 200 || details.statusCode >= 300) return;

    const url = details.url;
    let contentType = "";
    let contentLength = 0;
    for (const h of details.responseHeaders || []) {
      const lower = h.name.toLowerCase();
      if (lower === "content-type") contentType = (h.value || "").split(";")[0].trim().toLowerCase();
      else if (lower === "content-length") contentLength = parseInt(h.value || "0", 10) || 0;
    }

    let entry = null;

    // 1. YouTube / googlevideo.com stream capture (strip &range= so Splits downloads full stream)
    if (url.includes("googlevideo.com/videoplayback")) {
      try {
        const parsed = new URL(url);
        const itag = parseInt(parsed.searchParams.get("itag") || "0", 10);
        const clen = parseInt(parsed.searchParams.get("clen") || "0", 10) || contentLength;
        const mime = parsed.searchParams.get("mime") || contentType;
        // Strip byte-range query params so Splits fetches the complete file with 16 parallel streams
        parsed.searchParams.delete("range");
        parsed.searchParams.delete("rn");
        parsed.searchParams.delete("rbuf");
        const cleanUrl = parsed.toString();

        const meta = YT_ITAGS[itag] || {
          label: mime.includes("audio") ? `Audio (itag ${itag})` : `Video (itag ${itag})`,
          ext: mime.includes("webm") ? "webm" : mime.includes("audio") ? "m4a" : "mp4",
          quality: 0,
          kind: mime.includes("audio") ? "audio" : "video"
        };

        entry = {
          key: `yt-${itag}-${clen}`,
          url: cleanUrl,
          label: meta.label,
          ext: meta.ext,
          kind: meta.kind,
          quality: meta.quality,
          size: clen,
          mime,
          isHls: false
        };
      } catch {
        // Ignore malformed URL
      }
    }
    // 2. HLS (.m3u8) playlist detection
    else if (
      url.toLowerCase().includes(".m3u8") ||
      url.toLowerCase().includes("/m3u8") ||
      contentType.includes("mpegurl") ||
      contentType.includes("m3u8")
    ) {
      const reqMeta = headerCache.get(url) || {};
      entry = {
        key: `hls-${url.split("?")[0]}`,
        url,
        label: "HLS Video Stream (Full MP4)",
        ext: "mp4",
        kind: "video",
        quality: 1080,
        size: 0,
        mime: contentType || "application/vnd.apple.mpegurl",
        isHls: true,
        referer: reqMeta.referer || null,
        origin: reqMeta.origin || null,
        userAgent: reqMeta.userAgent || null,
        headers: reqMeta.headers || {}
      };
    }
    // 3. Direct MP4 / WebM / MKV / Audio streams (>= 100 KB)
    else if (
      (contentType.startsWith("video/") || contentType.startsWith("audio/")) &&
      !url.includes(".m4s") &&
      !url.includes(".ts?") &&
      (contentLength === 0 || contentLength >= 100 * 1024)
    ) {
      const reqMeta = headerCache.get(url) || {};
      const ext = contentType.includes("webm")
        ? "webm"
        : contentType.includes("mpeg")
          ? "mp3"
          : contentType.includes("ogg")
            ? "ogg"
            : contentType.includes("audio")
              ? "m4a"
              : "mp4";
      const kind = contentType.startsWith("audio/") ? "audio" : "video";
      entry = {
        key: `direct-${url.split("?")[0]}`,
        url,
        label: `${ext.toUpperCase()} ${kind === "audio" ? "Audio" : "Video"}`,
        ext,
        kind,
        quality: kind === "video" ? 720 : 128,
        size: contentLength,
        mime: contentType,
        isHls: false,
        referer: reqMeta.referer || null,
        origin: reqMeta.origin || null,
        userAgent: reqMeta.userAgent || null,
        headers: reqMeta.headers || {}
      };
    }

    if (!entry) return;

    if (!tabMedia.has(details.tabId)) {
      tabMedia.set(details.tabId, new Map());
    }
    const map = tabMedia.get(details.tabId);
    const prev = map.get(entry.key);
    if (!prev || entry.size > prev.size) {
      map.set(entry.key, entry);
      if (map.size > 24) {
        const firstKey = map.keys().next().value;
        map.delete(firstKey);
      }
      notifyTabMedia(details.tabId);
    }
  },
  { urls: ["<all_urls>"] },
  ["responseHeaders"]
);

let cachedSettings = { ...DEFAULT_SETTINGS };

chrome.storage.sync.get(DEFAULT_SETTINGS, (stored) => {
  cachedSettings = { ...DEFAULT_SETTINGS, ...stored };
});

chrome.storage.onChanged.addListener((changes, area) => {
  if (area === "sync") {
    for (const [k, v] of Object.entries(changes)) {
      cachedSettings[k] = v.newValue;
    }
  }
});

async function getSettings() {
  const stored = await chrome.storage.sync.get(DEFAULT_SETTINGS);
  cachedSettings = { ...DEFAULT_SETTINGS, ...stored };
  return cachedSettings;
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

async function handoffToSplits(
  url,
  filename,
  refererHint,
  videoQuality = null,
  promptUser = true,
  mediaMeta = null
) {
  const cached = headerCache.get(url) || {};
  const cookies = await getCookieHeader(url);
  // Prefer the actual request Referer/Origin (e.g. embedded iframe player) over the top-level page URL
  const effectiveReferer = mediaMeta?.referer || cached.referer || refererHint || null;
  const effectiveHeaders = {
    ...(cached.headers || {}),
    ...(mediaMeta?.headers || {})
  };
  if (mediaMeta?.origin && !effectiveHeaders["Origin"]) {
    effectiveHeaders["Origin"] = mediaMeta.origin;
  } else if (cached.origin && !effectiveHeaders["Origin"]) {
    effectiveHeaders["Origin"] = cached.origin;
  }
  if (mediaMeta?.isHls) {
    effectiveHeaders["X-Splits-Is-Hls"] = "1";
  }
  const payload = {
    url,
    filename: filename || null,
    referer: effectiveReferer,
    userAgent: mediaMeta?.userAgent || cached.userAgent || navigator.userAgent,
    cookies,
    headers: effectiveHeaders,
    startImmediately: true,
    videoQuality: videoQuality || null,
    promptUser: Boolean(promptUser)
  };
  return sendNative({ action: "capture", payload });
}

async function handoffBulkToSplits(urls, refererHint, promptUser = true) {
  const cleanUrls = Array.from(new Set((urls || []).filter((u) => typeof u === "string" && u.startsWith("http"))));
  if (cleanUrls.length === 0) {
    return { ok: false, error: "No downloadable links found on this page" };
  }
  const cookieTarget = cleanUrls[0] || refererHint;
  const cookies = cookieTarget ? await getCookieHeader(cookieTarget) : null;
  const payload = {
    urls: cleanUrls,
    referer: refererHint || null,
    userAgent: navigator.userAgent,
    cookies,
    headers: {},
    startImmediately: true,
    promptUser: Boolean(promptUser)
  };
  return sendNative({ action: "captureBulk", payload });
}

function collectLinksFromTab(tabId, selectionOnly = false) {
  return new Promise((resolve) => {
    chrome.tabs.sendMessage(tabId, { type: "collectPageLinks", selectionOnly }, (resp) => {
      if (chrome.runtime.lastError || !resp) {
        resolve([]);
      } else {
        resolve(resp.urls || []);
      }
    });
  });
}

// Intercept browser downloads SYNCHRONOUSLY before Brave/Edge opens its Save As dialog
chrome.downloads.onCreated.addListener((item) => {
  const url = item.finalUrl || item.url;
  if (!url || (!url.startsWith("http://") && !url.startsWith("https://"))) {
    return;
  }

  const settings = cachedSettings;
  if (!settings.enabled) return;
  if (isDomainExcluded(url, settings.excludedDomains)) return;

  const suggestedName = item.filename ? item.filename.split(/[\\/]/).pop() : "";
  const ext = getExtensionFromFilenameOrUrl(suggestedName, url);
  const extMatch = ext && settings.extensions.includes(ext);
  const sizeMatch = item.fileSize > 0 && item.fileSize >= settings.minSizeBytes;

  if (!extMatch && !sizeMatch) {
    return;
  }

  // Cancel immediately (synchronously) to suppress the browser's Save As dialog,
  // then open Splits' own clean Save-Location popup!
  chrome.downloads.cancel(item.id, () => {
    chrome.downloads.erase({ id: item.id });
  });

  handoffToSplits(url, suggestedName || null, item.referrer || null, null, true).then(
    async (resp) => {
      if (resp && resp.ok) {
        await recordCapture({
          filename: resp.data?.filename || suggestedName || url,
          url,
          status: "captured"
        });
      }
    }
  );
});

// Context Menus: "Download with Splits" & "Bulk Download Links with Splits"
chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    chrome.contextMenus.create({
      id: "splits-download-link",
      title: "Download with Splits",
      contexts: ["link", "image", "audio", "video"]
    });
    chrome.contextMenus.create({
      id: "splits-bulk-download",
      title: "Bulk Download Links with Splits",
      contexts: ["page", "selection"]
    });
  });
});

chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  if (info.menuItemId === "splits-download-link") {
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
  } else if (info.menuItemId === "splits-bulk-download" && tab?.id != null) {
    const urls = await collectLinksFromTab(tab.id, Boolean(info.selectionText));
    if (urls.length > 0) {
      const resp = await handoffBulkToSplits(urls, tab.url || null, true);
      if (resp && resp.ok) {
        await recordCapture({
          filename: `Bulk (${urls.length} links)`,
          url: tab.url || urls[0],
          status: "captured"
        });
      }
    }
  }
});

// Handle messages from content script, popup, and options
chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  if (msg.type === "ping") {
    sendNative({ action: "ping" }).then(sendResponse);
    return true;
  }
  if (msg.type === "getTabMedia") {
    const tabId = msg.tabId ?? sender.tab?.id;
    sendResponse({ streams: tabId != null ? getSortedTabMedia(tabId) : [] });
    return false;
  }
  if (msg.type === "clearTabMedia") {
    const tabId = sender.tab?.id;
    if (tabId != null) {
      tabMedia.delete(tabId);
      chrome.action.setBadgeText({ tabId, text: "" });
    }
    sendResponse({ ok: true });
    return false;
  }
  if (msg.type === "registerPageMedia") {
    const tabId = sender.tab?.id;
    if (tabId != null && Array.isArray(msg.streams)) {
      if (!tabMedia.has(tabId)) tabMedia.set(tabId, new Map());
      const map = tabMedia.get(tabId);
      for (const s of msg.streams) {
        if (s?.key && s?.url && !map.has(s.key)) {
          map.set(s.key, s);
        }
      }
      const count = map.size;
      chrome.action.setBadgeText({ tabId, text: count > 0 ? String(count) : "" });
      chrome.action.setBadgeBackgroundColor({ tabId, color: "#2563eb" });
    }
    sendResponse({ ok: true });
    return false;
  }
  if (msg.type === "downloadMedia") {
    const tabId = msg.tabId ?? sender.tab?.id;
    let matchedEntry = null;
    if (tabId != null && tabMedia.has(tabId)) {
      for (const entry of tabMedia.get(tabId).values()) {
        if (entry.url === msg.url) {
          matchedEntry = entry;
          break;
        }
      }
    }
    const title = sanitizeTitle(msg.title || sender.tab?.title || "video");
    const isHls = Boolean(msg.isHls || matchedEntry?.isHls);
    const ext = isHls ? "mp4" : msg.ext || matchedEntry?.ext || "mp4";
    const qualityTag = msg.label ? ` [${msg.label.replace(/[^a-zA-Z0-9 +()-]/g, "")}]` : "";
    const filename = `${title}${qualityTag}.${ext}`;
    const referer = msg.pageUrl || sender.tab?.url || null;
    const mediaMeta = {
      ...(matchedEntry || {}),
      isHls
    };
    handoffToSplits(msg.url, filename, referer, msg.videoQuality || null, true, mediaMeta).then(
      async (resp) => {
        if (resp?.ok) {
          await recordCapture({ filename, url: msg.url, status: "captured" });
        }
        sendResponse(resp);
      }
    );
    return true;
  }
  if (msg.type === "bulkDownloadTabLinks") {
    const tabId = msg.tabId ?? sender.tab?.id;
    const pageUrl = msg.pageUrl || sender.tab?.url || null;
    if (tabId == null) {
      sendResponse({ ok: false, error: "No active tab" });
      return false;
    }
    collectLinksFromTab(tabId, false).then(async (urls) => {
      if (urls.length === 0) {
        sendResponse({ ok: false, count: 0, error: "No downloadable file links found on this tab" });
        return;
      }
      const resp = await handoffBulkToSplits(urls, pageUrl, true);
      if (resp?.ok) {
        await recordCapture({
          filename: `Bulk (${urls.length} links)`,
          url: pageUrl || urls[0],
          status: "captured"
        });
      }
      sendResponse({ ...resp, count: urls.length });
    });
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
