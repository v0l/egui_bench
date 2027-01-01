# Changelog

## Unreleased

- The `gpu` feature: `gpu::run` opens an eframe window that survives a full or lost GPU by rebuilding it, then trying the software adapter, then returning an error.
- The `viewer3d` tracer draws occlusion and emission maps and masked and blended material alpha. UV transforms and explicit mip chains are still GPU raster only.

## 0.11.0

- Breaking: `viewer3d` struct literals need the new fields. `Pbr` has `uv_transform`, `alpha`, `base_alpha` and `occlusion_strength`, `Surface` has `occlusion_map` and `emission_map`, and `Scene` has `explicit_images`. The defaults draw as before.
- `viewer3d` draws occlusion and emission maps, opaque, masked and blended material alpha (`AlphaMode`), a shared UV transform, and explicit mip chains with sRGB or numeric sampling (`ExplicitImage`). These are GPU raster only; software drawing and tracing refuse them.
- `link_menu` gives a link a right click menu to open or copy it.
- `system::android::attach` connects copy, paste and open link to Android, which egui-winit keeps inside the app. `system::bridge` takes any other `System`.
- `segments` and `tabs` that do not fit after other widgets in a wrapped row start a new row instead of drawing off screen, and two `segments` in one row no longer need `push_id`.

## 0.10.0

- The agent moves to v0l/agentbench: `agent-core` (tools, workspace, grants, MCP, language servers, sandbox, web, skills), `agent-ui` (chat, pane, settings, `Agent`, `Host`, `serve`) and `agent-voice` (Whisper, Phonon, the speech client and audio helpers). The `agent`, `sandbox`, `mcp`, `speech`, `speech-cuda` and `speech-metal` features and the `egui_bench::agent`, `egui_bench::speech` and `egui_bench::voice` modules are removed.

## 0.9.8

- `gix` is gated off wasm32, so web builds no longer pull it in.

## 0.9.7

- `chat` draws turns like agentbench: railed user blocks, plain markdown replies, folded thinking, copy and regenerate links, a live spinner, `header`, `fault`, `ask_box_with` and `transcript_with`.
- Add `rail_block` to the prelude.

## 0.9.6

- Add the `chat` feature: transcript bubbles, ask box, conversation list and context bar for a plain model chat, with no tokio or reqwest.
