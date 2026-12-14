use super::*;
use crate::workspace::Focus;
use peel_ui::{KeyCode, NamedKey};

fn search(h: &mut Harness, query: &str) {
    command_key(h, "k", KeyCode::KeyK);
    assert!(h.ui.has_focus(W::new("command-palette").with("field")));
    h.ui.input.text = query.into();
    h.frame();
}

fn run(h: &mut Harness, query: &str) {
    search(h, query);
    named_key(h, NamedKey::Enter, KeyCode::Enter);
    h.frame();
    assert!(!h.ui.is_popup_open(W::new("command-palette")), "{query}");
}

#[test]
fn jump_to_project_items_without_an_edit() {
    let mut h = Harness::new();
    let before = h.session().doc.revision();
    let p = h.session().project();
    let piano = p.channels.iter().find(|c| c.name == "Piano").unwrap().id;
    let track = p.mixer.tracks.iter().find(|t| t.name == "Piano").unwrap();
    let (mixer, reverb) = (track.id, track.inserts[0].id);
    let kick = p.channels[0].id;
    let chords = p.patterns[1].id;
    run(&mut h, "channel kick");
    assert_eq!(h.studio.ws.selected_channel, Some(kick));
    assert_eq!(h.studio.ws.dock, DockTab::Rack);
    run(&mut h, "instrument piano");
    assert_eq!(h.studio.ws.inst.target, Some(piano));
    run(&mut h, "piano reverb");
    assert!(!h.studio.ws.inst.is_open());
    assert_eq!(h.studio.ws.fx.target.unwrap().device, reverb);
    run(&mut h, "mixer piano");
    assert!(!h.studio.ws.fx.is_open());
    assert_eq!(h.studio.ws.focus, Some(Focus::Track(mixer)));
    assert_eq!(h.studio.ws.dock, DockTab::Mixer);
    run(&mut h, "pattern chords");
    assert_eq!(h.session().selected_pattern(), chords);
    assert_eq!(h.studio.ws.dock, DockTab::Rack);
    assert_eq!(h.session().doc.revision(), before);
}

#[test]
fn commands_obey_menu_state_and_use_the_normal_save_prompt() {
    let mut h = Harness::new();
    search(&mut h, "undo");
    named_key(&mut h, NamedKey::Enter, KeyCode::Enter);
    assert!(h.ui.is_popup_open(W::new("command-palette")));
    named_key(&mut h, NamedKey::Escape, KeyCode::Escape);
    assert!(!h.ui.text_focus());
    run(&mut h, "piano roll");
    assert_eq!(h.studio.ws.dock, DockTab::PianoRoll);
    run(&mut h, "patterns");
    assert!(h.ui.is_popup_open(W::new("pattern-list")));
    named_key(&mut h, NamedKey::Escape, KeyCode::Escape);
    h.studio.session.doc.edit("Tempo", |p| p.set_bpm(147.0));
    run(&mut h, "undo tempo");
    assert_ne!(h.session().project().bpm(), 147.0);
    run(&mut h, "redo tempo");
    assert_eq!(h.session().project().bpm(), 147.0);
    let id = h.session().project().id;
    run(&mut h, "new project");
    assert!(h.studio.pending.is_some());
    assert_eq!(h.session().project().id, id);
    command_key(&mut h, "k", KeyCode::KeyK);
    assert!(!h.ui.is_popup_open(W::new("command-palette")));
}

#[test]
fn bar_and_marker_jumps_use_song_time_and_keep_the_edit_history() {
    let mut h = Harness::new();
    h.studio.session.doc.edit("Set up", |p| {
        p.time_signature = peel_document::TimeSignature {
            numerator: 7,
            denominator: 8,
        };
        p.arrangement_mut().markers.push(peel_document::Marker {
            id: peel_document::Id::new(),
            position: Time::beats(9),
            name: "Hook".into(),
        });
    });
    let rev = h.session().doc.revision();
    run(&mut h, "bar 4.2.3");
    assert_eq!(h.session().mode(), PlayMode::Song);
    assert_eq!(h.session().position(), 11.25);
    run(&mut h, "marker hook");
    assert_eq!(h.session().position(), 9.0);
    assert_eq!(h.session().doc.revision(), rev);
}

#[test]
fn the_view_menu_opens_search_and_escape_leaves_the_project_alone() {
    let mut h = Harness::new();
    h.click(W::new("view"));
    h.click(crate::layout::VIEW_MENU.with(("item", 12usize)));
    h.frame();
    assert!(h.ui.is_popup_open(W::new("command-palette")));
    named_key(&mut h, NamedKey::ArrowDown, KeyCode::ArrowDown);
    named_key(&mut h, NamedKey::Enter, KeyCode::Enter);
    assert_eq!(h.studio.ws.dock, DockTab::PianoRoll);
    search(&mut h, "does not exist");
    named_key(&mut h, NamedKey::Escape, KeyCode::Escape);
    assert!(!h.ui.text_focus());
    assert!(!h.ui.any_popup());
    assert!(!h.session().doc.is_dirty());
}
