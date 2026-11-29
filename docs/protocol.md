# PenBridge Binary Protocol Specification (v1)

USB C-to-C (`adb reverse`) 환경에서 초저지연(Sub-millisecond) 전송과 Zero-allocation 파싱을 목표로 설계한 고정 길이 바이너리 프로토콜입니다.

## 1. 채널 및 포트 구성

| 채널 | 포트 (`adb reverse`) | 방향 | 소켓 옵션 | 비고 |
| :--- | :---: | :---: | :--- | :--- |
| **Input Channel** | `tcp:7878` | Android → Windows | `TCP_NODELAY = true` | Phase 1 구현 |
| **Video Channel** | `tcp:7879` | Windows → Android | `TCP_NODELAY = true` | Phase 2 예약 |

## 2. Input Packet 포맷 (고정 32 bytes, Little-Endian)

Android `MotionEvent`의 현재 샘플과 모든 히스토리컬 샘플(`0 ..< historySize`)은 각각 하나의 32바이트 패킷으로 직렬화되어 전송됩니다.

| Offset | Size | Type | Field | 설명 |
| :---: | :---: | :--- | :--- | :--- |
| `0` | 2 | `u16` | `magic` | 고정값 `0x5042` (ASCII `'B'`, `'P'` LE / `"PB"`) |
| `2` | 1 | `u8` | `version` | 프로토콜 버전 (`1`) |
| `3` | 1 | `u8` | `event_type` | 이벤트 타입 코드 (아래 표 참조) |
| `4` | 2 | `u16` | `buttons` | 버튼 및 지우개 상태 비트마스크 |
| `6` | 2 | `u16` | `reserved` | 예약 필드 (`0`) |
| `8` | 4 | `f32` | `x_norm` | 캔버스 정규화 X 좌표 (`0.0` ~ `1.0`) |
| `12` | 4 | `f32` | `y_norm` | 캔버스 정규화 Y 좌표 (`0.0` ~ `1.0`) |
| `16` | 4 | `f32` | `pressure` | 정규화 필압 (`0.0` ~ `1.0`) |
| `20` | 2 | `i16` | `tilt_x` | X축 기울기 (`-90` ~ `90` 도) |
| `22` | 2 | `i16` | `tilt_y` | Y축 기울기 (`-90` ~ `90` 도) |
| `24` | 8 | `u64` | `timestamp_us` | 클라이언트 단조 증가 타임스탬프 (마이크로초) |

### `event_type` 코드

| 값 | 이름 | Android 매핑 | Windows Ink 상태 |
| :---: | :--- | :--- | :--- |
| `1` | `HOVER_ENTER` | `ACTION_HOVER_ENTER` | `INRANGE \| UPDATE` |
| `2` | `HOVER_MOVE` | `ACTION_HOVER_MOVE` | `INRANGE \| UPDATE` |
| `3` | `HOVER_EXIT` | `ACTION_HOVER_EXIT` | `UPDATE` (`INRANGE` 해제) |
| `4` | `PEN_DOWN` | `ACTION_DOWN` | `INRANGE \| INCONTACT \| DOWN` |
| `5` | `PEN_MOVE` | `ACTION_MOVE` | `INRANGE \| INCONTACT \| UPDATE` |
| `6` | `PEN_UP` | `ACTION_UP` | `INRANGE \| UP` |
| `7` | `PEN_CANCEL` | `ACTION_CANCEL` | `CANCELED \| UP` / `INRANGE` 해제 |

### `buttons` 비트마스크

| 비트 | 마스크 | 의미 |
| :---: | :---: | :--- |
| `0` | `0x0001` | `BARREL` (S Pen 사이드 버튼, `BUTTON_STYLUS_PRIMARY`) |
| `1` | `0x0002` | `INVERTED` (펜 반대쪽 지우개 모드) |
| `2` | `0x0004` | `ERASER` (지우개 활성화, `TOOL_TYPE_ERASER`) |

## 3. Tilt 변환 공식 (Android → Windows Ink)

Android는 극좌표계(`AXIS_TILT` $\in [0, \pi/2]$, `AXIS_ORIENTATION` $\in [-\pi, \pi]$)를 사용하며, Windows Ink는 직교 기울기(`tiltX`, `tiltY` $\in [-90^\circ, 90^\circ]$)를 사용합니다.

$$\text{tiltX} = \operatorname{atan2}(\sin(\text{tilt}) \cdot \sin(\text{orientation}),\ \cos(\text{tilt})) \times \frac{180}{\pi}$$

$$\text{tiltY} = \operatorname{atan2}(-\sin(\text{tilt}) \cdot \cos(\text{orientation}),\ \cos(\text{tilt})) \times \frac{180}{\pi}$$
