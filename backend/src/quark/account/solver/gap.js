// Adapted from qwen2api/src/services/wafCaptcha.ts; no Qwen clearance cookies are used.
(async () => {
  const bgEl = document.querySelector('#aliyunCaptcha-img');
  const pcEl = document.querySelector('#aliyunCaptcha-puzzle');
  const slider = document.querySelector('#aliyunCaptcha-sliding-slider');
  if (!bgEl || !pcEl || !slider || !bgEl.complete || !pcEl.complete || !bgEl.src || !pcEl.src) return null;
  const bgRect = bgEl.getBoundingClientRect();
  if (!bgRect.width) return null;
  const s = slider.getBoundingClientRect();
  const geometry = (offset, W, confidence) => ({
    kind: "puzzle",
    image: bgEl.src,
    pieceLeft: parseFloat(pcEl.style.left) || 0,
    offset,
    confidence,
    targetLeft: offset * (bgRect.width / W),
    slider: { x: s.x, y: s.y, w: s.width, h: s.height },
    track: (() => { const r = document.querySelector("#aliyunCaptcha-sliding-body")?.getBoundingClientRect(); return r ? { x:r.x,y:r.y,w:r.width,h:r.height } : null })(),
  });
  // Matching depends only on the two images; geometry is re-read on every poll while the popup settles.
  const key = bgEl.src + "\n" + pcEl.src;
  const cached = window.__quarkGapCache;
  if (cached && cached.key === key) return geometry(cached.offset, cached.W, cached.confidence);
  const pixels = async (src) => {
    const bmp = await createImageBitmap(await (await fetch(src)).blob());
    const c = document.createElement('canvas');
    c.width = bmp.width;
    c.height = bmp.height;
    const g = c.getContext('2d');
    g.drawImage(bmp, 0, 0);
    return g.getImageData(0, 0, c.width, c.height);
  };
  const [bg, pc] = await Promise.all([pixels(bgEl.src), pixels(pcEl.src)]);
  const W = bg.width, H = bg.height, pw = pc.width, ph = Math.min(pc.height, H);
  if (!W || !H || pw > W || W > 1024 || H > 1024 || pw > 256 || !ph) return null;
  const gray = new Float32Array(W * H);
  for (let i = 0; i < W * H; i++) gray[i] = 0.299 * bg.data[i * 4] + 0.587 * bg.data[i * 4 + 1] + 0.114 * bg.data[i * 4 + 2];
  const grad = new Float32Array(W * H);
  for (let y = 0; y < H; y++) for (let x = 0; x < W; x++) {
    const i = y * W + x;
    grad[i] = Math.abs((x + 1 < W ? gray[i + 1] : gray[i]) - gray[i]) + Math.abs((y + 1 < H ? gray[i + W] : gray[i]) - gray[i]);
  }
  const inMask = (x, y) => x >= 0 && y >= 0 && x < pw && y < ph && pc.data[(y * pw + x) * 4 + 3] > 128;
  const near = [[-2, 0], [2, 0], [0, -2], [0, 2], [-1, -1], [1, 1], [-1, 1], [1, -1]];
  const mask = [], edge = [], ring = [];
  for (let y = 0; y < ph; y++) for (let x = 0; x < pw; x++) {
    if (inMask(x, y)) {
      mask.push([x, y]);
      if (!inMask(x - 1, y) || !inMask(x + 1, y) || !inMask(x, y - 1) || !inMask(x, y + 1)) edge.push([x, y]);
    } else if (near.some(([dx, dy]) => inMask(x + dx, y + dy))) ring.push([x, y]);
  }
  if (!edge.length || !ring.length) return null;
  const rows = [];
  for (let off = Math.floor(pw / 2); off <= W - pw; off++) {
    let e = 0, inside = 0, outside = 0;
    for (const [x, y] of edge) e += grad[y * W + x + off];
    for (const [x, y] of mask) inside += gray[y * W + x + off];
    for (const [x, y] of ring) outside += gray[y * W + Math.min(W - 1, x + off)];
    rows.push([off, e / edge.length, inside / mask.length - outside / ring.length]);
  }
  const z = (k) => {
    const v = rows.map((r) => r[k]);
    const m = v.reduce((a, b) => a + b, 0) / v.length;
    const sd = Math.sqrt(v.reduce((a, b) => a + (b - m) ** 2, 0) / v.length) || 1;
    return v.map((x) => (x - m) / sd);
  };
  if (!rows.length) return null;
  const ze = z(1), zb = z(2);
  let best = 0;
  for (let i = 1; i < rows.length; i++) if (ze[i] + zb[i] > ze[best] + zb[best]) best = i;
  const confidence = +(ze[best] + zb[best]).toFixed(2);
  window.__quarkGapCache = { key, offset: rows[best][0], W, confidence };
  return geometry(rows[best][0], W, confidence);
})()
