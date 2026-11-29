const DEFAULTS = {
  minSizeBytes: 1024 * 1024,
  extensions: [
    "zip", "rar", "7z", "tar", "gz", "xz",
    "exe", "msi", "msix", "iso", "img",
    "mp4", "mkv", "webm", "avi", "mov",
    "mp3", "flac", "wav", "pdf", "apk", "bin", "dmg", "deb", "rpm"
  ],
  excludedDomains: []
};

async function load() {
  const s = await chrome.storage.sync.get(DEFAULTS);
  document.getElementById("min-size").value = Math.floor(s.minSizeBytes / 1024);
  document.getElementById("extensions").value = s.extensions.join(", ");
  document.getElementById("excluded").value = s.excludedDomains.join("\n");
}

document.getElementById("btn-save").addEventListener("click", async () => {
  const minKb = parseInt(document.getElementById("min-size").value, 10) || 0;
  const extensions = document
    .getElementById("extensions")
    .value.split(",")
    .map((e) => e.trim().replace(/^\./, "").toLowerCase())
    .filter(Boolean);
  const excludedDomains = document
    .getElementById("excluded")
    .value.split(/\r?\n/)
    .map((d) => d.trim().toLowerCase())
    .filter(Boolean);

  await chrome.storage.sync.set({
    minSizeBytes: minKb * 1024,
    extensions,
    excludedDomains
  });
  const msg = document.getElementById("saved-msg");
  msg.textContent = "Saved!";
  setTimeout(() => (msg.textContent = ""), 2000);
});

load();
