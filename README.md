<p align="center">
  <img src="assets/penbridge-logo.png" width="128" height="128" alt="PenBridge Logo" style="border-radius: 28px;" />
</p>

<h1 align="center">PenBridge</h1>

<p align="center">
  Turn your <strong>iPad (Apple Pencil)</strong> or <strong>Android stylus tablet (Galaxy Tab S Pen)</strong> into a <strong>120Hz low-latency secondary display &amp; Windows Ink graphics tablet</strong> — over USB-C, local Wi-Fi, or Windows Mobile Hotspot.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Host-Rust%20%2B%20Win32%2FDXGI%2FNVENC-0B0D12?style=flat-square&logo=rust&logoColor=white" alt="Rust Host" />
  <img src="https://img.shields.io/badge/iPad%20%2F%20Web-Zero--Install%20Safari%20PWA%20(WebCodecs%20%2F%20fMP4)-0B0D12?style=flat-square&logo=safari&logoColor=38BDF8" alt="iPad Safari PWA" />
  <img src="https://img.shields.io/badge/Android-Kotlin%20%2B%20MediaCodec-0B0D12?style=flat-square&logo=kotlin&logoColor=38BDF8" alt="Android Client" />
  <img src="https://img.shields.io/badge/Stylus-Windows%20Ink%20Pressure%20%26%20Tilt-0B0D12?style=flat-square" alt="Windows Ink" />
  <img src="https://img.shields.io/badge/License-MIT-38BDF8?style=flat-square" alt="MIT License" />
</p>

---

## Highlights

- **Zero-Copy GPU Streaming Pipeline (Up to 120fps):** Captures desktop frames directly in VRAM via **DXGI Desktop Duplication**, converts `BGRA → NV12` on GPU via **D3D11 VideoProcessor**, and encodes with **Hardware H.264 MFT (NVIDIA NVENC / Intel QuickSync / AMD AMF)** with automatic CPU software MFT fallback for laptops without a D3D-bound hardware encoder.
- **Zero-Install iPad & Cross-Browser PWA Client (New in v0.3):** Built-in HTTP + RFC 6455 WebSocket bridge (`:7881`) with an instant **QR Code connect page** (`Connect iPad / Browser (QR)...` in tray). No App Store, no Xcode, no Sideloadly, no 7-day re-signing — scan the QR on iPad Safari, add to Home Screen for fullscreen mode, and get hardware H.264 (`WebCodecs` on HTTPS/Tailscale or `ManagedMediaSource` fMP4 on plain HTTP LAN) + **Apple Pencil pressure, tilt, hover, palm rejection, and 2/3-finger Undo/Redo**.
- **Native Windows Ink Stylus Injection:** Injects real `PT_PEN` events (`CreateSyntheticPointerDevice`) with **pressure (configurable gamma curve), tilt (`tiltX`/`tiltY`), hover cursor, barrel button, eraser**, and exact multi-monitor negative virtual-screen coordinate mapping (`SM_XVIRTUALSCREEN`).
- **3-Tier Zero-Config Android Auto-Connection:** Automatically connects without typing IP addresses:
  1. **USB ADB** (`adb reverse` when USB Debugging is enabled)
  2. **USB Tethering** (`rndis`/`ncm` wired C-to-C — **no Developer Options or USB Debugging required**)
  3. **Wi-Fi LAN** (wireless fallback via UDP `:7880` discovery)
- **Lightweight Native System Tray Host (`PenBridge.exe`):** ~1.4 MB pure Rust Win32 tray app with zero console window — live monitor switching, 60/120fps presets, pressure curve toggle, one-click iPad QR launcher, one-click Galaxy Tab launcher, and Windows auto-start.
- **Drawing-First Native Android Client:** Hardware `MediaCodec` (`KEY_LOW_LATENCY`) rendering onto `SurfaceView`, full `MotionEvent.historySize` extraction for smooth curves, hardware palm rejection, **2-finger tap Undo (`Ctrl+Z`)**, **3-finger tap Redo (`Ctrl+Y`)**, and an on-canvas **`[M1/2 ⇄]`** monitor switcher.

---

## Architecture

```text
┌──────────────────────────────────────────────────────────┐         ┌─────────────────────────────────────────────────┐
│                Windows Host (Pure Rust)                  │         │            Android Client (Kotlin)              │
│                                                          │         │                                                 │
│  DXGI Desktop Duplication ──▶ D3D11 VideoProcessor       │         │                                                 │
│         (0-copy VRAM)             (BGRA → NV12)          │         │                                                 │
│                                        │                 │         │                                                 │
│                                        ▼                 │  :7879  │  MediaCodec (KEY_LOW_LATENCY) ──▶ SurfaceView   │
│                      Media Foundation HW H.264 (NVENC) ──┼── TCP ─▶│  (Aspect-fit 1:1 videoBounds mapping)           │
│                                                          │         │                                                 │
│  CreateSyntheticPointerDevice (PT_PEN / Windows Ink)  ◀──┼── TCP ──┼─ S Pen MotionEvent (historySize, pressure, tilt)│
│  SendInput (Ctrl+Z / Ctrl+Y)                             │  :7878  │  2/3-finger Quick-Tap Gestures & Monitor Switch │
│                                                          │         │                                                 │
│  UDP Discovery Responder (:7880) + ADB USB Watchdog   ◀──┼── UDP ──┼─ HostResolver (ADB → USB Tether → Wi-Fi LAN)    │
└──────────────────────────────────────────────────────────┘         └─────────────────────────────────────────────────┘
```

---

## Quick Start

### 1. Run Host & Connect Client
1. Download **`PenBridge.exe`** (and `PenBridge-v0.2.1.apk` if using Android) from **Releases** (or build from source below).
2. Double-click **`PenBridge.exe`** on Windows (allow **Private + Public** networks on the Windows Firewall prompt once for Hotspot / Wi-Fi / USB Tethering).
3. **For iPad / Any Browser (Zero Install):**
   - Click the PenBridge tray icon → **`Connect iPad / Browser (QR)...`**
   - Scan the QR code with your iPad Camera and open it in **Safari** (tip: tap `Share → Add to Home Screen` for a fullscreen app experience).
   - **Cafe / School Wi-Fi tip:** Turn on **`Windows Settings → Network & internet → Mobile hotspot (5GHz)`** on your laptop and connect your iPad to it — both devices keep internet access with a direct 1:1 low-latency link!
4. **For Android (Galaxy Tab):** Install **`PenBridge.apk`** and launch it.

### 2. Connection Modes

| Mode | Platform | Requirement | Latency / Use Case |
| :--- | :--- | :--- | :--- |
| **Safari PWA + Laptop Hotspot / Wi-Fi** | **iPad / Any Browser** | Zero app install (`:7881` QR scan) | 60–120Hz hardware H.264 + Apple Pencil pressure/tilt |
| **USB Tethering (Recommended)** | **Android** | USB-C cable + enable **USB Tethering** on tablet | Wired 120Hz, **no USB Debugging needed** |
| **USB ADB** | **Android** | USB-C cable + **USB Debugging** ON | Wired 120Hz, auto `adb reverse` + remote app launch |
| **Wi-Fi LAN** | **Android** | PC & tablet on the same Wi-Fi | Cable-free secondary screen & sketching |

> **Clip Studio Paint / Krita Tip:** PenBridge uses **Windows Ink**. In Clip Studio Paint, switch `File → Preferences → Tablet` from `Wintab` to **`Tablet PC`**. In Krita, select **`Windows 8+ Pointer Input (Windows Ink)`**.

### 3. Dedicated 16:10 Virtual Secondary Monitor (Optional)
Want a dedicated `2800×1752 @ 120Hz` (or `1920×1200 @ 120Hz`) extended display with zero letterboxing? See [docs/virtual-display.md](docs/virtual-display.md) and [`scripts/setup-virtual-display.ps1`](scripts/setup-virtual-display.ps1).

---

## Building from Source

### Windows Host (Rust)
```powershell
# Build CLI + System Tray app (PenBridge.exe)
cargo test
cargo build --release --workspace

# Optional: embed PenBridge .ico into PenBridge.exe PE resources
.\scripts\embed-exe-icon.ps1 -ExePath .\target\release\PenBridge.exe -IcoPath .\assets\penbridge.ico
```

### Android Client (Kotlin / Gradle)
```powershell
cd android
# Debug APK
.\gradlew.bat assembleDebug

# Signed Release APK (copy keystore.properties.example -> keystore.properties first)
.\gradlew.bat assembleRelease
```

---

## Repository Layout

```text
PenBridge/
├── Cargo.toml             # Rust workspace (host-core, host-tray, host-cli)
├── host-core/             # Binary protocol, DXGI+NVENC/SW MFT pipeline, Windows Ink, WebSocket bridge, ADB & UDP discovery
├── host-tray/             # Native Win32 system tray app (PenBridge.exe)
├── host-cli/              # CLI runner for debugging & headless testing
├── web/                   # Zero-install iPad Safari / Browser PWA (WebCodecs + ManagedMediaSource fMP4 + QR page)
├── android/               # Kotlin Android client (MediaCodec + S Pen + 3-tier HostResolver)
├── assets/                # Lossless SVG logo, 1024px PNG, Windows ICO, 32px tray bitmap
├── scripts/               # Icon generator, PE icon embedder, 16:10 virtual display helper
└── docs/                  # Binary protocol spec (protocol.md) & virtual display guide
```

---

## License

Released under the [MIT License](LICENSE).
