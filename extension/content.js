// Splits IDM-Style Floating Video Download Overlay (Shadow DOM isolated)
// Author: fakhrulhakimy | License: MIT

(() => {
  if (window.top !== window) return;

  let networkStreams = [];
  let pageStreams = [];
  let hasVideoElement = false;
  let menuOpen = false;
  let dismissedForUrl = null;
  let hostEl = null;
  let shadow = null;

  function formatBytes(bytes) {
    if (!bytes || bytes <= 0) return "";
    const units = ["B", "KB", "MB", "GB"];
    const i = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1);
    return `${(bytes / Math.pow(1024, i)).toFixed(1)} ${units[i]}`;
  }

  function isSupportedVideoPlatform() {
    const h = location.hostname.toLowerCase();
    const p = location.pathname;
    if (h.includes("youtube.com")) {
      return p.startsWith("/watch") || p.startsWith("/shorts") || p.startsWith("/live");
    }
    return (
      h.includes("tiktok.com") ||
      h.includes("vimeo.com") ||
      h.includes("twitch.tv") ||
      h.includes("dailymotion.com")
    );
  }

  function getPlatformPresets() {
    if (!isSupportedVideoPlatform()) return [];
    const pageUrl = location.href;
    const title = document.title;
    return [
      { key: "yt-best", url: pageUrl, label: "Best Quality (up to 4K)", ext: "mp4", kind: "video", quality: 2160, size: 0, videoQuality: "best", title },
      { key: "yt-1080", url: pageUrl, label: "1080p MP4 (Video+Audio)", ext: "mp4", kind: "video", quality: 1080, size: 0, videoQuality: "1080p", title },
      { key: "yt-720", url: pageUrl, label: "720p MP4 (Video+Audio)", ext: "mp4", kind: "video", quality: 720, size: 0, videoQuality: "720p", title },
      { key: "yt-480", url: pageUrl, label: "480p MP4 (Video+Audio)", ext: "mp4", kind: "video", quality: 480, size: 0, videoQuality: "480p", title },
      { key: "yt-audio", url: pageUrl, label: "Audio Only (M4A)", ext: "m4a", kind: "audio", quality: 128, size: 0, videoQuality: "audio", title }
    ];
  }

  function getMergedStreams() {
    const presets = getPlatformPresets();
    if (presets.length > 0) {
      return presets;
    }
    const map = new Map();
    for (const s of [...pageStreams, ...networkStreams]) {
      if (!s || !s.url) continue;
      if (!map.has(s.key)) map.set(s.key, s);
    }
    return Array.from(map.values()).sort((a, b) => {
      if (a.kind !== b.kind) return a.kind === "video" ? -1 : 1;
      if ((b.quality || 0) !== (a.quality || 0)) return (b.quality || 0) - (a.quality || 0);
      return (b.size || 0) - (a.size || 0);
    });
  }

  function findVideoAnchorRect() {
    const ytPlayer = document.getElementById("movie_player") || document.querySelector("video");
    if (!ytPlayer) return null;
    const rect = ytPlayer.getBoundingClientRect();
    if (rect.width < 200 || rect.height < 120) return null;
    return rect;
  }

  function positionHost() {
    if (!hostEl) return;
    const rect = findVideoAnchorRect();
    if (rect && rect.top >= 0 && rect.top < window.innerHeight - 60) {
      hostEl.style.top = `${Math.max(8, rect.top + 10)}px`;
      hostEl.style.right = `${Math.max(12, window.innerWidth - rect.right + 12)}px`;
    } else {
      hostEl.style.top = "68px";
      hostEl.style.right = "18px";
    }
  }

  function ensureHost() {
    if (hostEl) return;
    hostEl = document.createElement("div");
    hostEl.id = "splits-video-overlay-root";
    hostEl.style.cssText =
      "position:fixed;top:68px;right:18px;z-index:2147483647;font-family:'Segoe UI',sans-serif;";
    shadow = hostEl.attachShadow({ mode: "open" });
    document.documentElement.appendChild(hostEl);
  }

  function removeHost() {
    if (hostEl) {
      hostEl.remove();
      hostEl = null;
      shadow = null;
    }
  }

  function render() {
    const streams = getMergedStreams();
    const isVideoPage =
      hasVideoElement ||
      location.pathname.startsWith("/watch") ||
      location.pathname.startsWith("/shorts") ||
      document.querySelector("video") !== null;

    if ((!streams.length && !isVideoPage) || dismissedForUrl === location.href) {
      removeHost();
      return;
    }

    ensureHost();
    positionHost();

    const itemsHtml =
      streams.length > 0
        ? streams
            .slice(0, 14)
            .map(
              (s, idx) => `
                <button class="sp-item" data-idx="${idx}">
                  <span class="sp-item-label">${s.label}</span>
                  <span class="sp-item-meta">${s.size ? formatBytes(s.size) : s.isHls ? "HLS" : (s.ext || "MP4").toUpperCase()}</span>
                </button>
              `
            )
            .join("")
        : `<div class="sp-empty">Press Play on the video or click <strong>Rescan</strong> to capture streams.</div>`;

    const badgeText = streams.length > 0 ? ` (${streams.length})` : "";

    shadow.innerHTML = `
      <style>
        .sp-wrap { display: flex; flex-direction: column; align-items: flex-end; gap: 6px; }
        .sp-bar { display: flex; align-items: center; gap: 5px; }
        .sp-pill {
          display: inline-flex; align-items: center; gap: 7px;
          background: linear-gradient(135deg, #2563eb, #06b6d4);
          color: #fff; border: 1px solid rgba(255,255,255,0.28);
          border-radius: 8px; padding: 6px 11px; font-size: 12px; font-weight: 700;
          cursor: pointer; box-shadow: 0 6px 20px rgba(0,0,0,0.45);
          transition: transform 0.12s, filter 0.12s;
        }
        .sp-pill:hover { filter: brightness(1.1); transform: translateY(-1px); }
        .sp-close {
          background: rgba(15,17,23,0.75); border: 1px solid rgba(255,255,255,0.2); color: #fff;
          width: 22px; height: 22px; border-radius: 6px; cursor: pointer;
          font-size: 13px; line-height: 20px; text-align: center; padding: 0;
        }
        .sp-close:hover { background: rgba(239,68,68,0.85); }
        .sp-menu {
          width: 300px; max-height: 340px; overflow-y: auto;
          background: #111520; border: 1px solid #2a3248; border-radius: 10px;
          padding: 8px; box-shadow: 0 14px 36px rgba(0,0,0,0.6); color: #e6ebf5;
        }
        .sp-menu-head {
          display: flex; justify-content: space-between; align-items: center;
          font-size: 11px; text-transform: uppercase; letter-spacing: 0.6px;
          color: #8b95ad; padding: 2px 6px 6px; border-bottom: 1px solid #22293b;
          margin-bottom: 6px;
        }
        .sp-rescan {
          background: #1e2942; color: #93c5fd; border: 1px solid #2d3e63;
          border-radius: 4px; padding: 2px 7px; font-size: 10.5px; cursor: pointer;
        }
        .sp-item {
          width: 100%; display: flex; justify-content: space-between; align-items: center;
          background: transparent; border: none; color: #e6ebf5;
          padding: 7px 8px; border-radius: 6px; cursor: pointer; text-align: left;
          font-size: 12px; font-family: inherit;
        }
        .sp-item:hover { background: #1e2942; }
        .sp-item-label { font-weight: 500; }
        .sp-item-meta { font-size: 11px; color: #60a5fa; font-weight: 600; margin-left: 8px; }
        .sp-empty { font-size: 12px; color: #8b95ad; padding: 8px 6px; line-height: 1.4; }
        .sp-toast { font-size: 11.5px; color: #4ade80; padding: 4px 6px; }
      </style>
      <div class="sp-wrap">
        <div class="sp-bar">
          <button class="sp-pill" id="sp-toggle">
            <span>⬇ Download this video with Splits${badgeText}</span>
          </button>
          <button class="sp-close" id="sp-dismiss" title="Hide on this page">×</button>
        </div>
        ${
          menuOpen
            ? `<div class="sp-menu">
                 <div class="sp-menu-head">
                   <span>Splits Video Capture</span>
                   <button class="sp-rescan" id="sp-rescan">Rescan</button>
                 </div>
                 ${itemsHtml}
                 <div class="sp-toast" id="sp-toast"></div>
               </div>`
            : ""
        }
      </div>
    `;

    shadow.getElementById("sp-toggle")?.addEventListener("click", () => {
      menuOpen = !menuOpen;
      if (menuOpen) {
        window.postMessage({ source: "splits-content-request" }, "*");
      }
      render();
    });

    shadow.getElementById("sp-rescan")?.addEventListener("click", () => {
      window.postMessage({ source: "splits-content-request" }, "*");
      chrome.runtime.sendMessage({ type: "getTabMedia" }, (resp) => {
        if (resp?.streams) {
          networkStreams = resp.streams;
          render();
        }
      });
    });

    shadow.getElementById("sp-dismiss")?.addEventListener("click", () => {
      dismissedForUrl = location.href;
      menuOpen = false;
      render();
    });

    shadow.querySelectorAll(".sp-item").forEach((btn) => {
      btn.addEventListener("click", () => {
        const idx = parseInt(btn.getAttribute("data-idx") || "0", 10);
        const s = streams[idx];
        if (!s) return;
        const toast = shadow.getElementById("sp-toast");
        if (toast) toast.textContent = "Sending to Splits...";
        chrome.runtime.sendMessage(
          {
            type: "downloadMedia",
            url: s.url,
            ext: s.ext,
            label: s.label,
            title: s.title || document.title,
            pageUrl: location.href,
            videoQuality: s.videoQuality || null,
            isHls: Boolean(s.isHls)
          },
          (resp) => {
            if (toast) {
              toast.textContent = resp?.ok
                ? "✓ Download started in Splits!"
                : `Failed: ${resp?.error || "Make sure Splits is installed"}`;
            }
          }
        );
      });
    });
  }

  const BULK_EXT_RE =
    /\.(zip|rar|7z|tar|gz|bz2|xz|zst|exe|msi|msix|iso|img|mp4|mkv|webm|avi|mov|mp3|flac|wav|m4a|pdf|apk|bin|dmg|deb|rpm|001|002|003|r\d{2}|part\d+)([?#].*)?$/i;

  function collectPageLinks(selectionOnly) {
    const found = [];
    const seen = new Set();
    const pushUrl = (u) => {
      if (!u || typeof u !== "string") return;
      try {
        const parsed = new URL(u, location.href);
        if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return;
        const href = parsed.toString();
        if (!seen.has(href)) {
          seen.add(href);
          found.push(href);
        }
      } catch {}
    };

    if (selectionOnly) {
      const sel = window.getSelection();
      if (sel && !sel.isCollapsed && sel.rangeCount > 0) {
        for (let i = 0; i < sel.rangeCount; i++) {
          const frag = sel.getRangeAt(i).cloneContents();
          frag.querySelectorAll("a[href]").forEach((a) => pushUrl(a.getAttribute("href")));
        }
        const textMatches = sel.toString().match(/https?:\/\/[^\s"'<>]+/gi) || [];
        textMatches.forEach((m) => pushUrl(m));
        if (found.length > 0) return found;
      }
    }

    const anchors = Array.from(document.querySelectorAll("a[href]"));
    for (const a of anchors) {
      const href = a.href || "";
      if (a.hasAttribute("download") || BULK_EXT_RE.test(href)) {
        pushUrl(href);
      }
    }
    return found;
  }

  // Listen for streams detected by background.js webRequest sniffer and bulk link requests
  chrome.runtime.onMessage.addListener((msg, _sender, sendResponse) => {
    if (msg.type === "mediaUpdated") {
      networkStreams = msg.streams || [];
      render();
    } else if (msg.type === "collectPageLinks") {
      sendResponse({ urls: collectPageLinks(Boolean(msg.selectionOnly)) });
    }
  });

  // Listen for streams extracted from YouTube's movie_player / ytInitialPlayerResponse
  window.addEventListener("message", (ev) => {
    if (ev.data?.source !== "splits-yt-bridge") return;
    hasVideoElement = Boolean(ev.data.hasVideoElement);
    pageStreams = ev.data.streams || [];
    if (pageStreams.length > 0) {
      chrome.runtime.sendMessage({ type: "registerPageMedia", streams: pageStreams }).catch(() => {});
    }
    render();
  });

  // Re-position on resize/scroll
  window.addEventListener("resize", positionHost, { passive: true });
  window.addEventListener("scroll", positionHost, { passive: true });

  // Reset on YouTube SPA video switch
  window.addEventListener("yt-navigate-finish", () => {
    dismissedForUrl = null;
    menuOpen = false;
    networkStreams = [];
    pageStreams = [];
    chrome.runtime.sendMessage({ type: "clearTabMedia" }).catch(() => {});
    setTimeout(() => {
      window.postMessage({ source: "splits-content-request" }, "*");
      render();
    }, 600);
  });

  // Initial sync
  chrome.runtime.sendMessage({ type: "getTabMedia" }, (resp) => {
    if (resp?.streams?.length) {
      networkStreams = resp.streams;
    }
    window.postMessage({ source: "splits-content-request" }, "*");
    render();
  });
})();
