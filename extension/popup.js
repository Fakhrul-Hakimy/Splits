async function init() {
  const statusBadge = document.getElementById("status-badge");
  const toggle = document.getElementById("toggle-enabled");
  const recentList = document.getElementById("recent-list");

  const { enabled = true } = await chrome.storage.sync.get({ enabled: true });
  toggle.checked = enabled;

  toggle.addEventListener("change", async () => {
    await chrome.storage.sync.set({ enabled: toggle.checked });
  });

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
}

init();
