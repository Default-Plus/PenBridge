(() => {
  "use strict";

  // PenBridge v1 protocol constants (must match host-core/src/protocol.rs)
  const PACKET_MAGIC = 0x5042; // "PB"
  const PROTOCOL_VERSION = 1;
  const INPUT_PACKET_SIZE = 32;

  const VIDEO_MAGIC = 0x5056; // "PV"
  const VIDEO_HEADER_SIZE = 16;
  const VIDEO_MSG_CONFIG = 1;
  const VIDEO_MSG_FRAME = 2;
  const VIDEO_FLAG_KEYFRAME = 0x01;

  const EV_HOVER_ENTER = 1;
  const EV_HOVER_MOVE = 2;
  const EV_HOVER_EXIT = 3;
  const EV_PEN_DOWN = 4;
  const EV_PEN_MOVE = 5;
  const EV_PEN_UP = 6;
  const EV_PEN_CANCEL = 7;
  const EV_SWITCH_MONITOR = 8;
  const EV_SHORTCUT = 9;
  const EV_PAN_START = 10;
  const EV_PAN_MOVE = 11;
  const EV_PAN_END = 12;
  const EV_ZOOM = 13;

  const BTN_BARREL = 0x0001;
  const BTN_ERASER = 0x0004;
  const MONITOR_SWITCH_NEXT = 0xffff;
  const SHORTCUT_UNDO = 1;
  const SHORTCUT_REDO = 2;

  // DOM elements
  const stage = document.getElementById("stage");
  const videoEl = document.getElementById("videoEl");
  const canvasEl = document.getElementById("canvasEl");
  const inputLayer = document.getElementById("inputLayer");
  const hoverRing = document.getElementById("hoverRing");
  const hud = document.getElementById("hud");
  const statusDot = document.getElementById("statusDot");
  const statusText = document.getElementById("statusText");
  const overlay = document.getElementById("overlay");
  const overlayStatus = document.getElementById("overlayStatus");
  const tapStartBtn = document.getElementById("tapStartBtn");
  const btnMonitor = document.getElementById("btnMonitor");
  const btnUndo = document.getElementById("btnUndo");
  const btnRedo = document.getElementById("btnRedo");
  const btnTouch = document.getElementById("btnTouch");
  const btnFull = document.getElementById("btnFull");
  const btnCollapse = document.getElementById("btnCollapse");
  const toastEl = document.getElementById("toast");

  const ctx2d = canvasEl.getContext("2d", { alpha: false, desynchronized: true });

  // Runtime state
  let inputWs = null;
  let videoWs = null;
  let videoWidth = 1920;
  let videoHeight = 1080;
  let streamFps = 60;
  let monitorIdx = 0;
  let monitorCount = 1;
  let fingerMode = "pan"; // "pan" | "off" | "draw"
  let activeDecoderName = "Init";
  let videoBounds = { left: 0, top: 0, width: window.innerWidth, height: window.innerHeight };

  let decodedFrames = 0;
  let liveFps = 0;
  let hasFirstFrame = false;
  let toastTimer = null;

  function showToast(msg) {
    toastEl.textContent = msg;
    toastEl.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => toastEl.classList.remove("show"), 1600);
  }

  function updateStatusBadge() {
    const inputOk = inputWs && inputWs.readyState === WebSocket.OPEN;
    const videoOk = videoWs && videoWs.readyState === WebSocket.OPEN;
    if (videoOk && inputOk && hasFirstFrame) {
      statusDot.className = "dot live";
      statusText.textContent = `${activeDecoderName} · ${liveFps}fps`;
    } else if (videoOk || inputOk) {
      statusDot.className = "dot";
      statusText.textContent = hasFirstFrame ? `${activeDecoderName} · ${liveFps}fps` : "Waiting for frame...";
    } else {
      statusDot.className = "dot err";
      statusText.textContent = "Reconnecting...";
    }
    btnMonitor.textContent = monitorCount > 1 ? `M${monitorIdx + 1}/${monitorCount} ⇄` : `M${monitorIdx + 1} ⇄`;
  }

  setInterval(() => {
    liveFps = decodedFrames;
    decodedFrames = 0;
    updateStatusBadge();
  }, 1000);

  function layoutVideoBounds() {
    const vw = stage.clientWidth || window.innerWidth;
    const vh = stage.clientHeight || window.innerHeight;
    const srcAspect = videoWidth / Math.max(1, videoHeight);
    const dstAspect = vw / Math.max(1, vh);

    let drawW, drawH;
    if (dstAspect > srcAspect) {
      drawH = vh;
      drawW = Math.round(vh * srcAspect);
    } else {
      drawW = vw;
      drawH = Math.round(vw / srcAspect);
    }
    const left = Math.floor((vw - drawW) / 2);
    const top = Math.floor((vh - drawH) / 2);
    videoBounds = { left, top, width: drawW, height: drawH };

    for (const el of [videoEl, canvasEl]) {
      el.style.left = `${left}px`;
      el.style.top = `${top}px`;
      el.style.width = `${drawW}px`;
      el.style.height = `${drawH}px`;
    }
  }

  window.addEventListener("resize", layoutVideoBounds);
  window.addEventListener("orientationchange", () => setTimeout(layoutVideoBounds, 120));
  layoutVideoBounds();

  // =========================================================================
  // H.264 Annex-B parser & AVCC / Codec string helpers
  // =========================================================================
  function splitAnnexBNalus(data) {
    const nalus = [];
    const len = data.length;
    let i = 0;
    let naluStart = -1;

    while (i + 2 < len) {
      let scLen = 0;
      if (data[i] === 0 && data[i + 1] === 0) {
        if (data[i + 2] === 1) {
          scLen = 3;
        } else if (i + 3 < len && data[i + 2] === 0 && data[i + 3] === 1) {
          scLen = 4;
        }
      }
      if (scLen > 0) {
        if (naluStart >= 0 && i > naluStart) {
          nalus.push(data.subarray(naluStart, i));
        }
        i += scLen;
        naluStart = i;
      } else {
        i++;
      }
    }
    if (naluStart >= 0 && naluStart < len) {
      nalus.push(data.subarray(naluStart, len));
    }
    return nalus;
  }

  function buildAvcC(sps, pps) {
    const out = new Uint8Array(11 + sps.length + pps.length);
    let o = 0;
    out[o++] = 1; // configurationVersion
    out[o++] = sps[1]; // AVCProfileIndication
    out[o++] = sps[2]; // profile_compatibility
    out[o++] = sps[3]; // AVCLevelIndication
    out[o++] = 0xff; // 4-byte NAL length size
    out[o++] = 0xe1; // 1 SPS
    out[o++] = (sps.length >> 8) & 0xff;
    out[o++] = sps.length & 0xff;
    out.set(sps, o);
    o += sps.length;
    out[o++] = 1; // 1 PPS
    out[o++] = (pps.length >> 8) & 0xff;
    out[o++] = pps.length & 0xff;
    out.set(pps, o);
    return out;
  }

  function hex2(b) {
    return b.toString(16).padStart(2, "0").toUpperCase();
  }

  function codecStringFromSps(sps) {
    return `avc1.${hex2(sps[1])}${hex2(sps[2])}${hex2(sps[3])}`;
  }

  function packAvccSample(vclNalus) {
    let total = 0;
    for (const n of vclNalus) total += 4 + n.length;
    const out = new Uint8Array(total);
    let o = 0;
    for (const n of vclNalus) {
      const l = n.length;
      out[o++] = (l >>> 24) & 0xff;
      out[o++] = (l >>> 16) & 0xff;
      out[o++] = (l >>> 8) & 0xff;
      out[o++] = l & 0xff;
      out.set(n, o);
      o += l;
    }
    return out;
  }

  // =========================================================================
  // Tier 1: WebCodecs VideoDecoder (10-20ms, up to 120Hz in SecureContext)
  // =========================================================================
  class WebCodecsPlayer {
    constructor() {
      this.decoder = null;
      this.sps = null;
      this.pps = null;
      this.configured = false;
      this.waitingKey = true;
      this.pendingFrame = null;
      this.rafScheduled = false;
      activeDecoderName = "WebCodecs";
      canvasEl.classList.add("active");
      videoEl.classList.remove("active");
    }

    reset() {
      if (this.pendingFrame) {
        this.pendingFrame.close();
        this.pendingFrame = null;
      }
      if (this.decoder) {
        try { this.decoder.close(); } catch (_) {}
        this.decoder = null;
      }
      this.sps = null;
      this.pps = null;
      this.configured = false;
      this.waitingKey = true;
    }

    onConfig(w, h) {
      canvasEl.width = w;
      canvasEl.height = h;
      this.reset();
    }

    _ensureConfigured() {
      if (!this.sps || !this.pps) return false;
      if (this.configured && this.decoder && this.decoder.state === "configured") return true;

      if (this.decoder) {
        try { this.decoder.close(); } catch (_) {}
      }

      const avcC = buildAvcC(this.sps, this.pps);
      const codec = codecStringFromSps(this.sps);

      this.decoder = new VideoDecoder({
        output: (frame) => {
          if (this.pendingFrame) {
            this.pendingFrame.close();
          }
          this.pendingFrame = frame;
          if (!this.rafScheduled) {
            this.rafScheduled = true;
            requestAnimationFrame(() => this._renderLatest());
          }
        },
        error: (err) => {
          console.warn("[PenBridge] WebCodecs error:", err);
          this.configured = false;
          this.waitingKey = true;
        },
      });

      this.decoder.configure({
        codec,
        description: avcC,
        codedWidth: videoWidth,
        codedHeight: videoHeight,
        hardwareAcceleration: "prefer-hardware",
        optimizeForLatency: true,
      });

      this.configured = true;
      this.waitingKey = true;
      return true;
    }

    _renderLatest() {
      this.rafScheduled = false;
      const frame = this.pendingFrame;
      if (!frame) return;
      this.pendingFrame = null;

      if (canvasEl.width !== frame.displayWidth || canvasEl.height !== frame.displayHeight) {
        canvasEl.width = frame.displayWidth;
        canvasEl.height = frame.displayHeight;
      }
      ctx2d.drawImage(frame, 0, 0, canvasEl.width, canvasEl.height);
      frame.close();

      decodedFrames++;
      if (!hasFirstFrame) {
        hasFirstFrame = true;
        overlay.classList.add("hidden");
        updateStatusBadge();
      }
    }

    onFrame(annexB, ptsUs, isKeyHint) {
      const nalus = splitAnnexBNalus(annexB);
      const vcl = [];
      let isKey = isKeyHint;

      for (const n of nalus) {
        const t = n[0] & 0x1f;
        if (t === 7) {
          if (!this.sps || !arraysEqual(this.sps, n)) {
            this.sps = n.slice();
            this.configured = false;
          }
        } else if (t === 8) {
          if (!this.pps || !arraysEqual(this.pps, n)) {
            this.pps = n.slice();
            this.configured = false;
          }
        } else if (t === 5) {
          isKey = true;
          vcl.push(n);
        } else if (t === 1) {
          vcl.push(n);
        }
      }

      if (vcl.length === 0) return;
      if (!this._ensureConfigured()) return;
      if (this.waitingKey && !isKey) return;
      if (this.decoder.decodeQueueSize > 4 && !isKey) return;

      const avcc = packAvccSample(vcl);
      try {
        this.decoder.decode(
          new EncodedVideoChunk({
            type: isKey ? "key" : "delta",
            timestamp: ptsUs,
            data: avcc,
          })
        );
        this.waitingKey = false;
      } catch (e) {
        console.warn("[PenBridge] decode failed:", e);
        this.waitingKey = true;
      }
    }
  }

  // =========================================================================
  // Tier 2: ManagedMediaSource / MediaSource fMP4 (Works on plain HTTP iPad Safari!)
  // =========================================================================
  function concatBytes(...parts) {
    let total = 0;
    for (const p of parts) total += p.length;
    const out = new Uint8Array(total);
    let o = 0;
    for (const p of parts) {
      out.set(p, o);
      o += p.length;
    }
    return out;
  }

  function mp4Box(type, ...payloads) {
    let size = 8;
    for (const p of payloads) size += p.length;
    const out = new Uint8Array(size);
    const dv = new DataView(out.buffer);
    dv.setUint32(0, size, false);
    out[4] = type.charCodeAt(0);
    out[5] = type.charCodeAt(1);
    out[6] = type.charCodeAt(2);
    out[7] = type.charCodeAt(3);
    let o = 8;
    for (const p of payloads) {
      out.set(p, o);
      o += p.length;
    }
    return out;
  }

  function fullBox(type, version, flags, ...payloads) {
    const hdr = new Uint8Array(4);
    hdr[0] = version & 0xff;
    hdr[1] = (flags >>> 16) & 0xff;
    hdr[2] = (flags >>> 8) & 0xff;
    hdr[3] = flags & 0xff;
    return mp4Box(type, hdr, ...payloads);
  }

  function u32be(v) {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setUint32(0, v >>> 0, false);
    return b;
  }

  function buildInitSegment(width, height, fps, sps, pps) {
    const timescale = 90000;
    const defaultDur = Math.max(375, Math.round(timescale / Math.max(15, fps)));

    const ftyp = mp4Box(
      "ftyp",
      new TextEncoder().encode("isom"),
      u32be(512),
      new TextEncoder().encode("isomiso2avc1mp41")
    );

    // mvhd (v0)
    const mvhdBody = new Uint8Array(96);
    const mvhdDv = new DataView(mvhdBody.buffer);
    mvhdDv.setUint32(8, timescale, false);
    mvhdDv.setUint32(16, 0x00010000, false); // rate 1.0
    mvhdDv.setUint16(20, 0x0100, false); // volume 1.0
    mvhdDv.setUint32(32, 0x00010000, false); // matrix
    mvhdDv.setUint32(48, 0x00010000, false);
    mvhdDv.setUint32(64, 0x40000000, false);
    mvhdDv.setUint32(92, 2, false); // next_track_ID
    const mvhd = fullBox("mvhd", 0, 0, mvhdBody);

    // tkhd (v0, flags=3)
    const tkhdBody = new Uint8Array(80);
    const tkhdDv = new DataView(tkhdBody.buffer);
    tkhdDv.setUint32(8, 1, false); // track_ID
    tkhdDv.setUint32(36, 0x00010000, false); // matrix
    tkhdDv.setUint32(52, 0x00010000, false);
    tkhdDv.setUint32(68, 0x40000000, false);
    tkhdDv.setUint32(72, (width << 16) >>> 0, false);
    tkhdDv.setUint32(76, (height << 16) >>> 0, false);
    const tkhd = fullBox("tkhd", 0, 3, tkhdBody);

    // mdhd (v0)
    const mdhdBody = new Uint8Array(20);
    const mdhdDv = new DataView(mdhdBody.buffer);
    mdhdDv.setUint32(8, timescale, false);
    mdhdDv.setUint16(16, 0x55c4, false); // undetermined lang
    const mdhd = fullBox("mdhd", 0, 0, mdhdBody);

    // hdlr
    const hdlrName = new TextEncoder().encode("VideoHandler\0");
    const hdlrBody = new Uint8Array(20 + hdlrName.length);
    hdlrBody.set(new TextEncoder().encode("vide"), 4);
    hdlrBody.set(hdlrName, 20);
    const hdlr = fullBox("hdlr", 0, 0, hdlrBody);

    // vmhd
    const vmhd = fullBox("vmhd", 0, 1, new Uint8Array(8));

    // dinf -> dref -> url
    const urlBox = fullBox("url ", 0, 1);
    const dref = fullBox("dref", 0, 0, u32be(1), urlBox);
    const dinf = mp4Box("dinf", dref);

    // stsd -> avc1 -> avcC
    const avcC = mp4Box("avcC", buildAvcC(sps, pps));
    const avc1Hdr = new Uint8Array(78);
    const avc1Dv = new DataView(avc1Hdr.buffer);
    avc1Dv.setUint16(6, 1, false); // data_reference_index
    avc1Dv.setUint16(24, width, false);
    avc1Dv.setUint16(26, height, false);
    avc1Dv.setUint32(28, 0x00480000, false); // horizresolution 72dpi
    avc1Dv.setUint32(32, 0x00480000, false); // vertresolution 72dpi
    avc1Dv.setUint16(40, 1, false); // frame_count
    avc1Dv.setUint16(74, 0x0018, false); // depth
    avc1Dv.setInt16(76, -1, false); // pre_defined
    const avc1 = mp4Box("avc1", avc1Hdr, avcC);
    const stsd = fullBox("stsd", 0, 0, u32be(1), avc1);

    const stts = fullBox("stts", 0, 0, u32be(0));
    const stsc = fullBox("stsc", 0, 0, u32be(0));
    const stsz = fullBox("stsz", 0, 0, u32be(0), u32be(0));
    const stco = fullBox("stco", 0, 0, u32be(0));
    const stbl = mp4Box("stbl", stsd, stts, stsc, stsz, stco);

    const minf = mp4Box("minf", vmhd, dinf, stbl);
    const mdia = mp4Box("mdia", mdhd, hdlr, minf);
    const trak = mp4Box("trak", tkhd, mdia);

    // mvex -> trex
    const trexBody = new Uint8Array(20);
    const trexDv = new DataView(trexBody.buffer);
    trexDv.setUint32(0, 1, false); // track_ID
    trexDv.setUint32(4, 1, false); // default_sample_description_index
    trexDv.setUint32(8, defaultDur, false);
    trexDv.setUint32(12, 0, false);
    trexDv.setUint32(16, 0x00010000, false);
    const mvex = mp4Box("mvex", fullBox("trex", 0, 0, trexBody));

    const moov = mp4Box("moov", mvhd, trak, mvex);
    return concatBytes(ftyp, moov);
  }

  function buildMediaSegment(seqNum, decodeTimeTicks, durationTicks, avccSample, isKey) {
    const mfhd = fullBox("mfhd", 0, 0, u32be(seqNum));
    const tfhd = fullBox("tfhd", 0, 0x020000, u32be(1)); // default-base-is-moof

    const tfdtBody = new Uint8Array(8);
    const tfdtDv = new DataView(tfdtBody.buffer);
    const hi = Math.floor(decodeTimeTicks / 0x100000000);
    const lo = decodeTimeTicks >>> 0;
    tfdtDv.setUint32(0, hi >>> 0, false);
    tfdtDv.setUint32(4, lo, false);
    const tfdt = fullBox("tfdt", 1, 0, tfdtBody);

    // trun flags: 0x000701 = data-offset + sample-duration + sample-size + sample-flags
    const trunBody = new Uint8Array(20);
    const trunDv = new DataView(trunBody.buffer);
    trunDv.setUint32(0, 1, false); // sample_count = 1
    trunDv.setInt32(4, 0, false); // data_offset patched below
    trunDv.setUint32(8, durationTicks >>> 0, false);
    trunDv.setUint32(12, avccSample.length >>> 0, false);
    trunDv.setUint32(16, isKey ? 0x02000000 : 0x01010000, false);
    const trun = fullBox("trun", 0, 0x000701, trunBody);

    const traf = mp4Box("traf", tfhd, tfdt, trun);
    const moof = mp4Box("moof", mfhd, traf);

    // Patch trun data_offset = moof.length + 8 (mdat header)
    const trunOffsetInMoof = moof.length - trun.length;
    const moofDv = new DataView(moof.buffer);
    moofDv.setInt32(trunOffsetInMoof + 16, moof.length + 8, false);

    const mdat = mp4Box("mdat", avccSample);
    return concatBytes(moof, mdat);
  }

  class Fmp4MsePlayer {
    constructor() {
      this.ms = null;
      this.sb = null;
      this.objectUrl = null;
      this.sps = null;
      this.pps = null;
      this.initialized = false;
      this.waitingKey = true;
      this.queue = [];
      this.seq = 1;
      this.basePtsUs = null;
      this.decodeTicks = 0;
      this.lastPtsUs = null;
      this.isManaged = typeof window.ManagedMediaSource === "function";
      activeDecoderName = this.isManaged ? "Safari H.264" : "MSE H.264";
      videoEl.classList.add("active");
      canvasEl.classList.remove("active");
    }

    reset() {
      this.queue = [];
      this.sps = null;
      this.pps = null;
      this.initialized = false;
      this.waitingKey = true;
      this.seq = 1;
      this.basePtsUs = null;
      this.decodeTicks = 0;
      this.lastPtsUs = null;
      this.sb = null;
      if (this.objectUrl) {
        URL.revokeObjectURL(this.objectUrl);
        this.objectUrl = null;
      }
      videoEl.removeAttribute("src");
      try { videoEl.load(); } catch (_) {}
      this.ms = null;
    }

    onConfig() {
      this.reset();
    }

    _initMediaSource() {
      if (!this.sps || !this.pps || this.initialized) return;
      const Ctor = window.ManagedMediaSource || window.MediaSource;
      if (!Ctor) {
        overlayStatus.textContent = "This browser does not support H.264 MSE/WebCodecs.";
        return;
      }

      const codec = codecStringFromSps(this.sps);
      const mime = `video/mp4; codecs="${codec}"`;
      if (Ctor.isTypeSupported && !Ctor.isTypeSupported(mime)) {
        overlayStatus.textContent = `Unsupported codec: ${mime}`;
        return;
      }

      this.initialized = true;
      this.ms = new Ctor();
      // CRITICAL for iPadOS 17+ ManagedMediaSource: must set disableRemotePlayback = true
      videoEl.disableRemotePlayback = true;
      videoEl.muted = true;
      videoEl.playsInline = true;
      videoEl.autoplay = true;

      this.ms.addEventListener("sourceopen", () => {
        if (!this.ms || this.ms.readyState !== "open") return;
        try {
          this.sb = this.ms.addSourceBuffer(mime);
          this.sb.mode = "segments";
          this.sb.addEventListener("updateend", () => this._onUpdateEnd());
          const initSeg = buildInitSegment(videoWidth, videoHeight, streamFps, this.sps, this.pps);
          this.queue.unshift(initSeg);
          this._pump();
        } catch (e) {
          console.warn("[PenBridge] MSE addSourceBuffer failed:", e);
          this.reset();
        }
      });

      this.objectUrl = URL.createObjectURL(this.ms);
      videoEl.src = this.objectUrl;
      this._tryPlay();
    }

    _tryPlay() {
      const p = videoEl.play();
      if (p && typeof p.catch === "function") {
        p.then(() => {
          tapStartBtn.style.display = "none";
        }).catch(() => {
          tapStartBtn.style.display = "inline-block";
        });
      }
    }

    _pump() {
      if (!this.sb || this.sb.updating || this.queue.length === 0) return;
      if (!this.ms || this.ms.readyState !== "open") return;

      // Batch all queued fMP4 segments into a single appendBuffer() IPC call so 60-120fps
      // streams never back up or drop P-frames.
      const batch = this.queue.length === 1 ? this.queue[0] : concatBytes(...this.queue);
      this.queue.length = 0;

      try {
        this.sb.appendBuffer(batch);
      } catch (e) {
        if (e.name === "QuotaExceededError") {
          this._trimBuffer(true);
        } else {
          console.warn("[PenBridge] appendBuffer error:", e);
          this.reset();
        }
      }
    }

    _trimBuffer(aggressive) {
      if (!this.sb || this.sb.updating || videoEl.buffered.length === 0) return;
      const start = videoEl.buffered.start(0);
      const end = videoEl.buffered.end(videoEl.buffered.length - 1);
      const keep = aggressive ? 1.0 : 3.0;
      if (end - start > (aggressive ? 2.0 : 12.0)) {
        try {
          this.sb.remove(start, Math.max(start, end - keep));
        } catch (_) {}
      }
    }

    _onUpdateEnd() {
      if (videoEl.buffered.length > 0) {
        const end = videoEl.buffered.end(videoEl.buffered.length - 1);
        const lag = end - videoEl.currentTime;

        // Avoid frequent hard seeks (which flush the hardware H.264 decoder and cause stutter).
        // Use smooth playbackRate catch-up for normal jitter; hard-seek only on initial start or >0.65s stall.
        if (videoEl.currentTime === 0 || lag > 0.65) {
          try {
            videoEl.currentTime = Math.max(0, end - 0.03);
            videoEl.playbackRate = 1.0;
          } catch (_) {}
        } else if (lag > 0.22) {
          videoEl.playbackRate = 1.25;
        } else if (lag > 0.09) {
          videoEl.playbackRate = 1.08;
        } else if (videoEl.playbackRate !== 1.0) {
          videoEl.playbackRate = 1.0;
        }

        if (videoEl.paused) {
          this._tryPlay();
        }
        if (!hasFirstFrame && end > 0) {
          hasFirstFrame = true;
          overlay.classList.add("hidden");
          updateStatusBadge();
        }
        if (this.queue.length === 0) {
          this._trimBuffer(false);
        }
      }
      this._pump();
    }

    onFrame(annexB, ptsUs, isKeyHint) {
      const nalus = splitAnnexBNalus(annexB);
      const vcl = [];
      let isKey = isKeyHint;

      for (const n of nalus) {
        const t = n[0] & 0x1f;
        if (t === 7) {
          if (!this.sps || !arraysEqual(this.sps, n)) {
            this.sps = n.slice();
            if (this.initialized) this.reset();
          }
        } else if (t === 8) {
          if (!this.pps || !arraysEqual(this.pps, n)) {
            this.pps = n.slice();
            if (this.initialized) this.reset();
          }
        } else if (t === 5) {
          isKey = true;
          vcl.push(n);
        } else if (t === 1) {
          vcl.push(n);
        }
      }

      if (vcl.length === 0) return;
      if (!this.sps || !this.pps) return;
      if (!this.initialized) this._initMediaSource();
      if (this.waitingKey && !isKey) return;

      // Keep fMP4 timeline contiguous and close to real cadence without 500ms static-frame jumps.
      const minTicks = Math.max(750, Math.round(90000 / Math.max(15, streamFps)));
      const maxTicks = 4500; // 50ms cap prevents static-screen heartbeats from creating playback stalls
      let durTicks = minTicks;
      if (this.lastPtsUs !== null && ptsUs > this.lastPtsUs) {
        const rawTicks = Math.round(((ptsUs - this.lastPtsUs) * 90000) / 1_000_000);
        durTicks = Math.max(minTicks, Math.min(maxTicks, rawTicks));
      }
      this.lastPtsUs = ptsUs;

      const avcc = packAvccSample(vcl);
      const seg = buildMediaSegment(this.seq++, this.decodeTicks, durTicks, avcc, isKey);
      this.decodeTicks += durTicks;
      this.waitingKey = false;
      decodedFrames++;

      // Never drop individual P-frames (breaks GOP). Only prune backlog cleanly at a new keyframe.
      if (isKey && this.queue.length > 6) {
        this.queue = [seg];
      } else if (this.queue.length < 60) {
        this.queue.push(seg);
      } else {
        // Extreme stall: wait for next keyframe cleanly
        this.queue.length = 0;
        this.waitingKey = true;
        return;
      }
      this._pump();
    }
  }

  function arraysEqual(a, b) {
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
    return true;
  }

  function createPlayer() {
    const canWebCodecs =
      typeof window.VideoDecoder === "function" &&
      typeof window.EncodedVideoChunk === "function" &&
      window.isSecureContext;
    if (canWebCodecs) {
      return new WebCodecsPlayer();
    }
    return new Fmp4MsePlayer();
  }

  let player = createPlayer();

  // =========================================================================
  // WebSocket Clients (/ws/video & /ws/input)
  // =========================================================================
  function wsUrl(path) {
    const proto = location.protocol === "https:" ? "wss:" : "ws:";
    return `${proto}//${location.host}${path}`;
  }

  function connectVideo() {
    if (videoWs) {
      try { videoWs.close(); } catch (_) {}
    }
    const ws = new WebSocket(wsUrl("/ws/video"));
    ws.binaryType = "arraybuffer";
    videoWs = ws;

    ws.onopen = () => {
      overlayStatus.textContent = `Connected (${activeDecoderName}). Waiting for display frames...`;
      updateStatusBadge();
    };

    ws.onmessage = (ev) => {
      if (!(ev.data instanceof ArrayBuffer) || ev.data.byteLength < VIDEO_HEADER_SIZE) return;
      const dv = new DataView(ev.data);
      if (dv.getUint16(0, true) !== VIDEO_MAGIC) return;

      const msgType = dv.getUint8(2);
      const flags = dv.getUint8(3);
      const payloadLen = dv.getUint32(4, true);
      const ptsLo = dv.getUint32(8, true);
      const ptsHi = dv.getUint32(12, true);
      const ptsUs = ptsHi * 0x100000000 + ptsLo;

      if (ev.data.byteLength < VIDEO_HEADER_SIZE + payloadLen) return;

      if (msgType === VIDEO_MSG_CONFIG && payloadLen >= 16) {
        const w = dv.getUint32(16, true);
        const h = dv.getUint32(20, true);
        const fps = dv.getUint32(24, true);
        const mIdx = dv.getUint16(28, true);
        const mCnt = dv.getUint16(30, true);
        if (w > 0 && h > 0) {
          videoWidth = w;
          videoHeight = h;
          streamFps = fps || 60;
          monitorIdx = mIdx;
          monitorCount = Math.max(1, mCnt);
          layoutVideoBounds();
          player.onConfig(w, h, streamFps);
          updateStatusBadge();
        }
      } else if (msgType === VIDEO_MSG_FRAME && payloadLen > 0) {
        const payload = new Uint8Array(ev.data, VIDEO_HEADER_SIZE, payloadLen);
        player.onFrame(payload, ptsUs, (flags & VIDEO_FLAG_KEYFRAME) !== 0);
      }
    };

    ws.onclose = () => {
      hasFirstFrame = false;
      updateStatusBadge();
      if (videoWs === ws) {
        setTimeout(connectVideo, 1200);
      }
    };

    ws.onerror = () => {
      try { ws.close(); } catch (_) {}
    };
  }

  function connectInput() {
    if (inputWs) {
      try { inputWs.close(); } catch (_) {}
    }
    const ws = new WebSocket(wsUrl("/ws/input"));
    ws.binaryType = "arraybuffer";
    inputWs = ws;

    ws.onopen = () => updateStatusBadge();
    ws.onclose = () => {
      updateStatusBadge();
      if (inputWs === ws) {
        setTimeout(connectInput, 1200);
      }
    };
    ws.onerror = () => {
      try { ws.close(); } catch (_) {}
    };
  }

  const pktBuf = new ArrayBuffer(INPUT_PACKET_SIZE);
  const pktView = new DataView(pktBuf);

  function sendPenPacket(eventType, buttons, xNorm, yNorm, pressure, tiltX, tiltY) {
    if (!inputWs || inputWs.readyState !== WebSocket.OPEN) return;
    const nowUs = Math.floor(performance.now() * 1000);
    pktView.setUint16(0, PACKET_MAGIC, true);
    pktView.setUint8(2, PROTOCOL_VERSION);
    pktView.setUint8(3, eventType);
    pktView.setUint16(4, buttons & 0xffff, true);
    pktView.setUint16(6, 0, true);
    pktView.setFloat32(8, Math.max(0, Math.min(1, xNorm)), true);
    pktView.setFloat32(12, Math.max(0, Math.min(1, yNorm)), true);
    pktView.setFloat32(16, Math.max(0, Math.min(1, pressure)), true);
    const tx =
      eventType === EV_ZOOM
        ? Math.max(-32768, Math.min(32767, Math.round(tiltX || 0)))
        : Math.max(-90, Math.min(90, Math.round(tiltX || 0)));
    pktView.setInt16(20, tx, true);
    pktView.setInt16(22, Math.max(-90, Math.min(90, Math.round(tiltY || 0))), true);
    pktView.setUint32(24, nowUs >>> 0, true);
    pktView.setUint32(28, Math.floor(nowUs / 0x100000000) >>> 0, true);
    inputWs.send(pktBuf.slice(0));
  }

  function sendShortcut(code, label) {
    sendPenPacket(EV_SHORTCUT, code, 0, 0, 0, 0, 0);
    if (label) showToast(label);
  }

  function sendSwitchMonitor() {
    sendPenPacket(EV_SWITCH_MONITOR, MONITOR_SWITCH_NEXT, 0, 0, 0, 0, 0);
    showToast("Switching monitor...");
  }

  // =========================================================================
  // Apple Pencil / Stylus + 1-Finger Pan + 2-Finger Pinch Zoom & Undo/Redo
  // =========================================================================
  let activePenPointerId = null;
  let penHovering = false;
  let lastPenActiveAt = 0;

  const activeTouches = new Map();
  let gestureMaxFingers = 0;
  let gestureStartAt = 0;
  let gestureMoved = false;
  let isPanning = false;
  let panFingerCount = 0;
  let didPinch = false;
  let pinchAnchorDist = 0;
  let pinchAnchorMidX = 0;
  let pinchAnchorMidY = 0;

  const PAN_SLOP_PX = 14;
  const ZOOM_STEP_PX = 26;

  function endActivePan() {
    if (!isPanning) return;
    isPanning = false;
    panFingerCount = 0;
    sendPenPacket(EV_PAN_END, 0, 0, 0, 0, 0, 0);
  }

  function twoFingerMetrics() {
    const it = activeTouches.values();
    const a = it.next().value;
    const b = it.next().value;
    if (!a || !b) return null;
    const dist = Math.hypot(b.x - a.x, b.y - a.y);
    const midX = (a.x + b.x) * 0.5;
    const midY = (a.y + b.y) * 0.5;
    return { dist, midX, midY };
  }

  function mapToNormalized(clientX, clientY) {
    const x = (clientX - videoBounds.left) / Math.max(1, videoBounds.width);
    const y = (clientY - videoBounds.top) / Math.max(1, videoBounds.height);
    return [Math.max(0, Math.min(1, x)), Math.max(0, Math.min(1, y))];
  }

  function extractButtons(e) {
    let b = 0;
    if (e.buttons & 2) b |= BTN_BARREL;
    if (e.buttons & 32) b |= BTN_ERASER;
    return b;
  }

  function extractPressure(e, isDown) {
    if (!isDown) return 0;
    if (e.pointerType === "pen") {
      // Safari / Apple Pencil reports 0..1; safeguard 0 on initial pen-down
      return e.pressure > 0 ? Math.min(1, e.pressure) : 0.08;
    }
    return 0.5;
  }

  function updateHoverVisual(clientX, clientY, visible) {
    if (visible) {
      hoverRing.style.left = `${clientX}px`;
      hoverRing.style.top = `${clientY}px`;
      hoverRing.style.opacity = "1";
    } else {
      hoverRing.style.opacity = "0";
    }
  }

  function isPalmRejected() {
    return penHovering || activePenPointerId !== null || performance.now() - lastPenActiveAt < 400;
  }

  function shouldAcceptPointerForDraw(e) {
    if (e.pointerType === "pen") return true;
    if (e.pointerType === "mouse") return true;
    if (e.pointerType === "touch") {
      if (isPalmRejected()) return false;
      return fingerMode === "draw" && activeTouches.size <= 1;
    }
    return false;
  }

  inputLayer.addEventListener("pointerdown", (e) => {
    e.preventDefault();
    if (videoEl.paused && videoEl.classList.contains("active")) {
      videoEl.play().catch(() => {});
    }

    if (e.pointerType === "touch") {
      if (isPalmRejected() && activeTouches.size === 0) {
        return;
      }
      activeTouches.set(e.pointerId, {
        startX: e.clientX,
        startY: e.clientY,
        x: e.clientX,
        y: e.clientY,
      });

      if (activeTouches.size === 1) {
        gestureMaxFingers = 1;
        gestureStartAt = performance.now();
        gestureMoved = false;
        didPinch = false;
      } else {
        gestureMaxFingers = Math.max(gestureMaxFingers, activeTouches.size);
        // Cancel any single-finger draw or 1-finger pan when a 2nd finger lands
        if (activePenPointerId !== null) {
          const [nx, ny] = mapToNormalized(e.clientX, e.clientY);
          sendPenPacket(EV_PEN_CANCEL, 0, nx, ny, 0, 0, 0);
          activePenPointerId = null;
        }
        if (isPanning && panFingerCount !== 2) {
          endActivePan();
        }
        if (activeTouches.size === 2) {
          const m = twoFingerMetrics();
          if (m) {
            pinchAnchorDist = m.dist;
            pinchAnchorMidX = m.midX;
            pinchAnchorMidY = m.midY;
          }
        }
        return;
      }
    }

    if (e.pointerType === "pen") {
      lastPenActiveAt = performance.now();
      endActivePan();
    }
    if (!shouldAcceptPointerForDraw(e)) return;

    activePenPointerId = e.pointerId;
    try { inputLayer.setPointerCapture(e.pointerId); } catch (_) {}

    const [nx, ny] = mapToNormalized(e.clientX, e.clientY);
    const pressure = extractPressure(e, true);
    const buttons = extractButtons(e);
    updateHoverVisual(e.clientX, e.clientY, false);
    sendPenPacket(EV_PEN_DOWN, buttons, nx, ny, pressure, e.tiltX, e.tiltY);
  });

  inputLayer.addEventListener("pointermove", (e) => {
    e.preventDefault();

    if (e.pointerType === "touch" && activeTouches.has(e.pointerId)) {
      const t = activeTouches.get(e.pointerId);
      t.x = e.clientX;
      t.y = e.clientY;
      if (Math.hypot(t.x - t.startX, t.y - t.startY) > 22) {
        gestureMoved = true;
      }

      // 2-finger pinch zoom & 2-finger canvas pan
      if (activeTouches.size === 2 && !isPalmRejected()) {
        const m = twoFingerMetrics();
        if (m) {
          const distDelta = m.dist - pinchAnchorDist;
          if (Math.abs(distDelta) >= ZOOM_STEP_PX) {
            if (isPanning) endActivePan();
            const steps = Math.trunc(distDelta / ZOOM_STEP_PX);
            const [nx, ny] = mapToNormalized(m.midX, m.midY);
            sendPenPacket(EV_ZOOM, 0, nx, ny, 0, steps * 120, 0);
            pinchAnchorDist = m.dist;
            pinchAnchorMidX = m.midX;
            pinchAnchorMidY = m.midY;
            didPinch = true;
            gestureMoved = true;
          } else if (fingerMode !== "off") {
            const midMove = Math.hypot(m.midX - pinchAnchorMidX, m.midY - pinchAnchorMidY);
            if (isPanning && panFingerCount === 2) {
              const [nx, ny] = mapToNormalized(m.midX, m.midY);
              sendPenPacket(EV_PAN_MOVE, 0, nx, ny, 0, 0, 0);
            } else if (!didPinch && midMove > 16) {
              const [nx, ny] = mapToNormalized(m.midX, m.midY);
              isPanning = true;
              panFingerCount = 2;
              gestureMoved = true;
              sendPenPacket(EV_PAN_START, 0, nx, ny, 0, 0, 0);
            }
          }
        }
        return;
      }

      if (activeTouches.size >= 2) return;

      // 1-finger camera pan (Space + Drag) when in "pan" mode
      if (activeTouches.size === 1 && fingerMode === "pan" && !isPalmRejected()) {
        if (isPanning && panFingerCount === 1) {
          const [nx, ny] = mapToNormalized(t.x, t.y);
          sendPenPacket(EV_PAN_MOVE, 0, nx, ny, 0, 0, 0);
        } else if (!didPinch && gestureMaxFingers === 1 && Math.hypot(t.x - t.startX, t.y - t.startY) > PAN_SLOP_PX) {
          const [nx, ny] = mapToNormalized(t.x, t.y);
          isPanning = true;
          panFingerCount = 1;
          gestureMoved = true;
          sendPenPacket(EV_PAN_START, 0, nx, ny, 0, 0, 0);
        }
        return;
      }
    }

    if (e.pointerType === "pen") {
      lastPenActiveAt = performance.now();
    }

    const events = typeof e.getCoalescedEvents === "function" ? e.getCoalescedEvents() : [e];
    const list = events && events.length > 0 ? events : [e];

    if (activePenPointerId === e.pointerId) {
      for (const ev of list) {
        const [nx, ny] = mapToNormalized(ev.clientX, ev.clientY);
        const pressure = extractPressure(ev, true);
        const buttons = extractButtons(ev);
        sendPenPacket(EV_PEN_MOVE, buttons, nx, ny, pressure, ev.tiltX, ev.tiltY);
      }
      return;
    }

    // Hover tracking for Apple Pencil (M2+ iPad) / mouse
    if (e.pointerType === "pen" && e.buttons === 0) {
      const [nx, ny] = mapToNormalized(e.clientX, e.clientY);
      const evType = penHovering ? EV_HOVER_MOVE : EV_HOVER_ENTER;
      penHovering = true;
      updateHoverVisual(e.clientX, e.clientY, true);
      sendPenPacket(evType, extractButtons(e), nx, ny, 0, e.tiltX, e.tiltY);
    }
  });

  function handlePointerEnd(e, isCancel) {
    e.preventDefault();

    if (e.pointerType === "touch") {
      activeTouches.delete(e.pointerId);
      if (isPanning && activeTouches.size < panFingerCount) {
        endActivePan();
      }
      if (activeTouches.size === 0) {
        const elapsed = performance.now() - gestureStartAt;
        if (!gestureMoved && !didPinch && elapsed < 300 && gestureMaxFingers >= 2) {
          if (gestureMaxFingers === 2) sendShortcut(SHORTCUT_UNDO, "Undo (Ctrl+Z)");
          else if (gestureMaxFingers >= 3) sendShortcut(SHORTCUT_REDO, "Redo (Ctrl+Y)");
        }
        gestureMaxFingers = 0;
        didPinch = false;
      }
      if (activePenPointerId !== e.pointerId) return;
    }

    if (activePenPointerId !== e.pointerId) return;
    activePenPointerId = null;
    if (e.pointerType === "pen") {
      lastPenActiveAt = performance.now();
    }

    const [nx, ny] = mapToNormalized(e.clientX, e.clientY);
    sendPenPacket(
      isCancel ? EV_PEN_CANCEL : EV_PEN_UP,
      extractButtons(e),
      nx,
      ny,
      0,
      e.tiltX,
      e.tiltY
    );
  }

  inputLayer.addEventListener("pointerup", (e) => handlePointerEnd(e, false));
  inputLayer.addEventListener("pointercancel", (e) => handlePointerEnd(e, true));

  inputLayer.addEventListener("pointerleave", (e) => {
    if (e.pointerType === "pen" && penHovering) {
      penHovering = false;
      updateHoverVisual(0, 0, false);
      const [nx, ny] = mapToNormalized(e.clientX, e.clientY);
      sendPenPacket(EV_HOVER_EXIT, 0, nx, ny, 0, 0, 0);
    }
  });

  // Prevent iPad Safari rubber-band scroll, pinch zoom, and context menu
  for (const evName of ["touchstart", "touchmove", "gesturestart", "gesturechange", "contextmenu"]) {
    inputLayer.addEventListener(evName, (e) => e.preventDefault(), { passive: false });
  }

  // =========================================================================
  // HUD Buttons
  // =========================================================================
  btnMonitor.addEventListener("click", (e) => {
    e.stopPropagation();
    sendSwitchMonitor();
  });

  btnUndo.addEventListener("click", (e) => {
    e.stopPropagation();
    sendShortcut(SHORTCUT_UNDO, "Undo (Ctrl+Z)");
  });

  btnRedo.addEventListener("click", (e) => {
    e.stopPropagation();
    sendShortcut(SHORTCUT_REDO, "Redo (Ctrl+Y)");
  });

  btnTouch.addEventListener("click", (e) => {
    e.stopPropagation();
    endActivePan();
    if (fingerMode === "pan") {
      fingerMode = "off";
      btnTouch.textContent = "Pen Only";
      btnTouch.classList.remove("on");
      showToast("Palm lock ON (Pen Only · 2/3-finger Undo/Redo)");
    } else if (fingerMode === "off") {
      fingerMode = "draw";
      btnTouch.textContent = "Finger: Draw";
      btnTouch.classList.add("on");
      showToast("Finger draws/clicks + 2-finger pinch zoom");
    } else {
      fingerMode = "pan";
      btnTouch.textContent = "Finger: Pan";
      btnTouch.classList.add("on");
      showToast("1-finger pan (Space+Drag) + 2-finger pinch zoom");
    }
  });

  btnFull.addEventListener("click", (e) => {
    e.stopPropagation();
    if (!document.fullscreenElement && document.documentElement.requestFullscreen) {
      document.documentElement.requestFullscreen().catch(() => {
        showToast("iPad: Tap Share → Add to Home Screen for fullscreen");
      });
    } else if (document.fullscreenElement && document.exitFullscreen) {
      document.exitFullscreen().catch(() => {});
    } else {
      showToast("iPad Safari: Share → Add to Home Screen for fullscreen");
    }
  });

  btnCollapse.addEventListener("click", (e) => {
    e.stopPropagation();
    hud.classList.toggle("collapsed");
  });

  tapStartBtn.addEventListener("click", () => {
    videoEl.play().then(() => {
      tapStartBtn.style.display = "none";
      if (hasFirstFrame) overlay.classList.add("hidden");
    }).catch(() => {});
  });

  // Keep screen awake on supported browsers
  if ("wakeLock" in navigator && navigator.wakeLock) {
    const requestWake = () => navigator.wakeLock.request("screen").catch(() => {});
    requestWake();
    document.addEventListener("visibilitychange", () => {
      if (document.visibilityState === "visible") requestWake();
    });
  }

  // Boot connections
  connectInput();
  connectVideo();
})();
