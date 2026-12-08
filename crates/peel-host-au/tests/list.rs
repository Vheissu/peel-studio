//! Lists Apple's own units only, never other vendors' plugins.

#[test]
#[cfg(target_os = "macos")]
fn apple_units_are_listed_with_names_and_ids() {
    let units = peel_host_au::list_manufacturer(peel_host_au::MANUFACTURER_APPLE);
    for u in &units {
        println!("{} {} {} {}", u.id, u.vendor, u.name, u.version_text());
    }
    let delay = units
        .iter()
        .find(|u| u.id == "aufx/dely/appl")
        .expect("AUDelay ships with macOS");
    assert_eq!(delay.vendor, "Apple");
    assert!(delay.name.contains("Delay"), "{}", delay.name);
    assert!(delay.is_effect());
    assert!(units.iter().any(|u| u.is_instrument()));
    assert!(
        units
            .iter()
            .all(|u| u.codes.manufacturer == peel_host_au::MANUFACTURER_APPLE)
    );
}
