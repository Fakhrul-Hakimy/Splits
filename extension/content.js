// Splits IDM-Style Floating Video Download Overlay (Shadow DOM isolated)
// Author: fakhrulhakimy | License: MIT

(() => {
  if (window.top !== window) return; // Only mount on top frame

  let streams = [];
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
    if (!streams.length || dismissedForUrl === location.href) {
      removeHost();
      return;
    }

    ensureHost();

    const itemsHtml = streams
      .slice(0, 10)
      .map(
        (s, idx) => `
          <button class="sp-item" data-idx="${idx}">
            <span class="sp-item-label">${s.label}</span>
            <span class="sp-item-meta">${s.size ? formatBytes(s.size) : s.isHls ? "HLS" : s.ext.toUpperCase()}</span>
          </button>
        `
      )
      .join("");

    shadow.innerHTML = `
      <style>
        .sp-wrap { display: flex; flex-direction: column; align-items: flex-end; gap: 6px; }
        .sp-pill {
          display: inline-flex; align-items: center; gap: 8px;
          background: linear-gradient(135deg, #1d4ed8, #0891b2);
          color: #fff; border: 1px solid rgba(255,255,255,0.22);
          border-radius: 999px; padding: 7px 12px; font-size: 12.5px; font-weight: 600;
          cursor: pointer; box-shadow: 0 8px 24px rgba(0,0,0,0.4);
          transition: transform 0.12s, filter 0.12s;
        }
        .sp-pill:hover { filter: brightness(1.08); transform: translateY(-1px); }
        .sp-close {
          background: rgba(0,0,0,0.25); border: none; color: #fff;
          width: 18px; height: 18px; border-radius: 50%; cursor: pointer;
          font-size: 12px; line-height: 18px; text-align: center; padding: 0;
        }
        .sp-close:hover { background: rgba(0,0,0,0.45); }
        .sp-menu {
          width: 280px; max-height: 320px; overflow-y: auto;
          background: #111520; border: 1px solid #2a3248; border-radius: 10px;
          padding: 8px; box-shadow: 0 14px 36px rgba(0,0,0,0.55); color: #e6ebf5;
        }
        .sp-menu-title {
          font-size: 11px; text-transform: uppercase; letter-spacing: 0.6px;
          color: #8b95ad; padding: 2px 6px 6px; border-bottom: 1px solid #22293b;
          margin-bottom: 6px;
        }
        .sp-item {
          width: 100%; display: flex; justify-content: space-between; align-items: center;
          background: transparent; border: none; color: #e6ebf5;
          padding: 7px 8px; border-radius: 6px; cursor: pointer; text-align: left;
          font-size: 12.5px; font-family: inherit;
        }
        .sp-item:hover { background: #1e2942; }
        .sp-item-label { font-weight: 500; }
        .sp-item-meta { font-size: 11px; color: #60a5fa; font-weight: 600; }
        .sp-toast { font-size: 11.5px; color: #4ade80; padding: 4px 6px; }
      </style>
      <div class="sp-wrap">
        <div style="display:flex;align-items:center;gap:6px;">
          <button class="sp-pill" id="sp-toggle">
            <span>⬇ Download video with Splits (${streams.length})</span>
          </button>
          <button class="sp-close" id="sp-dismiss" title="Hide on this page">×</button>
        </div>
        ${
          menuOpen
            ? `<div class="sp-menu">
                 <div class="sp-menu-title">Select Quality / Stream</div>
                 ${itemsHtml}
                 <div class="sp-toast" id="sp-toast"></div>
               </div>`
            : ""
        }
      </div>
    `;

    shadow.getElementById("sp-toggle")?.addEventListener("click", () => {
      menuOpen = !menuOpen;
      render();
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
            title: document.title,
            pageUrl: location.href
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

  chrome.runtime.onMessage.addListener((msg) => {
    if (msg.type === "mediaUpdated") {
      streams = msg.streams || [];
      render();
    }
  });

  // Reset on YouTube / SPA navigation
  window.addEventListener("yt-navigate-finish", () => {
    dismissedForUrl = null;
    menuOpen = false;
    streams = [];
    chrome.runtime.sendMessage({ type: "clearTabMedia" });
    render();
  });

  // Initial fetch in case streams were detected before content_script loaded
  chrome.runtime.sendMessage({ type: "getTabMedia" }, (resp) => {
    if (resp?.streams?.length) {
      streams = resp.streams;
      render();
    }
  });
})();
