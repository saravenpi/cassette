# Changelog

All notable changes to zboub69 are recorded here.

## [0.1.0] - 2026-09-24

The first release: a keyboard-only terminal DAW.

### Added

- Session view: a track list of MIDI and audio tracks, each with named blocks, a
  `+` slot, a level meter and a volume, plus an inspector for the selected track.
- Block editing: `A` adds a block, `D` deletes the block under the cursor, `enter`
  renames it, and left/right move between blocks.
- Transport: play/stop, tempo, looping and a bar/beat readout.
- A polyphonic synth with waveform and ADSR instrument presets, played from the
  keyboard over two octaves, with the keyboard octave shifted by page up/down.
- Mixer: volume, pan, mute, solo, and smoothed level meters.
- Audio backends: cpal, an ffplay subprocess, loopback TCP for SSH sessions, and
  a silent backend for headless runs.
- Input adapters for MIDI and OSC.
- A plain-text renderer: `zboub69 --headless`.
- A debug-only test that runs the audio path under `assert_no_alloc`.

### Removed

- The step sequencer, the step grid and the pattern model, replaced by blocks.
- Offline rendering and the WAV bounce (`E`).
- Performance recording of live notes.

## [0.2.0] - 2026-09-24

The interface moves out of the terminal. The audio engine is unchanged in kind and
still owns all timing and synthesis.

### Added

- A desktop app: a SvelteKit frontend served by a Tauri shell, with the engine
  running on a thread of its own. Keys and clicks both drive it.
- `ZBOUB_STREAM_PORT`, a front door for the audio-over-SSH streaming backend.
- Keymap unit tests: `cd app && bun test`.
- A full per-platform icon set, and explicit bundle targets (`deb`, `appimage`,
  `nsis`, `dmg`) in place of `all`.
- The app header renders `backendNote`, so the stream port is visible.

### Changed

- The crate is renamed `terminal_daw` to `zboub69`, and is now library-only.
- `ui::view::UiState` is the wire contract and derives serde; `events::Event` is
  the intent vocabulary the webview sends back.

### Fixed

- The `cpal` feature did not compile (`render` was an immutable binding). The
  backend had been dead code behind a non-default feature. Found by building the
  shell, which enables the feature.
- Space could fire a focused transport button, because only the keydown default
  was cancelled. A button runs its Space activation on keyup.
- The README listed `S` for solo; the keymap binds `O`, because `S` is a piano note.
- Keyup read the note pitch without consulting rename mode.
- `cargo doc` warned on a private intra-doc link.

### Removed

- The terminal interface: `ratatui`, `crossterm`, `src/main.rs`, the terminal
  keymap and input handler, the terminal lifecycle, and the `--headless` and
  `--stream-port` flags.

## [0.3.0] - 2026-09-25

The session view becomes a timeline. A block now sits at a position and holds a
length, a track carries MIDI or audio, and an audio sample dropped on a lane plays
when the playhead reaches its block. This release removes public API: see
Removed.

### Added

- The timeline: a bar/beat ruler, one lane per track, blocks placed at an absolute
  beat position with a length in beats, and a playhead.
- A left sidebar with three panes: a file browser over `$ZBOUB_SAMPLES_DIR` (else
  `~/Music`), the built-in voices, and the selected track's voice editor.
- A WAV decoder for PCM 8/16/24/32-bit and IEEE float 32/64-bit, downmixed to
  mono, with a 256 MiB file ceiling.
- Sample playback: a fixed 8-slot pool allocated before the stream starts, fed by
  an `rtrb` ring, with one sample voice per track started by the playhead.
- A block's end cuts its sample with a short fade, so a sample longer than its
  block is not left running past it.
- Block dragging, including across tracks, with grid snapping, `alt` to drag free,
  right-edge resizing, and zoom from 8 to 256 pixels per beat.
- An 8-colour track palette keyed by track index.
- Five Tauri commands for the file browser: `samples_root`, `list_samples`,
  `home_dir`, `parent_of`, `read_waveform`.

### Changed

- `Block` carries `start_beats`, `length_beats` and `source`. `Track` keeps its
  blocks in start order and names new ones from a counter that never repeats, so
  two blocks on a lane cannot share an automatic name.
- The audio thread learns about blocks as `RtCommand::SetBlocks`, one
  `MirroredBlock { start_beats, end_beats, slot, gain }` per block, replacing a
  whole lane at once.
- `UiState` gained `lengthBeats`, `bars`, `beatsPerBar`, `presets` and a per-track
  `gain`; `BlockView` carries its start, length and source.
- `src/app.rs` became `src/app/{mod,timeline,tracks,samples,transport}.rs`.
- The sample ring is sized to hold the largest load whole, because a load sends
  one message per frame.
- The frontend is split into `Sidebar`, `FileBrowser`, `VstPane`, `EffectsPane`,
  `Transport`, `Ruler`, `Timeline`, `TrackHeader`, `TrackLane`, `Block`,
  `Playhead` and `StatusBar`, with `geometry.ts` owning the beat-to-pixel maths.

### Fixed

- A block at the top of the timeline never started. The render core now schedules
  blocks over the buffer it is about to render, so the first block on every lane
  sounds, and a one-shot shorter than a buffer is no longer dropped.
- Every dropped sample was silent: the mirror's gain compared a length in beats
  against a release in seconds, which drove almost every block to zero, and a
  sample voice refuses a gain that is not positive.
- Any sample longer than about 1.5 s was refused, and the status blamed the audio
  thread, because the ring held fewer messages than one load needs.
- A resync rebuilt every lane without its sample slot, silencing audio blocks
  until the next edit. `App::tick` re-pushes each lane after a resync.
- The file browser invoked `parentOf` and `readWaveform` while the shell
  registered `parent_of` and `read_waveform`, so the breadcrumb's up button and
  every waveform were dead.

### Removed

- The session view's list of named block slots.
- `BlockName`, `RtCommand::AddBlock`, `TrackView::add_slot` and
  `app/src/lib/types.ts`, all replaced by the timeline model.

## [0.4.0] - 2026-09-25

Universal audio decoding, arbitrary sample lengths, low-latency playback, timeline seeking, and file browser filtering.

### Added

- Universal audio file decoding via Symphonia: MP3, FLAC, M4A, AAC, OGG, Opus, AIFF, and WAV.
- Native OS drag and drop: dropping audio files from the file manager directly onto timeline lanes.
- Timeline seeking: clicking or dragging on the ruler seeks the transport to that beat.
- `Event::Seek` and `RtCommand::Seek` transport control.
- Non-audio file filtering in the file browser: hidden by default with a count and toggle button.

### Changed

- Sample pool supports arbitrary length audio files through `Arc<[f32]>` buffers without allocations on the audio callback.
- Sample drops within two beats of lane start snap to beat 0.0.

### Fixed

- Audio truncation at 480,000 frames (sample pool) and 200,000 frames (Tauri waveform decoder).
- External file loading: removed sample root directory restriction from waveform reader.
- Playback delay: blocks covering the playhead now start immediately when the track is idle.
- Subprocess latency: added low-delay flags to `ffplay` pipeline and requested 256-frame buffers in `cpal`.

## [0.5.0] - 2026-09-25

Right-aligned track headers, custom UI palette, square geometry, ruler grid alignment, and project audio export and recording.

### Added

- Project audio export: offline render to standard 16-bit stereo WAV with release tail via `ExportAudio` and `encode_pcm16`.
- Take and project recording: direct recording to timestamped WAV files via `RecordAudio` and the transport `Rec` button.
- Project definition serialization: export session structure (tracks, tempo, blocks, presets) to JSON via `ExportProject`.
- Per-track height resizing: drag the bottom border of any track row to adjust its height between 32px and 300px; double-click to reset.
- Transport controls: added `Rec`, `Export WAV`, and `Save` buttons to the header bar.

### Changed

- Background color updated to `#0B0B0B` and primary accent to `#E55B3F`.
- Track palette updated to five distinct tones: `#84B7BD` (blue), `#A8B365` (green), `#D9AF67` (yellow), `#E55B3F` (orange), `#947164` (brown).
- Geometry updated to strict square corners: removed all `border-radius` across the application.
- Track headers (name, type, mute, solo, faders, meter) moved to the right side of lanes, sticky to the right edge.
- Default track height increased from 24px to 64px for clearer waveform rendering and control layout.

### Fixed

- Ruler and track grid misalignment: lanes and ruler now both start at x=0 with identical width and zero playhead offset.

## [0.6.0] - 2026-09-25

macOS frameless overlay, project loading, flat SVG grid lines, and browser renaming.

### Added

- Project loading: load and restore session structure, BPM, blocks, and sample references from JSON via `LoadProject` and `App::load_project`.
- Project loading in UI: transport `Load` button with file picker, `.json` drag and drop on the window, and double-click to load from the browser.
- Frameless overlay on macOS: `titleBarStyle: Overlay` with `hiddenTitle: true` and macOS-aware top bar padding to integrate window controls cleanly.

### Changed

- Transport export button renamed from "Export WAV" to "Export".
- Sidebar tab renamed from "File browser" to "Browser".
- Timeline lane grid background replaced with flat SVG vector lines, removing all CSS gradients.

## [0.7.0] - 2026-09-26

Renamed project to cassette, updated repository and directory, and created desktop squircle icons.

### Added

- Desktop squircle icon derived from `solar:cassette-2-bold-duotone` on `#0B0B0B` background for macOS (`.icns`), Windows (`.ico`), Linux, iOS, and Android.
- `CASSETTE_SAMPLES_DIR` and `CASSETTE_STREAM_PORT` environment variables with fallback to legacy `ZBOUB_*` variables.
- Support for loading both `cassette-project-*.json` and legacy `zboub69-project-*.json` project files.

### Changed

- Project and repository renamed from zboub69 to cassette (`saravenpi/cassette`).
- Default branch renamed from master to main.
- Rust audio engine crate renamed to `cassette`.
- Tauri desktop shell renamed to `cassette-app`.
- Sample audio file renamed to `cassette-mix.wav`.


## [0.8.0] - 2026-10-26

A review pass over the whole codebase. Audio-thread hazards, export and project loading are fixed; looping and the Load dialog now work.

### Added

- Looping: with loop on, the playhead wraps at the end of the last block. Loop is on by default.
- Project files carry a `version` field and are validated on load: tempo, block start and length, volume, pan and block and track counts are clamped, and blocks are kept sorted.
- A Tauri dialog for the Load button, so the chosen project file is the one loaded.
- Keyboard import and load in the file browser (Enter), and keyboard resize of track rows.
- Multi-file drops are placed end to end, using each block's real length.
- A decode ceiling of 10 minutes, with truncation and early-stop reported in the status line.

### Changed

- Beat position and block scheduling are computed in `f64`, and tempo is no longer rounded to whole frames per beat, so non-integer tempos no longer drift.
- The ffplay and TCP backends write on a separate thread through a bounded queue and drop audio instead of stalling the render thread.
- File browser commands run off the UI thread. Symlinks inside the sample root are followed.
- Project and WAV files are written atomically.
- Seek and stop fade sample voices out instead of cutting them.

### Fixed

- Audio export ignored each sample's rate, so non-44.1 kHz files exported at the wrong speed and pitch.
- `SampleMsg::End` could panic the audio thread on an out-of-range slot.
- The block mirror and sample buffers could be freed on the audio thread.
- Loading a project left the previous project's samples, held notes and rename prompt in place.
- Mix and voice changes to two tracks in one frame dropped the first change.
- The drag-drop listener leaked when the page unmounted early.
- The window title bar could not be dragged on macOS.

### Removed

- Dead helpers used only by tests (`block_at`, `contains`, `is_audible`, `utils::math`).

## [0.9.0] - 2026-10-26

MIDI blocks hold notes, the render core plays them, and a piano roll edits them.

### Added

- Notes in MIDI blocks: pitch, start, length and velocity, up to 512 per block, saved in the project file. v0.8.0 projects still load.
- The render core starts each note as the playhead reaches it and releases it after its length; the audio export renders notes too.
- A piano roll under the timeline, opened by double-clicking a MIDI block or pressing `P`: click adds a note, drag moves or resizes it, the wheel sets velocity, `del` removes it, and the keys on the left audition pitches.
- A note preview inside MIDI blocks on the selected track.

### Changed

- A loop wrap releases every synth voice, so a note crossing the loop end stops there.
- The UI snapshot carries notes only for blocks on the selected track.

### Removed

- `RenderCore::peaks`, which nothing called.

## [0.10.0] - 2026-10-26

Loop points, frame-accurate note starts, and a review pass over v0.9.0.

### Added

- Loop points: shift-drag on the ruler draws a loop region, double-click it to loop the whole song again. The region is saved in the project file.
- `noteCache.ts` and a `notesRevision` per track: the webview sends back the revisions it holds and the engine leaves those notes out of the snapshot.

### Changed

- Every MIDI block carries its notes in the snapshot again, so note previews show on every track.
- The render core cuts each buffer at the next note start and sample block edge, so they start on their own frame instead of up to one buffer early.
- The sample ring holds 64 messages instead of 480 016.

### Removed

- The `Begin`, `Frame` and `End` sample messages and the 15 MB pool they filled. Only tests used them; a sample now arrives whole, as an `Arc`.

## [0.10.1] - 2026-10-26

### Added

- `mise.toml`: pinned Rust and bun, plus `deps`, `install`, `dev`, `build`, `test` and `check` tasks for Linux, macOS and Windows.

### Fixed

- `tauri dev` failed on Node older than 20.19: Vite now runs on bun, so Node is not needed.
- `tauri dev` refused to start because `@tauri-apps/api` 2.11 did not match the 2.12 Rust crate; the JS packages are now 2.12.

## [0.11.0] - 2026-10-26

### Added

- Split a block at the playhead with `B` or `Ctrl/Cmd+E`; the right half of an audio block keeps playing from where the cut fell.
- Duplicate a block with `Ctrl/Cmd+D`; the copy lands right after the original.
- A left-edge handle trims a block's start while its end and its material stay in place.
- `Shift`-drag on an audio block's right edge stretches it by changing the playback rate (0.25x to 4x); a badge shows the rate.
- Right-click context menus on blocks, empty lane space and track headers, keyboard-navigable per the WAI-ARIA menu pattern; `Shift+F10` or the menu key opens the selected block's menu.
- Blocks store `offsetSeconds` and `rate`; older projects load with defaults.

### Fixed

- Starting or seeking into a sample recorded at another sample rate began at the wrong position.
- `Ctrl`/`Cmd` chords no longer play notes or fire plain-key commands.

## [0.12.0] - 2026-10-26

### Added

- Undo and redo for every edit to the song: `Ctrl/Cmd+Z`, `Ctrl/Cmd+Shift+Z` or `Ctrl+Y`, plus Undo and Redo buttons in the transport. A drag or a fader move is one step; selection, the transport and the loop region are not undone.
- A dashed hover line follows the pointer across the lanes and marks the beat a split or a click lands on, with a `bar.beat.hundredths` readout; `Alt` frees it from the grid.
- `B` splits the block under the pointer at the hover line, falling back to the selected block at the playhead.

### Fixed

- A sample kept ringing past its block after a split, duplicate or move during playback; deleting the block under a playing sample now fades it out.
- Dragging a MIDI block's left edge past a note and back deleted the note; the trim is now applied on release.
- Audio blocks drew the whole file whatever their offset, rate and length; they now draw the part they play.
- The stretch preview ran past the 0.25x to 4x rate limit and jumped on release.
- A refused split used up a block name.
- `AltGr` counted as `Ctrl`, so `AltGr+E` split a block; chords no longer type letters into the rename prompt.

## [0.13.0] - 2026-10-26

### Added

- The snap grid follows the zoom: the finest step from 1/16 beat to 2 beats that stays at least 12 px wide, drawn as faint lines on the lanes and named in the header corner.
- `Ctrl`/`Cmd` + scroll, or a trackpad pinch, zooms the timeline around the pointer.

### Changed

- The interface follows the Kono design language: the Undefined font (never bold), a black and `#111` palette with a sage green accent, square uppercase controls, dividers instead of boxes, and muted Kono track colours.
- The top bar no longer shows the "cassette" wordmark.
- The piano roll draws notes in green instead of the track colour.

## [0.13.1] - 2026-10-26

### Fixed

- Sliders drew the webview's rounded native thumb and track; they are now square, with a 2 px track that fills green up to the value and a square green thumb.

## [0.14.0] - 2026-10-27

### Added

- MIDI recording: `F9` or the Rec button arms it and starts the transport. Played notes land in the MIDI block under the playhead, or in a new block that starts on the note's bar and grows bar by bar as the take continues. A take is one undo step, and a hardware MIDI keyboard records the same way.
- A marker, like Ableton's insert marker: double-clicking an empty spot on a lane selects that track and puts the marker on the snapped beat. Play starts from the marker, `Stop` returns to it, and a second `Stop` goes back to the top.
- A detail pane under the timeline, modelled on Ableton's Detail View. It has a Clip view (the piano roll) and a Devices view (the selected track's device chain). `Shift+Tab` switches between them. Selecting a track shows its devices, and opening a MIDI block shows its clip. Drag the top edge to resize the pane; the size and the open state are remembered.
- Six built-in insert effects: EQ Three, Filter, Saturator, Compressor, Delay (tempo-synced) and Reverb (Freeverb). Each device card has an on/off activator, fold, delete, and dials. Drag a dial or scroll over it, `Shift` gives fine steps, and a double-click resets it. Drag a device's title bar to reorder the chain. Each kind can appear once per track. The chain is saved with the project, rendered in export, and every edit is undoable (one step per dial drag).
- The sidebar's Effects tab is now the effect browser. Double-click an effect to add it to the selected track, or drag it into the chain.
- A metronome (`Metro`) clicks on every beat, accented on the downbeat. It is never part of an export. Its `▾` menu sets the count-in (none, 1, 2 or 4 bars; 1 by default) and record quantize (off, 1/4, 1/8, 1/16).
- Recording from stop counts in first. The position readout shows the beats left, and notes played before the downbeat are not recorded.
- Quantize: `Ctrl+U` (`Cmd+U` on macOS) or the piano roll's Quantize button snaps note starts to the grid and keeps their lengths.

### Changed

- Double-clicking an empty lane places the marker instead of creating a block; the lane's right-click menu still has "New block here".
- The Rec button records notes. It used to bounce the project to a WAV, which `Export` already does.
- The voice editor moved from the sidebar into the Instrument device, the first card of a MIDI track's chain.

### Fixed

- Keyboard notes went silent after half a second while the key was still held: a timeout left over from the terminal interface released every note after 500 ms.

## [0.15.0] - 2026-10-27

### Added

- Arrangement time selection: drag across empty lane space to select a time range across tracks, with edge handles to adjust the span and a length readout in the header corner.
- Arrangement selection commands: `Ctrl/Cmd+C` copy, `Ctrl/Cmd+X` cut, `Ctrl/Cmd+V` paste at marker, `Ctrl/Cmd+D` duplicate, `Delete`/`Backspace` delete range without shifting time, and `Ctrl/Cmd+L` loop selection. A context menu on the selection band mirrors the commands.
- Track management: add audio track (`Ctrl/Cmd+T`), add MIDI track (`Ctrl/Cmd+Shift+T`), plus a `+` button in the track header column, right-click on empty timeline space to add tracks, and track context menu to rename, duplicate, or delete up to 16 tracks.
- Piano roll marquee selection: drag empty grid to marquee-select notes, Shift+marquee to add to the selection, Shift+click to toggle individual notes, `Ctrl/Cmd+A` select all, `Esc` clear.
- Piano roll multi-note editing: moving or resizing any selected note shifts the entire selection while preserving relative pitch, timing, and chord shape.
- Piano roll start-edge resizing: dragging the left edge of a note changes its start and length while pinning the end in place.
- Piano roll draw mode: toggle with the pencil button or `B` key on the grid to click-drag new notes and click to delete existing notes.
- Piano roll deep zoom: zoom in up to 2048 px/beat with the zoom buttons, `+`/`-` keys, or wheel while holding `Ctrl`, `Meta`, `Alt`, or hovering over empty grid.
- Piano roll note clipboard: `Ctrl/Cmd+C`, `Ctrl/Cmd+X`, `Ctrl/Cmd+V`, and `Ctrl/Cmd+D` for selected notes.
- Six new insert effects: Chorus, Phaser, Auto Pan, Redux (BitCrusher), Utility (Gain, Width, Pan), and Limiter.
- Multi-instance insert effects: up to 8 effects per track, allowing multiple instances of the same effect kind. State is allocated on the control thread and handed to the audio thread over lock-free rings.
- Compressor sidechain: the compressor can listen to another track's pre-fader post-chain signal from the previous frame to duck the audio. A muted ghost track still drives the ducking.
- Expanded instrument voice features: unison detune (1 to 7 voices), sub oscillator, resonant low-pass filter (TPT SVF) with envelope sweep, pitch sweep envelope, two-operator FM synthesis, and instrument bypass with four Tone dials (Cutoff, Resonance, Detune, Sub).
- Twelve new built-in presets: Supersaw, Sub Bass, Acid, Keys, Bell, Organ, Strings, Brass, 808, Tom, Clap, Rim.
- Instruments browser: sidebar tab renamed to Instruments, grouping the 19 presets by role (Synth, Keys, Bass, Pad, Drums).
- Project files: projects use the `.cassette` extension (JSON inside; `.json` files still load). Save prompts for a path on untitled projects, and `Ctrl/Cmd+Shift+S` opens Save As. Unsaved changes are marked with a dot next to the project name in the transport.

### Changed

- Saving an untitled project prompts with a native save file dialog to pick destination before saving.

### Fixed

- Live keyboard notes were cut off when the playback loop wrapped around: loop wrap now uses `release_timeline_notes()` to cut only sequenced timeline notes while held keyboard notes continue to sound.
- Piano roll zoom was previously clamped to timeline scale (256 px/beat), preventing deep zoom on short notes.
- Nobody has heard the new effects, instruments, metronome or sidechain in a running window.

## [0.15.1] - 2026-10-27

### Added

- Arrow key navigation in arrangement: ArrowUp and ArrowDown navigate tracks or nudge the selected block; ArrowLeft and ArrowRight seek the playhead or nudge the selected block by grid steps.
- Export progress indicator: progress percentage and progress bar during audio export, with disabled loading state on the Export button.
- Save loading status: disabled loading indicator on the Save button while saving project files.

### Changed

- Widened the left sidebar tab bar from 248 px to 280 px with nowrap labels so the Effects tab text is never clipped.
- Piano roll scrolling: scrolling over the note grid scrolls the view normally; Ctrl/Cmd+scroll zooms; Alt+scroll over a note adjusts its velocity.

### Fixed

- Voice release on note cut: synth voices now track active note updates and release immediately when a MIDI block or note is cut, split, or shortened during playback.
- Block drag and ghost selection overlay: block dragging no longer spawns a stationary selection rectangle over the lane that blocked clicks or lost drag focus.
- Selection band z-index: arrangement selection band and resize handles now render below sticky track headers and ruler instead of painting over the track UI at the right.
- Double-click to open MIDI blocks: double-clicking a block reliably opens the piano roll.
- Double-click reset on controls: double-clicking track volume/pan faders, voice envelope/gain/octave sliders, or tone and effect knobs resets them to their default values.

## [0.15.2] - 2026-10-27

### Fixed

- Audio export progress reset: export button and progress indicator now properly reset to idle once rendering completes instead of staying stuck at 100%.
- Track level metering post-fader: channel volume meters now scale with the track volume fader instead of ignoring it and displaying pre-fader insert chain peaks.

## [0.15.3] - 2026-10-27

### Fixed

- Track deletion playback continuity: deleting a track while playback is active preserves sounding voices, sample playback, and effect chains on surviving tracks instead of cutting audio off.
- Transport stop and lock during export: audio export stops active playback and disables transport controls during rendering to avoid concurrent playback collisions.

## [0.16.0] - 2026-10-27

### Added

- Track drag-and-drop reordering: drag tracks vertically by their grip handle in the track header list to reorder, with a visual drop seam indicator and zero-allocation in-place audio mirror rotation that preserves active audio playback without stops or glitches.
- Persistent track color customization: tracks initialize with order-based colors from the 8-color Kono palette and store their color across moves and session saves.
- Track recoloring context menu and keybind: right-click any track header to select from the 8-color palette swatches, or press `Alt+C` to quickly open the recolor options for the selected track.
- Effect card selection highlighting: clicking or focusing an effect device highlights its outline in Kono green.
- Slider and dial arrow key navigation: `ArrowUp`, `ArrowRight`, `ArrowDown`, and `ArrowLeft` adjust focused volume/pan faders, voice envelope sliders, and device dials without triggering DAW global transport or block navigation.
- Effect clipboard and duplication: `Ctrl/Cmd+C` copies the selected effect including its parameter values and state, `Ctrl/Cmd+V` pastes after the selection or at the end of the chain, and `Ctrl/Cmd+D` duplicates the effect, with matching options in the device context menu.
- Multi-platform desktop release workflow: GitHub Actions workflow building and packaging Windows x64 setup installers, macOS Universal DMGs, and Linux x64 AppImage/deb packages with SHA-256 checksums.
- Cassette official website: SvelteKit landing page and download portal with live GitHub release detection, styled with the Kono design system and deployed to `cassette.facile.studio`.

## [0.16.1] - 2026-10-27

### Changed

- Landing page design aligned with Vitrine studio style: solid green callout section with borderless layout, dark action button, and streamlined typography.
- Pixelarticons integration: replaced plain text symbols with pixelarticons across navigation, feature cards, downloads, and technical specifications.

### Removed

- Live session view simulation block from the landing page.

## [0.16.2] - 2026-10-27

### Changed

- Typography consistency: enforced the Undefined font universally across all elements and code blocks on the website and desktop application.
- Desktop application identity: updated app icon across macOS, Windows, Linux, iOS, and Android to `pixelarticons:keyboard-music` in `#88A888` on `#000000`.
- Website branding: updated website logo and primary green theme color to `#88A888` on `#000000` background.

## [0.16.3] - 2026-10-27

### Added

- Interactive application preview on the website showcasing the Devices & Instruments rack and Piano Roll & Effects editor.
- High-resolution session screenshots in the repository README and website static assets.
- Morphing responsive top navigation matching Kono Vitrine with scroll transitions and slide-out mobile drawer.

### Changed

- Desktop application icon: generated assets adhering to Apple HIG safe-area squircle specifications with centered 24x pixel-aligned `pixelarticons:keyboard-music` in `#88A888` on `#000000`.
- Website logo: updated `logo.svg` to pure `pixelarticons:keyboard-music` vector in `#88A888` without clipping boxes.
- Borderless navigation styling: removed borders around the top navigation and mobile sidebar drawer.

### Fixed

- Undefined font consistency: preloaded font in `app.html`, mapped all weights (`100 900`, `normal`, `bold`) in `@font-face`, and removed font-weight overrides.
- Top right action button styling: removed duplicate icon artifact and streamlined layout.
- Favicon pixel-art fidelity: updated vector SVG favicon (`favicon.svg`) and raster PNG assets (`favicon.png`, `apple-touch-icon.png`, `icon.png`) to render `#88A888` keyboard-music with transparent background.

## [0.17.0] - 2026-10-27

### Added

- EQ Eight visual parametric equalizer: 8-band parametric EQ with interactive biquad frequency response curve, live animated audio wave spectrum, and draggable nodes (frequency, gain, and Q bandwidth adjustment). Filter types include Low Cut, Low Shelf, Bell, High Shelf, High Cut, and Notch.
- Enhanced Stereo Utility effect: 400% stereo width scaling, dedicated routing modes (Stereo, Mono, Left, Right), and a sub-bass mono crossover filter to center low-end frequencies while preserving high stereo width.
- Punchy kick instrument preset: redesigned kick with 36-semitone pitch sweep, rapid 26ms envelope drop, transient FM beater click, and deep sub-bass foundation.
- Master bus analog saturation: 4 non-linear waveshaping models (Tape, Tube, Console, Diode) with continuous tone tilt filtering and low-end warmth enhancement.
- Ableton-style vertical Mixer console: Tab key toggles between horizontal arrangement timeline and vertical mixer view with dB faders, LED peak meters, pan sliders, insert effect chips, and pinned master strip.
- Multi-track selection: Shift-click for range selection, Cmd/Ctrl-click for multi-track toggle, with bulk mute, solo, delete, duplicate, and recolor actions.
- Audio track microphone recording: record live mic input directly into armed audio tracks as 16-bit PCM WAV blocks.
- Cross-track drag guard: prevents dragging MIDI blocks to audio tracks and vice versa with visual not-allowed feedback and red outline.
- Desktop settings dialog and self-updater: audio device status, keyboard shortcut reference, and in-app self-updater powered by Tauri updater plugin with automatic release checks.
- Stem export: renders each populated track soloed to an individual WAV file preserving sidechain signals.

### Fixed

- Piano roll Space key: pressing Spacebar in the MIDI editor now toggles playback instead of scrolling the view.

## [0.17.1] - 2026-10-27

### Fixed

- Tauri updater ACL permissions: grant updater and process permissions in desktop capability configuration to allow update checks, downloads, and app restarts.
- Mixer view retro geometry: remove border rounding from pan slider knobs, vertical level meters, and channel strip chips to match the square Kono theme.

## [0.17.2] - 2026-10-28

### Added

- Audition playback in the sample browser preview: click the play/stop button or the filled waveform thumbnail in the bottom-left preview to listen to any selected audio sample.
- Mixer keyboard navigation: `ArrowLeft` and `ArrowRight` move track selection across mixer channel strips and the Master bus strip.
- Double-click on empty MIDI track lanes creates a new 1-bar MIDI block at the snapped beat.
- Pixel-art transport icons: replaced transport, history, file, view switcher, and settings labels with `@iconify-json/pixelarticons`.

### Changed

- MIDI editor note color: piano roll notes, drag previews, and selection marquees now use the track color instead of fixed green.
- Mixer fader and meter styling: mixer volume and pan slider handles are rectangular and colored with primary green (`--green`), and level meters remain solid green at normal levels, turning yellow above 80% and red only when clipping (>= 92%).
- Adaptive audio waveform resolution: `read_waveform` scales peak density with file duration (up to 8,192 buckets) and normalizes peak amplitudes with viewport-aware window decimation.

### Fixed

- Audio block waveform visibility: explicit SVG track-color fill and non-scaling stroke on audio blocks ensure long and quiet samples always render visibly in WebKitGTK.
- Double-click on MIDI blocks reliably opens the clip editor (`PianoRoll`) under WebKitGTK pointer capture.
- Track kind and default name synchronization: importing or dropping a sample onto a default-named MIDI track renames `"Midi N"` to the next `"Audio N"` and supports dropping onto track headers and mixer strips.
- Smooth mixer meter decay: buffer-size-aware exponential decay in the audio engine and removal of lagging CSS height transitions on meter fills.

## [0.18.0] - 2026-10-28

### Added

- Audio warp: audio blocks of two seconds or more stretch with the song tempo and keep their pitch, so changing the BPM no longer pulls samples off the grid. Shorter one-shots and projects saved before this release play unwarped.
- `Cmd/Ctrl+,` toggles the settings panel.
- Right-click on a lane offers "New MIDI clip here".

### Changed

- `N` and `Enter` create a MIDI clip on the selected track at the playhead, snapped to the grid.
- Double-click moves the playhead; a single click on the grid or ruler no longer does. Double-click no longer creates a clip.
- Top bar: project name, save, export and open come first; tempo sits next to the metronome; the timeline/mixer switcher sits beside settings. The octave control and the backend label are gone.
- EQ Eight: the display fills the device and the controls sit beside it instead of overflowing the pane.

### Fixed

- Sample preview in the file browser is audible: the content security policy now allows `blob:` media.
- Utility: tests cover width scaling and a true mono sum with bass mono and 400% width.

## [0.19.0] - 2026-10-28

### Added

- Collapsible and resizable left sidebar: drag the right edge (`180px` to `45%` of window width) or collapse to a compact vertical rail, persisted across sessions.
- Live MIDI note highlight in the piano roll: keys and pitch rows light up in primary green while notes are played from the computer keyboard or audition strip.

### Changed

- Dedicated bottom pane mode: selecting a track shows its devices, and clicking a MIDI clip opens the clip editor directly without a tab switcher.
- Metronome transport icon: uses `pixelarticons:speed-medium` when off and alternates on the beat between `pixelarticons:speed-slow` and `pixelarticons:speed-fast` when running.
- High-contrast text selection (`--on-green` on `--green`) for track and block rename inputs.
- Mixer vertical volume faders render custom rectangular primary green handles with zero border rounding across all platforms.

### Fixed

- Undo and redo (`Cmd/Ctrl+Z`, `Cmd/Ctrl+Shift+Z`, `Cmd/Ctrl+Y`): flush queued parameter, mix, and voice updates before dispatching checkpoints or undo/redo, add missing gesture checkpoints across mixer strips, voice sliders, wheel gestures, and piano roll arrow edits, and support AZERTY/QWERTY key layouts and focused sliders/knobs.

## [0.20.0] - 2026-10-28

### Added

- Compressor live visualiser (`CompressorView`): dual-view transfer curve with draggable threshold knee and live input/output ball, scrolling input envelope and orange gain-reduction trace, and vertical gain-reduction meter bar.
- Audio clip fade-in and fade-out handles: top-left and top-right draggable handles on timeline audio blocks with SVG S-curve fade overlays and real-time smoothstep envelope evaluation in the audio engine.
- Audio clip inspector and spectrum analyzer (`AudioClipView`): selecting an audio clip displays its waveform, fade controls, clip metadata, and a 36-band logarithmic Goertzel spectrum analyzer (`30 Hz` to `18 kHz`).
- Master track row at the bottom of the timeline view with Master bus volume fader, level meter, and one-click selection to edit Master insert devices in the bottom pane.
- Native audio input recording and track record-arm (`●`): arm any audio track and press Record (`F9`) to capture audio from the selected input device directly onto the timeline at the playhead.
- Native output and input device enumeration and switching in Settings (`get_audio_devices`, `setOutputDevice`).

### Changed

- Single-clicking any MIDI or audio clip on the timeline opens its Clip view in the bottom pane (`PianoRoll` for MIDI, `AudioClipView` for audio).
- Smarter quantize (`Ctrl+U` and Piano Roll Quantize button): adapts to the active Piano Roll zoom grid (`1/4` through `1/64`), snaps both note starts and note lengths, and trims overlapping notes on the same pitch.
- Settings modal UI: removed top header bar, removed all rounded corners, shadows, blurs, and gradients, and simplified output/input audio device selection.
- Cleaned and updated `README.md`.

## [0.21.0] - 2026-10-28

### Added

- A `Pulse` oscillator (25% duty cycle) and an oscillator picker in the voice editor.
- Six presets: Pulse Lead, Reese, EPiano, Clav, Marimba and Choir.
- The timeline keeps eight bars of room after the last clip, and zooms in to 1024 px per beat with 1/32 and 1/64 grid steps.

### Changed

- Track and header meters use a dB scale and turn red only at full scale. Track meters now read after the instrument gain, so they match what reaches the master.
- Audio block waveforms are drawn from up to 1000 peaks per second, so zooming in shows detail.
- Snare and Hat presets are filtered instead of raw white noise.
- Preset groups agree between the engine and the app (Acid is Bass, Brass is Synth, 808 is Drums).

### Fixed

- Editing gain, octave or the envelope no longer resets filter, unison, sub, pitch sweep and FM.
- The Detune knob spans 0 to 100 cents instead of 0 to 1.
- Loading a project clamps every instrument field and rejects non-finite ones.

## [0.22.0] - 2026-10-28

### Changed

- Double-clicking a sample in the browser plays its preview instead of adding it to the timeline. Drag it onto a track, or press Enter, to import it.
- The sample preview draws a play marker that follows the audio.

### Fixed

- Audio blocks no longer get the instrument gain twice, so they play at the level the fader and meter show.
- Utility `Left` and `Right` keep one channel and silence the other, so they are audible on a track's mono signal.

## [0.23.0] - 2026-11-02

### Added

- Any number of samples can be loaded. The sample table grows at runtime and is handed to the audio thread without allocating there.
- The song holds up to 128 tracks instead of 16.

### Fixed

- Scrolling the timeline is smooth again. Unchanged tracks and blocks keep their identity between engine polls, the hover line updates once per frame without a layout query, and lane grids are CSS gradients instead of song-wide SVG.

## [0.24.0] - 2026-11-02

### Added

- Select several clips: Ctrl/Cmd-click toggles one, Shift-click selects a range, Ctrl/Cmd+A selects all, and a time selection selects the clips it touches. Drag, delete, copy, cut and duplicate act on the whole group in one undo step.
- Consolidate (Ctrl/Cmd+J, or the clip and selection menus) folds the selected clips into one clip per track. MIDI notes merge; audio renders to a new WAV in the project's `Consolidated` folder with clip gain, fades and warp baked in and track effects left live.
- An Arp device on MIDI tracks: Up, Down, Up Down, Down Up, Converge, Diverge, Play Order and Random styles, synced rate with triplets, gate, swing, transposed repeats and velocity decay. It plays in playback and export and leaves the clip's notes untouched.
- The voice editor draws the oscillator's shape from the current waveform, unison, sub, FM and filter settings, and switches to a live scope of the selected track while it plays.

### Changed

- The export dialog pre-fills the project's name, or the last exported file name for an unsaved project.

## [0.25.0] - 2026-12-14

### Added

- Missing sample recovery: loading a `.cassette` project automatically relinks moved samples found beside the project or in `Samples/`, and opens a Missing Samples dialog (also reachable from the status bar) to search a folder recursively or locate individual files.

### Fixed

- Live playback vs export parity: `RenderCore::new` now applies the song's tempo before initializing effects so tempo-synced delays do not glide from 120 BPM on export, and `App` caches loaded sample rates instead of re-decoding files on export.
- Block drag-and-drop across tracks: removed premature pointer capture cancellation when moving a clip off its home lane, deferred single-block `placeBlock` flushes until pointer release to eliminate mid-drag lag and index-sorting races, and allowed dropping or pasting onto empty tracks of the other kind.
- Block copy and paste: clicking a block or timeline lane clears any stale effect selection, and pasting uses the clicked timeline beat (advancing on repeated pastes) or right after the selected block instead of overwriting beat 0.

## [0.26.0] - 2026-12-14

### Added

- Polyphonic synthesizer controls: dual oscillator (Osc B waveform, octave, detune, level), adjustable pulse width, filter mode (LP/HP/BP) with exposed filter envelope, stereo unison spread, unison voice count, FM ratio/index, portamento glide, and per-voice LFO (rate, depth, pitch/cutoff/PWM target).
- EQ Eight precision controls: Shift-drag fine-tuning (`0.15x`), mouse-wheel Q adjustment, double-click node reset, editable numeric Freq/Gain/Q readouts, and a live Goertzel spectrum fed from the engine scope.
- Unbounded blocks and notes per track: `RenderCore` now swaps `Option<Arc<[T]>>` mirrors lock-free with zero audio-thread allocations, removing the 64-block and 2048-note caps.
- Nix flake (`flake.nix`, `.envrc`) with `nix run .#<task>` apps and `filet` v1.5.0 config + git hooks replacing `mise.toml`.

### Fixed

- Copy/paste while playing now pastes right after the selected block when no explicit insert beat is set instead of chasing the moving playhead, and moving an open MIDI block to another track keeps the Piano Roll open.
- Added `overflow-anchor: none` to timeline and piano roll scrollers to prevent unexpected scroll jumps.
- Track and master meters preserve peaks above `0 dBFS` and only show the red clipping indicator for true overs (`> 1.001`) instead of firing on clean normalized `0 dBFS` audio.
- Fixed oscillator waveform SVG overflow and container sizing in the voice editor.

### Changed

- Cleaned up the repository root: removed `mise.toml`, `PLAN.md`, `ROADMAP.md`, `cassette-mix.wav`, `docs/`, and root `scripts/` (moved release manifest script to `.github/scripts/`).

## [0.27.0] - 2026-12-15

### Added

- Ableton-style audio clip warping (`Off`, `RePitch`, `Beats`, `Complex`): 4-point cubic Hermite varispeed for `RePitch`, control-thread transient detection and slice playback for `Beats`, and pre-allocated per-track `signalsmith-stretch` for `Complex` with zero audio-thread allocations.
- Per-clip audio inspector controls: Warp Mode selector, Clip Gain (`-24` to `+24 dB`), Transpose (`-24` to `+24` semitones), Reverse toggle, and dual-layer Peak + RMS waveform with `OVER 0 dBFS` clip highlights.
- Mastering metering and effect visualizations: stereo L/R Peak, held peak, RMS, clip-latch indicators, Short-Term LUFS readout, and Stereo Phase Correlation meter (`-1..+1`) on the Master bus; per-track held peak ticks and clip LEDs; live peak-hold FFT trace and hover frequency/dB crosshair on EQ Eight; dedicated visualizers for Limiter (ceiling + scrolling gain-reduction trace), Filter (interactive LP/HP/BP response curve), and Saturator (live waveshaper transfer curve).
- Transport and Piano Roll workflow upgrades: BPM drag-to-scrub, double-click numeric entry, Tap Tempo button, Export Stems menu action, clickable Clip/Devices detail pane tabs, Piano Roll live playhead, interactive velocity lane, zoom-adaptive mouse snap, zoom persistence across clip switches, and `Shift+Up/Down` octave transpose.
- Mixer track context menu and Shift/Cmd multi-track selection, plus keyboard focus rings and `.db-readout` keyboard reset.

### Fixed

- Purely vertical block drags onto another track now mark the drag dirty and commit on release without requiring horizontal movement first.
- Live BPM changes now rescale active sample fade envelopes, note gates, count-in frames, and unwarped clip beat lengths, and `RenderCore::begin_span` no longer fires events early on non-integer beat spans.
- Fixed real-time safety hazards: retired freed sample buffers off the audio thread, replaced `Mutex`/`Vec` in `AudioInputRecorder` with lock-free `rtrb`, fixed `PcmSink` buffer leaks, and handled cpal callbacks over 4096 frames.
- Fixed Undo/Redo reloading deleted audio samples, `EffectControl::last_chains` desyncs on track shrink/project load, gesture target scoping, master sidechain remapping on track delete/reorder, audio clip attenuation by unused synth `instrument.gain`, and `export_stems` bypassing master bus FX with at least a 2-second tail.
- Fixed Piano Roll Spacebar double-toggle, modal keyboard shortcut leaks and focus traps, invisible Compressor gain-reduction meters (missing `--amber` token), saved audio output device sync on startup, `.cassette` project visibility in FileBrowser, persistent recording storage (`$CASSETTE_SAMPLES_DIR/Recordings` or `~/Music/Cassette Recordings`) via `spawn_blocking`, breadcrumb clicks above `samples_root`, and duplicate double-click undo checkpoints.

### Changed

- Consolidated audio blocks now preserve warp state (`source_bpm` and `WarpMode::Beats`).
- Removed the unwired `inputMonitoring` toggle from Settings and updated macOS shortcut labels to `Cmd`.

## [0.28.0] - 2026-12-15

### Added

- Parameter Automation Lanes: normalized breakpoint curves with adjustable segment curve tension for Track Volume, Track Pan, 12 built-in Synth parameters (Cutoff, Resonance, Filter Env, Detune, Sub, Osc B, Pulse Width, Glide, LFO Rate/Depth, Decay, Release), and every insert effect parameter. Evaluated lock-free in real-time playback and offline WAV export, persisted in `.cassette` projects, with automatic index remapping on effect reorder/delete, right-click "Show Automation" + colored automation dots on knobs, `AUTO` toggle (`Alt+A` / `Cmd+Shift+A`), and subtle dotted curve previews when closed.
- Hardware MIDI input via `midir`: port enumeration, hot-plug-safe port connection, Note On/Off, CC (including Sustain pedal CC 64 and All Notes Off CC 120/123), 14-bit Pitch Bend, and a MIDI Input selector in Settings.
- Low-latency live audio input monitoring: lock-free `cpal` + `rtrb` input stream routed pre-FX through monitored audio tracks (`IN` toggle in TrackHeader).
- Expanded Utility DSP & dedicated `UtilityView`: 10 parameters (Gain, Stereo Width 0-200%, Balance, Channel Mode Stereo/Left/Right/Swap, Mono toggle, Bass Mono + logarithmic 50-500 Hz 2nd-order Butterworth HPF crossover, Phase Invert L/R, DC offset blocker) with live stereo field and phase correlation visuals, plus stereo WAV export parity tests.
- Lightweight SVG visualizations for EQ Three, Delay, Reverb, Chorus, Phaser, AutoPan, and BitCrusher, unified track-color accents and dotted-line grids across all effect views, and `pixelarticons` on Sidebar tab buttons.
- Fast sample chopping and deep timeline zoom: `Alt+Click` quick blade chop with live blade indicator, multi-block `Cmd+E`/`Ctrl+E` split at playhead, `ZOOM_MAX` raised to `4096` with `1/128` and `1/256` subdivisions, viewport-sliced adaptive waveforms, and a horizontally resizable right track-header sidebar with persisted width.

### Fixed

- Added `app/src-tauri/Info.plist` with `NSMicrophoneUsageDescription` so macOS prompts properly for microphone access in bundled builds, surfaced `getUserMedia` permission/device errors in `AudioRecorder`, and guarded against stream leaks if recording stops while permission is pending.
- Eliminated timeline drag lag and snap-back jitter by caching lane bounds at drag start, switching block positioning to GPU-composited `translate3d`, deferring drag commits cleanly to release, and fixing warped audio trim/waveform window drift in both `Block` and `AudioClipView`.
- Fixed Utility Left/Right channel mode leaking inverted side signal at Width > 100% and fixed broken log scaling on Bass Mono frequency.
- Upgraded `AudioClipView` to 60fps interpolated playhead and live `scope()` spectrum playback, themed `EqEightView` by track color with dotted-line grids, and fixed undefined CSS tokens in `FilterView`, `SaturatorView`, and `LimiterView`.

## [0.29.0] - 2027-01-01

### Added

- Pitch Shifter effect: shifts pitch by up to 24 semitones either way without changing speed, with fine tuning in cents, formant shift, formant preservation and a latency-aligned dry/wet mix.
- Delay has a `Ping-Pong` switch. New Delays start in plain stereo. Delays in existing projects keep the ping-pong sound they were saved with.
- Cassette asks before you quit with unsaved changes, with Save & Quit, Don't Save and Cancel. On macOS this covers `Cmd+Q`, the app menu's Quit and closing the window.

### Fixed

- Save and Save As now include knob moves still on their way to the engine.
- Automation lanes show effect percentages such as Mix correctly instead of as 0% or 1%.
- Chains with several delay-based effects keep running until the combined tail has finished.

### Known limits

- Quitting from the macOS Dock, logging out, and the updater's "Restart now" do not ask about unsaved changes yet. Save first.
