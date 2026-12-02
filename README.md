<p align="center">
  <img src="assets/penbridge-logo.png" width="128" height="128" alt="PenBridge Logo" style="border-radius: 28px;" />
</p>

<h1 align="center">PenBridge</h1>

<p align="center">
  <strong>iPad (Apple Pencil)</strong>와 <strong>안드로이드 태블릿 (Galaxy Tab S Pen)</strong>을<br/>
  <strong>120Hz 저지연 확장 서브모니터 및 Windows Ink 액정 타블렛</strong>으로 전환하는 초경량 네이티브 브리지
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Host-Rust%20%2B%20Win32%2FDXGI%2FNVENC-0B0D12?style=flat-square&logo=rust&logoColor=white" alt="Rust Host" />
  <img src="https://img.shields.io/badge/iPad%20%2F%20Web-무설치%20Safari%20PWA%20(WebCodecs%20%2F%20fMP4)-0B0D12?style=flat-square&logo=safari&logoColor=38BDF8" alt="iPad Safari PWA" />
  <img src="https://img.shields.io/badge/Android-Kotlin%20%2B%20MediaCodec-0B0D12?style=flat-square&logo=kotlin&logoColor=38BDF8" alt="Android Client" />
  <img src="https://img.shields.io/badge/Stylus-Windows%20Ink%20필압%20%26%20틸트-0B0D12?style=flat-square" alt="Windows Ink" />
  <img src="https://img.shields.io/badge/License-MIT-38BDF8?style=flat-square" alt="MIT License" />
</p>

---

## 주요 특징

- **GPU Zero-Copy 120fps 스트리밍 파이프라인:** **DXGI Desktop Duplication**으로 화면을 VRAM에서 바로 캡처하고, **D3D11 VideoProcessor(`BGRA → NV12`)**와 **하드웨어 H.264 MFT (NVIDIA NVENC / Intel QuickSync / AMD AMF)**로 저지연 인코딩합니다. 내장·외장 듀얼 GPU 환경에서도 일치하는 어댑터를 자동 선택하며, 하드웨어 인코더가 없는 노트북은 **CPU SW H.264 MFT**로 자동 폴백됩니다.
- **iPad · 모든 브라우저 무설치 PWA 지원 (v0.3):** `PenBridge.exe` 내부에 순수 Rust HTTP + WebSocket 브리지(`:7881`)와 **QR 코드 연결 화면**이 내장되어 있습니다. App Store · Xcode · Sideloadly · 7일 재서명 없이 **iPad 카메라로 QR만 스캔**하면 Safari에서 하드웨어 H.264(`WebCodecs` / `ManagedMediaSource` fMP4)와 **Apple Pencil 필압 · 틸트 · 호버 · 1손가락 카메라 팬 · 2손가락 핀치 줌 · 2/3손가락 실행취소**가 바로 동작합니다.
- **네이티브 Windows Ink (`PT_PEN`) + 멀티터치 캔버스 제스처 (v0.3.1):** 커스텀 커널 드라이버 없이 Win32 `CreateSyntheticPointerDevice(PT_PEN)`으로 실제 **필압(감마 커브 조절), 틸트(`tiltX`/`tiltY`), 호버 커서, 사이드 버튼, 지우개**를 주입하며, 음수 좌표가 포함된 듀얼 모니터(`SM_XVIRTUALSCREEN`)에서도 1:1 픽셀 정확도로 매핑됩니다. **1손가락 드래그(카메라 이동 `Space+Drag`)**와 **2손가락 핀치 줌(활성 창 자동 감지: 포토샵/어도비 계열 `Alt+휠`, 클립스튜디오·Figma 등 `Ctrl+휠`)**을 Android 앱과 iPad Safari PWA 양쪽에서 모두 지원합니다.
- **안드로이드 3단계 무설정 자동 연결:** IP 입력 없이 아래 순서로 호스트를 자동 탐색합니다.
  1. **USB ADB** (USB 디버깅 활성화 시 `adb reverse` 자동 구성)
  2. **USB 테더링** (`rndis`/`ncm` C-to-C 유선 직결 — **개발자 옵션·USB 디버깅 불필요**)
  3. **Wi-Fi LAN** (동일 네트워크 UDP `:7880` 자동 탐색)
- **1.47 MB 초경량 시스템 트레이 앱 (`PenBridge.exe`):** 콘솔 창이 뜨지 않는 순수 Rust Win32 트레이 앱으로, 실시간 모니터 전환, 60/120fps 프리셋, 필압 감마 커브 조절, iPad QR 연결 창 실행, Galaxy Tab 원클릭 실행, Windows 시작 시 자동 실행을 지원합니다.

---

## 아키텍처

```text
┌──────────────────────────────────────────────────────────┐         ┌─────────────────────────────────────────────────┐
│               Windows 호스트 (Pure Rust)                 │         │          Android 클라이언트 (Kotlin)            │
│                                                          │         │                                                 │
│  DXGI Desktop Duplication ──▶ D3D11 VideoProcessor       │  :7879  │  MediaCodec (KEY_LOW_LATENCY) ──▶ SurfaceView   │
│        (0-Copy VRAM)             (BGRA → NV12)           ├── TCP ─▶│  (화면비 유지 1:1 videoBounds 좌표 매핑)        │
│                                       │                  │         │                                                 │
│                                       ▼                  │  :7878  │  S Pen MotionEvent (historySize, 필압, 틸트)    │
│                 Media Foundation H.264 (HW / SW MFT)     │◀─ TCP ──┤  2/3손가락 Undo/Redo & [M1/2 ⇄] 모니터 전환    │
│                                       │                  │         │                                                 │
│  CreateSyntheticPointerDevice (Windows Ink PT_PEN)       │  :7880  │  HostResolver (ADB → USB 테더링 → Wi-Fi LAN)    │
│  SendInput (Ctrl+Z / Ctrl+Y)          │                  │◀─ UDP ──┤                                                 │
│                                       ▼                  │         └─────────────────────────────────────────────────┘
│  내장 HTTP + RFC 6455 WebSocket 브리지 (:7881)           │         ┌─────────────────────────────────────────────────┐
│   ├─ GET /connect  (오프라인 SVG QR 코드 연결 페이지)     │  :7881  │         iPad / 브라우저 PWA (무설치)            │
│   ├─ WS  /ws/video (H.264 16B 프레이밍 스트림)           ├── WS ──▶│  WebCodecs (HTTPS) / 배칭 fMP4 MSE (HTTP LAN) │
│   └─ WS  /ws/input (32B 바이너리 펜 패킷)                │◀─ WS ───┤  PointerEvent (Apple Pencil 필압·틸트·제스처)   │
└──────────────────────────────────────────────────────────┘         └─────────────────────────────────────────────────┘
```

---

## 빠른 시작

### 1. Windows PC / 노트북 실행 (공통)
1. [Releases](https://github.com/Default-Plus/PenBridge/releases)에서 **`PenBridge.exe`**를 다운로드해 실행합니다.
2. 최초 실행 시 Windows 방화벽 창이 뜨면 Wi-Fi / 핫스팟 / USB 테더링 연결을 위해 **개인 + 공용 네트워크 모두 허용**을 체크합니다.

---

### 2-A. iPad / 모든 브라우저로 연결 (앱 설치 불필요)
1. Windows 우측 하단 작업표시줄의 **PenBridge 트레이 아이콘** 클릭 → **`Connect iPad / Browser (QR)...`** 선택.
2. PC 브라우저에 뜬 **QR 코드를 iPad 카메라로 스캔**해 **Safari**로 엽니다.
3. *(권장)* Safari 상단 **`공유(□↑) → 홈 화면에 추가`** 후 홈 화면 아이콘으로 실행하면 주소창 없는 **완전 전체화면 앱**으로 사용할 수 있습니다.

> **카페·학교 공용 Wi-Fi에서 연결이 막힐 때 (추천 팁):**  
> 노트북에서 **`Windows 설정 → 네트워크 및 인터넷 → 모바일 핫스팟`**(5GHz 권장)을 켜고 iPad를 노트북 핫스팟에 연결하세요.  
> 노트북과 iPad **둘 다 기존 인터넷을 그대로 사용**하면서 1:1 초저지연 직결로 연결됩니다.

---

### 2-B. Galaxy Tab / Android 태블릿으로 연결
1. [Releases](https://github.com/Default-Plus/PenBridge/releases)에서 **`PenBridge-*.apk`**를 받아 태블릿에 설치 후 실행합니다.
2. 아래 3가지 방식 중 편한 방법으로 연결하면 IP 입력 없이 자동으로 붙습니다.

---

### 연결 방식 비교

| 방식 | 대상 기기 | 준비 사항 | 특징 / 용도 |
| :--- | :--- | :--- | :--- |
| **Safari PWA + Wi-Fi / 노트북 핫스팟** | **iPad · 모든 브라우저** | **앱 설치 없음** (`:7881` QR 스캔) | 60~120Hz 하드웨어 H.264 + Apple Pencil 필압·틸트 |
| **USB 테더링 (추천)** | **Android (Galaxy Tab)** | C-to-C 케이블 + 태블릿 **USB 테더링 ON** | 유선 120Hz, **USB 디버깅 불필요** |
| **USB ADB** | **Android (Galaxy Tab)** | C-to-C 케이블 + **USB 디버깅 ON** | 유선 120Hz, 자동 `adb reverse` + PC에서 앱 원격 실행 |
| **Wi-Fi LAN** | **Android (Galaxy Tab)** | PC와 태블릿 동일 Wi-Fi | 케이블 없는 무선 서브모니터·드로잉 |

> **클립스튜디오 페인트 / 크리타(Krita) 필압 설정 안내:**  
> PenBridge는 **Windows Ink** 표준을 사용합니다.  
> - **Clip Studio Paint**: `파일 → 환경 설정 → 타블렛`에서 `Wintab` → **`Tablet PC`**로 변경  
> - **Krita**: `설정 → 태블릿 설정`에서 **`Windows 8+ Pointer Input (Windows Ink)`** 선택

---

### 3. 16:10 전용 가상 확장 모니터 추가 (선택 사항)
레터박스 없는 태블릿 전용 `2800×1752 @ 120Hz` (또는 `1920×1200 @ 120Hz`) 확장 모니터를 띄우고 싶다면 [docs/virtual-display.md](docs/virtual-display.md) 및 [`scripts/setup-virtual-display.ps1`](scripts/setup-virtual-display.ps1)를 참고하세요.

---

## 소스에서 직접 빌드

### Windows 호스트 (Rust)
```powershell
# 단위 테스트 및 릴리즈 빌드 (host-cli + PenBridge.exe)
cargo test --workspace
cargo build --release --workspace

# (선택) PenBridge.exe 실행 파일에 E-4 아이콘 임베드
.\scripts\embed-exe-icon.ps1 -ExePath "$PWD\target\release\PenBridge.exe" -IcoPath "$PWD\assets\penbridge.ico"
```

### Android 클라이언트 (Kotlin / Gradle)
```powershell
cd android
# Debug APK 빌드
.\gradlew.bat assembleDebug

# 서명된 Release APK 빌드 (keystore.properties.example -> keystore.properties 복사 후 키 정보 입력)
.\gradlew.bat assembleRelease
```

---

## 프로젝트 구조

```text
PenBridge/
├── Cargo.toml             # Rust 워크스페이스 (host-core, host-tray, host-cli)
├── host-core/             # 32B 바이너리 프로토콜, DXGI+HW/SW H.264 MFT, Windows Ink, WebSocket 브리지, ADB & UDP 탐색
├── host-tray/             # 콘솔 없는 Win32 네이티브 시스템 트레이 앱 (PenBridge.exe)
├── host-cli/              # 디버깅 및 헤드리스 테스트용 CLI 호스트
├── web/                   # 무설치 iPad Safari / 브라우저 PWA (WebCodecs + 배칭 fMP4 MSE + 오프라인 SVG QR)
├── android/               # Kotlin Android 클라이언트 (MediaCodec + S Pen + 3단계 HostResolver)
├── assets/                # 무손실 SVG 로고(E-4), 1024px PNG, Windows ICO, 32px 트레이 비트맵
├── scripts/               # 아이콘 생성기, EXE 아이콘 임베더, 16:10 가상 모니터 설정 스크립트
└── docs/                  # 바이너리 프로토콜 명세 (protocol.md) 및 가상 모니터 가이드 (virtual-display.md)
```

---

## 라이선스

[MIT License](LICENSE)로 배포됩니다.
