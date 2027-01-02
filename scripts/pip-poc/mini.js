// Temporary PiP experiment. The media module owns the only audio path.
let pipe,
  ticker,
  previousBg = "";
const stage = document.querySelector("#stage");
const panel = document.createElement("div");
panel.style.cssText =
  "position:absolute;z-index:50;top:6px;left:6px;display:flex;flex-wrap:wrap;gap:5px;max-width:96%";
stage.append(panel);
const video = document.createElement("video");
video.playsInline = true;
video.autoplay = true;
video.style.cssText = "position:absolute;right:4px;bottom:4px;width:106px;z-index:40;border-radius:8px";
video.hidden = true;
stage.append(video);
const canvas = document.createElement("canvas");
canvas.width = 640;
canvas.height = 360;
const pen = canvas.getContext("2d"),
  bg = new Image();
function drawMini() {
  if (document.hidden && playing.size) paint();
  pen.fillStyle = "#152443";
  pen.fillRect(0, 0, 640, 360);
  const movie = document.querySelector("#backdrop");
  const url = stage.style.backgroundImage.slice(5, -2);
  if (url && url !== previousBg) {
    previousBg = url;
    bg.src = url;
  }
  if (!movie.hidden && movie.readyState >= 2) pen.drawImage(movie, 0, 0, 640, 360);
  else if (url && bg.naturalWidth) pen.drawImage(bg, 0, 0, 640, 360);
  const pics = [...document.querySelectorAll("#actors .actor img")];
  const width = 640 / Math.max(1, pics.length);
  pics.forEach((img, i) => {
    if (!img.complete || !img.naturalWidth) return;
    const scale = Math.min((width - 10) / img.naturalWidth, 235 / img.naturalHeight);
    const w = img.naturalWidth * scale,
      h = img.naturalHeight * scale;
    pen.drawImage(img, width * (i + 0.5) - w / 2, 160 - h / 2, w, h);
  });
  pen.fillStyle = "#061327d9";
  pen.fillRect(0, 281, 640, 79);
  pen.textAlign = "center";
  pen.font = "bold 27px sans-serif";
  pen.fillStyle = "white";
  const sub = document.querySelector("#subtitle");
  pen.fillText(sub.hidden ? document.querySelector("#topic").textContent : sub.textContent, 320, 316, 610);
  pen.font = "18px sans-serif";
  pen.fillStyle = "#91eede";
  pen.fillText(
    new Date().toLocaleTimeString() + "   /   " + ctx.state + "   /   " + document.visibilityState,
    320,
    348,
  );
}
function control(label, fn) {
  const b = document.createElement("button");
  b.textContent = label;
  b.type = "button";
  b.onclick = async () => {
    try {
      await fn();
    } catch (e) {
      status.textContent = e.name;
      status.hidden = false;
    }
  };
  panel.append(b);
  return b;
}
function stopMini() {
  if (!pipe) return;
  clearInterval(ticker);
  for (const node of playing.keys()) {
    node.disconnect();
    node.connect(ctx.destination);
  }
  video.srcObject?.getTracks().forEach((t) => t.stop());
  video.srcObject = null;
  video.hidden = true;
  pipe = undefined;
  startMini.hidden = false;
  openMini.hidden = full.hidden = stop.hidden = true;
  status.hidden = true;
}
const startMini = control("小窓を準備", async () => {
  if (!canvas.captureStream || !window.AudioContext) throw new DOMException("", "NotSupportedError");
  if (mode.value === "mute") {
    status.hidden = false;
    status.textContent = "舞台設定で音声を選択";
    return;
  }
  ctx ??= new AudioContext();
  const resume = ctx.resume();
  pipe = ctx.createMediaStreamDestination();
  const stream = canvas.captureStream(15);
  stream.addTrack(pipe.stream.getAudioTracks()[0]);
  video.srcObject = stream;
  video.hidden = false;
  for (const node of playing.keys()) {
    node.disconnect();
    node.connect(pipe);
  }
  ticker = setInterval(drawMini, 100);
  drawMini();
  startMini.hidden = true;
  stop.hidden = false;
  try {
    await Promise.all([resume, video.play()]);
  } catch (e) {
    stopMini();
    throw e;
  }
  enable.textContent = "音声は有効です";
  openMini.hidden = full.hidden = false;
});
const openMini = control("小窓で見る", async () => {
  if (document.pictureInPictureElement === video) return document.exitPictureInPicture();
  if (document.pictureInPictureEnabled && video.requestPictureInPicture)
    return video.requestPictureInPicture();
  if (video.webkitSupportsPresentationMode?.("picture-in-picture"))
    return video.webkitSetPresentationMode("picture-in-picture");
  status.textContent = "全画面→ホームを試してください";
  status.hidden = false;
});
const full = control("全画面", () =>
  video.requestFullscreen ? video.requestFullscreen() : video.webkitEnterFullscreen(),
);
const stop = control("解除", stopMini);
const status = document.createElement("span");
status.style.cssText = "background:#14213d;color:white;padding:6px";
panel.append(status);
openMini.hidden = full.hidden = stop.hidden = status.hidden = true;
