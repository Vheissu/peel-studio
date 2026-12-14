# Audio tools

## Mixer

Press **F9** to open the mixer. Each mixer track has stereo metering,
a level fader, pan, mute and solo. The master stays on the right while
tracks scroll. Insert effects process the track before its output routing
and post-fader sends. Send targets and output buses use the same mixer
routing stored in the project.

Click an insert to open its editor. The chain can contain more than four
effects; bypass, reorder or remove inserts from their menus. Mastering
is available as a native effect and from the master strip.

## EQ

The EQ has a low shelf, two parametric bells, a high shelf and low/high
cuts. Drag a band node to set frequency and gain; adjust Q to change its
width. The response curve shows the actual filter response. Factory
presets include Flat, Clean Low End, Vocal Presence, Air, Telephone,
De-Ess, Tame Low End and Wide Air.

Select a band to set its channel and dynamics below the band table.
**Channel** makes the band work on the stereo signal, or only on its mid
or side part (a side-only high shelf widens the top; a side-only low cut
tightens the bass). **Dynamic** makes the band react to its own part of
the signal: as that rises above **Threshold**, the band's gain moves by
up to the Dynamic amount, all of it 12 dB above the threshold. A negative
amount ducks harshness or boom only when it is there; a positive one lifts
a band when it plays. The plot draws a thin line where a dynamic band
goes at full range. **Auto gain** next to Output offsets the average
boost or cut of the bands, so switching the EQ on and off compares tone,
not level.

The analyzer reads the selected EQ's input and output, rather than the
final master signal. Its spectra use dBFS; the filter response uses dB.
The waveform strip shows recent output peaks. Analysis runs locally,
with the FFT on the UI thread and a bounded audio tap in the callback.
Stereo power preserves out-of-phase material that a mono sum would hide.

## Resonances

Listen to a representative passage before reviewing resonance candidates.
The detector looks for narrow peaks that remain above their nearby
frequencies. It suppresses silence and broadband noise and proposes
conservative cuts, up to 6 dB.

These are candidates to audition. A sustained musical fundamental can
qualify, and a prominent frequency may belong in the mix. Applying a cut
uses one of the two bell bands; review the target band before replacing
an existing setting. Reset and listen again after changing the source.

## Comp

**Character** sets how the compressor reacts. Clean is the plain design.
Opto has a soft knee and a release that slows the longer and deeper it
has been working, so it levels vocals without pumping. FET is fast and
hard-kneed and saturates peaks a little; it suits drums and parallel
smash. Vari-Mu raises its ratio as the reduction grows, so light
compression is very gentle and only loud passages get the full ratio,
which suits a mix bus. Presets include Opto Vocal, FET Smash and Vari-Mu
Bus.

## Reverb

**Algorithm** sets the kind of space. Hall is the default room-to-hall
network, scaled by Size. Plate is dense and bright from the first moment,
with no early reflections. Spring is short, band-limited and chirpy, like
the tank in a guitar amp. Shimmer feeds its tail back an octave up, so
held notes bloom upward; the feedback scales with Decay so it never runs
away. Presets include Bright Plate, Spring Tank and Shimmer Pad.

## Delay

**Type** colours the repeats. Digital is clean. Tape wobbles with wow and
flutter and saturates and darkens each repeat, so echoes thicken and
fade warm. Filter sweeps a resonant band-pass across the repeats so they
talk. Diffuse smears each echo into a soft wash, between a delay and a
reverb. Presets include Warm Tape Echo, Talking Filter and Diffuse Cloud.

## Mastering

The Mastering effect combines input trim, broad tone EQ, linked bus
compression, stereo width and a lookahead limiter. Simple and Advanced
views edit the same parameters; switching views does not change the sound.
Clean, Balanced, Warm, Punch and Loud presets provide starting points;
Low End, Neon and Dusty are voiced for trap, synthwave and boom bap.

Low and Air are shelves at 120 Hz and 8 kHz; Body is a broad bell at
500 Hz. Compression uses a soft knee and an 80 Hz detector filter.
The limiter defaults to a -1 dB ceiling with true-peak detection enabled.
Its fixed lookahead is about 4 ms. Plugin delay compensation aligns
parallel instrument, audio, bus and send paths, including sidechain keys
at their receiving insert. Offline mixes and stems discard the compensated
preroll so their requested start and length stay intact.

The ceiling applies at the effect's output. Keep the master fader at 0 dB
and place Mastering last in the chain to preserve it in the exported mix.
Later effects or positive master-fader gain can exceed it. Metronome,
preview and direct input monitoring are added after the master inserts.

Peak and RMS readouts are dBFS, not LUFS. The limiter's true-peak detector
uses the existing oversampled native limiter; the visible sample-peak
readout is not a separate standards-compliant true-peak measurement.

## Instruments

Select an instrument channel to play it from the computer keyboard or a
MIDI controller. The computer keyboard maps Z–M and Q–P to notes;
minus and equals change octave. Open **Instrument** from a channel menu or the piano-keys button in the
inspector. The editor provides parameter controls, presets and a mouse
keyboard for auditioning sounds.

Installed CLAP and VST3 plugins, and Audio Units on macOS, are listed
under **Plugins** at the end of the browser. A plugin installed in more
than one format shows the format beside its vendor, and typing `clap`,
`vst3` or `au` in the search lists one format. Each plugin file is scanned in a separate process, so a plugin that
crashes or hangs while loading cannot take Peel Studio down. Scans are
remembered, so a later start only scans plugins that are new or have
changed. A plugin that fails to load is kept out of later scans until it is
updated; the browser says how many failed (point at the line for the
reasons), and **Retry** scans them again. The rescan button next to
**Plugins** looks for newly installed ones.

Native instruments use Peel's controls. CLAP instruments and effects
expose their parameter controls and saved plugin state, and **Open
window** in the instrument or effect editor shows the plugin's own editor
(the window icon does the same on an insert in the inspector). It opens
in a window of its own, at the size the plugin asks for; if the plugin
allows, dragging the window's edge resizes the editor, within the
plugin's limits. A plugin that cannot embed opens a window of its own
instead. A knob turned in the plugin's window moves its control here too,
as one undo step per run of changes, and marks the project unsaved;
saving keeps it. Closing the window, removing the plugin or opening another
project closes its editor; a plugin without an editor says so in place of
the button.

VST3 instruments and effects expose their parameters (hidden and read-only
ones are left out, and stepped ones become choices) and save their full
state. **Open window** shows their own editor as for CLAP, on macOS and
Windows (not yet on Linux); VST3 editors always embed. A change the plugin
makes itself reaches its control and the project as for CLAP.

Audio Units (version 2, macOS) list their writable parameters, with the
unit's own value names and units, and save their full state as the unit
reports it. Instruments receive notes, pitch bend (with the pitch bend
range sent as an RPN), channel pressure and controllers as MIDI. Units
are found through the system's registry rather than by scanning files,
so listing them loads none; `PEEL_AU=0` leaves them out. **Open window**
shows the unit's own editor, or, for a unit without one, Apple's generic
view of its parameters, which can be resized. A change made there
reaches the unit's controls and the project as for CLAP. Projects using
Audio Units still open on other systems, with those devices reported
missing.

## Drums

**Acoustic Kit** plays recordings from Karoryfer's CC0 Big Rusty Drums.
Each piece has four recorded strike strengths and three alternate takes
per strength. Velocity changes both the source recording and its level;
repeated hits cycle through real performances without moving the notes.
The recordings are included in the app and work offline.

Use Full Kit to play GM drum notes: 35/36 kick, 38/40 snare, 42/44 closed
hat, 46 open hat, 49/57 crash, 51/53/59 ride, 47/48/50 rack tom and
41/43/45 floor tom. A closed hat chokes an open hat in the same instance;
ride and crash keep ringing. For the step grid, choose Kick, Snare,
Closed Hat, Open Hat, Ride, Crash, Rack Tom or Floor Tom. Each preset puts
that piece on the row's notes. New Rock / Metal songs use these recordings.

Tune, Decay and Tone shape the recorded sound. The original recordings,
licence and preparation details are listed in `assets/drums/big-rusty/`.

Kick, Snare, Hat and Tom each have three models. With both the
**Acoustic** and **Circuit** switches off you get the original electronic
drum, and projects saved before the switches existed sound exactly as
they did. If both are on, Acoustic wins. Every factory preset sets both
switches, so loading one never leaves the other model switched on.

**Acoustic** strikes a set of resonant modes with a short beater or stick
pulse: kick and tom heads with a resonant head and shell, a snare head
whose wires buzz for as long as the heads move, and cymbal plates whose
high partials die first. Harder hits are louder and brighter, and soft
snare strokes come out wirier. Each hit lands at a slightly different
spot, so repeats aren't identical, but the same notes always render the
same audio and note timing never moves. Presets: Acoustic Kick, Metal
Kick, Acoustic Snare, Rock Snare, Acoustic Closed, Acoustic Open, Acoustic
Ride, Acoustic Crash, Acoustic Rack and Acoustic Floor.

**Circuit** models drum-machine voices. The kick holds its peak before
decaying, velocity acts as accent (more pitch sweep and drive), and its
drive and clip stages are anti-aliased. Snare and tom bodies are pinged
resonators, so a fast roll keeps ringing instead of restarting each
hit. Hat oscillators run freely between hits, so each hit starts at a
different point in the metallic tone. Presets: 909 Kick, 808 Kick, Hard
Kick, 909 Snare, 808 Snare, 808 Closed, 808 Open, 909 Closed, 808 Tom and
909 Tom.

Retriggering a hat still chokes the previous hit, and Cut On Release
still works in every model.

## Guitar and bass

**Recorded Guitar** plays sustained, staccato and release recordings from
Karoryfer's Black And Green Guitars. Sustains have three velocity layers;
each sampled note has two alternate takes. Clean, High Gain and Palm Mute
presets cover ringing chords and short riffs. The Palm Mute preset uses
recorded staccato notes with extra damping, rather than shortening the
sustain recording alone.

Articulation chooses sustained or muted notes. Mute adds damping; Release
sets how quickly a note ends after key-up, and Fret Noise controls the
recorded release sound. Output chooses the amp/cabinet or direct signal.
The amp has Gain, Bass, Mid, Treble and Cabinet controls. It reuses Peel's
oversampled guitar amp; the string sound comes from recordings.

**Recorded Bass** uses a picked five-string bass from Black And Blue
Basses, with two velocity layers and three alternate takes. Picked keeps
the clean attack; Rock Pick adds drive and a darker tone. Mono keeps the
line on one note at a time. Mute, Release, Drive and Tone shape the sound.
The low B sample is MIDI 23 and low E is 28, at their sounding pitch.

New Rock / Metal songs use both instruments with Acoustic Kit. Their
recordings are embedded, so saved projects and personal templates need no
external files. The original modeled Guitar and synth Bass remain
available. Sources, licences and processing are in
`assets/strings/recorded/`.

## 808

**808** is a tuned sub bass that plays one note at a time. A sine starts at
its zero crossing and drops onto the note from Punch semitones above over
Punch Time, holds at full level for Hold, then decays. Shape leans the sine
towards a triangle and Octave adds a second harmonic, both before the
drive, so the bass can be heard on small speakers. Tune it by key: C1 to
C2 is the usual range.

Glide sets what a new note does:

| Glide | A note played while another is held | A separate note |
| --- | --- | --- |
| Off | Restarts on its own pitch | Restarts |
| Legato | Slides to the new pitch, no restart | Restarts |
| Always | Slides to the new pitch, no restart | Restarts and slides in from the last pitch |

To write a slide, overlap two notes in the Piano Roll: drag the end of the
first note past the start of the second. Glide Time is how long the slide
takes, whatever the interval, and the pitch moves in a straight line.
Letting go of the upper note while the lower is still held slides back. A
restart over a note that is still sounding crossfades the old one out over
4 ms, so retriggers do not click.

Note Off is Release or Ring. With Release the key gates the note and
Release sets how fast it stops, down to a 5 ms choke. With Ring the decay
always runs out, like a one-shot sample, and a new note cuts the old one.
Sustain holds a level while the key is down. Decay Track shortens the decay
as notes go up: at full, an octave up halves it.

Drive has four curves, all at four times the sample rate. Warm is a
symmetric soft clip, Tube is asymmetric and adds even harmonics, Clip is a
hard clip and Fold wraps the wave back on itself. Fold eases off above
about 260 Hz to stay free of aliasing. Tone is a 12 dB low-pass after the
drive; Click and Click Tone add a short attack after it. Velocity scales
the output, not the drive.

Presets: Classic, Clean Sub, Long, Punchy, Distorted, Fuzz, Slide,
Portamento, Deep, Bright, Tape, Thump, Small Speaker and Held Sub. Slide
and Held Sub sustain under a held key, which suits long bends.

Per-note pitch, pressure and timbre work as on the other instruments.
Timbre moves the Tone filter by up to two octaves and adds or removes
drive.

## Tape

**Tape** is a tape machine in one insert. Drive pushes the signal into a
soft, slightly asymmetric saturation: quiet material rises by half the
drive and a full-scale signal stays just under full scale. Head Bump lifts
85 Hz by up to 5 dB. Tone is a gentle high cut; fully open it does nothing.
Wow is a slow pitch drift (up to about half a percent at under 1 Hz) and
Flutter a faster one near 7 Hz. Hiss rides on the signal and stops when it
does.

Tape delays the signal by 3 ms and reports it, so delay compensation keeps
it in time. The dry part of Mix is delayed to match.

Presets: Warm, Master Glue (no motion, top end open), Cassette, Worn,
Wobble and Hot.

## Gate

**Gate** turns a track down when it falls quiet. It opens when the level
passes Threshold and closes once the level has stayed below Threshold minus
Hysteresis for the Hold time, at the Release rate. Range is how far it
turns down: at the bottom it mutes, higher values duck. Both channels share
one gain.

Route a sidechain to make the gate listen to another track. For a gated
reverb, put a reverb at 100% mix on a return, add Gate after it and key
the gate from the dry snare: the tail is cut off shortly after each hit.
Sidechain HP keeps low rumble from opening the gate. The strip's reduction
meter shows the gate at work.

Presets: Default, Tight Drums, Gated Reverb, Noise Floor and Chop.

## MIDI

Choose an input port and optional MIDI channel filter in Audio and MIDI.
Hardware keyboards and software MIDI sources can play the live target.
Sustain and note release follow the instrument that received the note,
so changing selection does not leave notes held on the old instrument.

Use Learn to bind a controller to a device parameter, channel or mixer
fader/pan control. Turn the hardware knob once, then move it to control
the target. Logarithmic frequency and time parameters retain their
normal response curve. CC64 keeps its sustain role; CC120 and CC123
remain panic and all-notes-off controls. Pitch bend, channel aftertouch and
polyphonic aftertouch reach the selected instrument, including held and
sustained notes. The default bend range is two semitones; choose 0–48 in
the instrument editor, alongside its pitch and pressure controls.

Native pressure adds up to about 4 dB of gain and, on filtered instruments,
up to three quarters of an octave of brightness. Per-key pressure affects
only that key; channel pressure affects all voices. CLAP instruments receive
the expression supported by their note dialect. MIDI-only plugins need
RPN 0 pitch sensitivity support, or a plugin bend range that matches Peel.
VST3 instruments receive pitch bend and channel aftertouch through the
parameters they assign to them, as a wheel position: their own bend range
applies, so set it to match Peel's. Per-key pressure reaches the notes on
that key, and a note's recorded pitch, pressure and timbre reach it as
VST3 note expression (tuning and brightness, where the plugin takes them)
and note pressure. A plugin that assigns nothing to pitch bend or takes no
tuning does not hear those.
Expression changes performance state rather than saved instrument parameters.
Pattern recording captures pitch, pressure and timbre for each note.

A channel-specific controller binding overrides an omni binding on that
channel while preserving the omni binding for other channels.

Controllers that are not bound (the mod wheel, expression pedal, any knob
nothing is learned to) play the selected instrument instead. CLAP plugins
that take MIDI receive them as MIDI; VST3 plugins receive them through the
parameters they assign to each controller. Built-in instruments ignore
them.

Recording into a pattern keeps these moves with the notes, one lane per
channel and controller, and plays them back from the pattern: each move
reaches the plugin on its own sample, each value holds until the next
move, and a clip that starts part way through (or a loop that wraps)
picks up the value in force there. A new pass replaces the moves it passes over
and keeps the rest. A take that only moves controllers is kept too.
Moves are recorded on any channel, including built-in instruments that
ignore them, so they play if the channel later gets a plugin.

Limits: recorded moves are sent once per audio block (a few milliseconds
at usual buffer sizes), so a clip that starts part way through a block
sends its first value at the next block, just after that clip's first
notes. While overdubbing, the lane already in the pattern keeps playing
under the new pass. A controller's position when a take starts is not
known until it moves. Data
entry and RPN/NRPN
controllers (6, 38, 98-101), sustain and mode messages are never
forwarded, and nothing is forwarded while Learn is waiting for a
controller. A VST3 controller that the plugin maps to one of its saved
parameters changes the sound only: Peel's saved value does not follow it.

Bindings are machine preferences and reference project object IDs.
Relearn or remove a binding if its target no longer exists. Controller
moves are grouped into undo gestures rather than adding one undo step
per MIDI message.

## MPE

Open an instrument and choose Lower or Upper in its MIDI controls. Lower
uses channel 1 as the zone manager; Upper uses channel 16. Members chooses
the adjacent note channels, up to 15. One zone feeds the selected instrument.
Ordinary channel filtering applies again when MPE is Off.

Note bend defaults to 48 semitones and Zone bend to 2. Member pitch bend,
channel pressure and CC74 control that member's notes independently, even
when another member plays the same pitch. Manager bend adds to note bend;
manager pressure, slide and sustain apply across the zone. Enabled zones
accept RPN 6 zone configuration and RPN 0 bend sensitivity. Configuration
is a machine preference; saved note curves play without an MPE controller.

Native instruments and CLAP note-expression plugins receive per-voice
pitch, pressure and timbre. Monophonic instruments retain their usual
voice behavior. MIDI-only CLAP instruments need MPE and RPN support; the
host provides 15 note channels with a 96-semitone output bend range.
Larger combined displacements are limited to that range for MIDI output;
native and CLAP note-expression paths support up to 120 semitones.

## Routing

Recording input and primary playback output can use different devices and
sample rates. Live monitoring is resampled with bounded clock correction;
recorded WAV files keep the input's original sample rate and samples.
Choose the input's mono channel or stereo pair and the main output's
mono channel or stereo pair independently.

Additional output routes can send the master or a post-fader mixer bus
to up to four more hardware destinations. A route has its own device,
channel mapping, gain and mute. Multiple routes on one device must use
different output channels. Invalid changes and failed device openings
leave the current routes intact.

Separate interfaces have independent clocks. Peel buffers and resamples
these cue/monitor feeds to correct drift; it does not make them
phase-aligned. Use an OS aggregate device when synchronized multichannel
output is required. Route status reports stream health, buffering and
underruns/overruns. Reapply a route after reconnecting a missing device.

The master route carries the mix before metronome, preview and direct
input monitoring. A bus route carries that bus after inserts and its
fader, pan and mute. Hardware choices belong to this computer and do
not travel in project files. Additional outputs require a real primary audio
output; silent command-line hosts keep hardware output closed.

## Delay compensation

Peel uses the latency reported by each device after preparation. Bypass,
insert changes and reported latency changes rebuild compensation on the
control thread. A CLAP restart request briefly suspends that instance while
it is prepared again, then recalculates its compensation. Stop, seek and
panic clear delayed audio; normal loop wraps
keep continuous history so paths remain aligned even in short loops. The
metronome and recorded take placement account for the graph delay. Direct
input monitoring remains a low-latency feed after the master inserts.

Compensation supports up to 262,144 samples per path and 64 MiB of delay
storage. An unsupported graph reports an error and keeps the previous
compensation. The Audio panel shows the active graph delay. Separate
hardware outputs still have independent clocks as described above.

## Recording

Open **Audio** in the status bar. Choose a microphone/interface input
and the mono channel used by the microphone. Check the input meter, arm an arrangement lane and start a
take in Song mode. Monitoring is optional; headphones avoid feeding
speaker output back into a live microphone.

Stopping a take closes the WAV file, imports it into the project and
places audio clips on the armed lanes with latency compensation. The
audio file is written during recording, rather than kept only in memory.
A manual recording offset can correct an interface's reported latency.

The count-in control next to the metronome clicks one, two or four bars
before a recording starts. It follows the time signature. In 6/8 you hear
six eighth notes per bar. The clicks sound even with the metronome off,
the position readout counts down the beats left, and the take starts with
the music, so nothing from the count reaches the clip. Playing without
Record armed never counts in.

**Punch** next to Loop keeps only the part of each take inside the
arrangement's loop range. Start playback before the range for a pre-roll;
the transport plays straight through while recording, and the clip begins
at the punch-in. The whole pass is still in the file, so dragging the
clip's edges out repairs a late entry or an early exit. Without a loop
range, takes are kept whole.

With Loop on and a loop range set, recording keeps cycling the range and
each pass becomes a take, stacked on the lane. The last complete pass
plays; the playlist shows it as "Take 3/4" and the clip's right-click
menu picks another. Moving, copying, slicing or deleting the clip acts on
the whole stack. A pass Stop cuts off near its start is dropped.
Recording the same loop again adds its passes to the lane's stack, and
the new run's take plays. Punch
takes priority: with both on, the range is used as punch points.

**Comp takes** in the same menu builds one performance from the best
parts of each pass. Every take gets a row with its waveform, and the
parts that play are lit. Swipe across a take to play it over that range
(snapped to sixteenths; hold Alt for free edges), or click a lit or dim
segment to switch the whole segment. Click the ruler to move the
playhead and press Space to listen. The headphones next to a take solo
it: that take plays across the whole recording so you can judge it
alone, and the comp is left as it was. Closing the sheet ends the solo. The recording splits where the take
changes and the two takes crossfade there: the outgoing take plays on
briefly past the cut while the next fades in. Where the same take plays
on both sides of an old cut, the pieces join up again. Every take
stays whole underneath, so a later swipe can widen, narrow or undo any
choice. A comped recording still moves, copies and deletes as one in
the playlist; slicing it splits it into two comps, one each side of the
cut.
In Pattern mode, Record captures accepted hardware, computer-keyboard,
mouse-piano and scripted notes through the same performance feed. Pitch
bend, channel/polyphonic aftertouch and MPE slide are saved with each note,
including the state when the note starts. MPE strike and release velocities
are retained too. Sustain extends the recorded
note until the pedal lifts. A note held across a pattern boundary becomes
separate notes with the carried expression at the next loop's start.

Stopping or disarming closes held notes and writes the complete take as one
undoable edit. Changing the tempo ends the take and disarms recording.
Neutral performances keep plain notes; notes with curves replay their
recorded performance state independently of live controllers. The Piano Roll's lower lane switches between Velocity, Pitch,
Pressure and Timbre. Select a note to inspect or edit its control points;
Clear removes the chosen curve. Values hold until the next point, with the
instrument's usual smoothing. Curves end at the note's gate; its release
tail keeps the final recorded state.

Projects containing note expression require the updated project reader.
Their manifest uses schema 2 so older Peel versions refuse to open or
overwrite them instead of losing the curves.

## MIDI files

MIDI import reads pitch bend, channel and polyphonic aftertouch, and CC74
slide into each note's expression curves. Bend sensitivity follows RPN 0;
ordinary MIDI defaults to two semitones. MPE files use RPN 6 to declare
Lower or Upper zones, with member controls kept separate and manager
controls combined across the zone. Imported curves can be edited in the
Piano Roll and played without an MPE controller.

Other control changes (the mod wheel, volume, pan, expression and so on)
become controller moves on the channel playing that MIDI channel, in the
pattern holding its notes; the pattern grows if a move comes after its
last note. Changes on a channel with no notes are listed in the report, as
are bank select, data entry and RPN/NRPN controllers, and the pedal unless
it extends notes. Export writes each pattern's moves back as control
changes on the instrument's channel, the zone's manager channel for MPE,
including the value in force where a clip starts. A CC 74 (Brightness)
lane exports as CC 74, which comes back on import as each note's timbre
curve rather than as a lane.

The import API's `SustainPolicy::ExtendNotes` extends note gates through
the pedal release. The default policy reports pedal events without
changing note lengths.

Export writes expressive notes as MPE, including initial controller values
and release velocity. Type 1 files give each expressive instrument its own
MIDI port; the receiving app must support MPE and honor those ports when
several instruments are present.
Note-only instruments keep their usual MIDI channels. Type 0 expressive
export supports one instrument. An expressive instrument can use up to
15 simultaneous notes; export fails if it needs more independent channels.

MIDI stores bend in 14 bits and pressure and slide in 7 bits, so values
are rounded. The export report lists timing rounding and pitch values
limited to MPE's 96-semitone bend range. Keep a Peel project for the exact
curves, instrument settings and routing.

## Scripts

All new native effect parameters and presets appear through
`peel.call("devices")`. Use `add_effect` and `set_device` to build and
adjust a mastering chain:

```js
const master = peel.project.mixer.tracks[0].id;
const effect = peel.call("add_effect", {
  track: master, type_id: "peel.fx.mastering"
});
peel.call("set_device", {
  device: effect.device,
  preset: "Balanced",
  params: {ceiling: -1.0}
});
```

`output_routes`, `configure_output_routes` and
`configure_output_channels` expose hardware routing. `midi_controls`,
`configure_midi_controls`, `midi_learn`, `midi_control`, `midi_expression`,
`mpe` and `midi_input` expose
controller setup and internal events. See [MCP](MCP.md) for arguments;
scripts use the same action names without the `peel_` prefix.

Use `note_expression` to read or edit a note's saved curves. Desktop scripts
can arm Pattern recording with `peel.call("ui.record", {armed: true})`.
