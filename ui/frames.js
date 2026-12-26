/* The frame-time graph of the Results page: one flight, or two laid over each other zone by zone.
   Plain canvas without a library. app.js reads the frames, makes a graph and puts its `element` into the page. */
window.MeridianFrames = (() => {
  "use strict";

  const LEFT = 48; // space for the labels, in CSS pixels
  const RIGHT = 10;
  const TOP = 24;
  const BOTTOM = 22;
  const TIP_WIDTH = 236; // as in styles.css
  const SHORTEST = 0.1; // seconds that the closest zoom shows
  const EASE_MS = 70; // time constant of zooming, jumping and rescaling
  const ZOOM_SPEED = 0.0022;
  const DOTS_FROM = 7; // pixels between two frames from which each one gets a dot
  // Grid lines in the order in which they get their place.
  const FPS_LINES = [60, 30, 120, 15, 240, 10, 5, 2, 1];

  const clamp = (value, low, high) => Math.min(high, Math.max(low, value));

  /** First position in the ascending `list` whose value is not below `value`. */
  function firstFrom(list, value, count = list.length) {
    let low = 0;
    let high = count;
    while (low < high) {
      const middle = (low + high) >> 1;
      if (list[middle] < value) low = middle + 1;
      else high = middle;
    }
    return low;
  }

  /** Largest-Triangle-Three-Buckets: writes the positions of the points in [from, to) that keep the shape of the line
      into `out`, one for each `stride` points, and returns how many there are. */
  function lttb(x, y, from, to, stride, out) {
    let kept = 0;
    if (to <= from) return 0;
    if (stride <= 1 || to - from <= 2) {
      for (let at = from; at < to; at++) out[kept++] = at;
      return kept;
    }
    const end = to - 1; // the last point always stays, like the first
    let last = from;
    out[kept++] = from;
    for (let start = from + 1; start < end; start += stride) {
      const stop = Math.min(start + stride, end);
      const nextStop = stop < end ? Math.min(stop + stride, end) : to;
      let meanX = 0;
      let meanY = 0;
      for (let at = stop; at < nextStop; at++) { meanX += x[at]; meanY += y[at]; }
      meanX /= nextStop - stop;
      meanY /= nextStop - stop;
      const lastX = x[last];
      const lastY = y[last];
      let best = -1;
      let pick = start;
      for (let at = start; at < stop; at++) {
        const area = Math.abs((lastX - meanX) * (y[at] - lastY) - (lastX - x[at]) * (meanY - lastY));
        if (area > best) { best = area; pick = at; }
      }
      out[kept++] = pick;
      last = pick;
    }
    out[kept++] = end;
    return kept;
  }

  /** The next round step (1, 2 or 5 times a power of ten) that is not smaller. */
  function roundStep(least) {
    const power = 10 ** Math.floor(Math.log10(least));
    return [1, 2, 5, 10].map((step) => step * power).find((step) => step >= least * 0.999) || 10 * power;
  }

  function node(tag, className, text) {
    const made = document.createElement(tag);
    if (className) made.className = className;
    if (text !== undefined) made.textContent = text;
    return made;
  }

  function button(className, text, onclick) {
    const made = node("button", className, text);
    made.type = "button";
    made.onclick = onclick;
    return made;
  }

  /** `runs`: [{ letter, name }], one or two. `zones`: [{ label, runs: [{ seconds, at, ms }] }] with one entry for each run:
      `at` is the second at which each frame began, `ms` its time. */
  class FrameGraph {
    constructor({ runs, zones }) {
      this.runs = runs;
      this.paired = runs.length > 1;
      this.shown = runs.map(() => true);
      this.zones = this.place(zones);
      this.typical = runs.map((_, run) => this.usualTop(run));
      this.view = { from: 0, to: this.total };
      this.goal = { from: 0, to: this.total };
      this.top = 0; // ms at the upper edge; 0 before the first picture
      this.pointer = null; // the cursor's x on the canvas
      this.drag = null;
      this.raf = 0;
      this.lastTick = 0;
      this.lastZoom = 0;
      this.stale = true; // the lines have to be drawn again
      this.resized = true;
      this.labelWidths = new Map();
      this.tick = this.tick.bind(this);
      this.onResize = () => { this.resized = true; this.request(); };
      this.build();
      this.listen();
    }

    /** Lays the zones end to end. Each run's part of a zone is stretched to the whole zone, so that the same x is the same
        place on the track, however many frames a run has. */
    place(zones) {
      let offset = 0;
      const placed = zones.map((zone) => {
        const width = Math.max(...zone.runs.map((run) => run.seconds));
        const series = zone.runs.map((run) => {
          const count = Math.min(run.at.length, run.ms.length);
          const x = new Float64Array(count);
          for (let at = 0; at < count; at++) x[at] = offset + clamp(run.at[at] / run.seconds, 0, 1) * width;
          return { x, y: Float32Array.from(run.ms.slice(0, count)), picked: new Int32Array(64), kept: 0 };
        });
        const made = { label: zone.label, from: offset, to: offset + width, series };
        offset += width;
        return made;
      });
      this.total = offset;
      return placed;
    }

    /** The frame time that 99% of a run's frames stay under: the scale follows it and not the slowest frame. */
    usualTop(run) {
      const parts = this.zones.map((zone) => zone.series[run].y);
      const all = new Float32Array(parts.reduce((sum, part) => sum + part.length, 0));
      let at = 0;
      for (const part of parts) { all.set(part, at); at += part.length; }
      all.sort();
      return all.length ? all[Math.ceil(all.length * 0.99) - 1] : 1;
    }

    build() {
      this.element = node("div", "frames-graph");
      const bar = node("div", "frames-bar");
      this.pills = [{ button: button("frames-pill", "Whole flight", () => this.fit(null)), from: 0, to: this.total },
        ...this.zones.map((zone) => ({ button: button("frames-pill", zone.label, () => this.fit(zone)), from: zone.from, to: zone.to }))];
      const pills = node("div", "frames-pills");
      pills.setAttribute("role", "group");
      pills.setAttribute("aria-label", "Zones");
      pills.append(...this.pills.map((pill) => pill.button));
      bar.append(pills);
      if (this.paired) bar.append(this.buildToggle());

      this.plot = node("div", "frames-plot");
      this.plot.tabIndex = 0;
      this.plot.setAttribute("role", "group");
      this.plot.setAttribute("aria-label", `Frame times of ${this.runs.map((run) => run.name).join(" and ")}. Arrow keys move, plus and minus zoom, Home shows the whole flight.`);
      this.base = node("canvas", "frames-canvas");
      this.cover = node("canvas", "frames-canvas"); // crosshair only, so that moving the cursor never redraws the lines
      this.tip = this.buildTip();
      this.plot.append(this.base, this.cover, this.tip.box);
      this.probe = node("span");
      this.probe.hidden = true;
      this.element.append(bar, this.plot, this.probe, node("p", "frames-help", "Scroll to zoom, drag to move, double-click for the whole flight."));
    }

    buildToggle() {
      const toggle = node("div", "frames-toggle");
      toggle.setAttribute("role", "group");
      toggle.setAttribute("aria-label", "Shown runs");
      const choices = [[[true, false], this.runs[0]], [[true, true], null], [[false, true], this.runs[1]]];
      this.choices = choices.map(([shown, run]) => {
        const made = button("frames-choice", undefined, () => this.show(shown));
        if (run) {
          made.append(node("span", `frames-key frames-key-${run.letter.toLowerCase()}`), `${run.letter} `, node("span", "frames-choice-name", run.name));
          made.title = `Only ${run.letter}: ${run.name}`;
        } else made.textContent = "Both";
        return { button: made, shown };
      });
      toggle.append(...this.choices.map((choice) => choice.button));
      return toggle;
    }

    buildTip() {
      const box = node("div", "frames-tip");
      box.setAttribute("aria-hidden", "true");
      const zone = node("strong");
      const place = node("span", "frames-tip-place");
      const rows = this.runs.map((run) => {
        const row = node("div", "frames-tip-row");
        const ms = node("b");
        const fps = node("span");
        const key = node("span", `frames-key frames-key-${run.letter.toLowerCase()}`);
        row.append(key, node("span", "frames-tip-letter", this.paired ? run.letter : ""), ms, fps);
        return { row, ms, fps };
      });
      const delta = node("div", "frames-tip-delta");
      box.append(zone, place, ...rows.map((row) => row.row), delta);
      return { box, zone, place, rows, delta };
    }

    listen() {
      this.sizes = new ResizeObserver(this.onResize);
      this.sizes.observe(this.plot);
      // Moving the window to a screen with another scale does not always change the size in CSS pixels.
      window.addEventListener("resize", this.onResize);
      const area = this.cover;
      area.addEventListener("wheel", (event) => this.onWheel(event), { passive: false });
      area.addEventListener("dblclick", () => this.fit(null));
      area.addEventListener("pointerdown", (event) => {
        if (event.button !== 0) return;
        area.setPointerCapture(event.pointerId);
        this.startDrag(event.offsetX);
      });
      area.addEventListener("pointermove", (event) => {
        this.pointer = event.offsetX;
        if (this.drag) {
          const span = this.view.to - this.view.from;
          const from = clamp(this.drag.from - ((event.offsetX - this.drag.at) * span) / this.width, 0, this.total - span);
          this.view.from = this.goal.from = from;
          this.view.to = this.goal.to = from + span;
          this.stale = true;
        }
        this.request();
      });
      const stop = () => { this.drag = null; this.plot.classList.remove("dragging"); this.request(); };
      area.addEventListener("pointerup", stop);
      area.addEventListener("pointercancel", stop);
      area.addEventListener("pointerleave", () => { this.pointer = null; this.request(); });
      this.plot.addEventListener("keydown", (event) => this.onKey(event));
    }

    startDrag(at) {
      // The graph stops where it is and follows the hand from there.
      this.goal = { ...this.view };
      this.drag = { at, from: this.view.from };
      this.plot.classList.add("dragging");
    }

    onWheel(event) {
      if (this.drag) { event.preventDefault(); return; }
      const unit = event.deltaMode === 1 ? 16 : event.deltaMode === 2 ? 400 : 1;
      const sideways = event.shiftKey ? event.deltaY || event.deltaX : Math.abs(event.deltaX) > Math.abs(event.deltaY) ? event.deltaX : 0;
      const whole = this.goal.to - this.goal.from >= this.total * 0.9999;
      if (whole && (sideways || event.deltaY >= 0)) {
        // Nothing left to zoom out of: the wheel scrolls the page again, but not in the same turn of the wheel.
        if (performance.now() - this.lastZoom < 250) { this.lastZoom = performance.now(); event.preventDefault(); }
        return;
      }
      event.preventDefault();
      this.lastZoom = performance.now();
      if (sideways) this.move((sideways * unit * (this.goal.to - this.goal.from)) / this.width);
      else this.zoom(Math.exp(clamp(event.deltaY * unit, -240, 240) * ZOOM_SPEED), event.offsetX);
    }

    onKey(event) {
      const span = this.goal.to - this.goal.from;
      const middle = LEFT + this.width / 2;
      const actions = { ArrowLeft: () => this.move(-span * 0.15), ArrowRight: () => this.move(span * 0.15), "+": () => this.zoom(0.7, middle), "=": () => this.zoom(0.7, middle),
        "-": () => this.zoom(1 / 0.7, middle), Home: () => this.fit(null) };
      if (event.ctrlKey || event.altKey || event.metaKey || !actions[event.key]) return;
      event.preventDefault();
      actions[event.key]();
    }

    /** Zooms so that what is under `pointer` stays there, also halfway through the movement. */
    zoom(factor, pointer) {
      const part = clamp((pointer - LEFT) / this.width, 0, 1);
      const anchor = this.view.from + part * (this.view.to - this.view.from);
      const span = clamp((this.goal.to - this.goal.from) * factor, Math.min(SHORTEST, this.total), this.total);
      this.goTo(anchor - part * span, span);
    }

    move(by) { this.goTo(this.goal.from + by, this.goal.to - this.goal.from); }

    fit(zone) { this.goTo(zone ? zone.from : 0, zone ? zone.to - zone.from : this.total); }

    goTo(from, span) {
      const start = clamp(from, 0, this.total - span);
      this.goal = { from: start, to: start + span };
      this.request();
    }

    show(shown) {
      this.shown = shown;
      this.stale = true;
      this.request();
    }

    /** After the page put the graph back or the theme changed. */
    refresh() {
      this.colors = null;
      this.stale = true;
      this.resized = true;
      this.request();
    }

    destroy() {
      cancelAnimationFrame(this.raf);
      this.sizes.disconnect();
      window.removeEventListener("resize", this.onResize);
      this.destroyed = true;
    }

    /** Everything is drawn from here, once per screen frame at most. */
    request() {
      if (!this.raf && !this.destroyed) this.raf = requestAnimationFrame(this.tick);
    }

    tick(now) {
      this.raf = 0;
      if (!this.measure()) { this.lastTick = 0; return; }
      const passed = this.lastTick ? Math.min(now - this.lastTick, 50) : 16;
      const step = matchMedia("(prefers-reduced-motion: reduce)").matches ? 1 : 1 - Math.exp(-passed / EASE_MS);
      const moving = this.easeView(step);
      if (moving) this.stale = true;
      let scaling = false;
      if (this.stale) {
        this.stale = false;
        scaling = this.easeTop(this.sample(), step);
        this.paint();
        this.markButtons();
      }
      this.paintPointer();
      if (scaling) this.stale = true;
      if (moving || scaling) { this.lastTick = now; this.request(); } else this.lastTick = 0;
    }

    /** Fits both canvases to the element and the screen's scale. False while the graph is not in the page. */
    measure() {
      const scale = window.devicePixelRatio || 1;
      if (this.resized || scale !== this.scale) {
        const width = this.plot.clientWidth;
        const height = this.plot.clientHeight;
        if (width <= LEFT + RIGHT || height <= TOP + BOTTOM) return false;
        this.resized = false;
        this.scale = scale;
        this.full = width;
        this.tall = height;
        this.width = width - LEFT - RIGHT;
        this.height = height - TOP - BOTTOM;
        const [across, down] = [Math.round(width * scale), Math.round(height * scale)];
        for (const canvas of [this.base, this.cover]) {
          if (canvas.width !== across) canvas.width = across;
          if (canvas.height !== down) canvas.height = down;
        }
        this.stale = true;
      }
      if (!this.colors) this.readColors();
      return true;
    }

    readColors() {
      const color = (name) => { this.probe.style.color = `var(${name})`; return getComputedStyle(this.probe).color; };
      this.colors = { runs: this.runs.map((run) => color(`--frames-${run.letter.toLowerCase()}`)), text: color("--text"), muted: color("--muted"), grid: color("--frames-grid"), band: color("--frames-band") };
      this.font = `11px ${getComputedStyle(this.plot).fontFamily}`;
      this.labelWidths.clear();
    }

    easeView(step) {
      const { view, goal } = this;
      const span = goal.to - goal.from;
      if (view.from === goal.from && view.to === goal.to) return false;
      view.from += (goal.from - view.from) * step;
      view.to += (goal.to - view.to) * step;
      if (Math.abs(view.from - goal.from) + Math.abs(view.to - goal.to) < span * 0.0005) { view.from = goal.from; view.to = goal.to; }
      return true;
    }

    /** Moves the scale towards what the visible frames need. Frames above it get a mark at the upper edge. */
    easeTop(slowest, step) {
      const usual = Math.max(...this.typical.filter((_, run) => this.shown[run]));
      const goal = clamp(slowest * 1.12, usual * 1.25, usual * 3);
      if (!this.top) this.top = goal;
      this.top += (goal - this.top) * step;
      if (Math.abs(goal - this.top) < goal * 0.002) { this.top = goal; return false; }
      return true;
    }

    /** Picks the points to draw for the visible part of each zone and returns the slowest visible frame. */
    sample() {
      const { from, to } = this.view;
      const perPixel = (to - from) / this.width;
      let slowest = 0;
      for (const zone of this.zones) {
        const visible = zone.to > from && zone.from < to;
        const pixels = (Math.min(zone.to, to) - Math.max(zone.from, from)) / perPixel;
        zone.series.forEach((series, run) => {
          series.kept = 0;
          if (!visible || !this.shown[run]) return;
          const { x, y } = series;
          // One more on each side, so that the line runs on to the edge.
          let first = Math.max(0, firstFrom(x, from) - 1);
          let end = Math.min(x.length, firstFrom(x, to) + 1);
          // Fixed steps, counted from the start of the zone: the same frames stay picked while the graph moves.
          let stride = 1;
          while ((end - first) / (stride * 2) >= Math.max(pixels, 1)) stride *= 2;
          first = Math.floor(first / stride) * stride;
          end = Math.min(x.length, Math.floor((end - 2) / stride) * stride + stride + 2);
          const room = Math.ceil((end - first) / stride) + 2;
          if (series.picked.length < room) series.picked = new Int32Array(room * 2);
          series.kept = lttb(x, y, first, end, stride, series.picked);
          for (let at = 0; at < series.kept; at++) {
            const frame = series.picked[at];
            if (y[frame] > slowest && x[frame] >= from && x[frame] <= to) slowest = y[frame];
          }
        });
      }
      return slowest;
    }

    across(x) { return LEFT + ((x - this.view.from) / (this.view.to - this.view.from)) * this.width; }

    down(ms) { return TOP + (1 - ms / this.top) * this.height; }

    /** The middle of a whole pixel, so that a straight line is sharp at every screen scale. */
    sharp(at) { return (Math.round(at * this.scale - 0.5) + 0.5) / this.scale; }

    start(canvas) {
      const ctx = canvas.getContext("2d");
      ctx.setTransform(this.scale, 0, 0, this.scale, 0, 0);
      ctx.clearRect(0, 0, this.full, this.tall);
      ctx.font = this.font;
      return ctx;
    }

    paint() {
      const ctx = this.start(this.base);
      const bottom = TOP + this.height;
      const right = LEFT + this.width;
      const hair = Math.max(1, Math.floor(this.scale)) / this.scale;
      this.paintZones(ctx, right, bottom, hair);
      this.paintScale(ctx, right, hair);
      ctx.save();
      ctx.beginPath();
      ctx.rect(LEFT, TOP, this.width, this.height);
      ctx.clip();
      ctx.lineJoin = "round";
      this.runs.forEach((_, run) => { if (this.shown[run]) this.paintRun(ctx, run); });
      ctx.restore();
    }

    paintZones(ctx, right, bottom, hair) {
      this.zones.forEach((zone, index) => {
        const from = Math.max(LEFT, this.across(zone.from));
        const to = Math.min(right, this.across(zone.to));
        if (to <= from) return;
        if (index % 2 === 0) { ctx.fillStyle = this.colors.band; ctx.fillRect(from, TOP, to - from, this.height); }
        ctx.strokeStyle = this.colors.muted;
        ctx.lineWidth = hair;
        ctx.globalAlpha = 0.55;
        ctx.beginPath();
        // The end of a zone is the start of the next one.
        for (const edge of index === this.zones.length - 1 ? [zone.from, zone.to] : [zone.from]) {
          const at = this.across(edge);
          if (at < LEFT - 0.5 || at > right + 0.5) continue;
          ctx.moveTo(this.sharp(at), 6);
          ctx.lineTo(this.sharp(at), bottom);
        }
        ctx.stroke();
        ctx.globalAlpha = 1;
        ctx.fillStyle = this.colors.text;
        ctx.textAlign = "left";
        ctx.textBaseline = "middle";
        ctx.fillText(this.fitted(ctx, zone.label, to - from - 12), from + 6, 14);
        this.paintTimes(ctx, zone, from, to, bottom);
      });
    }

    /** The label, shortened to `room` pixels. Its number is the last thing to go. */
    fitted(ctx, label, room) {
      if (!this.labelWidths.has(label)) this.labelWidths.set(label, ctx.measureText(label).width);
      const width = this.labelWidths.get(label);
      if (width <= room) return label;
      const letters = Math.floor((label.length * room) / width) - 2;
      if (letters >= 5) return `${label.slice(0, letters).trimEnd()}\u2026`;
      return room >= 8 ? label.split(".")[0].slice(0, 2) : "";
    }

    /** Below the graph: seconds of the zone, or percent of it for two runs, whose zones may last differently long. */
    paintTimes(ctx, zone, from, to, bottom) {
      const units = this.paired ? 100 / (zone.to - zone.from) : 1;
      const perPixel = ((this.view.to - this.view.from) / this.width) * units;
      const step = roundStep(76 * perPixel);
      const digits = Math.max(0, -Math.floor(Math.log10(step) + 1e-9));
      ctx.fillStyle = this.colors.muted;
      ctx.textAlign = "center";
      const first = Math.ceil((Math.max(zone.from, this.view.from) - zone.from) * units / step - 1e-6);
      for (let count = first; ; count++) {
        const at = this.across(zone.from + (count * step) / units);
        if (at > to - 34) break;
        if (at >= from + 14 || count === 0) ctx.fillText(`${(count * step).toFixed(digits)}${this.paired ? "%" : " s"}`, Math.max(at, LEFT + 8), bottom + 12);
      }
    }

    paintScale(ctx, right, hair) {
      ctx.textAlign = "right";
      ctx.textBaseline = "middle";
      ctx.lineWidth = hair;
      const taken = [TOP + this.height];
      for (const fps of FPS_LINES) {
        const at = this.down(1000 / fps);
        if (at < TOP + 8 || taken.some((other) => Math.abs(other - at) < 24)) continue;
        taken.push(at);
        ctx.strokeStyle = this.colors.grid;
        ctx.beginPath();
        ctx.moveTo(LEFT, this.sharp(at));
        ctx.lineTo(right, this.sharp(at));
        ctx.stroke();
        ctx.fillStyle = this.colors.text;
        ctx.fillText(`${(1000 / fps).toFixed(1)}`, LEFT - 6, at - 5);
        ctx.fillStyle = this.colors.muted;
        ctx.fillText(`${fps} FPS`, LEFT - 6, at + 7);
      }
      ctx.fillStyle = this.colors.muted;
      ctx.fillText("ms", LEFT - 6, 14);
    }

    paintRun(ctx, run) {
      const color = this.colors.runs[run];
      ctx.strokeStyle = color;
      ctx.fillStyle = color;
      ctx.lineWidth = 1.25;
      ctx.globalAlpha = this.shown.every(Boolean) && this.paired ? 0.88 : 1;
      let marked = -Infinity;
      for (const zone of this.zones) {
        const { x, y, picked, kept } = zone.series[run];
        if (!kept) continue;
        ctx.beginPath();
        for (let at = 0; at < kept; at++) ctx.lineTo(this.across(x[picked[at]]), this.down(y[picked[at]]));
        ctx.stroke();
        const apart = kept > 1 ? (this.across(x[picked[kept - 1]]) - this.across(x[picked[0]])) / (kept - 1) : DOTS_FROM;
        if (apart >= DOTS_FROM) {
          ctx.beginPath();
          for (let at = 0; at < kept; at++) {
            const [left, high] = [this.across(x[picked[at]]), this.down(y[picked[at]])];
            ctx.moveTo(left + 2, high);
            ctx.arc(left, high, 2, 0, Math.PI * 2);
          }
          ctx.fill();
        }
        // Frames that are slower than the scale reaches.
        ctx.beginPath();
        for (let at = 0; at < kept; at++) {
          const left = this.across(x[picked[at]]);
          if (y[picked[at]] <= this.top || left - marked < 7) continue;
          marked = left;
          ctx.moveTo(left, TOP + 1);
          ctx.lineTo(left - 4, TOP + 8);
          ctx.lineTo(left + 4, TOP + 8);
        }
        ctx.fill();
      }
      ctx.globalAlpha = 1;
    }

    /** The drawn frame of a run that is closest to `x`, or null. */
    closest(series, x) {
      const { picked, kept } = series;
      let low = 0;
      let high = kept;
      while (low < high) {
        const middle = (low + high) >> 1;
        if (series.x[picked[middle]] < x) low = middle + 1;
        else high = middle;
      }
      const around = [low - 1, low].filter((at) => at >= 0 && at < kept).map((at) => picked[at]);
      if (!around.length) return null;
      return around.reduce((best, at) => (Math.abs(series.x[at] - x) < Math.abs(series.x[best] - x) ? at : best));
    }

    paintPointer() {
      const inside = this.pointer !== null && !this.drag && this.pointer >= LEFT && this.pointer <= LEFT + this.width;
      if (!inside && !this.pointed) return;
      const ctx = this.start(this.cover);
      this.pointed = inside;
      this.tip.box.classList.toggle("on", inside);
      if (!inside) return;
      const x = this.view.from + ((this.pointer - LEFT) / this.width) * (this.view.to - this.view.from);
      const zone = this.zones.find((one) => x <= one.to) || this.zones[this.zones.length - 1];
      ctx.strokeStyle = this.colors.text;
      ctx.globalAlpha = 0.6;
      ctx.lineWidth = Math.max(1, Math.floor(this.scale)) / this.scale;
      ctx.beginPath();
      ctx.moveTo(this.sharp(this.pointer), TOP);
      ctx.lineTo(this.sharp(this.pointer), TOP + this.height);
      ctx.stroke();
      ctx.globalAlpha = 1;
      const times = zone.series.map((series, run) => {
        const frame = this.shown[run] ? this.closest(series, x) : null;
        if (frame === null) return null;
        const left = this.across(series.x[frame]);
        if (left >= LEFT - 1 && left <= LEFT + this.width + 1) {
          ctx.beginPath();
          ctx.arc(left, Math.max(TOP, this.down(series.y[frame])), 4, 0, Math.PI * 2);
          ctx.fillStyle = this.colors.runs[run];
          ctx.fill();
        }
        return series.y[frame];
      });
      this.fillTip(zone, x, times);
    }

    fillTip(zone, x, times) {
      const { box, zone: title, place, rows, delta } = this.tip;
      const percent = ((x - zone.from) / (zone.to - zone.from)) * 100;
      title.textContent = zone.label;
      place.textContent = this.paired ? `${percent.toFixed(1)}% of the zone` : `${(x - zone.from).toFixed(2)} s, ${percent.toFixed(1)}% of the zone`;
      rows.forEach(({ row, ms, fps }, run) => {
        const time = times[run];
        row.hidden = time === null;
        if (time === null) return;
        ms.textContent = `${time.toFixed(2)} ms`;
        fps.textContent = `${(1000 / time).toFixed(1)} FPS`;
      });
      const [a, b] = times;
      const both = this.paired && a !== null && b !== null;
      delta.hidden = !both;
      if (both) {
        const apart = b - a;
        const sign = apart > 0 ? "+" : "";
        delta.textContent = `B vs A: ${sign}${apart.toFixed(2)} ms (${sign}${((apart / a) * 100).toFixed(1)}%)`;
        delta.className = `frames-tip-delta ${Math.abs(apart) < 0.005 ? "" : apart < 0 ? "better" : "worse"}`;
      }
      const left = this.pointer + 14 + TIP_WIDTH > this.full ? this.pointer - 14 - TIP_WIDTH : this.pointer + 14;
      box.style.transform = `translate3d(${Math.round(Math.max(0, left))}px, ${TOP + 8}px, 0)`;
    }

    markButtons() {
      const { from, to } = this.goal;
      const near = this.total * 1e-6;
      for (const pill of this.pills) this.press(pill.button, Math.abs(pill.from - from) < near && Math.abs(pill.to - to) < near);
      for (const choice of this.choices || []) this.press(choice.button, choice.shown.every((on, run) => on === this.shown[run]));
    }

    press(target, on) {
      if (target.getAttribute("aria-pressed") !== String(on)) target.setAttribute("aria-pressed", String(on));
    }
  }

  return { FrameGraph, lttb };
})();
