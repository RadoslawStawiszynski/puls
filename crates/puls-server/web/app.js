"use strict";
// Puls web dashboard. Plain JS, no build step. All server data is inserted via
// textContent / DOM APIs (never innerHTML), host and process names are untrusted.

const SVGNS = "http://www.w3.org/2000/svg";
const POLL_MS = 2000;
const pendingCharts = [];
const state = { hosts: [], selected: null, rules: [], detail: null, history: null, fails: 0 };

function h(tag, attrs, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (k === "class") el.className = v;
    else if (k === "text") el.textContent = v;
    else el.setAttribute(k, v);
  }
  for (const k of kids) if (k != null) el.append(k);
  return el;
}
function s(tag, attrs, ...kids) {
  const el = document.createElementNS(SVGNS, tag);
  for (const [k, v] of Object.entries(attrs || {})) el.setAttribute(k, v);
  for (const k of kids) if (k != null) el.append(k);
  return el;
}

const fmtPct = (v) => (v == null ? "n/a" : v.toFixed(1) + "%");
function fmtBytes(b) {
  const u = ["B", "KiB", "MiB", "GiB", "TiB"];
  let i = 0, v = b;
  while (v >= 1024 && i < u.length - 1) { v /= 1024; i++; }
  return (i === 0 ? v.toFixed(0) : v.toFixed(1)) + " " + u[i];
}
const fmtRate = (b) => fmtBytes(Math.max(0, b)) + "/s";
function fmtUptime(sec) {
  const d = Math.floor(sec / 86400), hh = Math.floor((sec % 86400) / 3600), m = Math.floor((sec % 3600) / 60);
  return d > 0 ? `${d}d ${hh}h ${m}m` : hh > 0 ? `${hh}h ${m}m` : `${m}m ${sec % 60}s`;
}
const cssVar = (n) => getComputedStyle(document.documentElement).getPropertyValue(n).trim();

// ---- charts ---------------------------------------------------------------

/** series: [{name, color, values: number[]}], xs: timestamps (ms). opts: {max, fmt, thr} */
function lineChart(series, xs, opts, W) {
  const H = 150, L = 64, R = 6, T = 8, B = 16;
  const svg = s("svg", { class: "chart", viewBox: `0 0 ${W} ${H}`, width: W, height: H, role: "img" });
  const all = series.flatMap((x) => x.values.filter((v) => v != null));
  let max = opts.max != null ? opts.max : Math.max(1, ...all) * 1.15;
  if (!(max > 0)) max = 1;
  const x0 = xs[0] || 0, x1 = xs[xs.length - 1] || 1, span = Math.max(1, x1 - x0);
  const X = (t) => L + ((t - x0) / span) * (W - L - R);
  const Y = (v) => T + (1 - Math.min(v, max) / max) * (H - T - B);
  for (let i = 0; i <= 3; i++) {
    const v = (max * i) / 3, y = Y(v);
    svg.append(s("line", { class: "grid", x1: L, x2: W - R, y1: y, y2: y }));
    const t = s("text", { x: L - 4, y: y + 3, "text-anchor": "end" });
    t.textContent = opts.fmt(v);
    svg.append(t);
  }
  if (opts.thr != null && opts.thr <= max) {
    svg.append(s("line", { class: "thr", x1: L, x2: W - R, y1: Y(opts.thr), y2: Y(opts.thr) }));
  }
  for (const sr of series) {
    let d = "";
    sr.values.forEach((v, i) => {
      if (v == null) return;
      d += (d && sr.values[i - 1] != null ? "L" : "M") + X(xs[i]).toFixed(1) + " " + Y(v).toFixed(1);
    });
    if (!d) continue;
    if (series.length === 1) {
      const area = d + `L${X(xs[xs.length - 1]).toFixed(1)} ${Y(0)}L${X(xs[0]).toFixed(1)} ${Y(0)}Z`;
      svg.append(s("path", { d: area, fill: sr.color, opacity: "0.15" }));
    }
    svg.append(s("path", { d, fill: "none", stroke: sr.color, "stroke-width": "1.6", "stroke-linejoin": "round", "vector-effect": "non-scaling-stroke" }));
  }
  return svg;
}

function chartCard(title, series, xs, opts, statsText) {
  const legend = h("div", { class: "legend" });
  if (series.length > 1) for (const sr of series) {
    const i = h("i"); i.style.background = sr.color;
    legend.append(h("span", {}, i, sr.name));
  }
  const head = h("h3", { text: title });
  if (series.length > 1) head.append(legend);
  if (statsText) head.append(h("span", { class: "stats", text: statsText }));
  const wrap = h("div", { class: "card" }, head);
  if (xs.length < 2) { wrap.append(h("div", { class: "meta", text: "collecting data..." })); return wrap; }
  const holder = h("div", { class: "holder" });
  const tip = h("div", { class: "meta", text: " " });
  // Drawn after layout so the viewBox matches the real pixel width (crisp text).
  pendingCharts.push(() => {
    const W = Math.max(240, Math.floor(holder.clientWidth || 340));
    const svg = lineChart(series, xs, opts, W);
    svg.addEventListener("mousemove", (e) => {
      const r = svg.getBoundingClientRect();
      const L = 64, R = 6;
      const frac = Math.min(1, Math.max(0, ((e.clientX - r.left) * (W / r.width) - L) / (W - L - R)));
      const i = Math.min(xs.length - 1, Math.round(frac * (xs.length - 1)));
      tip.textContent = new Date(xs[i]).toLocaleTimeString() + "  " + series.map((x) => `${x.name} ${x.values[i] == null ? "n/a" : opts.fmt(x.values[i])}`).join("  ");
    });
    svg.addEventListener("mouseleave", () => { tip.textContent = " "; });
    holder.replaceChildren(svg);
  });
  wrap.append(holder, tip);
  return wrap;
}

// ---- rendering ------------------------------------------------------------

function thresholdFor(metric) {
  const r = state.rules.find((x) => x.metric === metric && x.op !== "below");
  return r ? r.threshold : null;
}
function sevFor(alerts, metric) {
  const a = (alerts || []).filter((x) => x.metric === metric);
  if (a.some((x) => x.severity === "critical")) return "critical";
  return a.length ? "warning" : "";
}
function bar(pct, color, thr) {
  const fill = h("i"); fill.style.width = Math.min(100, Math.max(0, pct)) + "%"; fill.style.background = color;
  const b = h("div", { class: "bar" }, fill);
  if (thr != null && thr <= 100) { const m = h("b"); m.style.left = thr + "%"; b.append(m); }
  return b;
}

function renderSummary() {
  const on = state.hosts.filter((x) => x.online).length;
  const al = state.hosts.reduce((n, x) => n + x.alert_count, 0);
  document.getElementById("summary").textContent = `${on}/${state.hosts.length} hosts online` + (al ? `, ${al} active alert${al > 1 ? "s" : ""}` : "");
  const crit = state.hosts.some((x) => x.worst === "critical");
  const banner = document.getElementById("banner");
  banner.className = "banner" + (al ? " " + (crit ? "critical" : "warning") : " hidden");
  banner.textContent = al ? "Alerts: " + state.hosts.filter((x) => x.alert_count).map((x) => `${x.name} (${x.alert_count})`).join(", ") : "";
  document.title = (al ? `(${al}) ` : "") + "Puls";
}

function renderHosts() {
  const nav = document.getElementById("hosts");
  nav.replaceChildren();
  if (!state.hosts.length) nav.append(h("div", { class: "empty", text: "No hosts yet. Start an agent." }));
  for (const x of state.hosts) {
    const row = h("div", { class: "row" }, h("span", { class: "dot" + (x.online ? " on" : ""), title: x.online ? "online" : "offline" }), h("span", { class: "name", text: x.name }));
    if (x.alert_count) row.append(h("span", { class: "badge " + x.worst, text: String(x.alert_count) }));
    const mini = (l, v, c, thr) => [h("span", { text: l }), bar(v, c, thr), h("span", { text: fmtPct(v) })];
    const m = (label, v, color, metric) => h("div", { class: "mini" }, ...mini(label, v, color, thresholdFor(metric)));
    const b = h("button", { class: "host" + (x.name === state.selected ? " sel" : "") + (x.worst ? " " + x.worst : ""), type: "button" },
      row, m("CPU", x.cpu, "var(--cpu)", "cpu"), m("MEM", x.mem_pct, "var(--mem)", "memory"));
    b.addEventListener("click", () => { location.hash = "#" + encodeURIComponent(x.name); });
    nav.append(b);
  }
}

function tile(label, valueText, pct, color, sev, sub, thr) {
  const t = h("div", { class: "tile" + (sev ? " " + sev : "") }, h("div", { class: "lbl", text: label }), h("div", { class: "val", text: valueText }));
  if (pct != null) t.append(bar(pct, color, thr));
  if (sub) t.append(h("div", { class: "sub", text: sub }));
  return t;
}

function renderDetail() {
  pendingCharts.length = 0;
  renderDetailInner();
  for (const draw of pendingCharts) draw();
}

function renderDetailInner() {
  const root = document.getElementById("detail");
  root.replaceChildren();
  const d = state.detail, hist = state.history;
  if (!state.selected || !d) { root.append(h("div", { class: "empty", text: state.hosts.length ? "Select a host." : "Waiting for the first agent to report." })); return; }
  const snap = d.latest, info = d.info;
  root.append(h("h2", { text: info.name }));
  root.append(h("div", { class: "meta", text: `${info.os} | kernel ${info.kernel} | ${info.cpu_brand} (${info.cpu_count} threads)` + (snap ? ` | up ${fmtUptime(snap.uptime_s)} | load ${snap.load.map((x) => x.toFixed(2)).join(" ")}` : "") + (d.online ? "" : " | OFFLINE, last seen " + new Date(d.last_seen_ms).toLocaleTimeString()) }));
  if (d.alerts.length) {
    const box = h("div", { class: "alerts" });
    for (const a of d.alerts) box.append(h("div", { class: "alert " + a.severity, text: a.message }));
    root.append(box);
  }
  if (!snap) { root.append(h("div", { class: "empty", text: "No live sample yet (history restored from storage)." })); }
  else {
    const mp = (snap.mem_used / Math.max(1, snap.mem_total)) * 100;
    const sp = snap.swap_total ? (snap.swap_used / snap.swap_total) * 100 : 0;
    const worstDisk = snap.disks.reduce((m, x) => Math.max(m, (x.used / Math.max(1, x.total)) * 100), 0);
    const temp = snap.temps.length ? Math.max(...snap.temps.map((x) => x.celsius)) : null;
    const al = d.alerts;
    const tiles = h("div", { class: "tiles" },
      tile("CPU", fmtPct(snap.cpu_total), snap.cpu_total, "var(--cpu)", sevFor(al, "cpu"), `${snap.cpu_cores.length} threads`, thresholdFor("cpu")),
      tile("Memory", fmtPct(mp), mp, "var(--mem)", sevFor(al, "memory"), `${fmtBytes(snap.mem_used)} / ${fmtBytes(snap.mem_total)}`, thresholdFor("memory")),
      tile("Swap", snap.swap_total ? fmtPct(sp) : "none", snap.swap_total ? sp : null, "var(--mem)", sevFor(al, "swap"), snap.swap_total ? `${fmtBytes(snap.swap_used)} / ${fmtBytes(snap.swap_total)}` : "", thresholdFor("swap")),
      tile("Fullest disk", fmtPct(worstDisk), worstDisk, "var(--disk)", sevFor(al, "disk"), `${snap.disks.length} mounts`, thresholdFor("disk")),
      tile("Temperature", temp == null ? "n/a" : temp.toFixed(0) + " °C", temp, "var(--temp)", sevFor(al, "temperature"), temp == null ? "no sensors" : "hottest sensor", thresholdFor("temperature")),
      tile("Network", "↓ " + fmtRate(snap.net.rx_bps), null, "", "", "↑ " + fmtRate(snap.net.tx_bps)));
    root.append(tiles);
  }
  if (hist && hist.points.length) {
    const range = Number(document.getElementById("range").value) * 1000;
    const last = hist.points[hist.points.length - 1].ts_ms;
    const pts = hist.points.filter((p) => p.ts_ms >= last - range);
    const xs = pts.map((p) => p.ts_ms);
    const st = hist.stats;
    const charts = h("div", { class: "charts" },
      chartCard("CPU %", [{ name: "CPU", color: cssVar("--cpu"), values: pts.map((p) => p.cpu) }], xs, { max: 100, fmt: (v) => v.toFixed(0) + "%", thr: thresholdFor("cpu") }, `avg ${st.cpu.avg.toFixed(1)}  max ${st.cpu.max.toFixed(1)}`),
      chartCard("Memory %", [{ name: "RAM", color: cssVar("--mem"), values: pts.map((p) => p.mem_pct) }, { name: "Swap", color: cssVar("--disk"), values: pts.map((p) => p.swap_pct) }], xs, { max: 100, fmt: (v) => v.toFixed(0) + "%", thr: thresholdFor("memory") }, `avg ${st.mem_pct.avg.toFixed(1)}  max ${st.mem_pct.max.toFixed(1)}`),
      chartCard("Network", [{ name: "rx", color: cssVar("--rx"), values: pts.map((p) => p.rx_bps) }, { name: "tx", color: cssVar("--tx"), values: pts.map((p) => p.tx_bps) }], xs, { fmt: (v) => fmtBytes(v) + "/s" }, `peak ↓ ${fmtRate(st.rx_bps.max)} ↑ ${fmtRate(st.tx_bps.max)}`));
    if (pts.some((p) => p.temp != null)) charts.append(chartCard("Temperature °C", [{ name: "temp", color: cssVar("--temp"), values: pts.map((p) => p.temp) }], xs, { fmt: (v) => v.toFixed(0) + "°", thr: thresholdFor("temperature") }));
    root.append(charts);
  }
  if (snap) {
    const cores = h("div", { class: "cores" });
    snap.cpu_cores.forEach((c, i) => cores.append(h("div", { class: "core" }, h("span", { text: `#${i} ${c.toFixed(0)}%` }), bar(c, "var(--cpu)"))));
    const dt = h("table", {}, h("thead", {}, h("tr", {}, ...["Mount", "FS", "Used", "Total", "%"].map((x, i) => h("th", { class: i > 1 ? "num" : "", text: x })))));
    const tb = h("tbody");
    for (const x of snap.disks) {
      const p = (x.used / Math.max(1, x.total)) * 100;
      tb.append(h("tr", {}, h("td", { text: x.mount, title: x.name }), h("td", { text: x.fs }), h("td", { class: "num", text: fmtBytes(x.used) }), h("td", { class: "num", text: fmtBytes(x.total) }), h("td", { class: "num", text: p.toFixed(0) + "%" })));
    }
    dt.append(tb);
    root.append(h("div", { class: "two" }, h("div", { class: "card" }, h("h3", { text: "Per-core CPU" }), cores), h("div", { class: "card" }, h("h3", { text: "Disks" }), dt)));
    const pt = h("table", {}, h("thead", {}, h("tr", {}, ...["PID", "Name", "CPU %", "Memory", "State"].map((x, i) => h("th", { class: i === 2 || i === 3 ? "num" : "", text: x })))));
    const pb = h("tbody");
    for (const p of snap.procs) pb.append(h("tr", {}, h("td", { text: String(p.pid) }), h("td", { text: p.name }), h("td", { class: "num", text: p.cpu.toFixed(1) }), h("td", { class: "num", text: fmtBytes(p.mem) }), h("td", { text: p.status })));
    pt.append(pb);
    root.append(h("div", { class: "card" }, h("h3", { text: "Top processes (by CPU)" }), pt));
  }
}

// ---- data loop --------------------------------------------------------------

async function getJson(url) {
  const r = await fetch(url, { cache: "no-store" });
  if (!r.ok) throw new Error(url + " -> " + r.status);
  return r.json();
}

async function tick() {
  const live = document.getElementById("live");
  try {
    const hosts = (await getJson("/api/hosts")).hosts;
    state.hosts = hosts;
    const wanted = decodeURIComponent(location.hash.slice(1));
    if (wanted && hosts.some((x) => x.name === wanted)) state.selected = wanted;
    else if (!hosts.some((x) => x.name === state.selected)) state.selected = hosts.length ? hosts[0].name : null;
    if (state.selected) {
      const n = encodeURIComponent(state.selected);
      [state.detail, state.history] = await Promise.all([getJson(`/api/hosts/${n}`), getJson(`/api/hosts/${n}/history?limit=900&points=450`)]);
    } else { state.detail = null; state.history = null; }
    state.fails = 0;
    live.textContent = "live"; live.className = "live ok";
    renderSummary(); renderHosts(); renderDetail();
  } catch (e) {
    state.fails++;
    live.textContent = "disconnected"; live.className = "live bad";
  }
}

document.getElementById("theme").addEventListener("click", () => {
  const next = document.documentElement.dataset.theme === "dark" ? "light" : "dark";
  document.documentElement.dataset.theme = next;
  try { localStorage.setItem("puls-theme", next); } catch (_) {}
  renderDetail();
});
document.getElementById("range").addEventListener("change", renderDetail);
window.addEventListener("hashchange", tick);
let resizeTimer = null;
window.addEventListener("resize", () => { clearTimeout(resizeTimer); resizeTimer = setTimeout(renderDetail, 150); });
(function initTheme() {
  let t = null;
  try { t = localStorage.getItem("puls-theme"); } catch (_) {}
  if (!t) t = window.matchMedia && matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark";
  document.documentElement.dataset.theme = t;
})();
getJson("/api/rules").then((r) => { state.rules = r.rules; }).catch(() => {}).finally(() => { tick(); setInterval(tick, POLL_MS); });
