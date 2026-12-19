# Status of this design (slices A, B, C built; D and E not)

Read this block first. Everything below it is the design note as it was written (line numbers in it are of `lab/own-client` at a8f219c and have drifted; find the code by name).

| Slice | State | Tested how |
|---|---|---|
| A. Announce and parse | built, OFF by default (`StreamConfig::ten_bit`) | unit tests and replays: flag off = the recorded ANNOUNCE and launch byte for byte; on = exactly `encoderCscMode` 2 to 4 and `dynamicRangeMode` 0 to 1; H.264 and a host without the Main10 bit refused; the 0x010e parser from hand-written bytes, short payloads included |
| B. P010 decode | built (`Decoder::new_with(.., ten_bit)`, `Picture::bit_depth` and `colour`) | offline, on this PC's GPU decoder, with synthetic ffmpeg clips (`tests/fixtures/testsrc2-main10.h265`, `-main8.h265`): P010 at 320x180, flat regions at the expected 10-bit luma and chroma, the VUI colour reported, an 8-bit stream through a Main10 decoder gives NV12 depth 8; the 8-bit clip tests are unchanged |
| C. 10-bit SDR on screen | built (`slot::Config::ten_bit`, `play --10bit`), OFF by default; refused when the host lacks the Main10 bit | unit tests (colour space map, config checks); the P010 blit itself only compile-checked. The Main10 decode tests skip-and-pass without Main10 hardware: they count only with SOLCLIENT_REQUIRE_HW=1. The live test `ten_bit_live` (tests/lab.rs, `#[ignore]`) exists and was NEVER RUN |
| D. HDR swap chain | not started | |
| E. Overlay as a second stream | not started | |

Left for the owner:
- Run `ten_bit_live` once with the owner watching (why: it is the first 10-bit session of this host, which runs display-HDR code at teardown; if the display is in HDR the host sends PQ and the conversion to the 8-bit window may be refused or look un-tone-mapped. Look at: the Windows HDR setting before and after, the printed `host HDR message` line, the pattern's colours): `cargo build --release --example bench_pattern` then `cargo test --release --test lab ten_bit_live -- --ignored --nocapture` (secondary monitor, muted, view-only, 8 s, one lab host start). It is the first 10-bit session this lab host serves, and the host runs display-HDR code in its session path. It answers: does the host encode 10-bit on this SDR PC, which colour attributes its VUI carries, whether the P010 to BGRA video-processor blit works and looks right (compare the picture by eye: colours should match the 8-bit stream), and whether the pattern's barcode reads from the P010 luma.
- Everything of D and E, and every `hdrMode=1` launch, which needs an HDR screen.
- A real Main10 stream from the host as a fixture is not needed for the tests (the clips are synthetic); recording one would show the lab PC's screen unless a full-monitor pattern covers it.
- Decide the 10-bit announce's colour space if the live run shows the host writes something else than BT.2020 into the VUI (we ask for BT.2020 limited, `encoderCscMode` 4; when the decoder states nothing, the blit assumes the same).

---

# Design note: true fullscreen and HDR for solclient

Written by a read-only Opus design pass on 2026-12-19 (our own files and Microsoft's documentation only). Line numbers are of
`lab/own-client` at a8f219c.

## Summary
1. **Exclusive fullscreen: do not build it.** Borderless + `ALLOW_TEARING` already matched Moonlight at 1080p200 (5.00 ms against
   5.01 ms, 10/10 sessions). On D3D11, exclusive mode loses both tearing-at-Present and the waitable swap chain (our measured 11 ms
   against 23 ms win).
2. Solinear's `--display-mode fullscreen` maps to our borderless mode. The cheaper win is making borderless reach independent flip:
   activate the window when it goes fullscreen at the user's request (today it is shown without activation).
3. **HDR: build it in slices, behind a flag that is off by default.** Start with 10-bit SDR (HEVC Main10 decoded as P010, converted
   by the video processor into the existing BGRA swap chain): buildable and testable here without an HDR screen. The true HDR swap
   chain comes last and needs the owner.
4. Ask for HDR only when the window's display currently reports HDR. Never tone-map in the client. Leave `SetHDRMetaData` out
   (Microsoft now advises against it).
5. Nothing needs a display mode change. The one step that could touch this PC's display (a launch with `hdrMode=1` against the lab
   host, which runs on this same PC) is left to the owner.

## Part 1: true (exclusive) fullscreen

### What it means on Windows 10/11 with a flip-model swap chain
- Exclusive fullscreen is `IDXGISwapChain::SetFullscreenState(TRUE, output)`: DXGI owns the output. On Windows 10+ a flip-model
  swap chain in exclusive mode is usually handled by "fullscreen optimizations": in practice a borderless window that DWM hands to
  independent flip. Real legacy exclusive happens only when that is turned off.
- Independent flip in borderless needs a flip-model chain, a window covering the monitor exactly, nothing above it, and a back
  buffer of a scan-out format at monitor size. DWM then stops composing. Microsoft's "For best performance, use DXGI flip model"
  page calls flip-model borderless "effectively equivalent or better" than exclusive, and says `ALLOW_TEARING` lowers latency below
  the waitable object, even in a window when multi-plane overlays are available.
- What we have: `Present(0, ALLOW_TEARING)` in a windowed flip chain was on time in 10/10 sessions at 1080p200 and 1080p60, the
  same as Moonlight (NOTES.md:295-297, 416-423). Not confirmed from outside that DWM stopped composing (NOTES.md:426).

### What exclusive would cost (Microsoft's docs)
- No `DXGI_PRESENT_ALLOW_TEARING` (returns `DXGI_ERROR_INVALID_CALL` in exclusive mode); `present_args` (present.rs:276-278) would
  drop the flag.
- No waitable swap chain: `FRAME_LATENCY_WAITABLE_OBJECT` is unsupported in full-screen mode unless the API is D3D12; we are D3D11
  (present.rs:264-273, 518-524, 540-554). Needs a differently created chain and another pacing loop.
- Focus required: `SetFullscreenState` fails with `DXGI_ERROR_NOT_CURRENTLY_AVAILABLE` without keyboard focus or when occluded.
  Our window is never activated (present.rs:419, 683, 696): a borderless fallback is mandatory.
- Bookkeeping: `ResizeBuffers` after every transition (present.rs:733-746); `Drop` (present.rs:903-919) must leave exclusive
  first; our Alt+Enter is deliberately DXGI-free (present.rs:525).
- Alt-Tab, notifications and Solinear's floating toolbar (SLOT.md:96) occlude the window and kick it out of exclusive mode.
- Multiple monitors: whether the other monitor flickers on a legacy transition is not documented.

### Can it be entered without a mode change?
- Certain: DXGI changes the display mode on a fullscreen transition only with `DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH`;
  `ResizeTarget` requests a mode; without both the resolution stays the desktop's ("size and resolution will not change, but the
  color depth may").
- Not certain: exact refresh rate kept; a momentary blank; second-monitor flicker; behaviour with HDR on.
- Consequence: no automated test on this PC may call `SetFullscreenState(TRUE)`.

### Recommendation
Do not build it. Instead:
1. Map Solinear's `fullscreen` display mode to `Config::fullscreen` (borderless); SLOT.md:78 says "exclusive deliberately not
   offered".
2. `toggle_fullscreen` / `enter_fullscreen` (present.rs:570-574, 677-698) use `SWP_NOACTIVATE`; a never-activated window may stay
   under the topmost taskbar, which keeps DWM composing (NOTES.md:11, present.rs:566-569). One `SetForegroundWindow(hwnd)` when
   going fullscreen at the user's request would fix it; needs an owner check (focus behaviour with Solinear).

If the owner insists (opt-in, off by default): flag `PresentOpts::exclusive` (present.rs:243-259), `play --exclusive`,
`Config::exclusive_fullscreen` (slot.rs:27-71, 369). Chain created with neither `ALLOW_TEARING` nor the waitable flag
(`swap_flags`, present.rs:264), never `ALLOW_MODE_SWITCH`. Enter: borderless steps first, then if foreground
`SetFullscreenState(TRUE, None)` + `ResizeBuffers`; on `NOT_CURRENTLY_AVAILABLE` stay borderless and log. Each turn `pump` checks
`GetFullscreenState` and falls back. `present_args` never passes `ALLOW_TEARING` then. `Drop`: `SetFullscreenState(FALSE)` first.
Verifying independent flip without PresentMon: no documented in-process API; indirect evidence from `GetFrameStatistics`
(win/display.rs); an ETW capture needs admin. All of it would be the owner's hand test (our bench cannot measure fullscreen: the
window covers the pattern, NOTES.md:337, 351).

## Part 2: HDR

### End to end, per SPEC.md
1. Capability: `ServerCodecModeSupport` bit 0x200 = HEVC Main10 (SPEC.md:122, 131), parsed into `ServerInfo::codec_support`
   (serverinfo.rs:144), unused. App list `IsHdrSupported` (SPEC.md:250) = `App::hdr` (apps.rs:13, 54).
2. Launch: `hdrMode=1` requests HDR (SPEC.md:290). The clientHdrCap fields are ignored by this host.
3. RTSP ANNOUNCE: `x-nv-video[0].dynamicRangeMode:1` = 10-bit (SPEC.md:459); `bitStreamFormat:1` = HEVC; `encoderCscMode` bit 0
   full range, bits 1+ colour space (SPEC.md:458): BT.2020 limited is 4; today we send 2 (BT.709 limited, rtsp.rs:152-153).
4. Host: with `dynamicRangeMode` 1 the stream is 10-bit; it is HDR only when the host display is in HDR (SPEC.md:459). Message
   0x010e (27 bytes, SPEC.md:760-775) at each encode-session start: `enabled` 0 + zeroed metadata for SDR, else BT.2020 primaries
   (1/50000 units), max/min luminance, MaxCLL/MaxFALL; re-sent after a display reinit (the mode can change mid-stream).
   Unknown: which matrix/range the host uses for HDR whatever `encoderCscMode` says: read it from the decoder.
5. Decode: the MF HEVC MFT outputs NV12 or P010; the input type must carry the Main10 profile for 10-bit; on D3D11 the texture is
   `DXGI_FORMAT_P010`. The output type carries `MF_MT_VIDEO_PRIMARIES`, `MF_MT_TRANSFER_FUNCTION` (2084 = PQ), `MF_MT_YUV_MATRIX`,
   `MF_MT_VIDEO_NOMINAL_RANGE` from the VUI: the stream's colour space comes from those.
6. Swap chain (HDR): `R10G10B10A2_UNORM` + `IDXGISwapChain3::SetColorSpace1(RGB_FULL_G2084_NONE_P2020)` after
   `CheckColorSpaceSupport`. scRGB FP16 kept in reserve. No `SetHDRMetaData` (Learn page warns against it).
7. Video processor: `ID3D11VideoContext1::VideoProcessorSetStreamColorSpace1(YCBCR_STUDIO_G2084_LEFT_P2020)` and
   `SetOutputColorSpace1(RGB_FULL_G2084_NONE_P2020)`, after `ID3D11VideoProcessorEnumerator1::CheckVideoProcessorFormatConversion`.
   10-bit SDR: in `YCBCR_STUDIO_G22_LEFT_P709` (or P2020 if the decoder says so), out `RGB_FULL_G22_NONE_P709` into the BGRA chain.
   The `...1` calls replace the legacy bitfield calls at present.rs:332-335 for all streams (closes NOTES.md:720-721).
8. Display detection: enumerate outputs on ALL adapters (this PC has a discrete and an integrated GPU), pick the largest intersection with the
   window; `IDXGIOutput6::GetDesc1().ColorSpace == RGB_FULL_G2084_NONE_P2020` = HDR on; re-check when `IsCurrent()` is false or on
   move/size. Not `GetContainingOutput`.
9. SDR display: do not ask for HDR. 10-bit SDR stays allowed. Display turning SDR mid-stream: keep the PQ chain, DWM clips.
10. Overlay: a D2D DXGI-surface target does not support R10G10B10A2; the overlay (win/overlay.rs:68-75) turns itself off cleanly
    (present.rs:768-773, 622-627). Accept "no overlay in HDR" first; later a BGRA text texture as video-processor stream 1.

### What helps or blocks in the code
- Helps: D3D11-aware HEVC MFT on the window's device (decode.rs:48-114); `STREAM_CHANGE` re-selection (decode.rs:157); per-frame
  input views; `App::hdr` / `codec_support` parsing; `HostMessage::HdrMode` (control.rs:22, 32); `ResizeBuffers(.., UNKNOWN, ..)`.
- Blocks: decoder accepts only NV12 (`set_output_type`, decode.rs:116-128); input type has no profile (decode.rs:102-107); decoder
  built before negotiation (play.rs:165-170, slot.rs:370), rebuilt only on a codec change (play.rs:280-283); colour space fixed
  (present.rs:334); swap chain format fixed (present.rs:509); HDR message dropped in `step_for` (stream.rs:69-73) and
  `HostMessage::decode` reads only byte 0.
- Silent wrong output: `Window::screenshot` / `bmp` (present.rs:878-947) assume BGRA; the bench barcode read
  (win/bench.rs:114-115) takes one byte per column (P010 needs the high byte, `row[2*i + 1]`); tests/win_decode.rs:41 `read_nv12`
  is 8-bit only.

### Testable without an HDR display or a display change
- Unit: SDP with 10-bit on (`dynamicRangeMode:1`, `encoderCscMode:4`, HEVC); default off stays byte-identical (fixtures
  `tests/fixtures/rtsp/5.req`, rtsp_replay, apps_replay); `&hdrMode=1` only when on; the 27-byte 0x010e parser; the rule "ask HDR
  only if flag, host mask 0x200, app `IsHdrSupported`, decoder Main10, display HDR"; output-type to `DXGI_COLOR_SPACE_TYPE` map.
- Offline decode: a Main10 clip made like `testsrc2.h264` (ffmpeg libx265 `-pix_fmt yuv420p10le`; whether this ffmpeg has libx265
  is unverified), through the packetizer fixture path, asserting a P010 texture and 16-bit pixel values; plus
  `CheckVideoDecoderFormat(HEVC_VLD_MAIN10, P010)`.
- Live 10-bit SDR against the lab host (`dynamicRangeMode:1` without `hdrMode`): SPEC says 10-bit SDR and `enabled` 0. Caveat: the
  host is this PC and SPEC does not say that leaves the host display untouched: first run with the owner watching.
- Read-only capability queries (`CheckColorSpaceSupport`, `CheckVideoProcessorFormatConversion`) change nothing: log them.
- Owner + HDR screen: any `hdrMode=1` launch; the PQ chain on a real HDR monitor; SDR/HDR toggling mid-stream; moving between
  monitors; independent flip with the HDR format.

### Build order (each behind a flag, off by default)
- A: announce and parse. `StreamConfig::ten_bit` (session.rs:9-21; constructors: main.rs:77, 85, 100; tests/apps_replay.rs:52;
  tests/common/mod.rs:41; tests/lab.rs:189, 269, 379, 630, 986; tests/rtsp_replay.rs:25, 53; rtsp.rs:251); `sdp()`
  (rtsp.rs:152-153); `HostMessage::HdrMode` with the full metadata (control.rs:22, 32, 226). Tests: the unit tests above.
- B: P010 decode offline. decode.rs:102-107 Main10 profile; decode.rs:116-128 accept P010, colour attributes on `Picture`
  (decode.rs:13-19). Test: Main10 clip in tests/win_decode.rs + `read_p010`.
- C: 10-bit SDR live. Video processor `...ColorSpace1` from `Picture` (present.rs:318-341); bench.rs:114-115 high byte;
  `slot::Config::ten_bit` (slot.rs:27-71, 369-399), `play --10bit` (main.rs:140-166), decoder with `ten_bit` (play.rs:141-170);
  gate on `codec_support & 0x200` (session.rs:63). Test: lab live test; owner present for the first run.
- D: HDR swap chain (`Config::hdr`, implies ten_bit). Display probe over all adapters; `hdrMode=1` in the launch URL
  (session.rs:74-78) only when `hdr` and the display is HDR; on 0x010e `enabled` (stream.rs:69-73) or at start: `ResizeBuffers`
  with R10G10B10A2 (present.rs:733-746), `SetColorSpace1`, PQ output; chain created at present.rs:506-517 with the format in a
  `Window` field; `screenshot` refuses non-BGRA (present.rs:879-886); overlay off. Test: read-only checks automated, rest owner.
- E (optional): overlay as a second video-processor stream.

### Risks and unknowns
- Host: matrix/range for HDR; whether `hdrMode=1` makes Apollo change the host display (here: this PC); whether 0x010e is re-sent
  reliably.
- Driver/decoder: the P010/PQ to R10G10B10A2/PQ conversion may be unsupported on one GPU (check, fall back to SDR); the store HEVC
  extension may decode Main10 in software above 1920x1088.
- The decoder is chosen before the stream: a host that refuses 10-bit leaves a Main10-configured decoder (rebuild on mismatch).
- Wrong-adapter output detection on this hybrid-GPU PC. The mid-stream switch mixes a format change with the waitable object and
  the `ResizeBuffers` flags (must stay identical, present.rs:262-263).
- Not checked: whether `windows` 0.61 exposes `ID3D11VideoContext1`, `ID3D11VideoProcessorEnumerator1`, `IDXGISwapChain3`,
  `IDXGIOutput6` under the enabled features; whether this ffmpeg has libx265; the exact MF attribute for the HEVC profile on the
  decoder's input type (`MF_MT_MPEG2_PROFILE` named from memory).
