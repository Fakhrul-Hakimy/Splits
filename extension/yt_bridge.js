// Splits YouTube & HTML5 Page-Context Bridge (runs in MAIN world)
// Author: fakhrulhakimy | License: MIT
// Reads YouTube's live movie_player / ytInitialPlayerResponse streamingData and posts
// available video/audio formats to content.js via window.postMessage.

(() => {
  if (window.top !== window) return;

  function extractYouTubeStreams() {
    const streams = [];
    let pr = null;

    try {
      const player = document.getElementById("movie_player");
      if (player && typeof player.getPlayerResponse === "function") {
        pr = player.getPlayerResponse();
      }
    } catch {}

    if (!pr && window.ytInitialPlayerResponse) {
      pr = window.ytInitialPlayerResponse;
    }

    if (!pr || !pr.streamingData) return streams;

    const title = pr.videoDetails?.title || document.title;
    const allFormats = [
      ...(pr.streamingData.formats || []),
      ...(pr.streamingData.adaptiveFormats || [])
    ];

    const seen = new Set();
    for (const f of allFormats) {
      if (!f.url) continue;
      const key = `${f.itag}-${f.contentLength || 0}`;
      if (seen.has(key)) continue;
      seen.add(key);

      const mime = (f.mimeType || "").split(";")[0].trim();
      const isAudio = mime.startsWith("audio/");
      const ext = mime.includes("webm") ? "webm" : isAudio ? "m4a" : "mp4";
      const hasAudio = Boolean(f.audioQuality || f.audioChannels);
      const qLabel = f.qualityLabel || (isAudio ? "Audio" : `itag ${f.itag}`);
      const tag = isAudio
        ? `${ext.toUpperCase()} Audio${f.bitrate ? ` (${Math.round(f.bitrate / 1000)}k)` : ""}`
        : `${ext.toUpperCase()} ${qLabel}${hasAudio ? " (Video+Audio)" : " (Video)"}`;

      streams.push({
        key: `ytpr-${key}`,
        url: f.url,
        label: tag,
        ext,
        kind: isAudio ? "audio" : "video",
        quality: f.height || (isAudio ? 128 : 0),
        size: parseInt(f.contentLength || "0", 10) || 0,
        mime,
        isHls: false,
        title
      });
    }

    if (pr.streamingData.hlsManifestUrl) {
      streams.push({
        key: "yt-hls",
        url: pr.streamingData.hlsManifestUrl,
        label: "HLS Live / Adaptive Stream (.m3u8)",
        ext: "ts",
        kind: "video",
        quality: 1080,
        size: 0,
        mime: "application/vnd.apple.mpegurl",
        isHls: true,
        title
      });
    }

    return streams;
  }

  function extractHtml5Videos() {
    const streams = [];
    document.querySelectorAll("video").forEach((v, idx) => {
      const src = v.currentSrc || v.src;
      if (src && src.startsWith("http")) {
        streams.push({
          key: `html5-${idx}-${src.split("?")[0]}`,
          url: src,
          label: `HTML5 Video (${v.videoHeight ? v.videoHeight + "p" : "Direct"})`,
          ext: src.includes(".webm") ? "webm" : "mp4",
          kind: "video",
          quality: v.videoHeight || 720,
          size: 0,
          mime: "video/mp4",
          isHls: src.includes(".m3u8"),
          title: document.title
        });
      }
    });
    return streams;
  }

  function broadcast() {
    const yt = location.hostname.includes("youtube.com") ? extractYouTubeStreams() : [];
    const html5 = extractHtml5Videos();
    const hasVideoElement = document.querySelector("video") !== null;
    window.postMessage(
      {
        source: "splits-yt-bridge",
        url: location.href,
        title: document.title,
        hasVideoElement,
        streams: [...yt, ...html5]
      },
      "*"
    );
  }

  window.addEventListener("yt-navigate-finish", () => {
    setTimeout(broadcast, 500);
    setTimeout(broadcast, 1500);
  });

  window.addEventListener("message", (ev) => {
    if (ev.data?.source === "splits-content-request") {
      broadcast();
    }
  });

  // Initial scan + periodic check for dynamically loaded video players
  setTimeout(broadcast, 600);
  setTimeout(broadcast, 2000);
})();
