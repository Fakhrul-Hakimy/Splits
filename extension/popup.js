async function init() {
  const statusBadge = document.getElementById("status-badge");
  const toggle = document.getElementById("toggle-enabled");
  const recentList = document.getElementById("recent-list");

  const { enabled = true } = await chrome.storage.sync.get({ enabled: true });
  toggle.checked = enabled;

  toggle.addEventListener("change", async () => {
    await chrome.storage.sync.set({ enabled: toggle.checked });
  });

  const bulkBtn = document.getElementById("btn-bulk-tab");
  if (bulkBtn) {
    bulkBtn.addEventListener("click", async () => {
      const [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
      if (!tab?.id) return;
      bulkBtn.textContent = "Scanning page links...";
      chrome.runtime.sendMessage(
        { type: "bulkDownloadTabLinks", tabId: tab.id, pageUrl: tab.url || "" },
        (resp) => {
          if (resp?.ok) {
            bulkBtn.textContent = `✓ Sent ${resp.count} links to Splits!`;
          } else {
            bulkBtn.textContent = resp?.error || "No downloadable links found";
          }
          setTimeout(() => {
            bulkBtn.textContent = "Bulk Grab Links on Page";
          }, 2500);
        }
      );
    });
  }

  document.getElementById("btn-options").addEventListener("click", () => {
    chrome.runtime.openOptionsPage();
  });

  document.getElementById("btn-sync").addEventListener("click", () => {
    chrome.runtime.sendMessage({ type: "syncRules" }, (resp) => {
      if (resp?.ok) {
        toggle.checked = resp.data?.captureEnabled ?? true;
      }
    });
  });

  chrome.runtime.sendMessage({ type: "ping" }, (resp) => {
    if (resp?.ok) {
      statusBadge.textContent = "Connected";
      statusBadge.className = "badge online";
    } else {
      statusBadge.textContent = "Auto-Launch Ready";
      statusBadge.className = "badge offline";
    }
  });

  const { recentCaptures = [] } = await chrome.storage.local.get({ recentCaptures: [] });
  if (recentCaptures.length > 0) {
    recentList.innerHTML = recentCaptures
      .slice(0, 5)
      .map((item) => `<div class="recent-item" title="${item.url}">${item.filename}</div>`)
      .join("");
  }

  // Load detected video/audio streams for the active tab
  const videoList = document.getElementById("video-list");
  const [activeTab] = await chrome.tabs.query({ active: true, currentWindow: true });
  if (activeTab?.id != null && videoList) {
    chrome.runtime.sendMessage({ type: "getTabMedia", tabId: activeTab.id }, (resp) => {
      const streams = resp?.streams || [];
      if (streams.length === 0) return;
      videoList.innerHTML = streams
        .slice(0, 6)
        .map((s, idx) => {
          const sizeStr = s.size ? `${(s.size / (1024 * 1024)).toFixed(1)} MB` : s.isHls ? "HLS" : s.ext.toUpperCase();
          return `<button class="btn" data-vidx="${idx}" style="display:flex;justify-content:space-between;text-align:left;">
            <span>⬇ ${s.label}</span>
            <span style="color:#60a5fa;font-size:11px;">${sizeStr}</span>
          </button>`;
        })
        .join("");

      videoList.querySelectorAll("button[data-vidx]").forEach((btn) => {
        btn.addEventListener("click", () => {
          const s = streams[parseInt(btn.getAttribute("data-vidx"), 10)];
          btn.textContent = "Sending to Splits...";
          chrome.runtime.sendMessage(
            {
              type: "downloadMedia",
              tabId: activeTab.id,
              url: s.url,
              ext: s.ext,
              label: s.label,
              title: activeTab.title || "video",
              pageUrl: activeTab.url || "",
              isHls: Boolean(s.isHls)
            },
            (r) => {
              btn.textContent = r?.ok ? "✓ Sent to Splits!" : "Failed to connect";
            }
          );
        });
      });
    });
  }
}

init();
