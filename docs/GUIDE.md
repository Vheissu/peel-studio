# Guide

How the main parts of Peel Studio work. Mixing, EQ, mastering,
instruments, MIDI and recording are covered in the
[audio tools guide](AUDIO_TOOLS.md).

## Projects

File > New project starts blank, with no instruments or notes. File > New
from template offers Rap, Trap, Hip-hop, Synthwave, EDM and Rock / Metal
song starters, alongside House and Beat and melody. Rock / Metal opens
Channels on a one-bar Double kick pattern with the step grid at 1/16T, so
the six-kick bursts on beats one and three line up with the steps. Trap
uses the 808 instrument and slides it up an octave at the end of each hook
bar; Synthwave and Hip-hop use the gated and dusty drum presets.

The demo songs are a separate choice: the start screen lists them with
their style, tempo and key, and File > Demo songs opens the same list.
File > Close project returns to the start screen. New, Open and Close ask
before replacing unsaved work; cancelling Save As keeps the current project.

### Templates

File > Save as template… stores a copy of the open project under a name you
choose: instruments and their settings, plugin state, mixer routing,
patterns, recorded expression and the arrangement. Audio comes along too,
including files the project only referenced, so the template still works if
the original project or those files move. Saving a template leaves the open
project as it was, with the same file, title and unsaved changes. Names must
be unique; an existing template is never replaced.

Your templates are listed under File > New from template > My templates and
behind the My templates button on the start screen. Picking one starts a new
Untitled project. The first save asks where to put it and copies its audio
there, so the template itself is never changed. Templates live in a
`Templates` folder next to the app's settings (on macOS,
`~/Library/Application Support/Peel Studio/Templates`). There's no rename or
delete in the app yet; remove a template's `.peelproj` file and `.peeldata`
folder by hand.

### Recorded instruments

Acoustic Kit plays real recordings of kick, snare, closed/open hats, ride,
crash and toms, with four velocity layers and three alternate takes per
piece. Choose its Full Kit preset for a GM drum keyboard, or a piece preset
for a Channel Rack row. New Rock / Metal songs use the recorded kit.
They also use Recorded Guitar for sustained power chords, Palm-Muted Guitar
for chugs and Recorded Bass for a picked bass line. These instruments use
bundled multisamples, with alternate takes, velocity response and no
external sample files. The guitars include clean and amplified sounds.
Palm-Muted Guitar uses dedicated palm-muted recordings from Guitar-TECHS
under CC BY 4.0. Exports do not generate credit files; the licence still
requires attribution when publishing audio that uses these recordings. See
[sample credits](../assets/strings/palm-muted/README.md).
Kick, Snare, Hat and Tom also offer modeled acoustic and 808/909 circuit
sounds. Existing projects and older presets retain their sound.

### Kits

In Channels, the Add menu lists kits above the instruments. Trap kit adds
a kick, snare, clap, closed and open hats and an 808 set to slide; Acoustic
kit adds six pieces of the recorded kit. Each piece gets its own row and
mixer track, and the whole kit is one undo step.

## Navigation

Press **Cmd/Ctrl+K** or choose View > Command palette. Type part of a
command or a name from the project. Try `piano reverb` to open the reverb
on the Piano strip in the Beat and melody template. Use the arrow keys
and Enter to pick a result. Escape closes the palette.

Type a marker name or `bar 12` to move the playhead in Song mode. For a
more precise jump, `bar 12.3.2` goes to bar 12, beat 3, a quarter of the
way through that beat. A number on its own still finds names like 808.

## Patterns

Press **Cmd/Ctrl+P**, click the pattern name above the rack or click the
brush beside the Playlist grid. Search by pattern or channel name. Each
row shows the notes in one loop and the number of clips that use it.
Click the count to select those clips. If the pattern appears in another
arrangement, pick the arrangement first. **Unused** finds patterns with
no clips anywhere in the project.

Use the **…** menu on a row to rename, recolour, reorder or duplicate the
pattern. A duplicate has its own notes, expression curves and controller
moves. It shares the instruments and starts with no clips. Deleting a
pattern also removes its clips across all arrangements. The confirmation
shows how many, and one Undo restores them all.

### Grids

The rack colours steps by beat. On a sixteenth-note grid, each beat gets
four keys in 4/4 and two in 7/8. **Steps** sets the drum grid. The bar
count sets the loop length. Choose 1/32 or 1/64 for fast repeated kicks.
The Playlist grid offers straight divisions and triplets. Its **1 bar**
setting follows changes to the time signature.

The Piano Roll has separate **Grid** and **Note length** controls. Both
offer straight divisions and triplets. Note length also offers dotted
values. Changing the grid leaves existing notes untouched. Cmd/Ctrl+wheel
zooms the Piano Roll. Shift+wheel scrolls a long step grid sideways.

### Chords

Open **Chord** in the Piano Roll and choose a shape. Try a new root on
the keyboard or click **Listen** to hear it again. Change the inversion
to put a different note in the bass. **Open** raises alternate voices
by an octave. These previews stay out of recordings.

Click **Done**, then point at an empty spot with **Draw** to see the
notes. Click to place them. To try **Triad in scale**, set the scale to
C major, press on C and drag to D. The chord changes from C–E–G to
D–F–A. **Alt+Up/Down** moves selected notes one scale step. Choose
**Single note** to stop stamping.

To reuse a chord, select two or more different pitches and click
**Chord** then **Use selection**. The lowest note becomes the root.
**Custom** recalls that voicing in the current workspace.

### Timing

Click **Quantize** to snap note starts and lengths to the grid. Right-click
it to adjust starts, lengths or both. With no notes selected, the tool
works on the whole channel in the current pattern.

At 50% **Strength**, a note moves halfway to the grid. **Swing** delays
every second step. At 100% the first step lasts twice as long as the
second. For an even triplet rhythm, set swing to zero and choose a grid
marked **T**. In **Chop** and **Arpeggiate**, 1/16 gives four hits per
quarter note and 1/16T gives six.

Play the pattern to hear changes as you adjust the controls. **Apply**
adds one edit to the undo history. **Cancel**, Escape or a click outside
the panel discards the preview. Saving during a preview keeps the
original notes.

## 808

The 808 instrument is a tuned sub bass: a sine that drops onto its note for
the punch, holds, then decays, through a drive stage and a tone filter. It
plays one note at a time. With Glide on Legato, a note that starts while
another is still held slides to the new pitch instead of restarting, so a
slide is two overlapping notes in the Piano Roll: lengthen the first until
it runs under the second. Always also slides between separate notes; Off
restarts every note. Glide Time is the same for any interval. The Piano
Roll draws a line from one note to the next wherever a slide will happen.

Note Off chooses Release (the key gates the note; a short Release chokes
it) or Ring (the decay always runs out, like a one-shot sample). Decay
Track shortens higher notes. Drive offers Warm, Tube, Clip and Fold;
Shape and Octave add harmonics before it so the bass reads on small
speakers. Fourteen presets run from Clean Sub to Fuzz. The Trap starter
and Night Shift use Slide.

## Presets

Hat, Snare, Clap, Kick, Bass, Poly, Cross, Mallet and Tine have presets
for trap, boom bap and synthwave: Trap Tight and Trap Open hats (Open is
cut by the note's length), Dusty drums, Rim Click and Finger Snap, a Gated
snare and clap, Trap Bell, Flute Lead, Synth Brass, PWM Pad, Night Lead,
Cowbell and more. Reverb, Delay, Compressor and Mastering have presets to
match, such as Snare Plate, Neon Hall, Worn Echo and 808 Duck.

## Tape and Gate

**Tape** adds saturation, a head bump, a high cut, wow, flutter and hiss
that only sounds under a signal. **Gate** mutes or ducks a track below a
threshold, with hold, hysteresis and a sidechain: put it after a reverb on
a return and key it from the dry snare for a gated reverb.

## Pitch and Tune

**Pitch** shifts by up to two octaves. Classic works on anything, chords
and drums included, and moves the formants with the pitch; Feedback makes
each repeat climb again, for a shimmer. Voice keeps the formants of a
single voice, so a vocal sounds like the same singer in another key, and
Formant changes the vocal character on its own. Voice covers an octave
either way.

**Tune** corrects a sung or played line to the nearest note of a key and
scale, keeping the formants. Speed sets how fast it reaches the note: 0
snaps at once for the hard, stepped sound, and longer times leave scoops
and vibrato alone. Amount scales the correction, and Transpose and Formant
move the whole line. Breaths and consonants pass through untouched.
Humanize slows the correction on held notes, so short notes snap into
place while long ones keep their natural drift and vibrato. Vibrato adds
a steady vibrato that fades in after each note starts. Presets range
from the stepped Hard Snap and minor-key Heartbreak Robot to the gentle
Silk Lift, Diva Vibrato, Late Night Croon and Helium Sparkle.

Both report their latency, and the mixer compensates for it.

**Pitch editing** retunes a recorded vocal or solo note by note. Right-click
an audio clip and choose Edit pitch: the clip's notes appear as blobs on a
piano grid, with the sung pitch drawn through each. Drag a note up or down
to retune it. Snap lands it on the nearest semitone or, with Scale, on a
note of the chosen key; hold Alt to tune freely, and double-click a note to
snap it where it is. Flatten holds a note's drift and vibrato on its centre.
Snap all moves every note at once, and Reset removes every edit.

Edits keep the voice's character and leave the original recording alone:
the clip plays a corrected copy that renders in the background, and the
original plays until the copy is ready. Edits follow the audio when the
clip is trimmed, sliced or moved, and they are included in exports. This
version edits pitch only, not timing, note splits or formant.

## Audio editing

Double-click an audio clip, or right-click it and choose Edit audio, to
see its whole file, one lane per channel. The part the clip plays is
bright and the rest is dimmed. Drag across the waveform to select a
stretch, or double-click to select the clip's part; with nothing
selected, an edit applies to the whole file. Cmd/Ctrl+scroll or a pinch
zooms around the pointer, down to single samples, and scrolling moves
along the file; Fit shows all of it again. Play auditions the selection,
or what is in view, at its true level.

The edits are −3 dB and +3 dB, Normalize (loudest peak to −1 dBFS), Fade
in, Fade out, Silence, Remove DC and Invert. Crop keeps only the selection
and Delete (or the Delete key) removes it; both need a selection. Copy
(Cmd/Ctrl+C) keeps the selection, Cmd/Ctrl+X copies and deletes it, and
Paste (Cmd/Ctrl+V) puts the copy over the selection or, with nothing
selected, in at the cursor a click leaves. A paste can come from another
clip's file; its rate and channels are matched to this one. **More**
holds Reverse (with nothing selected, the clip's part of the file; pitch
edits inside turn around with their notes), Swap channels and Mix to
mono (stereo files), and Trim
silence, which crops the file to where its sound starts and ends (above
−60 dBFS). **New clip from selection** adds a clip that plays just the
selection, with this clip's settings, on the same lane at the first bar
after it with room; no new file is written.

Markers and regions belong to the file, and the **Regions** menu holds
what works on them. **M** (or Add marker) drops a marker at the cursor,
or makes a region of the selection. They show in the lane under the
ruler: click one to go to it (a region selects itself), drag it to
move it, or right-click to rename or remove it. Drag a region's edge to
change where it starts or ends; an edge shared with the next region
moves both, so slices stay joined. While you drag, ticks along the top
show the file's hits, and an edge within a few pixels of a hit or of
another region's edge lands on it; hold Alt to drag freely. **Slice at transients** finds the hits in the selection (or the whole file) and adds
a region from each to the next; slicing again replaces the slices made
before. **Regions to pattern** then adds one Sampler channel playing the
file in slice mode, and a pattern that plays each region where it sounds
in the clip (on the clip's beats when it follows the song's tempo), so
the loop plays back from its slices and can be rearranged hit by hit in
the Piano Roll. No files are written. The Sampler starts in Gate mode,
so each slice lasts as long as its note, and its step key is the first
slice.

In slice mode (**Keys: Slices** on the Sampler) each key from C2 up
plays one of the file's regions, in order, at the sample's own pitch:
C2 the first, C#2 the second, and so on. The Sampler's waveform shows
where each slice starts. The slices are the regions, so adding,
removing or moving a region in the audio editor changes what the keys
play, and the keys after it shift. An edit in the audio editor makes a
new file for the clip, and a sliced Sampler playing the old file moves
to the new one with it, unless another clip still plays the old file.
A cut that removes a region shifts the keys after it down one, while
the pattern's notes stay where they were.
Tune, Reverse, Loop, the envelope and the filter work on each slice,
Start begins that far into it, and Key Track has no effect. Loading a
preset keeps slice mode on. For a reversed clip the Sampler starts
with Reverse on and the pattern plays the last region first, each where
the clip plays it backwards.

**Regions to instrument** turns a recording of single notes, one region
each, into a playable instrument. It finds each region's pitch (skipping
the attack, and leaving out hits and noise), from a bass's low B up past
C6, then
adds a Sampler with **Keys: Zones**: every key plays the region whose
pitch is nearest, retuned to that key, so a note recorded slightly sharp
plays in tune. Regions on the same note become velocity layers: soft
playing picks the quietest recording and hard playing the loudest, with
the range shared evenly between them. For several takes of each note,
set **Round Robin** to the number of takes per strength: a note's
recordings, quietest first, are grouped in that many, each group is a
velocity layer, and the takes in a group take turns, one per press of
that key, so a repeated note does not sound machine-gunned. Two
strengths of three takes each, with Round Robin at 3, become two layers
of three. The count is the same for every note, so a set with more
takes on some notes than others mixes strengths on those notes. The
turns start over when playback starts, so a song plays
the same takes each time. The
Sampler's waveform names each zone's note. The first
time, finding the pitches takes a moment, and a notice says when the
Sampler is added. Pitches belong to the regions and are kept when the
project is saved. Running it again finds them afresh, replacing notes set by
hand, and updates the Sampler already playing the file rather than adding
another, while slicing again
makes new regions without pitches, so run it again after re-slicing.
A region's note shows beside its name in the marker lane; to correct
one (an octave off, say) right-click the region and choose **Set note…**
and type a name such as G2 or a MIDI number, or **Clear note** to leave
the region out of the zones.

Sample sets often come as one file per note. Drop several audio files on
the Channel Rack together and choose **One instrument**: Peel joins them into one recording (saved where recordings go),
with a region per file named after it, and makes an instrument of them
as above, mapped by pitch, named after what the file names share (or
their folder). The join runs in the background. When most of the files
have no pitch, such as a drum kit (a tom or cymbal may ring at one), they
become a kit instead: a Sampler with one file on each key from C2.
Otherwise the notice says how many files had no pitch and were left
out.
Choosing the channels instead adds a Sampler per file.

**Regions to clips** makes a clip of each region along the lane, **Regions to
samplers** adds a Sampler channel playing each one, and **Export
regions…** writes each as a WAV file (at the file's own rate, 32-bit
float, named after the file and the region) in a folder you choose,
never overwriting a file already there. Edits carry them
along: a crop keeps what is inside it, a delete or paste moves what
follows, and a marker in audio that is cut away goes with it. The readout below shows the
peak, RMS and DC offset of the selection and counts clipped samples.

Each edit writes a new file and switches the clip to it as one undo step.
The original file is never changed, so undo always gets it back. Most
edits keep the file's length, so the clip's timing, fades and pitch edits
stay where they were. After a crop, what the clip still plays stays at the
same place in the song; after a delete, the clip closes up and gets
shorter, and after a paste it grows or shrinks by the difference. Pitch
edits move with their notes either way. A selection's edges
ease in and out over 5 ms so they do not click, and a delete crossfades
its join.

**Spectrum** (at the bottom right; **Wave** goes back) shows the audio's
frequencies over time, low at the bottom. Drag a box around a click, a
cough or a whistle to select that stretch and band of frequencies, then
choose from **More**: **Repair box** fills it from the sound either side,
bringing each frequency down to a level that runs smoothly across it
(nothing gets louder), **Reduce box by 6 dB** or **12 dB** lowers it, and
**Remove box** takes it out. With a plain time selection, **Repair
selection** works on every frequency, which suits a short click.

**History** lists the edits made to the clip's audio, oldest first, with
the stretch each applied to. Pick an earlier one to go back to the audio
as it was then (or **Original**) as one undo step; markers and regions
stay as they are. A crop, delete, paste or reverse changes the audio's
length or order, so the clip cannot simply go back past one: use undo
for that.

All the takes of a loop recording switch together; other clips that use
the same file keep the original. Crop and Delete on a take cut the same
part of the pass from every take of its stack, so they stay in line: a
short last pass, or a first pass that began after the loop start, loses
only what it has of that part, and a late first take moves up with what
is cut before it. On a comped recording they cut the same stretch of the song from
every segment and every take, measured on the take you opened: after a
delete the comp closes up and its joins still crossfade, and after a crop
what is left stays in place. They are refused on a comp that plays
reversed or follows the song tempo, on a stack holding takes from another
recording, and once a take has been moved out of line with the others.
Paste and Trim silence apply to single clips only. On a reversed clip, or one that follows
the song tempo, they cut the file and keep the reverse or the stretch,
so what is left still plays where it did.

## Clip editing

Right-click an arrangement clip for Duplicate, Copy or Cut. Use the Select
tool or Shift-click to work with a group. Cmd/Ctrl+D repeats the selection
with its timing and lane spacing intact.

Right-click an empty lane to paste at that grid position, or point at the
destination and press Cmd/Ctrl+V. Cmd/Ctrl+A selects every arrangement clip.
Copies share their source pattern. Right-click a clip and choose **Select
linked clips** to see every use in the current arrangement.

To change just the last two repeats of a chorus, select those clips and
choose **Make selection unique**. They now share a new pattern. Earlier
repeats keep the original. For a single clip, choose **Make unique**.

**Split by channel** puts each part of a pattern on its own lane. The first
part stays on the original lane and the rest go directly below it, in rack
order. Select several repeats before splitting to keep their parts linked.
Each clip keeps its timing, trim and mute state. You can still paint the
original pattern or undo the whole split in one step.

## Perform

Each lane's distinct clips are its slots, and slot N of every lane makes
scene N. A launch starts on the next bar. Right-click a slot to set how it
launches:

- **Trigger** plays until you stop it or launch another slot on the lane.
- **Gate** plays while you hold the mouse button and stops on the next
  beat after you let go.
- **One shot** plays the clip through once.

A follow action runs after 1 to 32 bars: Next, Previous or First slot of
the lane, Random (which may pick the same slot), Other (never the same),
or Stop. Slots show their settings in a corner tag, such as "Once" or
"Next 4". Launching a slot by hand replaces whatever the lane had queued.
A change to a slot's settings applies at once: what is queued after it is
planned again, while launches and stops you made by hand stay. Settings are
saved with the arrangement.

**Pads.** To launch from a controller, right-click a slot or a scene
number, choose Learn pad, and hit a pad or key: its note now launches that
slot or scene instead of playing an instrument. The note shows in the
slot's tag, such as "C2 ch 10". A gate slot plays while the pad is held.
Each note launches one thing, so learning a note again moves it. Escape
stops learning, and Clear pad in the same menu frees the note. If a pad's slot
is deleted, its note plays instruments again until the slot comes back.

## Export

Open Export from the toolbar or press Cmd/Ctrl+E. Choose a mix or one file
per mixer track, then the format and quality:

| Format | Quality |
| --- | --- |
| WAV | 16-bit or 24-bit PCM, or 32-bit float |
| MP3 | 128, 192, 256 or 320 kbps constant bitrate; 44.1 or 48 kHz |
| FLAC | Lossless 16-bit or 24-bit PCM; up to 96 kHz |
| AIFF | Uncompressed 16-bit or 24-bit PCM |

WAV and AIFF offer sample rates from 44.1 to 192 kHz; FLAC supports up to
96 kHz. Stereo or mono, effect tails and optional normalization are
available for every format.
Normalization adjusts each rendered file independently to -1 dBFS peak;
it isn't a loudness target. Leave it off for stems whose relative levels
you want to preserve. MP3 encoding can shift the decoded peak slightly.
TPDF dither can be enabled for integer PCM output.

The headless renderer chooses the format from the output extension and
accepts `--rate`, `--bits`, `--bitrate`, `--tail`, `--mono`, `--normalize`
and `--no-dither`. Existing WAV render commands still work.
