//! The regions of an audio file written out: as files in a folder, or as
//! Sampler channels that each play one region.
//!
//! The source is decoded once, at its own rate, on a worker thread; each
//! region is written as a 32-bit float WAV. The source is never changed.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use peel_document::{AudioAsset, Id, Time};
use peel_media::WavFormat;

use crate::Session;

/// Where finished region files go.
pub(crate) enum RegionTarget {
    /// Left in this folder.
    Folder(PathBuf),
    /// Turned into Sampler channels (the files are working files).
    Samplers,
}

/// One region written to disk.
struct Written {
    name: String,
    path: PathBuf,
    sample_rate: u32,
    channels: u16,
    frames: u64,
}

pub(crate) struct RegionJob {
    rx: Receiver<Result<Vec<Written>, String>>,
    target: RegionTarget,
    /// The file the regions come from.
    source: Id,
}

impl RegionJob {
    /// Lets go of a job whose project is gone. An export still finishes
    /// (the user chose its folder); working files for Samplers are removed
    /// once written, as nothing will use them.
    pub(crate) fn abandon(self) {
        if matches!(self.target, RegionTarget::Folder(_)) {
            return;
        }
        let rx = self.rx;
        let _ = std::thread::Builder::new()
            .name("peel-regions-drop".into())
            .spawn(move || {
                if let Ok(Ok(written)) = rx.recv() {
                    for w in written {
                        let _ = std::fs::remove_file(&w.path);
                    }
                }
            });
    }
}

/// A file name safe on every system: no separators or reserved
/// characters, and not empty.
fn safe_name(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => '-',
            c => c,
        })
        .collect();
    let s = s.trim().trim_matches('.').to_string();
    if s.is_empty() { "Region".into() } else { s }
}

/// `dir/stem - name.wav`, numbered if that file already exists.
fn free_path(dir: &Path, stem: &str, name: &str) -> PathBuf {
    let base = format!("{} - {}", safe_name(stem), safe_name(name));
    let first = dir.join(format!("{base}.wav"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| dir.join(format!("{base} ({n}).wav")))
        .find(|p| !p.exists())
        .expect("some number is free")
}

fn write_regions(
    source: &Path,
    regions: &[(String, f64, f64)],
    dir: &Path,
    stem: &str,
) -> Result<Vec<Written>, String> {
    let buf = peel_media::decode_file(source).map_err(|e| e.to_string())?;
    let rate = buf.sample_rate.round() as u32;
    let frames = buf.channels.first().map_or(0, Vec::len);
    let at = |s: f64| ((s.max(0.0) * f64::from(rate)).round() as usize).min(frames);
    let mut out: Vec<Written> = Vec::new();
    for (name, a, b) in regions {
        let (i, j) = (at(*a), at(*b));
        if j <= i {
            continue;
        }
        let chans: Vec<&[f32]> = buf.channels.iter().map(|c| &c[i..j]).collect();
        let path = free_path(dir, stem, name);
        if let Err(e) = peel_media::write_wav(&path, &chans, rate, WavFormat::FLOAT32) {
            // Leave nothing half done: no partial file, none of the others.
            let _ = std::fs::remove_file(&path);
            for w in &out {
                let _ = std::fs::remove_file(&w.path);
            }
            return Err(format!("Could not write {}: {e}", path.display()));
        }
        out.push(Written {
            name: name.clone(),
            path,
            sample_rate: rate,
            channels: buf.channels.len() as u16,
            frames: (j - i) as u64,
        });
    }
    if out.is_empty() {
        return Err("The regions are outside the file".into());
    }
    Ok(out)
}

/// The hits in frames `a..b` of `buf`, as frames from `a`. Sound in the
/// first few milliseconds counts as a hit at the start: a loop that starts
/// on a hit has nothing before it to jump from.
fn hits_in(buf: &peel_media::SampleBuffer, a: usize, b: usize) -> Vec<usize> {
    let rate = f64::from(buf.sample_rate);
    // The whole file needs no copy.
    let copied: Vec<Vec<f32>>;
    let part: &[Vec<f32>] = if a == 0 && b == buf.frames() {
        &buf.channels
    } else {
        copied = buf.channels.iter().map(|c| c[a..b].to_vec()).collect();
        &copied
    };
    let mut hits = peel_dsp::stretch::onsets(part, b - a, buf.sample_rate);
    let head = ((rate * 0.004) as usize).max(16).min(b - a);
    let floor = 10f32.powf(crate::SILENCE_DBFS / 20.0);
    let min_gap = (rate * 0.06) as usize;
    if part
        .iter()
        .any(|c| c[..head].iter().any(|v| v.abs() > floor))
        && hits.first().is_none_or(|&h| h >= min_gap)
    {
        hits.insert(0, 0);
    }
    hits
}

/// The pitch a region sounds at: the median of its voiced readings after
/// the attack, when there are enough of them (a short note followed by a
/// rest counts) and their middle half agrees within half a semitone.
/// Unpitched (a hit, noise, a note outside the detector's range)
/// otherwise.
pub(crate) fn region_pitch(
    track: &peel_effects::melody::PitchTrack,
    buf: &peel_media::SampleBuffer,
    start: f64,
    end: f64,
) -> Option<f32> {
    yin_pitch(buf, start, end).or_else(|| detector_pitch(track, buf, start, end))
}

fn detector_pitch(
    track: &peel_effects::melody::PitchTrack,
    buf: &peel_media::SampleBuffer,
    start: f64,
    end: f64,
) -> Option<f32> {
    let sr = f64::from(track.sample_rate);
    let a = ((start + ATTACK_SKIP_S) * sr) as i64;
    let b = (end * sr) as i64;
    let lo = track.times.partition_point(|&t| t < a);
    let hi = track.times.partition_point(|&t| t < b);
    if hi <= lo {
        return yin_pitch(buf, start, end);
    }
    let mut v: Vec<f32> = track.midi[lo..hi]
        .iter()
        .copied()
        .filter(|m| m.is_finite())
        .collect();
    let n = v.len();
    if n < MIN_VOICED {
        // The track's detector (tuned for voices) can leave bright or low
        // instrument notes unvoiced; one pitch for the whole region is a
        // simpler question.
        return yin_pitch(buf, start, end);
    }
    v.sort_by(f32::total_cmp);
    match (v[n * 3 / 4] - v[n / 4] <= 0.5).then_some(v[n / 2]) {
        Some(p) => Some(above_range(buf, start + ATTACK_SKIP_S, end, p)),
        None => yin_pitch(buf, start, end),
    }
}

/// One pitch for a region from a few windows after its attack (YIN: the
/// first lag whose normalized difference dips under a threshold), from
/// about 27 Hz to 2 kHz. The windows must agree within half a semitone.
fn yin_pitch(buf: &peel_media::SampleBuffer, start: f64, end: f64) -> Option<f32> {
    let rate = f64::from(buf.sample_rate);
    let frames = buf.frames();
    let tau_max = (rate / 27.0) as usize;
    let tau_min = ((rate / 2_000.0) as usize).max(2);
    let width = tau_max + 2_048;
    let mut found: Vec<f32> = Vec::new();
    for k in 0..6 {
        let a = ((start + 0.05 + k as f64 * 0.08) * rate) as usize;
        if a + width > frames || a as f64 / rate + width as f64 / rate > end {
            break;
        }
        let x: Vec<f32> = (a..a + width)
            .map(|i| buf.channels.iter().map(|c| c[i]).sum::<f32>())
            .collect();
        let w = width - tau_max;
        let energy: f32 = x[..w].iter().map(|v| v * v).sum();
        if energy / (w as f32) < 1e-7 {
            continue;
        }
        let d: Vec<f32> = (0..=tau_max)
            .map(|tau| (0..w).map(|j| (x[j] - x[j + tau]).powi(2)).sum())
            .collect();
        let mut run = 0.0f32;
        let cmnd: Vec<f32> = (0..=tau_max)
            .map(|tau| {
                if tau == 0 {
                    return 1.0;
                }
                run += d[tau];
                if run <= 0.0 {
                    1.0
                } else {
                    d[tau] * tau as f32 / run
                }
            })
            .collect();
        let Some(mut tau) = (tau_min..tau_max).find(|&t| cmnd[t] < 0.15) else {
            continue;
        };
        while tau + 1 < tau_max && cmnd[tau + 1] < cmnd[tau] {
            tau += 1;
        }
        let (y0, y1, y2) = (cmnd[tau - 1], cmnd[tau], cmnd[tau + 1]);
        let den = y0 - 2.0 * y1 + y2;
        let shift = if den.abs() > 1e-12 {
            0.5 * (y0 - y2) / den
        } else {
            0.0
        };
        let period = tau as f64 + f64::from(shift.clamp(-0.5, 0.5));
        found.push((69.0 + 12.0 * (rate / period / 440.0).log2()) as f32);
    }
    if found.len() < 2 {
        return None;
    }
    found.sort_by(f32::total_cmp);
    let n = found.len();
    (found[n - 1] - found[0] <= 0.5).then_some(found[n / 2])
}

/// The detector stops at about 1 kHz and reads a higher note an octave (or
/// more) low. The signal tells them apart: a note repeats every half period
/// only when it is really an octave higher (a true note's fundamental is
/// inverted there).
fn above_range(buf: &peel_media::SampleBuffer, start: f64, end: f64, mut pitch: f32) -> f32 {
    let rate = f64::from(buf.sample_rate);
    let frames = buf.frames();
    let a = ((start * rate).max(0.0) as usize).min(frames);
    let b = (((end * rate) as usize).min(frames)).min(a + (rate * 0.1) as usize);
    let mono: Vec<f32> = (a..b)
        .map(|i| buf.channels.iter().map(|c| c[i]).sum::<f32>())
        .collect();
    let nacf = |lag: usize| {
        if lag == 0 || lag * 2 >= mono.len() {
            return 0.0;
        }
        let (x, y) = (&mono[..mono.len() - lag], &mono[lag..]);
        let xy: f64 = x.iter().zip(y).map(|(p, q)| f64::from(p * q)).sum();
        let xx: f64 = x.iter().map(|p| f64::from(p * p)).sum();
        let yy: f64 = y.iter().map(|q| f64::from(q * q)).sum();
        if xx * yy <= 0.0 {
            0.0
        } else {
            xy / (xx * yy).sqrt()
        }
    };
    for _ in 0..3 {
        // Only a note the detector could not have read (above about
        // 1 kHz, MIDI 83) is a candidate.
        if pitch + 12.0 < 83.0 {
            break;
        }
        let hz = 440.0 * 2f64.powf(f64::from(pitch - 69.0) / 12.0);
        let half = (rate / hz / 2.0).round() as usize;
        if nacf(half) < 0.9 {
            break;
        }
        pitch += 12.0;
    }
    pitch
}

/// The start of a note left out of its pitch: the attack, where the
/// detector reads octave errors.
const ATTACK_SKIP_S: f64 = 0.025;
/// Silence between joined files, in seconds.
const JOIN_GAP_S: f64 = 0.25;
/// Voiced readings a pitch needs: about 40 ms of steady note.
const MIN_VOICED: usize = 8;

impl Session {
    /// Makes the regions of `clip`'s file one playable instrument: finds
    /// each region's pitch and adds a Sampler in zone mode, where every key
    /// plays the region nearest its pitch, retuned. Waits for the file's
    /// pitch analysis when it is not ready: `Ok(None)` then, and the
    /// instrument arrives later with a notice. One undo step.
    pub fn regions_to_instrument(&mut self, clip: Id) -> Result<Option<Id>, String> {
        let asset = self.clip_asset(clip)?;
        self.asset_to_instrument(asset, false)
    }

    fn asset_to_instrument(&mut self, asset: Id, slices: bool) -> Result<Option<Id>, String> {
        if crate::asset_regions(self.project(), Some(asset)).is_empty() {
            return Err("Add regions first, or slice at transients".into());
        }
        match self.pitch_analysis(asset) {
            Some(a) => self.finish_instrument(asset, &a.track, slices).map(Some),
            None => {
                self.instrument_wait = Some((asset, std::time::Instant::now(), slices));
                Ok(None)
            }
        }
    }

    /// Joins audio files (one note each, as sample sets come) into one
    /// recording with a region per file, named after it, and makes them an
    /// instrument as [`regions_to_instrument`](Self::regions_to_instrument)
    /// does. The joined file goes where recordings do.
    pub fn files_to_instrument(&mut self, paths: &[PathBuf]) -> Result<Option<Id>, String> {
        if paths.len() < 2 {
            return Err("Choose two or more audio files".into());
        }
        if self.instrument_busy() {
            return Err("Still making the last instrument".into());
        }
        if self.project().mixer.tracks.len() >= peel_engine::MAX_TRACKS {
            return Err("The mixer has no room for another channel".into());
        }
        // Decoding, joining and importing a whole sample set takes a while:
        // it runs off the UI thread, and `tick` carries on when it lands.
        // By name, so a kit's keys come in a predictable order.
        let mut paths = paths.to_vec();
        paths.sort();
        let dir = self.recordings_dir();
        let project_path = self.path.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("peel-join".into())
            .spawn(move || {
                let _ = tx.send(join_files(&paths, &dir, project_path.as_deref()));
            })
            .map_err(|e| format!("Could not start joining: {e}"))?;
        self.join_job = Some((rx, self.project().id));
        Ok(None)
    }

    pub(crate) fn poll_join_job(&mut self) {
        let Some((rx, project)) = &self.join_job else {
            return;
        };
        let project = *project;
        let got = match rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("Joining the files stopped unexpectedly".into())
            }
        };
        self.join_job = None;
        let asset = match got {
            Ok(a) => a,
            Err(e) => return self.notify(e, true),
        };
        if project != self.project().id {
            // Another project opened meanwhile: the file is not this one's.
            if !asset.managed {
                let _ = std::fs::remove_file(&asset.path);
            }
            return;
        }
        let id = asset.id;
        let file = self.asset_path(&asset);
        // One undo step with the instrument that follows (unless something
        // else is edited in between).
        let step = Id::new().as_u128() as u64;
        self.join_step = Some(step);
        self.doc
            .edit_gesture(step, "Files to instrument", |p| p.assets.push(asset));
        self.samples.request(id, file, self.engine.sample_rate());
        match self.asset_to_instrument(id, true) {
            Ok(Some(ch)) => self.new_instrument = Some(ch),
            Ok(None) => {}
            Err(e) => self.notify(e, true),
        }
    }

    /// True while regions wait for their pitches to become an instrument.
    pub fn instrument_busy(&self) -> bool {
        self.instrument_wait.is_some() || self.join_job.is_some()
    }

    /// The Sampler added when pitches arrived after the command, once.
    /// Whether the last instrument made from regions was an update of the
    /// Sampler already playing them, not a new one.
    pub fn instrument_reused(&self) -> bool {
        self.instrument_reused
    }

    /// An instrument command's edit: part of the join's undo step when it
    /// follows one.
    fn instrument_edit<R>(
        &mut self,
        label: &str,
        f: impl FnOnce(&mut peel_document::Project) -> R,
    ) -> R {
        match self.join_step.take() {
            Some(step) => self.doc.edit_gesture(step, label, f),
            None => self.doc.edit(label, f),
        }
    }

    pub fn take_new_instrument(&mut self) -> Option<Id> {
        self.new_instrument.take()
    }

    pub(crate) fn poll_instrument_wait(&mut self) {
        let Some((asset, since, slices)) = self.instrument_wait else {
            return;
        };
        if self.project().asset(asset).is_none() {
            self.instrument_wait = None;
            return;
        }
        let Some(a) = self.pitch_analysis(asset) else {
            // A file that never loads (or an analysis that never ends)
            // does not leave the command waiting for good.
            if since.elapsed() > std::time::Duration::from_secs(120) {
                self.instrument_wait = None;
                self.notify("Could not find the regions' pitches", true);
            }
            return;
        };
        self.instrument_wait = None;
        match self.finish_instrument(asset, &a.track, slices) {
            Ok(ch) => {
                self.new_instrument = Some(ch);
                let zones = self
                    .project()
                    .channel(ch)
                    .and_then(|c| c.device.params.get("sample.slice").copied())
                    == Some(2.0);
                let unpitched = self.project().asset(asset).map_or(0, |a| {
                    a.markers
                        .iter()
                        .filter(|m| m.end.is_some() && m.pitch.is_none())
                        .count()
                });
                let reused = self.instrument_reused;
                let text = match (zones, unpitched) {
                    (true, _) if reused => {
                        "Updated the notes of the Sampler already playing these regions".to_string()
                    }
                    (true, 0) => "Added a Sampler that plays the regions by pitch".to_string(),
                    (true, 1) => "Added a Sampler that plays the regions by pitch; \
                                  1 region had no pitch and is left out"
                        .to_string(),
                    (true, n) => format!(
                        "Added a Sampler that plays the regions by pitch; \
                         {n} regions had no pitch and are left out"
                    ),
                    (false, _) => {
                        "Mostly unpitched: added a Sampler with a file on each key from C2"
                            .to_string()
                    }
                };
                self.notify(text, false);
            }
            Err(e) => self.notify(e, true),
        }
    }

    fn clip_asset(&self, clip: Id) -> Result<Id, String> {
        let c = self
            .project()
            .arrangements
            .iter()
            .flat_map(|a| &a.clips)
            .find(|c| c.id == clip)
            .ok_or("That clip is gone")?;
        match c.content {
            peel_document::ClipContent::Audio { asset, .. } => Ok(asset),
            _ => Err("Only audio clips have regions".into()),
        }
    }

    fn finish_instrument(
        &mut self,
        asset: Id,
        track: &peel_effects::melody::PitchTrack,
        slices: bool,
    ) -> Result<Id, String> {
        let buf = self
            .samples
            .cached(asset)
            .ok_or("The audio is still loading")?;
        let a = self.project().asset(asset).ok_or("That audio is missing")?;
        let pitches: Vec<(Id, Option<f32>)> = a
            .markers
            .iter()
            .filter_map(|m| Some((m.id, region_pitch(track, &buf, m.start, m.end?))))
            .collect();
        let pitched: Vec<f32> = pitches.iter().filter_map(|p| p.1).collect();
        if pitched.is_empty() && !slices {
            return Err("No pitched notes found in the regions".into());
        }
        // Run again on a file that already has its instrument: update the
        // notes and keep that Sampler rather than adding another.
        let existing = (!slices || pitched.len() * 2 > pitches.len())
            .then(|| {
                self.project()
                    .channels
                    .iter()
                    .find(|c| {
                        c.device.sample == Some(asset)
                            && c.device.params.get("sample.slice") == Some(&2.0)
                    })
                    .map(|c| c.id)
            })
            .flatten();
        if let Some(ch) = existing {
            self.instrument_reused = true;
            let same = self.project().asset(asset).is_some_and(|a| {
                a.markers.iter().all(|m| {
                    pitches
                        .iter()
                        .find(|(id, _)| *id == m.id)
                        .is_none_or(|(_, p)| *p == m.pitch)
                })
            });
            if same {
                return Ok(ch);
            }
            self.instrument_edit("Update notes", |p| {
                if let Some(a) = p.assets.iter_mut().find(|a| a.id == asset) {
                    for m in &mut a.markers {
                        if let Some((_, pitch)) = pitches.iter().find(|(id, _)| *id == m.id) {
                            m.pitch = *pitch;
                        }
                    }
                }
            });
            self.sync();
            return Ok(ch);
        }
        if self.project().mixer.tracks.len() >= peel_engine::MAX_TRACKS {
            return Err("The mixer has no room for another channel".into());
        }
        let stem = a
            .name
            .rsplit_once('.')
            .map_or(a.name.as_str(), |(s, _)| s)
            .to_string();
        // Joined files are a kit when most have no pitch (a ringing tom or
        // cymbal can have one); otherwise unpitched ones are left out.
        if pitched.is_empty() || (slices && pitched.len() * 2 <= pitches.len()) {
            // Hits, not notes: one file on each key from C2, ringing out.
            let name = stem.clone();
            self.instrument_reused = false;
            let ch = self.instrument_edit("Files to instrument", |p| {
                let mut dev = crate::template::device("peel.sampler", None);
                dev.sample = Some(asset);
                dev.params.insert("sample.slice".into(), 1.0);
                let k = p.channels.len();
                crate::template::add_channel(p, &format!("{name} kit"), k * 5 + 2, dev, 36)
            });
            self.sync();
            return Ok(ch);
        }
        // The step key plays the zone nearest middle C.
        let step = pitched
            .iter()
            .copied()
            .min_by(|x, y| (x - 60.0).abs().total_cmp(&(y - 60.0).abs()))
            .map_or(60, |p| p.round().clamp(0.0, 127.0) as u8);
        self.instrument_reused = false;
        let ch = self.instrument_edit("Regions to instrument", |p| {
            if let Some(a) = p.assets.iter_mut().find(|a| a.id == asset) {
                for m in &mut a.markers {
                    if let Some((_, pitch)) = pitches.iter().find(|(id, _)| *id == m.id) {
                        m.pitch = *pitch;
                    }
                }
            }
            let mut dev = crate::template::device("peel.sampler", None);
            dev.sample = Some(asset);
            dev.params.insert("sample.slice".into(), 2.0);
            dev.params.insert("sample.mode".into(), 0.0);
            let k = p.channels.len();
            crate::template::add_channel(p, &format!("{stem} instrument"), k * 5 + 2, dev, step)
        });
        self.sync();
        Ok(ch)
    }

    /// Where the hits in `asset`'s file are, in seconds, once it has
    /// loaded: what a dragged region edge snaps to.
    pub fn audio_hits(&self, asset: Id) -> Option<Vec<f64>> {
        let buf = self.samples.cached(asset)?;
        let frames = buf.channels.first().map_or(0, Vec::len);
        let rate = f64::from(buf.sample_rate);
        Some(
            hits_in(&buf, 0, frames)
                .into_iter()
                .map(|f| f as f64 / rate)
                .collect(),
        )
    }

    /// Writes each region of `asset` as a WAV file in `dir`. The files
    /// arrive in the background; a notice says when they are written.
    pub fn export_regions(&mut self, asset: Id, dir: &Path) -> Result<(), String> {
        self.start_region_job(
            asset,
            dir.to_path_buf(),
            RegionTarget::Folder(dir.to_path_buf()),
        )
    }

    /// Adds a Sampler channel for each region of `asset`, playing just that
    /// region, as one undo step once the regions are written.
    pub fn regions_to_samplers(&mut self, asset: Id) -> Result<(), String> {
        let dir = self.recordings_dir();
        self.start_region_job(asset, dir, RegionTarget::Samplers)
    }

    /// Adds one Sampler channel in slice mode playing the file `clip`
    /// plays, its regions on keys from C2 up in order, and a pattern that
    /// plays each region where it sounds in the clip (on the clip's beats
    /// when it follows the song's tempo), so sliced audio plays back; a
    /// reversed clip's slices play backwards from where each is heard. One
    /// undo step; no files are written. Returns the new pattern.
    pub fn regions_to_pattern(&mut self, clip: Id) -> Result<Id, String> {
        let c = self
            .project()
            .arrangements
            .iter()
            .flat_map(|a| &a.clips)
            .find(|c| c.id == clip)
            .ok_or("That clip is gone")?;
        let peel_document::ClipContent::Audio {
            asset,
            source_bpm,
            reversed,
            ..
        } = c.content
        else {
            return Err("Only audio clips have regions".into());
        };
        // A file's second is a beat at its own tempo when it follows the
        // song's, or at the song's tempo where the clip starts otherwise.
        let clip_start = c.start.as_f64();
        let bpm = source_bpm.unwrap_or_else(|| {
            peel_time::TempoMap::from_segments(&self.project().tempo).bpm_at(clip_start)
        });
        let regions = crate::asset_regions(self.project(), Some(asset));
        // A reversed clip plays its window backwards: a region is heard
        // from the mirror of its end, played backwards.
        let mirror = if reversed {
            let (w0, w1) = self.clip_file_window(clip).ok_or("That clip is gone")?;
            Some(w0 + w1)
        } else {
            None
        };
        let heard = |&(a, b): &(f64, f64)| match mirror {
            Some(m) => (m - b, m - a),
            None => (a, b),
        };
        let base = peel_dsp::SLICE_BASE_KEY;
        let room = 128 - base as usize;
        if regions.is_empty() {
            return Err("Add regions first, or slice at transients".into());
        }
        if regions.len() > room {
            return Err(format!("A Sampler plays at most {room} slices"));
        }
        if self.project().mixer.tracks.len() >= peel_engine::MAX_TRACKS {
            return Err("The mixer has no room for another channel".into());
        }
        let stem = self.project().asset(asset).map_or(String::new(), |a| {
            a.name
                .rsplit_once('.')
                .map_or(a.name.as_str(), |(s, _)| s)
                .to_string()
        });
        let id = Id::new();
        self.doc.edit("Regions to pattern", |p| {
            let bar = p.time_signature.bar_length();
            let origin = regions
                .iter()
                .map(|r| heard(r).0)
                .fold(f64::INFINITY, f64::min);
            let beat = |sec: f64| Time::from_f64((sec - origin) * bpm / 60.0, 960);
            let mut dev = crate::template::device("peel.sampler", None);
            dev.sample = Some(asset);
            dev.params.insert("sample.slice".into(), 1.0);
            if reversed {
                dev.params.insert("sample.reverse".into(), 1.0);
            }
            // Gate: each slice lasts as long as its note, so a slice ends
            // where the next begins even when the notes are moved closer.
            dev.params.insert("sample.mode".into(), 0.0);
            let k = p.channels.len();
            let ch =
                crate::template::add_channel(p, &format!("{stem} slices"), k * 5 + 2, dev, base);
            let mut notes: Vec<peel_document::Note> = regions
                .iter()
                .enumerate()
                .map(|(i, r)| {
                    let (a, b) = heard(r);
                    let start = beat(a);
                    let length = (beat(b) - start).max(Time::new(1, 16));
                    peel_document::Note::new(ch, start, length, base + i as u8, 1.0)
                })
                .collect();
            notes.sort_by_key(|n| (n.start, n.key));
            let end = notes
                .iter()
                .map(|n| n.start + n.length)
                .max()
                .unwrap_or(bar);
            let n = p.patterns.len();
            p.patterns.push(std::sync::Arc::new(peel_document::Pattern {
                id,
                name: format!("{stem} slices"),
                color: peel_document::PALETTE[(n * 5 + 3) % peel_document::PALETTE.len()],
                length: end.ceil_to(bar).max(bar),
                notes,
                expression: Vec::new(),
                controllers: Vec::new(),
            }));
        });
        self.sync();
        self.select_pattern(id);
        Ok(id)
    }

    /// Adds a region from each detected hit to the next, within `range`
    /// (file seconds) or the whole file, named "Slice 1", "Slice 2" and so
    /// on, as one undo step. Returns how many were added.
    pub fn slice_at_transients(
        &mut self,
        asset: Id,
        range: Option<(f64, f64)>,
    ) -> Result<usize, String> {
        let buf = self
            .samples
            .cached(asset)
            .ok_or("The audio is still loading")?;
        let rate = f64::from(buf.sample_rate);
        let frames = buf.channels.first().map_or(0, Vec::len);
        let at = |s: f64| ((s.max(0.0) * rate).round() as usize).min(frames);
        let (a, b) = range.map_or((0, frames), |(x, y)| (at(x.min(y)), at(x.max(y))));
        if b <= a {
            return Err("Select the audio to slice first".into());
        }
        let hits = hits_in(&buf, a, b);
        if hits.is_empty() {
            return Err("No hits found to slice at".into());
        }
        let secs = |f: usize| (a + f) as f64 / rate;
        let mut bounds: Vec<f64> = hits.iter().map(|&h| secs(h)).collect();
        bounds.push(secs(b - a));
        // Slicing again replaces the slices made before within the range.
        let (lo, hi) = (secs(0), secs(b - a));
        let old_slice = |m: &peel_document::AudioMarker| {
            m.end
                .is_some_and(|e| m.start >= lo - 1e-6 && e <= hi + 1e-6)
                && m.name
                    .strip_prefix("Slice ")
                    .is_some_and(|n| n.parse::<u32>().is_ok())
        };
        let existing: Vec<String> = self
            .project()
            .asset(asset)
            .ok_or("That audio is missing")?
            .markers
            .iter()
            .filter(|m| !old_slice(m))
            .map(|m| m.name.clone())
            .collect();
        let mut n = 0;
        let mut slices = Vec::new();
        for w in bounds.windows(2) {
            if w[1] - w[0] < 1e-3 {
                continue;
            }
            n += 1;
            while existing.iter().any(|e| *e == format!("Slice {n}")) {
                n += 1;
            }
            slices.push(peel_document::AudioMarker {
                id: Id::new(),
                name: format!("Slice {n}"),
                start: w[0],
                end: Some(w[1]),
                pitch: None,
            });
        }
        let count = slices.len();
        self.doc.edit("Slice at transients", |p| {
            if let Some(a) = p.assets.iter_mut().find(|x| x.id == asset) {
                a.markers.retain(|m| !old_slice(m));
                a.markers.extend(slices);
                a.markers.sort_by(|x, y| x.start.total_cmp(&y.start));
            }
        });
        Ok(count)
    }

    /// True while regions are being written.
    pub fn region_job_busy(&self) -> bool {
        self.region_job.is_some()
    }

    fn start_region_job(
        &mut self,
        asset: Id,
        dir: PathBuf,
        target: RegionTarget,
    ) -> Result<(), String> {
        if self.region_job.is_some() {
            return Err("Still writing the last regions".into());
        }
        let a = self
            .project()
            .asset(asset)
            .cloned()
            .ok_or("That audio is missing")?;
        let regions: Vec<(String, f64, f64)> = a
            .markers
            .iter()
            .filter_map(|m| Some((m.name.clone(), m.start, m.end?)))
            .collect();
        if regions.is_empty() {
            return Err("Add a region first".into());
        }
        if matches!(target, RegionTarget::Samplers)
            && self.project().mixer.tracks.len() + regions.len() > peel_engine::MAX_TRACKS
        {
            return Err(format!(
                "The mixer has room for {} more tracks",
                peel_engine::MAX_TRACKS.saturating_sub(self.project().mixer.tracks.len())
            ));
        }
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
        let source = self.asset_path(&a);
        let stem = a
            .name
            .rsplit_once('.')
            .map_or(a.name.as_str(), |(s, _)| s)
            .to_string();
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("peel-regions".into())
            .spawn(move || {
                let _ = tx.send(write_regions(&source, &regions, &dir, &stem));
            })
            .map_err(|e| e.to_string())?;
        self.region_job = Some(RegionJob {
            rx,
            target,
            source: asset,
        });
        Ok(())
    }

    /// Finishes a region job whose files are written. Called from `tick`.
    pub(crate) fn poll_region_job(&mut self) {
        let Some(job) = &self.region_job else {
            return;
        };
        let result = match job.rx.try_recv() {
            Ok(r) => r,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Writing the regions stopped".into()),
        };
        let job = self.region_job.take().expect("checked above");
        let written = match result {
            Ok(w) => w,
            Err(e) => {
                self.notify(e, true);
                return;
            }
        };
        let n = written.len();
        let plural = if n == 1 { "" } else { "s" };
        match job.target {
            RegionTarget::Folder(dir) => {
                self.notify(
                    format!("Exported {n} region{plural} to {}", dir.display()),
                    false,
                );
            }
            RegionTarget::Samplers => {
                // The file must still be in the project (the project may
                // have changed meanwhile); otherwise nothing lands.
                let Some(source_hash) = self.project().asset(job.source).map(|a| a.hash.clone())
                else {
                    for w in &written {
                        let _ = std::fs::remove_file(&w.path);
                    }
                    return;
                };
                let assets: Vec<(Written, AudioAsset)> = written
                    .into_iter()
                    .filter_map(|w| {
                        let made = self.region_asset(&w);
                        if made.is_none() {
                            let _ = std::fs::remove_file(&w.path);
                        }
                        Some((w, made?))
                    })
                    .collect();
                let added = assets.len();
                self.doc.edit("Regions to samplers", |p| {
                    for (w, asset) in assets {
                        crate::credits::inherit_credit(p, &source_hash, &asset.hash);
                        let mut dev = crate::template::device("peel.sampler", None);
                        dev.sample = Some(asset.id);
                        p.assets.push(asset);
                        let k = p.channels.len();
                        crate::template::add_channel(p, &w.name, k * 5 + 2, dev, 60);
                    }
                });
                self.sync();
                self.notify(
                    format!(
                        "Added {added} Sampler channel{}",
                        if added == 1 { "" } else { "s" }
                    ),
                    false,
                );
            }
        }
    }

    /// The asset for a region file: managed when the project is saved (the
    /// working file is then removed), otherwise the file where it is.
    fn region_asset(&self, w: &Written) -> Option<AudioAsset> {
        written_asset(self.path.as_deref(), w)
    }
}

/// Makes an asset of a written file: imported into a saved project (the
/// working file removed), or referenced where it is.
fn written_asset(project: Option<&Path>, w: &Written) -> Option<AudioAsset> {
    let name = format!("{}.wav", safe_name(&w.name));
    if let Some(project) = project {
        let probe = peel_project::AudioProbe {
            sample_rate: w.sample_rate,
            channels: w.channels,
            frames: w.frames,
        };
        if let Ok(mut asset) = peel_project::import_asset_with(project, &w.path, |_| Some(probe)) {
            let _ = std::fs::remove_file(&w.path);
            asset.name = name;
            return Some(asset);
        }
    }
    let bytes = std::fs::read(&w.path).ok()?;
    Some(AudioAsset {
        id: Id::new(),
        hash: blake3::hash(&bytes).to_hex().to_string(),
        name,
        path: w.path.to_string_lossy().into_owned(),
        managed: false,
        sample_rate: w.sample_rate,
        channels: w.channels,
        frames: w.frames,
        markers: Vec::new(),
        history: Vec::new(),
    })
}

/// A name for a set of files: what their names share ("guitar-sustain"
/// from guitar-sustain-40-1-1 and guitar-sustain-43-1-1), else their
/// folder's name, else the first file's.
fn set_name(paths: &[PathBuf]) -> String {
    let stems: Vec<String> = paths
        .iter()
        .filter_map(|p| p.file_stem())
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    let first = stems.first().cloned().unwrap_or_else(|| "Samples".into());
    let mut shared: String = first
        .chars()
        .enumerate()
        .take_while(|&(i, c)| stems.iter().all(|s| s.chars().nth(i) == Some(c)))
        .map(|(_, c)| c)
        .collect();
    // Not a half-number or a dangling separator.
    let keep = shared
        .trim_end_matches(|c: char| c.is_ascii_digit())
        .trim_end_matches(['-', '_', ' ', '.'])
        .len();
    shared.truncate(keep);
    if shared.chars().count() >= 3 {
        return shared;
    }
    paths
        .first()
        .and_then(|p| p.parent())
        .and_then(|d| d.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or(first)
}

/// Joins audio files, a quarter second apart, into one WAV in `dir` (at the
/// first file's rate; a mono file plays on every channel) with a region per
/// file named after it, as an asset ready to add.
fn join_files(paths: &[PathBuf], dir: &Path, project: Option<&Path>) -> Result<AudioAsset, String> {
    let mut bufs = Vec::new();
    for path in paths {
        let b = peel_media::decode_file(path)
            .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        let name = path
            .file_stem()
            .map_or_else(|| "Note".into(), |s| s.to_string_lossy().into_owned());
        bufs.push((name, b));
    }
    let rate = bufs[0].1.sample_rate;
    let chans = bufs
        .iter()
        .map(|(_, b)| b.channels.len())
        .max()
        .unwrap_or(1)
        .max(1);
    let gap = (f64::from(rate) * JOIN_GAP_S) as usize;
    let mut out: Vec<Vec<f32>> = vec![Vec::new(); chans];
    let mut regions = Vec::new();
    for (name, b) in &bufs {
        let resampled;
        let b = if b.sample_rate == rate {
            b
        } else {
            resampled = peel_media::resample(b, rate);
            &resampled
        };
        let start = out[0].len();
        for (c, ch) in out.iter_mut().enumerate() {
            let src = &b.channels[c.min(b.channels.len() - 1)];
            ch.extend_from_slice(src);
            ch.extend(std::iter::repeat_n(0.0, gap));
        }
        regions.push((name.clone(), start, start + b.frames()));
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    let set = set_name(paths);
    let path = free_path(dir, &set, "joined");
    let refs: Vec<&[f32]> = out.iter().map(Vec::as_slice).collect();
    let r = rate.round() as u32;
    // 24-bit: lossless for the usual 16- and 24-bit sample sets, and a
    // quarter smaller than float for a whole set.
    if let Err(e) = peel_media::write_wav(&path, &refs, r, WavFormat::PCM24) {
        let _ = std::fs::remove_file(&path);
        return Err(format!("Could not write {}: {e}", path.display()));
    }
    let written = Written {
        name: set,
        path: path.clone(),
        sample_rate: r,
        channels: chans as u16,
        frames: out[0].len() as u64,
    };
    let mut asset = written_asset(project, &written).ok_or("Could not add the joined file")?;
    let secs = |f: usize| f as f64 / f64::from(rate);
    asset.markers = regions
        .into_iter()
        .map(|(name, a, b)| peel_document::AudioMarker {
            id: Id::new(),
            name,
            start: secs(a),
            end: Some(secs(b)),
            pitch: None,
        })
        .collect();
    Ok(asset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_and_never_overwrite() {
        assert_eq!(safe_name("Verse: take 2/3"), "Verse- take 2-3");
        assert_eq!(safe_name("  .. "), "Region");
        let dir = std::env::temp_dir().join(format!("peel-regions-{}", Id::new()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = free_path(&dir, "vox.wav", "Hook");
        assert_eq!(first.file_name().unwrap(), "vox.wav - Hook.wav");
        std::fs::write(&first, b"x").unwrap();
        let second = free_path(&dir, "vox.wav", "Hook");
        assert_eq!(second.file_name().unwrap(), "vox.wav - Hook (2).wav");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
