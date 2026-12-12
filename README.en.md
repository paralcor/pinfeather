<div align="center">

<img src="assets/icon/png/pinfeather-app-icon-512.png" alt="Pinfeather" width="96">

# Pinfeather

Local clipboard history for Windows

[简体中文](README.md)

<p align="center">
  <a href="https://github.com/paralcor">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="assets/brand/paralcor-horizontal-dark.png">
      <img alt="PARALCOR" src="assets/brand/paralcor-horizontal-light.png" width="120">
    </picture>
  </a>
  <br>
  <sub>Pinfeather is a product of the PARALCOR brand.</sub>
</p>

</div>

## The name

The Chinese name, 片羽 (piàn yǔ), means a single feather: light enough to pick up without a thought, and to drift elsewhere on the wind.

It comes from the idiom 吉光片羽. Even one feather left by the Jiguang, a mythical beast, was a treasure, so the phrase came to mean small fragments that are precious. Most of the sentences, links and images you copy every day are fragments like that.

片羽 also sounds like 片语, "a few words". That is what a clipboard carries: a few words passing through your fingertips.

The English name, **Pinfeather**, is a new feather just coming in on a young bird, still wrapped in its sheath. And on a clipboard, `pin` is the action that keeps something important in place.

## Try the Windows x64 preview candidate

**Back up an earlier preview before launching.** `Start-Preview.cmd` reuses the previous preview directory. Opening an older database upgrades it to v4. Earlier builds cannot open the upgraded database. Make a backup in the old app, exit, keep the original directory and [restore into a new directory](PREVIEW.md#离线恢复).

For a first-time trial, extract the portable package and launch `Start-Preview.cmd`. A new instance starts with capture paused and stores its data in `%LOCALAPPDATA%\Pinfeather-Preview`. In the main window, open **集合与模板** to add, reorder and edit independent copies of text. Fill in a template, preview the result, then copy it or export Markdown. PNG files can be exported separately from history.

CLI and MCP access is off by default. An explicit grant gives a local client with the temporary token read access to one collection snapshot. See the [preview guide in Chinese](PREVIEW.md) for setup and revocation.

Clearing history leaves collection copies intact.

## Current status

- **Capture and search.** Start or pause capture manually. Keep text, links, and supported formats from the source app. Search for a literal substring or match all or any terms, including quoted phrases. Combine filters for type, source, date, tag and favorites.
- **Manage history.** Automatic cleanup and starring a second consecutive copy are opt-in. Preview how age, count and payload limits affect unstarred history before applying them. Enabled cleanup runs on startup even if capture is paused.
- **Organize and reuse.** Switch between rows and cards, adjust the theme, density and panel layout, and move or copy items between columns on the collection board. Preview cleaned text and dynamic templates before copying. Reading clipboard text for a template requires a separate explicit action.
- **Quick panel.** Press `Ctrl+Alt+V` by default to open the panel, or pick a `Ctrl+Alt`, `Ctrl+Shift`, or `Ctrl+Alt+Shift` plus `A–Z` combination in the main window (changes apply immediately and persist per data directory; conflicts keep the previous hotkey). Enter a search term, press Down to browse, and press Enter to copy plain text; press `Esc` in search or browse mode to dismiss the panel (unless an IME composition or confirmation key is active). The panel closes after a successful copy so you can press `Ctrl+V` in the target app. Select text entries across searches, reorder them, and copy them as one block while keeping the panel open.
- **Companion editor.** Keep `pinfeather.exe` and `pinfeather-editor.exe` in the same folder to launch the single-line companion note (`512` UTF-16 code units max, drag selection, horizontal scroll, `Ctrl+A`, `Ctrl+Z`; contents are not saved on close) from the main window. When invoking the quick panel from this editor, only clicking the explicit paste-back button replaces the selection; Enter still copies plain text only.
- **Images.** Capture PNG and common DIB or DIBV5 bitmaps. Bitmaps are stored as PNG. Preview a thumbnail and use Copy image to offer both PNG and a compatible bitmap. Enter still copies text on entries that contain both formats. Both copy buttons keep the preview open.
- **Local management.** Set app exclusions, delete individual unstarred entries, clear unstarred history, and back up saved history. Restore a backup to a new data directory. [History management and recovery (Chinese)](rumo_clipboard_handoff/docs/pinfeather_personal_history.md)
- **Known limits.** Image support depends on the source and target apps. Unsupported or oversized images may be skipped. Earlier single-machine manual cross-app checks (Edge, VS Code, Windows Terminal, Microsoft Pinyin, companion editor, and elevated-target refusal), 1k–100k Release Store search benchmarks, and 50-run interactive hot-panel latency checks passed on Windows 11 Home (build 26200 x64); universal external-app auto-paste remains deferred, and interactive cold-start, interactive memory transitions, real UI search timing, and multi-device matrices remain open.

## Run and verify

On Windows with Node.js, the Rust MSVC toolchain, C++ build tools, and WebView2, run these commands from the repository root. Capture starts paused by default. The main window lets you opt in to restoring the last manual capture state for the current data directory. Use `--start-paused` to force a paused start.

```powershell
npm ci
.\tools\dev.ps1 -DataDir '<absolute path to an isolated data directory>'
```

To build the portable preview, run `.\tools\build-release.ps1 -Preview -OutputDir '<new absolute path>'` after `npm ci`. It includes the host, companion editor, CLI, restore tool, launcher, guide, license and SHA-256 manifest. Omit `-Preview` for the host and companion editor alone.

Run `npm test` and `npm run build` for frontend checks. See the [contributing guide](CONTRIBUTING.md#构建与检查) for Rust tests, desktop builds, and checks by area. See the [run guide (Chinese)](rumo_clipboard_handoff/docs/pinfeather_development.md) for desktop clipboard, quick panel, and restart checks.

## Contributing

- [Project handoff](rumo_clipboard_handoff/docs/pinfeather_project_handoff.md) (Chinese): product direction, roadmap and technical review
- [UI prototype](design/prototype/README.md) (Chinese): screens and interactions you can open in a browser, and the libraries to build them with
- [Contributing guide](CONTRIBUTING.md): rules for issues and pull requests

Suggestions are welcome as [issues](https://github.com/paralcor/pinfeather/issues/new/choose). Please report security problems privately as described in [SECURITY.md](SECURITY.md).

