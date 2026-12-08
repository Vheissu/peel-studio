# Roadmap

The specification describes the finished product. This file tracks what
exists and the order the rest is built in. A row is done only when its UI,
processing, persistence and tests all exist.

## Phase 1: foundation

| Area | Scope | Status |
| --- | --- | --- |
| Musical time | Rational positions, tempo map with ramps, meter | Done |
| Document | Model, ids, validation, checkpoint undo with gesture coalescing | Done |
| Device contract | `Device` trait, parameter descriptors, presets, sample handoff | Done |
| Engine | Callback, transport, sequencer, mixer graph, audio regions, telemetry, offline render, allocation checks | Done |
| Native instruments | Kick, snare, hat, clap, tom, Poly, Bass, Tine, Grand, Guitar, Violin, Sax, Sampler, 129 presets | Done |
| Native effects | EQ, compressor, multiband, limiter, Bass Lift, delay, reverb, drive, filter, chorus, Vintage Chorus, flanger, phaser, Glitch, utility | Done |
| Media | Decode WAV/AIFF/FLAC/MP3/OGG, resample, WAV/MP3/FLAC/AIFF export with quality controls, peaks | Done |
| Project files | `.peelproj` manifest, content-addressed shards, atomic save, history recovery, bundles, autosave, lock | Done |
| MIDI files | SMF import (types 0/1/2) and export, including MPE, pitch bend and aftertouch, with reports | Done |
| UI toolkit | SDF shape renderer, text, input, widgets, theme, popups, drag and drop | Done |
| Editors | Transport, Channel Rack, Piano Roll, Playlist, Mixer, Browser, Inspector | Done |
| Arrangement | Linked pattern clips, Make unique, loop range, audio clips with waveforms | Done |
| Harmony | Scales, chord stamping, quantize, clipboard | Done |
| Workflow | Welcome screen, recent projects, crash recovery, shortcuts overlay, export panel | Done |
| Packaging | macOS app bundle and DMG, release workflow for macOS, Windows and Linux | Done |
| Hardware MIDI input | Live playing, sustain, pitch bend, channel and polyphonic aftertouch, MPE, device hotplug, note recording | Done |
| Markers and arrangements | Arrangement markers, alternate arrangements, slice tool | Done |
| Tempo and curves | Tempo changes and ramps in the Playlist, curved automation segments | Done |
| Audio clips | Gain, reverse, normalize, routing, render to audio, tempo following with time-stretch | Done |
| Note tools | Legato, articulate, chop, arpeggiate, strum, flam, humanize, levels, flip, tidy with live preview | Done |
| Performance | Launch lanes and scenes from Playlist clips, next-bar launches, capture to an arrangement | Done |
| Sidechain and stems | Sidechain keys as graph dependencies, gain reduction meters, solo through buses and returns, stem export | Done |
| Audio device selection | Choose output and buffer size | Done |
| Accessibility | AccessKit tree, keyboard focus traversal, named controls | Done |
| Automation | Clips for device parameters, track volume and pan; recorded per-note pitch, pressure and timbre | Done |
| Mixer routing | Bus outputs, post-fader sends, loop-free validation | Done |
| Audio recording | Input devices and channels, input meter, monitoring, armed lanes, durable takes placed with latency compensation | Done |
| Delay compensation | Instruments, audio, buses, sends, insert sidechains, metronome and export timing | Done |
| CLAP plugins | Isolated scanning, hosting as native devices, saved state, offline export | Done |

## Phase 2: recording and deeper editing

Take lanes and comping are done. The audio editor has gain, normalize,
fades, silence, DC, polarity, reverse, channel swap and mono mix, crop,
trim silence, delete, copy and paste, with zoom to single samples
and auditioning, and cuts work on reversed and tempo-following clips; Crop and Delete on a take cut every take of its stack alike. Cuts work on
comped recordings too, and a spectrum view
repairs or reduces a box of time and frequency. Each edited file keeps
a record of its edits, and the audio can go back to an earlier version
where its length and order still match. Markers
and regions on audio files are done, with dragging, snapping to hits and
slicing at transients; regions export as files and become clips, Sampler
channels, a Sampler in slice mode with a pattern that plays them back, or
one instrument with a zone per note mapped by detected pitch, with
regions on the same note as velocity layers or round robins. Also still to come: dedicated Core
Audio / WASAPI / ASIO backends, engine process isolation.

## Phase 3: plugins

CLAP plugin windows are done: a plugin's editor embeds in a window of its
own (or floats when it cannot embed), resizes within its limits and closes
before its plugin does. Scans are cached by each plugin binary's size and
date, and a plugin that fails (or crashed an in-process scan) is
quarantined until it changes or is retried.

VST3 effects and instruments load as devices.
Each file is scanned in the scan helper's own process and cached and
quarantined like CLAP files, and development builds without the helper
skip VST3 entirely. The processor and edit controller are connected (also
when the controller is a separate class), parameters stay in step both
ways, state keeps both halves, and exports render them offline. Their
editors embed in a window of their own on macOS and Windows, resize within
their limits and close before the plugin does; on Linux they need the
host's run loop (`IRunLoop`), which is not provided yet. This has
been tested against a test plugin written for the purpose, and a real
plugin's classes have been listed; no commercial VST3 has been played
through it yet, and the Windows code has not run. VST3 instruments get
pitch bend, aftertouch and other MIDI controllers through the plugin's
MIDI mapping, polyphonic pressure and per-note tuning, brightness and
pressure; a mapping the plugin changes while loaded is not followed, and
a controller mapped to a saved parameter does not update Peel's copy.
Unbound live controllers reach CLAP (as MIDI) and VST3 plugins and are
recorded into the pattern with the notes and shown in the piano roll's
CC lane, where moves can also be drawn, dragged and deleted. MIDI files
import and export them as control changes. A controller's position when
a take starts is not known until it moves. Audio Unit instruments and
effects (v2) load on macOS with their parameters and saved state, and
play in exports. Still to come: Audio Unit windows, VST3 windows on
Linux and isolated plugin workers.

## Phase 4: the rest of the specification

Launch options (gate, one-shot, follow actions) and learned controller
pads are done. Still to come: stem
separation and analysis,
controller SDK, remote control, video, mastering assistant,
localization, signed installers and auto-update.

## Scripts

JavaScript and Lua editor actions, plus optional Python actions with package
imports, are implemented. The Scripts panel installs files, runs actions
against a snapshot and applies each result as one undo step. See
[SCRIPTING.md](SCRIPTING.md). Custom panels, event callbacks and a controller
SDK remain future work.
