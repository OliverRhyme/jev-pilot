//! Which device a command drives when none, or one, is named.

use jev_pilot::device::attached::{Attached, choose};

fn android(serial: &str) -> Attached {
    Attached::Android {
        serial: serial.into(),
    }
}

fn simulator() -> Attached {
    Attached::Simulator {
        id: "88D6B6ED-EBA6-4BE7-8492-281C193F3045".into(),
        name: "iPhone 16".into(),
    }
}

#[test]
fn each_device_is_listed_with_its_id_first_and_its_platform() {
    assert_eq!(
        android("39021FDJH0026X").to_string(),
        "39021FDJH0026X  Android"
    );
    assert_eq!(
        simulator().to_string(),
        "88D6B6ED-EBA6-4BE7-8492-281C193F3045  iOS Simulator (iPhone 16)"
    );
}

#[test]
fn the_only_device_needs_no_naming() {
    assert_eq!(choose(vec![simulator()]), Ok(simulator()));
    assert_eq!(choose(vec![android("a")]), Ok(android("a")));
}

/// Choosing silently would drive whichever was listed first.
#[test]
fn a_phone_and_a_simulator_together_do() {
    let said = choose(vec![android("a"), simulator()]).expect_err("which?");
    assert!(said.contains("--device"), "{said}");
}

#[test]
fn nothing_to_drive_says_what_would_be() {
    let said = choose(Vec::new()).expect_err("nothing");
    assert!(
        said.contains("adb devices") && said.contains("Simulator"),
        "{said}"
    );
}
